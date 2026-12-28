use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use super::{Editor, file_picker, media_workflows::MediaJob, settings::Settings};
use crate::model::{Cue, Project};
use crate::subtitle_tracks::{
    Container,
    sync::{self, Estimate, Source},
};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState};
use track_sync::{Alignment, Method};

mod controls;
mod offset;
mod preview;

struct Row {
    audio: bool,
    index: usize,
    label: String,
    offset: Entity<InputState>,
    estimate: Option<Estimate>,
}

enum Analysis {
    Editor(Alignment),
    Media(BTreeMap<usize, Estimate>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    All,
    Selected,
    Media,
    Track(usize),
}

impl Target {
    fn media(self) -> bool {
        matches!(self, Self::Media | Self::Track(_))
    }
}

#[derive(Clone, Copy)]
struct AutoSync {
    target: Target,
    reference: Option<usize>,
    return_to_offset: bool,
}

pub(super) struct TrackSync {
    auto: Option<AutoSync>,
    drag: Option<offset::OffsetDrag>,
    target: Target,
    original_audio: Option<usize>,
    reference: Option<usize>,
    preview: Option<preview::TimingPreview>,
    loading: Option<usize>,
    _subscriptions: Vec<Subscription>,
    source: Option<Source>,
    rows: Vec<Row>,
    offset: Entity<InputState>,
    selection: Option<BTreeSet<u64>>,
    alignment: Option<Alignment>,
    refine: bool,
    error: Option<String>,
}

fn read_ms(input: &Entity<InputState>, cx: &App) -> Result<i32, String> {
    input
        .read(cx)
        .value()
        .trim()
        .replace('−', "-")
        .parse()
        .map_err(|_| "Enter a whole number of milliseconds, such as −125 or 37.".to_owned())
}

fn write_ms(input: &Entity<InputState>, value: i32, window: &mut Window, cx: &mut App) {
    input.update(cx, |input, cx| {
        input.set_value(value.to_string(), window, cx)
    });
}

fn sync_method(cx: &App) -> Method {
    if cx.global::<Settings>().classic_sync {
        Method::Classic
    } else {
        Method::Subaligner
    }
}

impl TrackSync {
    fn includes(&self, target: Target, cue: &Cue) -> bool {
        target != Target::Selected
            || self
                .selection
                .as_ref()
                .is_some_and(|ids| ids.contains(&cue.id))
    }

    fn cue_delta(&self, cue: &Cue, ms: i32) -> f64 {
        let local = self
            .alignment
            .as_ref()
            .filter(|_| self.refine)
            .map_or(0, |alignment| section_delta(alignment, cue.start));
        (f64::from(ms) + f64::from(local)) / 1000.
    }

    fn media_offsets(&self, cx: &App) -> Result<BTreeMap<usize, i32>, String> {
        let mut offsets = BTreeMap::new();
        for row in &self.rows {
            let ms =
                read_ms(&row.offset, cx).map_err(|error| format!("{} · {error}", row.label))?;
            if ms != 0 {
                offsets.insert(row.index, ms);
            }
        }
        if offsets.is_empty() {
            return Err("Set an offset on at least one track.".into());
        }
        Ok(offsets)
    }
}

pub(super) fn section_delta(alignment: &Alignment, time: f64) -> i32 {
    let i = alignment.sections.partition_point(|s| s.end <= time);
    alignment
        .sections
        .get(i)
        .filter(|s| s.start <= time)
        .map_or(0, |section| {
            section.offset.milliseconds() - alignment.global.milliseconds()
        })
}

impl Editor {
    pub(super) fn open_offset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.track_sync.is_some() {
            self.close_track_sync(window, cx);
        } else {
            self.start_timing(window, cx);
        }
    }

