mod render;

pub(super) use render::{RenderPrefs, VideoRender};

use std::path::PathBuf;

use gpui::{prelude::*, *};

use crate::subtitle_tracks::{
    self, Container, DestinationNotWritable, SubtitleFormat, Track, TrackMetadata,
};

use super::document::Embedded;
use super::theme::palette;
use super::track_controls::TrackWrite;
use super::{Editor, button, file_picker, unsaved};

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

impl Editor {
    pub(super) fn confirm_open_track(
        &mut self,
        track: Track,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some()
            || self
                .document
                .embedded
                .as_ref()
                .is_some_and(|embedded| embedded.index == track.index)
        {
            return;
        }
        self.finish_inline(false, window, cx);
        if self.document.subtitles_dirty() {
            self.confirm_unsaved(unsaved::Target::OpenTrack(track), window, cx);
        } else {
            self.open_track(track, window, cx);
        }
    }

    pub(super) fn open_track(&mut self, track: Track, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.document.project.media.clone() else {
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
                if editor.document.project.media.as_ref() != Some(&source) {
                    return;
                }
                match result {
                    Ok((mut project, warnings)) => {
                        editor.finish_inline(false, window, cx);
                        if let Some(info) = &editor.playback.info {
                            project.fps = info.fps;
                            if info.video {
                                project.fit_video_canvas([info.width, info.height]);
                            }
                        }
                        project.apply_frame_grid(editor.document.project.frames.clone());
                        project.speakers.extend(
                            editor
                                .document
                                .project
                                .speaker_names()
                                .into_iter()
                                .map(str::to_owned),
                        );
                        for (name, style) in &editor.document.project.styles {
                            project
                                .styles
                                .entry(name.clone())
                                .or_insert_with(|| style.clone());
                        }
                        editor.discard_current_recovery(cx);
                        editor.cue_tools.reset(window, cx);
                        editor.document.path = None;
                        editor.timeline_y = px(0.0);
                        *editor.document.project = project;
                        editor.ass_preview.borrow_mut().reset(window);
                        editor.cue_list_rows.clear();
                        editor.document.embedded = Some(Embedded {
                            path: source,
                            index: track.index,
                            format: track.format,
                        });
                        editor.document.reset_history(true);
                        editor.playback.clock = None;
                        editor.deselect(cx);
                        if let Some(id) = editor.document.project.sorted().first().map(|cue| cue.id)
                        {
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
        let Some(track) = self.document.embedded.clone() else {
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
        let project = self.document.project.clone();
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
                        if editor.document.embedded.as_ref() == Some(&track) {
                            if let Some(current) = &mut editor.document.embedded {
                                current.format = chosen;
                            }
                            if let Some(info) = &mut editor.playback.info
                                && let Some(embedded) = info
                                    .subtitles
                                    .iter_mut()
                                    .find(|item| item.index == track.index)
                            {
                                embedded.format = chosen;
                            }
                            if editor.document.path.is_none() {
                                editor.document.mark_saved(&snapshot);
                                if !editor.document.dirty {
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
        if self.document.subtitles_dirty() {
            self.confirm_unsaved(unsaved::Target::NewTrack, window, cx);
        } else {
            self.new_track(window, cx);
        }
    }

    pub(super) fn new_track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_layer_edit(false, window, cx);
        self.discard_current_recovery(cx);
        self.document.project.speakers = self
            .document
            .project
            .speaker_names()
            .into_iter()
            .map(str::to_owned)
            .collect();
        self.document.project.cues.clear();
        self.document.project.layers.clear();
        self.document.project.rendering = Default::default();
        self.document.path = None;
        self.document.embedded = None;
        self.deselect(cx);
        self.cue_tools.reset(window, cx);
        self.cue_list_rows.clear();
        self.timeline_y = px(0.0);
        self.document.reset_history(true);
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
        let Some(source) = self.document.project.media.clone() else {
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
                    } else if editor.document.project.media.as_ref() == Some(&source) {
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
        let Some(source) = self.document.project.media.clone() else {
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
            (TrackWrite::Subtitles(_) | TrackWrite::SubtitleFile(_), true) => {
                "Adding subtitle track…"
            }
            (TrackWrite::Audio(_), true) => "Adding audio track…",
        };
        self.media_job = Some(MediaJob::new(description));
        cx.notify();
        let project =
            matches!(edit, TrackWrite::Subtitles(_)).then(|| self.document.project.clone());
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
                TrackWrite::SubtitleFile(subtitle) => subtitle_tracks::append_file(
                    &input,
                    destination.as_deref(),
                    &subtitle,
                    &options,
                )?,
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
                            (TrackWrite::Subtitles(_) | TrackWrite::SubtitleFile(_), true) => {
                                format!("Added a subtitle track to {name}")
                            }
                            (TrackWrite::Audio(_), true) => {
                                format!("Added an audio track to {name}")
                            }
                        };
                        if continue_editing
                            && editor.document.project.media.as_ref() == Some(&source)
                        {
                            if !in_place {
                                editor.document.relink_media(&source, &path);
                            }
                            match appended {
                                Some(Ok(track)) => {
                                    editor.document.embedded = Some(Embedded {
                                        path: path.clone(),
                                        index: track.index,
                                        format: track.format,
                                    });
                                    editor.document.path = None;
                                    if let Some(mut saved) = snapshot {
                                        saved.media = Some(path);
                                        editor.document.mark_saved(&saved);
                                    }
                                }
                                Some(Err(error)) => status.push_str(&format!(" · {error:#}")),
                                None => {}
                            }
                            editor.document.refresh_dirty();
                            if !editor.document.dirty {
                                editor.discard_current_recovery(cx);
                            }
                            editor.document.project.frames = Default::default();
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
                            && editor.document.project.media.as_ref() == Some(&source)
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
}
