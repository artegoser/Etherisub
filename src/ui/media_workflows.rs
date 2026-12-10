use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{prelude::*, *};
use gpui_component::{Disableable, Sizable};

use crate::subtitle_tracks::{
    self, Container, DestinationNotWritable, SubtitleFormat, Track, TrackMetadata,
};
use crate::video_export;

use gpui_component::button::Button;

use super::theme::{palette, radii};
use super::track_controls::TrackWrite;
use super::{Editor, button, file_picker, icon, unsaved};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Embedded {
    pub path: PathBuf,
    pub index: usize,
    pub format: SubtitleFormat,
}

#[derive(Clone, Copy)]
pub(super) enum TrackCopy {
    Export(Container),
    ContinueEditing(Container),
}

pub(super) enum TrackDestination {
    Current,
    Export(PathBuf),
    ContinueEditing(PathBuf),
}

pub(super) struct MediaJob {
    description: &'static str,
}

impl MediaJob {
    pub(super) fn new(description: &'static str) -> Self {
        Self { description }
    }

    pub fn caption(&self) -> String {
        self.description.to_owned()
    }
}

enum RenderOutcome {
    Saved,
    Cancelled,
    Failed(String),
}

pub(super) struct VideoRender {
    destination: PathBuf,
    progress: Arc<Mutex<RenderProgress>>,
    cancel: Arc<AtomicBool>,
    outcome: Option<RenderOutcome>,
    last_progress: RenderProgress,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct RenderProgress {
    percent: u8,
    encoder: Option<video_export::Backend>,
}

impl VideoRender {
    pub fn running(&self) -> bool {
        self.outcome.is_none()
    }

    pub fn changed(&mut self) -> bool {
        let progress = *self.progress.lock().unwrap();
        std::mem::replace(&mut self.last_progress, progress) != progress
    }
}

#[derive(Clone, Copy)]
pub(super) struct RenderPrefs {
    settings: video_export::Settings,
    mp4: bool,
}

impl Default for RenderPrefs {
    fn default() -> Self {
        Self {
            settings: video_export::Settings::default(),
            mp4: true,
        }
    }
}

impl Editor {
    pub(super) fn confirm_open_track(
        &mut self,
        track: Track,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some()
            || self
                .embedded
                .as_ref()
                .is_some_and(|embedded| embedded.index == track.index)
        {
            return;
        }
        self.finish_inline(false, window, cx);
        if self.history.subtitles_dirty(&self.project) {
            self.confirm_unsaved(unsaved::Target::OpenTrack(track), window, cx);
        } else {
            self.open_track(track, window, cx);
        }
    }