    pub(super) fn open_auto_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        let return_to_offset = self.track_sync.is_some();
        if !return_to_offset {
            self.start_timing(window, cx);
        }
        if let Some(sync) = &mut self.track_sync {
            let target = match sync.target {
                Target::Track(_) if sync.rows.len() > 1 => Target::Media,
                Target::Track(_) if !self.document.project.cues.is_empty() => Target::All,
                target => target,
            };
            sync.auto = Some(AutoSync {
                target,
                reference: sync.reference,
                return_to_offset,
            });
            sync.drag = None;
            sync.error = None;
            self.focus.focus(window);
            cx.notify();
        }
    }

    fn cancel_analysis(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        if let Some(sync) = &mut self.track_sync
            && sync.auto.is_some_and(|auto| auto.return_to_offset)
        {
            sync.auto = None;
            sync.error = None;
            self.focus.focus(window);
            cx.notify();
        } else {
            self.close_track_sync(window, cx);
        }
    }

    fn start_timing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some()
            || self.playback.loading
            || self.timeline_drag.is_some()
            || self.preview_drag.is_some()
            || self.formatting_editor.drag.is_some()
            || self.inspector.scrubbing()
        {
            return;
        }
        self.finish_layer_edit(false, window, cx);
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_history();
        self.set_font_picker_open(false, window, cx);
        self.inspector.close_colors(window, cx);
        let media = self.document.project.media.as_deref();
        let source = media.and_then(|path| Source::capture(path).ok());
        let info = self.playback.info.as_ref();
        let reference = info.and_then(|info| {
            info.selected_audio
                .or_else(|| info.audio_tracks.first().map(|t| t.index))
        });
        let mut subscriptions = Vec::new();
        let mut field = || {
            let input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
            subscriptions.push(
                cx.subscribe_in(&input, window, |editor, _, event, window, cx| match event {
                    InputEvent::Change => {
                        if let Some(sync) = &mut editor.track_sync {
                            sync.error = None;
                        }
                        editor.refresh_timing_preview(cx);
                    }
                    InputEvent::PressEnter { .. } => {
                        editor.focus.focus(window);
                    }
                    _ => {}
                }),
            );
            input
        };
        let mut rows = Vec::new();
        if let Some(info) = info
            && media.and_then(Container::from_path).is_some()
            && source.is_some()
        {
            for (index, label, audio) in info
                .audio_tracks
                .iter()
                .map(|t| (t.index, format!("Audio {}", t.label()), true))
                .chain(
                    info.subtitles
                        .iter()
                        .map(|t| (t.index, format!("Subtitles {}", t.label()), false)),
                )
            {
                rows.push(Row {
                    audio,
                    index,
                    label,
                    offset: field(),
                    estimate: None,
                });
            }
        }
        let count = self.document.project.cues.len();
        if rows.is_empty() && count == 0 {
            self.status(
                "Open subtitles or an MKV, MP4, MOV or WebM file to adjust timing.",
                cx,
            );
            return;
        }
        let ids = self.selected_cue_ids();
        let selection = (!ids.is_empty() && ids.len() < count).then_some(ids);
        let offset = field();
        self.focus.focus(window);
        let target = if count == 0 {
            Target::Track(reference.unwrap_or(rows[0].index))
        } else {
            Target::All
        };
        self.track_sync = Some(TrackSync {
            target,
            original_audio: reference,
            reference,
            loading: None,
            preview: None,
            auto: None,
            drag: None,
            _subscriptions: subscriptions,
            source,
            rows,
            offset,
            selection,
            alignment: None,
            refine: false,
            error: None,
        });
        if let Target::Track(index) = target {
            self.preview_stream(index, window, cx);
        } else {
            self.refresh_timing_preview(cx);
        }
    }

    pub(super) fn close_track_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_none()
            && self.file_picker.is_none()
            && let Some(session) = self.track_sync.take()
        {
            if let Some(media) = &self.playback.media {
                media.preview_audio_offset(0);
            }
            if let Some(index) = session.original_audio {
                self.monitor_audio(index, window, cx);
            }
            self.focus.focus(window);
            cx.notify();
        }
    }

    fn analyze_tracks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sync) = &mut self.track_sync else {
            return;
        };
        let Some(auto) = sync.auto else { return };
        let (Some(source), Some(reference)) = (sync.source.clone(), auto.reference) else {
            return;
        };
        if self.media_job.is_some() || !sync.can_analyze() {
            return;
        }
        sync.error = None;
        let method = sync_method(cx);
        let cues = (!auto.target.media()).then(|| {
            self.document
                .project
                .cues
                .iter()
                .filter(|cue| {
                    sync.includes(auto.target, cue)
                        && !cue.is_drawing()
                        && !cue.text.trim().is_empty()
                })
                .map(|cue| (cue.start, cue.end))
                .collect()
        });
        self.media_job = Some(MediaJob::new("Analyzing track timing…"));
        cx.notify();
        let work = cx.background_spawn(async move {
            if let Some(cues) = cues {
                source
                    .align_cues(reference, cues, method)
                    .map(Analysis::Editor)
            } else {
                sync::analyze(&source, reference, method).map(Analysis::Media)
            }
        });
        cx.spawn_in(window, async move |target, cx| {
            let result = work.await;
            let _ = target.update_in(cx, |editor, window, cx| {
                editor.media_job = None;
                let Some(sync) = &mut editor.track_sync else {
                    return;
                };
                let target = match result {
                    Ok(Analysis::Editor(alignment)) => {
                        write_ms(&sync.offset, alignment.global.milliseconds(), window, cx);
                        sync.alignment = Some(alignment);
                        sync.refine = false;
                        auto.target
                    }
                    Ok(Analysis::Media(mut estimates)) => {
                        for row in &mut sync.rows {
                            row.estimate = estimates.remove(&row.index);
                            match row.estimate {
                                Some(Estimate::Offset(ms)) => write_ms(&row.offset, ms, window, cx),
                                Some(Estimate::Reference) => write_ms(&row.offset, 0, window, cx),
                                _ => {}
                            }
                        }
                        let first = sync
                            .rows
                            .iter()
                            .find(
                                |row| matches!(row.estimate, Some(Estimate::Offset(ms)) if ms != 0),
                            )
                            .or_else(|| sync.rows.iter().find(|row| row.index != reference));
                        Target::Track(first.map_or(reference, |row| row.index))
                    }
                    Err(error) => {
                        sync.error = Some(format!("{error:#}"));
                        cx.notify();
                        return;
                    }
                };
                sync.reference = auto.reference;
                sync.auto = None;
                editor.select_timing_target(target, window, cx);
                editor.refresh_timing_preview(cx);
            });
        })
        .detach();
    }

    fn apply_offsets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sync) = &mut self.track_sync else {
            return;
        };
        if sync.target.media() {
            match sync.media_offsets(cx) {
                Ok(offsets) => self.save_synced_tracks(offsets, window, cx),
                Err(message) => {
                    sync.error = Some(message);
                    cx.notify();
                }
            }
            return;
        }
        let ms = match read_ms(&sync.offset, cx) {
            Ok(ms) => ms,
            Err(error) => {
                sync.error = Some(error);
                cx.notify();
                return;
            }
        };

        let offsets = self
            .document
            .project
            .cues
            .iter()
            .filter(|cue| sync.includes(sync.target, cue))
            .map(|cue| (cue.id, sync.cue_delta(cue, ms)))
            .collect();
        match self.document.project.shift_offsets(&offsets) {
            Ok(0) => {
                sync.error = Some("Enter a nonzero offset or enable section adjustments.".into());
                cx.notify();
            }
            Ok(count) => {
                self.close_track_sync(window, cx);
                self.note_change(cx);
                self.sync_inspector(self.playback.time, true, window, cx);
                self.status(format!("Adjusted timing for {count} cues"), cx);
            }
            Err(error) => {
                sync.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    fn save_synced_tracks(
        &mut self,
        offsets: BTreeMap<usize, i32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(media) = self
            .track_sync
            .as_ref()
            .and_then(|sync| sync.source.clone())
        else {
            return;
        };
        let Some(source) = self.document.project.media.as_ref() else {
            return;
        };
        let Some(container) = Container::from_path(source) else {
            return;
        };
        let extension = container.extension();
        let name = source
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("Media");
        let directory = source.parent().unwrap_or_else(|| Path::new(".")).to_owned();
        self.pick_file(
            file_picker::Request {
                title: "Save synced media copy",
                directory,
                filter: file_picker::Filter::Any,
                output: Some(file_picker::Output {
                    name: format!("{name}-synced.{extension}"),
                    extension,
                }),
            },
            window,
            cx,
            move |editor, destination, window, cx| {
                let Some(destination) = destination else {
                    return;
                };
                editor.media_job = Some(MediaJob::new("Writing synced media…"));
                if let Some(sync) = &mut editor.track_sync {
                    sync.error = None;
                }
                cx.notify();
                let task = cx.background_spawn(async move {
                    sync::export(&media, &offsets, &destination)?;
                    Ok::<_, anyhow::Error>(destination)
                });
                cx.spawn_in(window, async move |target, cx| {
                    let result = task.await;
                    let _ = target.update_in(cx, |editor, window, cx| {
                        editor.media_job = None;
                        match result {
                            Ok(path) => {
                                editor.close_track_sync(window, cx);
                                editor.status(
                                    format!("Saved synced media to {}", path.display()),
                                    cx,
                                );
                            }
                            Err(error) => {
                                if let Some(sync) = editor.track_sync.as_mut() {
                                    sync.error = Some(format!("{error:#}"));
                                }
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            },
        );
    }
}
