use std::path::{Path, PathBuf};

use gpui::{prelude::*, *};
use gpui_component::Disableable;
use gpui_component::button::{Button, ButtonVariants};

use crate::debug_log;
use crate::formats::{self, Format};
use crate::model::Project;

use crate::ui::{
    Editor, Open, Save, button_label, file_picker, icon, media_workflows, palette, session, unsaved,
};

enum WriteOutcome {
    Saved(Vec<&'static str>),
    Review(Box<formats::PreparedExport>),
}

impl Editor {
    pub(in crate::ui) fn read_document(
        path: &Path,
        remove_unused: bool,
    ) -> anyhow::Result<(Project, bool, Vec<&'static str>)> {
        Format::from_path(path).and_then(|format| {
            let (project, warnings) = formats::read(path)?;
            let (mut project, warnings) = formats::for_editing(project, warnings);
            if format != Format::Project && remove_unused {
                project.retain_used_styles();
            }
            let prepare = |project: &mut Project| {
                project.separate_layer_overlaps();
                if format != Format::Project {
                    return;
                }
                let Some(media) = &mut project.media else {
                    return;
                };
                let linked = path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join(&*media);
                *media = linked
                    .canonicalize()
                    .or_else(|_| std::path::absolute(&linked))
                    .unwrap_or(linked);
            };
            prepare(&mut project);
            if let Some(workspace) = &mut project.workspace {
                for tab in &mut std::sync::Arc::make_mut(workspace).others {
                    *tab = formats::for_editing(std::mem::take(tab), Vec::new()).0;
                    prepare(tab);
                }
            }
            Ok((project, format != Format::Project, warnings))
        })
    }

    pub(in crate::ui) fn install_project(
        &mut self,
        mut project: Project,
        path: Option<PathBuf>,
        importing: bool,
        warnings: Vec<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_track_sync(window, cx);
        self.leave_vector_edit();
        let parent = path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or_else(|| Path::new("."))
            .to_owned();
        if !importing {
            self.episodes = crate::ui::episodes::Episodes::from_project(&mut project);
        }
        let playhead = project.playhead.take();
        self.color_sample = None;
        *self.document.project = if importing {
            let mut project = project;
            project.media = self.document.project.media.clone();
            if let Some(info) = &self.playback.info {
                project.fps = info.fps;
                if info.video {
                    project.fit_video_canvas([info.width, info.height]);
                }
            }
            project.apply_frame_grid(self.document.project.frames.clone());
            project
        } else {
            project
        };
        self.timeline_drag = None;
        self.timeline_selection = Default::default();
        self.timeline_motion = Default::default();
        self.timeline_y = px(0.0);
        self.cue_list_rows.clear();
        self.cue_tools.reset(window, cx);
        self.close_karaoke();
        if !importing {
            self.document.path = path;
        } else if !self.episodes.is_workspace() {
            self.document.path = None;
        }
        self.document.embedded = None;
        self.document.dirty = importing;
        self.selected = None;
        self.selected_layer = None;
        self.playback.loop_cue = false;
        self.clear_key_selection();
        if !importing {
            self.unload_media(window);
            self.ass_preview
                .borrow_mut()
                .use_video_assets(Vec::new(), None, window);
        } else {
            self.ass_preview.borrow_mut().reset(window);
        }
        self.playback.clamp_restored_playhead = false;
        self.playback.time = playhead.unwrap_or(0.0);
        if !importing && let Some(media) = self.document.project.media.clone() {
            self.load_media(parent.join(media), false, window, cx);
        }
        self.view.fit(self.duration().max(self.playback.time));
        if playhead.is_some() {
            self.playback.clamp_restored_playhead = self.playback.loading;
            if let Some(id) = self.playback_cue() {
                self.select(id, false, window, cx);
            }
        } else if let Some(id) = self.document.project.sorted().first().map(|cue| cue.id) {
            self.select(id, true, window, cx);
        } else {
            self.seek(0.0, window, cx);
        }
        self.document.reset_history(!importing);
        self.status(warnings.join(" · "), cx);
    }

    pub(in crate::ui) fn open_button(
        &self,
        id: &'static str,
        kind: Open,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = palette(cx);
        let primary = matches!(kind, Open::Project);
        let foreground = if primary { p.on_accent } else { p.text };
        div()
            .flex_none()
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                debug_log::event(
                    "file.button.press",
                    format_args!("source={id} action={kind:?} at {:?}", event.position),
                );
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(
                Button::new(id)
                    .icon(icon(kind.icon()).text_color(rgb(foreground)))
                    .child(button_label(kind.label(), foreground))
                    .when(primary, Button::primary)
                    .disabled(self.media_job.is_some())
                    .on_click(cx.listener(move |editor, _, window, cx| {
                        debug_log::event(
                            "file.button.click",
                            format_args!("source={id} action={kind:?}"),
                        );
                        editor.open_dialog(kind, window, cx);
                    })),
            )
    }