    pub(super) fn open_track(&mut self, track: Track, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.project.media.clone() else {
            return;
        };
        if self.media_job.is_some() {
            return;
        }
        self.media_job = Some(MediaJob::new("Opening subtitle track…"));
        cx.notify();
        let path = source.clone();
        let task = cx.background_spawn(async move {
            let (project, warnings) = subtitle_tracks::extract(&path, track.index)?;
            let (mut project, warnings) = crate::formats::for_editing(project, warnings);
            project.separate_layer_overlaps();
            Ok::<_, anyhow::Error>((project, warnings))
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.media_job = None;
                cx.notify();
                if editor.project.media.as_ref() != Some(&source) {
                    return;
                }
                match result {
                    Ok((mut project, warnings)) => {
                        editor.finish_inline(false, window, cx);
                        if let Some(info) = &editor.info {
                            project.fps = info.fps;
                            if info.video {
                                project.fit_video_canvas([info.width, info.height]);
                            }
                        }
                        project.apply_frame_grid(editor.project.frames.clone());
                        project.speakers.extend(
                            editor
                                .project
                                .speaker_names()
                                .into_iter()
                                .map(str::to_owned),
                        );
                        for (name, style) in &editor.project.styles {
                            project
                                .styles
                                .entry(name.clone())
                                .or_insert_with(|| style.clone());
                        }
                        editor.discard_current_recovery(cx);
                        editor.cue_tools.reset(window, cx);
                        editor.path = None;
                        editor.timeline_y = px(0.0);
                        editor.project = project;
                        editor.ass_preview.borrow_mut().reset(window);
                        editor.cue_list_rows.clear();
                        editor.embedded = Some(Embedded {
                            path: source,
                            index: track.index,
                            format: track.format,
                        });
                        editor.history.reset(&editor.project, true);
                        editor.dirty = false;
                        editor.clock = None;
                        editor.deselect(cx);
                        if let Some(id) = editor.project.sorted().first().map(|cue| cue.id) {
                            editor.select(id, true, window, cx);
                        } else {
                            editor.seek(0.0, window, cx);
                        }
                        let mut status = format!("Editing {}", track.label());
                        if !warnings.is_empty() {
                            status.push_str(&format!(" · {}", warnings.join(" · ")));
                        }
                        editor.status(status, cx);
                    }
                    Err(error) => editor.report(format!("{error:#}"), cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn save_track(
        &mut self,
        format: Option<SubtitleFormat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(track) = self.embedded.clone() else {
            return;
        };
        if self.media_job.is_some() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_history();
        self.media_job = Some(MediaJob::new("Saving embedded subtitles…"));
        cx.notify();
        let project = self.project.clone();
        let snapshot = project.clone();
        let chosen = format.unwrap_or(track.format);
        let source = track.clone();
        let task = cx.background_spawn(async move {
            subtitle_tracks::replace(&source.path, source.index, &project, Some(chosen))
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, _, cx| {
                editor.media_job = None;
                match result {
                    Ok(warnings) => {
                        if editor.embedded.as_ref() == Some(&track) {
                            if let Some(current) = &mut editor.embedded {
                                current.format = chosen;
                            }
                            if let Some(info) = &mut editor.info
                                && let Some(embedded) = info
                                    .subtitles
                                    .iter_mut()
                                    .find(|item| item.index == track.index)
                            {
                                embedded.format = chosen;
                            }
                            if editor.path.is_none() {
                                editor.history.saved(&snapshot);
                                editor.dirty = editor.history.dirty(&editor.project);
                                if !editor.dirty {
                                    editor.discard_current_recovery(cx);
                                }
                            }
                        }
                        let mut status = format!(
                            "Saved {} subtitles into {}",
                            chosen.label(),
                            track
                                .path
                                .file_name()
                                .unwrap_or(track.path.as_os_str())
                                .to_string_lossy()
                        );
                        if !warnings.is_empty() {
                            status.push_str(&format!(" · {}", warnings.join(" · ")));
                        }
                        editor.status(status, cx);
                    }
                    Err(error) => editor.report(format!("{error:#}"), cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn confirm_new_track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        if self.history.subtitles_dirty(&self.project) {
            self.confirm_unsaved(unsaved::Target::NewTrack, window, cx);
        } else {
            self.new_track(window, cx);
        }
    }

    pub(super) fn new_track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_layer_edit(false, window, cx);
        self.discard_current_recovery(cx);
        self.project.speakers = self
            .project
            .speaker_names()
            .into_iter()
            .map(str::to_owned)
            .collect();
        self.project.cues.clear();
        self.project.layers.clear();
        self.project.ass = None;
        self.project.rendering = Default::default();
        self.path = None;
        self.embedded = None;
        self.deselect(cx);
        self.cue_tools.reset(window, cx);
        self.cue_list_rows.clear();
        self.timeline_y = px(0.0);
        self.history.reset(&self.project, true);
        self.dirty = false;
        self.inspector.sync(None, self.time, true, window, cx);
        self.status("New subtitle track. Add cues, then choose Add current as new track from the Project menu.", cx);
    }

    pub(super) fn show_mux_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.focus.focus(window);
        self.mux_settings_open = true;
        cx.notify();
    }

    pub(super) fn mux_options(&self, corners: Corners<Pixels>, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(416.0, cx)
                .id("mux-options")
                .gap(px(12.0))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child("Export with embedded subtitles"),
                )
                .child(
                    div()
                        .text_color(rgb(p.muted))
                        .child("Choose a container that supports the source audio and video."),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .children(Container::ALL.map(|container| {
                            button(
                                container.extension(),
                                format!(
                                    ".{} · {}",
                                    container.extension(),
                                    container.formats()[0].label()
                                ),
                                false,
                                cx.listener(move |editor, _, window, cx| {
                                    editor.mux_settings_open = false;
                                    editor.configure_subtitle_track(
                                        None,
                                        Some(container),
                                        window,
                                        cx,
                                    );
                                }),
                                cx,
                            )
                        })),
                )
                .child(div().flex().justify_end().child(button(
                    "cancel-mux",
                    "Cancel",
                    false,
                    cx.listener(|editor, _, _, cx| {
                        editor.mux_settings_open = false;
                        cx.notify();
                    }),
                    cx,
                ))),
        )
    }

    pub(super) fn choose_mux_destination(
        &mut self,
        copy: TrackCopy,
        edit: TrackWrite,
        metadata: TrackMetadata,
        directory: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some() {
            return;
        }
        let Some(source) = self.project.media.clone() else {
            return;
        };
        let (container, title) = match copy {
            TrackCopy::Export(container) => (container, "Export media with subtitles"),
            TrackCopy::ContinueEditing(container) => {
                (container, "Save and continue editing a copy")
            }
        };
        let extension = container.extension();
        let name = source
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("Video");
        self.pick_file(
            file_picker::Request {
                title,
                directory,
                filter: file_picker::Filter::Any,
                output: Some(file_picker::Output {
                    name: format!("{name}-subtitled.{extension}"),
                    extension,
                }),
            },
            window,
            cx,
            move |editor, path, window, cx| {
                if let Some(path) = path {
                    if Container::from_path(&path) != Some(container) {
                        editor.report(format!("Choose a .{extension} filename"), cx);
                    } else if editor.project.media.as_ref() == Some(&source) {
                        let destination = match copy {
                            TrackCopy::Export(_) => TrackDestination::Export(path),
                            TrackCopy::ContinueEditing(_) => {
                                TrackDestination::ContinueEditing(path)
                            }
                        };
                        editor.write_tracks(destination, edit, metadata, window, cx);
                    }
                }
            },
        );
    }

    pub(super) fn write_tracks(
        &mut self,
        destination: TrackDestination,
        edit: TrackWrite,
        metadata: TrackMetadata,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some() {
            return;
        }
        let Some(source) = self.project.media.clone() else {
            return;
        };
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_history();
        let in_place = matches!(destination, TrackDestination::Current);
        let continue_editing = !matches!(destination, TrackDestination::Export(_));
        let description = match (&edit, in_place) {
            (_, false) => "Exporting media tracks…",
            (TrackWrite::Metadata(_), true) => "Saving track settings…",
            (TrackWrite::Subtitles(_), true) => "Adding subtitle track…",
            (TrackWrite::Audio(_), true) => "Adding audio track…",
        };
        self.media_job = Some(MediaJob::new(description));
        cx.notify();
        let project = matches!(edit, TrackWrite::Subtitles(_)).then(|| self.project.clone());
        let snapshot = project.clone();
        let input = source.clone();
        let request = edit.clone();
        let options = metadata.clone();
        let task = cx.background_spawn(async move {
            let destination = match destination {
                TrackDestination::Current => None,
                TrackDestination::Export(path) | TrackDestination::ContinueEditing(path) => {
                    Some(path)
                }
            };
            let path = destination.as_deref().unwrap_or(&input);
            let warnings = match request {
                TrackWrite::Subtitles(format) => {
                    let project = project.as_ref().expect("subtitle project snapshot");
                    if in_place {
                        subtitle_tracks::append(&input, project, format, &options)?
                    } else {
                        subtitle_tracks::export(&input, path, project, format, &options)?
                    }
                }
                TrackWrite::Audio(audio) => {
                    subtitle_tracks::append_audio(
                        &input,
                        destination.as_deref(),
                        &audio,
                        &options,
                    )?;
                    Vec::new()
                }
                TrackWrite::Metadata(index) => {
                    subtitle_tracks::update_metadata(
                        &input,
                        destination.as_deref(),
                        index,
                        &options,
                    )?;
                    Vec::new()
                }
            };
            let appended = if continue_editing && project.is_some() {
                Some(subtitle_tracks::tracks(path).and_then(|mut tracks| {
                    tracks
                        .pop()
                        .ok_or_else(|| anyhow::anyhow!("The new subtitle track could not be found"))
                }))
            } else {
                None
            };
            Ok::<_, anyhow::Error>((
                path.canonicalize().unwrap_or_else(|_| path.to_owned()),
                warnings,
                appended,
            ))
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.media_job = None;
                match result {
                    Ok((path, warnings, appended)) => {
                        let name = path
                            .file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy();
                        let mut status = match (&edit, continue_editing) {
                            (_, false) => format!("Exported {name} with subtitles"),
                            (_, true) if !in_place => format!("Saved a copy and opened {name}"),
                            (TrackWrite::Metadata(_), true) => {
                                format!("Saved track settings in {name}")
                            }
                            (TrackWrite::Subtitles(_), true) => {
                                format!("Added a subtitle track to {name}")
                            }
                            (TrackWrite::Audio(_), true) => {
                                format!("Added an audio track to {name}")
                            }
                        };
                        if continue_editing && editor.project.media.as_ref() == Some(&source) {
                            if !in_place {
                                editor.project.media = Some(path.clone());
                                editor
                                    .history
                                    .relink_media(&source, &path, editor.path.is_none());
                                if let Some(track) = &mut editor.embedded {
                                    track.path.clone_from(&path);
                                }
                            }
                            match appended {
                                Some(Ok(track)) => {
                                    editor.embedded = Some(Embedded {
                                        path: path.clone(),
                                        index: track.index,
                                        format: track.format,
                                    });
                                    editor.path = None;
                                    if let Some(mut saved) = snapshot {
                                        saved.media = Some(path);
                                        editor.history.saved(&saved);
                                    }
                                }
                                Some(Err(error)) => status.push_str(&format!(" · {error:#}")),
                                None => {}
                            }
                            editor.dirty = editor.history.dirty(&editor.project);
                            if !editor.dirty {
                                editor.discard_current_recovery(cx);
                            }
                            editor.project.frames = Default::default();
                            editor.reload_media_after_track_change(window, cx);
                        }
                        if !warnings.is_empty() {
                            status.push_str(&format!(" · {}", warnings.join(" · ")));
                        }
                        editor.status(status, cx);
                    }
                    Err(error)
                        if in_place
                            && error.is::<DestinationNotWritable>()
                            && editor.project.media.as_ref() == Some(&source)
                            && editor.file_picker.is_none()
                            && editor.unsaved.is_none()
                            && editor.track_settings.is_none()
                            && let Some(container) = Container::from_path(&source) =>
                    {
                        editor.status(error.to_string(), cx);
                        let directory =
                            std::env::home_dir().unwrap_or_else(|| editor.file_directory(false));
                        editor.choose_mux_destination(
                            TrackCopy::ContinueEditing(container),
                            edit,
                            metadata,
                            directory,
                            window,
                            cx,
                        );
                    }
                    Err(error) if error.is::<DestinationNotWritable>() => editor.report(error, cx),
                    Err(error) => editor.report(format!("{error:#}"), cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn render_options(
        &self,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let prefs = self.render_prefs;
        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(400.0, cx)
                .gap(px(13.0))
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .items_center()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(icon("video").small())
                        .child("Render subtitles into video"),
                )
                .child(setting_row(
                    "Container",
                    cx,
                    [
                        button(
                            "render-mp4",
                            "MP4",
                            prefs.mp4,
                            cx.listener(|this, _, _, cx| {
                                this.render_prefs.mp4 = true;
                                cx.notify();
                            }),
                            cx,
                        ),
                        button(
                            "render-mkv",
                            "MKV",
                            !prefs.mp4,
                            cx.listener(|this, _, _, cx| {
                                this.render_prefs.mp4 = false;
                                cx.notify();
                            }),
                            cx,
                        ),
                    ],
                ))
                .child(setting_row(
                    "Height",
                    cx,
                    [
                        ("render-height-source", "Source", None),
                        ("render-height-1080", "1080p", Some(1080)),
                        ("render-height-720", "720p", Some(720)),
                        ("render-height-540", "540p", Some(540)),
                    ]
                    .map(|(id, label, choice)| {
                        button(
                            id,
                            label,
                            prefs.settings.height == choice,
                            cx.listener(move |this, _, _, cx| {
                                this.render_prefs.settings.height = choice;
                                cx.notify();
                            }),
                            cx,
                        )
                    }),
                ))
                .child(setting_row(
                    "Encoder",
                    cx,
                    [
                        ("render-encoder-auto", "GPU when available", true),
                        ("render-encoder-cpu", "CPU", false),
                    ]
                    .map(|(id, label, use_gpu)| {
                        button(
                            id,
                            label,
                            prefs.settings.use_gpu == use_gpu,
                            cx.listener(move |editor, _, _, cx| {
                                editor.render_prefs.settings.use_gpu = use_gpu;
                                cx.notify();
                            }),
                            cx,
                        )
                    }),
                ))
                .child(setting_row(
                    "Quality",
                    cx,
                    [
                        ("render-quality-high", "High", 2),
                        ("render-quality-std", "Standard", 4),
                        ("render-quality-small", "Compact", 8),
                    ]
                    .map(|(id, label, choice)| {
                        button(
                            id,
                            label,
                            prefs.settings.quality == choice,
                            cx.listener(move |this, _, _, cx| {
                                this.render_prefs.settings.quality = choice;
                                cx.notify();
                            }),
                            cx,
                        )
                    }),
                ))
                .child(setting_row(
                    "Audio",
                    cx,
                    [button(
                        "render-audio",
                        if prefs.settings.audio {
                            "Keep all tracks"
                        } else {
                            "Muted"
                        },
                        prefs.settings.audio,
                        cx.listener(|this, _, _, cx| {
                            this.render_prefs.settings.audio = !this.render_prefs.settings.audio;
                            cx.notify();
                        }),
                        cx,
                    )],
                ))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(6.0))
                        .child(button(
                            "render-cancel",
                            "Cancel",
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.render_settings_open = false;
                                cx.notify();
                            }),
                            cx,
                        ))
                        .child(button(
                            "render-choose",
                            "Choose file",
                            true,
                            cx.listener(|this, _, window, cx| {
                                this.choose_render_file(window, cx);
                            }),
                            cx,
                        )),
                ),
        )
    }

    fn choose_render_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.project.media.clone() else {
            return;
        };
        let prefs = self.render_prefs;
        let extension = if prefs.mp4 { "mp4" } else { "mkv" };
        let base = source
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("Video");
        let directory = self.file_directory(true);
        let name = format!("{base}-subtitled.{extension}");
        let project = self.project.clone();
        self.render_settings_open = false;
        self.pick_file(
            file_picker::Request {
                title: "Save rendered video",
                directory,
                filter: file_picker::Filter::Any,
                output: Some(file_picker::Output { name, extension }),
            },
            window,
            cx,
            move |editor, destination, window, cx| {
                if let Some(destination) = destination {
                    editor.export_video(project, source, destination, prefs.settings, window, cx);
                } else {
                    editor.render_settings_open = true;
                    cx.notify();
                }
            },
        );
    }

    pub(super) fn render_progress_dialog(
        &self,
        render: &VideoRender,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = palette(cx);
        let progress = *render.progress.lock().unwrap();
        let percent = progress.percent;
        let stopping = render.cancel.load(Ordering::Relaxed);
        let (title, glyph, color) = match &render.outcome {
            None if stopping => ("Canceling render…", "video", p.muted),
            None => ("Rendering video", "video", p.accent_text()),
            Some(RenderOutcome::Saved) => ("Video rendered", "check", p.accent_text()),
            Some(RenderOutcome::Cancelled) => ("Render canceled", "video", p.muted),
            Some(RenderOutcome::Failed(_)) => ("Couldn’t render video", "alert-triangle", p.danger),
        };
        let error = match &render.outcome {
            Some(RenderOutcome::Failed(error)) => Some(error.clone()),
            _ => None,
        };
        let file = render
            .destination
            .file_name()
            .unwrap_or(render.destination.as_os_str())
            .to_string_lossy()
            .into_owned();
        let directory = render
            .destination
            .parent()
            .map(|path| path.display().to_string());

        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(460.0, cx)
                .id("render-progress")
                .track_focus(&self.unsaved_focus)
                .tab_group()
                .tab_index(0)
                .gap(px(16.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(icon(glyph).text_color(rgb(color)))
                        .child(title),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(div().truncate().child(file))
                        .when_some(directory, |panel, directory| {
                            panel.child(div().truncate().text_color(rgb(p.muted)).child(directory))
                        })
                        .when_some(progress.encoder, |panel, encoder| {
                            panel.child(div().text_color(rgb(p.muted)).child(encoder.label()))
                        }),
                )
                .when(render.running(), |panel| {
                    panel.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(6.0))
                                    .rounded(radii(cx).control)
                                    .overflow_hidden()
                                    .bg(rgb(p.field))
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(f32::from(percent) / 100.0))
                                            .bg(rgb(p.accent)),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(40.0))
                                    .text_right()
                                    .text_color(rgb(p.muted))
                                    .child(format!("{percent}%")),
                            ),
                    )
                })
                .when_some(error, |panel, error| {
                    panel.child(div().text_color(rgb(p.danger)).child(error))
                })
                .child(
                    div().flex().justify_end().child(
                        button(
                            "render-progress-action",
                            if render.running() {
                                "Cancel render"
                            } else {
                                "Done"
                            },
                            !render.running(),
                            cx.listener(|this, _, window, cx| this.dismiss_render(window, cx)),
                            cx,
                        )
                        .disabled(render.running() && stopping),
                    ),
                ),
        )
    }