    pub(in crate::ui) fn open_dialog(
        &mut self,
        kind: Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some() {
            return;
        }
        debug_log::event(
            "file.open",
            format_args!(
                "action={kind:?} loading={} cues={}",
                self.playback.loading,
                self.document.project.cues.len()
            ),
        );
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.choose_open_path(kind, window, cx);
    }

    fn choose_open_path(&mut self, kind: Open, window: &mut Window, cx: &mut Context<Self>) {
        use file_picker::Filter;

        let directory = self.file_directory(!matches!(kind, Open::Project));
        let (title, filter) = match kind {
            Open::Project => (kind.label(), Filter::Projects),
            Open::Subtitles => (kind.label(), Filter::Subtitles),
            Open::Media => ("Open video or audio", Filter::Any),
        };
        self.pick_file(
            file_picker::Request {
                title,
                directory,
                filter,
                output: None,
            },
            window,
            cx,
            move |editor, path, window, cx| {
                if let Some(path) = path {
                    match kind {
                        Open::Project | Open::Subtitles => {
                            let format = Format::from_path(&path);
                            let valid = match kind {
                                Open::Project => {
                                    format.is_ok_and(|format| format == Format::Project)
                                }
                                _ => format.is_ok_and(|format| format != Format::Project),
                            };
                            if !valid {
                                let message = match kind {
                                    Open::Project => {
                                        "Choose an Etherisub project (.ether or .json)."
                                    }
                                    _ => {
                                        "Choose a subtitle file (.ass, .ssa, .srt, .vtt, .lrc, .ttml, or .eths)."
                                    }
                                };
                                editor.report(message, cx);
                                return;
                            }
                            editor.confirm_open_path(path, window, cx);
                        }
                        Open::Media => editor.load_media(path, true, window, cx),
                    }
                }
            },
        );
    }

    pub(in crate::ui) fn open_recent_project(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = self.session.recent_projects().first() {
            self.open_subtitle_path(project.path.clone(), window, cx);
        }
    }

    pub(in crate::ui) fn confirm_open_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_layer_edit(false, window, cx);
        self.finish_history();
        let dirty = if Format::from_path(&path).ok() == Some(Format::Project) {
            self.project_dirty()
        } else {
            self.document.subtitles_dirty()
        };
        if dirty {
            self.confirm_unsaved(unsaved::Target::OpenProject(path), window, cx);
        } else {
            self.open_subtitle_path(path, window, cx);
        }
    }