    pub(super) fn dismiss_render(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(render) = &self.video_render {
            if render.running() {
                render.cancel.store(true, Ordering::Relaxed);
            } else {
                self.video_render = None;
                self.focus.focus(window);
            }
            cx.notify();
        }
    }

    fn export_video(
        &mut self,
        project: crate::model::Project,
        source: PathBuf,
        destination: PathBuf,
        settings: video_export::Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some() {
            return;
        }
        if self.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.autosave(cx);
        let progress = Arc::new(Mutex::new(RenderProgress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        self.video_render = Some(VideoRender {
            destination: destination.clone(),
            progress: progress.clone(),
            cancel: cancel.clone(),
            outcome: None,
            last_progress: RenderProgress::default(),
        });
        self.media_job = Some(MediaJob::new("Rendering video"));
        self.unsaved_focus.focus(window);
        self.ensure_task(window, cx);
        cx.notify();
        let output = destination.clone();
        let task = cx.background_spawn(async move {
            video_export::render(
                &project,
                &source,
                &output,
                settings,
                Some(&cancel),
                |update| {
                    let mut progress = progress.lock().unwrap();
                    match update {
                        video_export::Update::Encoder(backend) => {
                            *progress = RenderProgress {
                                percent: 0,
                                encoder: Some(backend),
                            };
                        }
                        video_export::Update::Progress(fraction) => {
                            progress.percent = (fraction * 100.0).round() as u8;
                        }
                    }
                },
            )
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, _, cx| {
                editor.media_job = None;
                let outcome = match result {
                    Ok(()) => {
                        editor.status(format!("Rendered {}", destination.display()), cx);
                        RenderOutcome::Saved
                    }
                    Err(error) if error.is::<video_export::Cancelled>() => {
                        editor.status("Render canceled", cx);
                        RenderOutcome::Cancelled
                    }
                    Err(error) => RenderOutcome::Failed(format!("{error:#}")),
                };
                if let Some(render) = &mut editor.video_render {
                    render.outcome = Some(outcome);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn setting_row(label: &'static str, cx: &App, choices: impl IntoIterator<Item = Button>) -> Div {
    let p = palette(cx);
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .text_color(rgb(p.text))
        .child(div().w(px(75.0)).text_color(rgb(p.muted)).child(label))
        .children(choices)
}