    pub(in crate::ui) fn open_subtitle_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_layer_edit(false, window, cx);
        let current = self.document.project.clone();
        debug_log::event("subtitles.import.start", format_args!("path={path:?}"));
        let caption = if Format::from_path(&path).ok() == Some(Format::Project) {
            "Opening project…"
        } else {
            "Opening subtitles…"
        };
        self.media_job = Some(media_workflows::MediaJob::new(caption));
        let remove_unused = cx
            .global::<crate::ui::settings::Settings>()
            .remove_unused_styles_on_import;
        let task = cx.background_spawn(async move {
            let path = std::path::absolute(&path).unwrap_or(path);
            let result = Self::read_document(&path, remove_unused);
            (path, result)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let (path, result) = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.media_job = None;
                cx.notify();
                match result {
                    Ok(_)
                        if *editor.document.project != current
                            && editor.document.subtitles_dirty() =>
                    {
                        editor.confirm_unsaved(unsaved::Target::OpenProject(path), window, cx);
                    }
                    Ok((mut project, importing, warnings)) => {
                        if !importing && editor.document.path.as_ref() != Some(&path) {
                            editor.remember_playhead();
                        }
                        if project
                            .workspace
                            .as_ref()
                            .is_none_or(|w| w.others.is_empty())
                        {
                            project.playhead = editor.session.playhead(&path).or(project.playhead);
                        }
                        let playhead = project.playhead;
                        if !importing || !editor.episodes.is_workspace() {
                            editor.discard_current_recovery(cx);
                        }
                        editor.install_project(
                            project,
                            Some(path),
                            importing,
                            warnings,
                            window,
                            cx,
                        );
                        if !importing {
                            editor.remember_project(playhead);
                        }
                    }
                    Err(error) => {
                        editor.update_session(session::Update::ForgetProject(path));
                        debug_log::event("subtitles.import.failed", format_args!("{error:#}"));
                        editor.report(format!("{error:#}"), cx);
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::ui) fn file_directory(&self, prefer_media: bool) -> PathBuf {
        if let Some(directory) = self.session.directory() {
            return directory.to_owned();
        }
        let project = self.document.path.as_deref();
        let media = self.document.project.media.as_deref();
        let path = if prefer_media {
            media.or(project)
        } else {
            project.or(media)
        };
        path.and_then(Path::parent)
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_owned)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub(in crate::ui) fn save(&mut self, kind: Save, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        self.finish_cue_list_edit(false, window, cx);
        if matches!(kind, Save::Project)
            && let Some(path) = self.document.path.clone()
        {
            self.write_project(path, kind, window, cx);
            return;
        }
        let directory = self.file_directory(false);
        let extension = match kind.format() {
            Format::Project => "ether",
            Format::Eths => "eths",
            Format::Srt => "srt",
            Format::Vtt => "vtt",
            Format::Lrc => "lrc",
            Format::Ttml => "ttml",
            Format::Ass => "ass",
            Format::Ssa => "ssa",
        };
        let name = self
            .document
            .project
            .media
            .as_deref()
            .filter(|_| !kind.is_project() && self.episodes.multiple())
            .or(self.document.path.as_deref())
            .or_else(|| {
                self.document
                    .embedded
                    .as_ref()
                    .map(|track| track.path.as_path())
            })
            .and_then(Path::file_stem)
            .and_then(|name| name.to_str())
            .unwrap_or("Untitled");
        let title = match kind {
            Save::Project => "Save project",
            Save::ProjectAs => "Save project as",
            Save::Export(_) => "Export subtitles",
        };
        self.pick_file(
            file_picker::Request {
                title,
                directory,
                filter: file_picker::Filter::Any,
                output: Some(file_picker::Output {
                    name: format!("{name}.{extension}"),
                    extension,
                }),
            },
            window,
            cx,
            move |editor, path, window, cx| {
                if let Some(path) = path {
                    editor.write_project(path, kind, window, cx);
                } else if kind.is_project() {
                    editor.finish_confirmed_save(window, cx);
                }
            },
        );
    }

    pub(in crate::ui) fn finish_export(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(export) = self.export_review.take() else {
            return;
        };
        let export = export.close(window);
        self.focus.focus(window);
        cx.notify();
        if !commit {
            return;
        }
        self.media_job = Some(media_workflows::MediaJob::new("Exporting subtitles…"));
        let task = cx.background_spawn(async move {
            let name = export
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            export.save().map(|_| name)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, _, cx| {
                editor.media_job = None;
                match result {
                    Ok(name) => editor.status(format!("Exported {name}"), cx),
                    Err(error) => editor.report(format!("{error:#}"), cx),
                }
            });
        })
        .detach();
    }

    fn write_project(
        &mut self,
        path: PathBuf,
        kind: Save,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prepare_file(path, kind, None, None, window, cx);
    }

    pub(in crate::ui) fn prepare_file(
        &mut self,
        path: PathBuf,
        kind: Save,
        sampling: Option<u32>,
        completion: Option<(std::sync::mpsc::Sender<anyhow::Result<()>>, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some() {
            self.finish_confirmed_save(window, cx);
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_history();
        let format = kind.format();
        let saving_project = kind.is_project();
        let description = if saving_project {
            "Saving project…"
        } else {
            "Preparing export…"
        };
        self.media_job = Some(media_workflows::MediaJob::new(description));
        let mut snapshot = if saving_project {
            self.project_snapshot()
        } else {
            self.document.project.clone()
        };
        if let Some(rate) = sampling
            && matches!(format, Format::Ass | Format::Ssa)
        {
            snapshot.fps = f64::from(rate);
            snapshot.frames = Default::default();
        }
        let overwrite = completion.as_ref().is_none_or(|(_, overwrite)| *overwrite);
        let task = cx.background_spawn(async move {
            let path = std::path::absolute(&path).unwrap_or(path);
            let result = Format::from_path(&path).and_then(|actual| {
                anyhow::ensure!(
                    actual == format,
                    "Choose the file extension for the selected format"
                );
                let file = formats::PreparedExport::new(&snapshot, &path, !saving_project)?;
                if saving_project {
                    file.save_to_destination(overwrite).map(WriteOutcome::Saved)
                } else {
                    Ok(WriteOutcome::Review(Box::new(file)))
                }
            });
            let playhead = snapshot.playhead.take();
            (path, snapshot, playhead, result)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let (path, mut snapshot, playhead, result) = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.media_job = None;
                match result {
                    Ok(WriteOutcome::Review(export)) => {
                        editor.export_review = Some(super::review::Review::new(*export, sampling));
                        editor.unsaved_focus.focus(window);
                        cx.notify();
                    }
                    Ok(WriteOutcome::Saved(warnings)) => {
                        editor.document.path = Some(path.clone());
                        editor.remember_project(playhead);
                        editor.episodes.mark_saved(&mut snapshot);
                        editor.document.mark_saved(&snapshot);
                        if !editor.project_dirty() {
                            editor.discard_current_recovery(cx);
                        }
                        let file = path
                            .file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy();
                        let mut message = format!("Saved {file}");
                        if !warnings.is_empty() {
                            message.push_str(&format!(" · {}", warnings.join(" · ")));
                        }
                        editor.status(message, cx);
                        if let Some((done, _)) = completion {
                            let _ = done.send(Ok(()));
                        }
                    }
                    Err(error) => {
                        editor.report(format!("{error:#}"), cx);
                        if let Some((done, _)) = completion {
                            let _ = done.send(Err(error));
                        }
                    }
                }
                if saving_project {
                    editor.finish_confirmed_save(window, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }
}
