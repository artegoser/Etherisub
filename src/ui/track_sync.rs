use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Selectable, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    input::{Input, InputState},
};

use super::settings::Settings;
use super::{
    Editor, button, file_picker,
    media_workflows::MediaJob,
    selector::{Choice, Selector},
    theme::palette,
    unsaved,
};
use crate::model::{Cue, timecode};
use crate::subtitle_tracks::{
    Container,
    sync::{self, Estimate, Source},
};
use track_sync::{Alignment, Method};

struct Row {
    index: usize,
    label: String,
    offset: Entity<InputState>,
    estimate: Option<Estimate>,
}

enum Analysis {
    Editor(Alignment),
    Media(BTreeMap<usize, Estimate>),
}

pub(super) struct TrackSync {
    focus: FocusHandle,
    source: Option<Source>,
    reference: Option<usize>,
    media: bool,
    rows: Vec<Row>,
    offset: Entity<InputState>,
    selection: Option<BTreeSet<u64>>,
    selected_only: bool,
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
    fn includes(&self, cue: &Cue) -> bool {
        !self.selected_only
            || self
                .selection
                .as_ref()
                .is_some_and(|ids| ids.contains(&cue.id))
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

    fn reset_analysis(&mut self) {
        self.alignment = None;
        self.refine = false;
        self.error = None;
        for row in &mut self.rows {
            row.estimate = None;
        }
    }
}

fn section_delta(alignment: &Alignment, time: f64) -> i32 {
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
    pub(super) fn open_track_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() || self.track_sync.is_some() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_history();
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        let media = self.document.project.media.as_deref();
        let source = media.and_then(|path| Source::capture(path).ok());
        let info = self.playback.info.as_ref();
        let reference = info.and_then(|info| {
            info.selected_audio
                .or_else(|| info.audio_tracks.first().map(|t| t.index))
        });
        let mut field = || {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_value("0", window, cx);
                input
            })
        };
        let mut rows = Vec::new();
        if let Some(info) = info
            && media.and_then(Container::from_path).is_some()
            && source.is_some()
        {
            for (index, label) in info
                .audio_tracks
                .iter()
                .map(|t| (t.index, format!("Audio {}", t.label())))
                .chain(
                    info.subtitles
                        .iter()
                        .map(|t| (t.index, format!("Subtitles {}", t.label()))),
                )
            {
                rows.push(Row {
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
        let focus = cx.focus_handle();
        focus.focus(window);
        self.track_sync = Some(TrackSync {
            focus,
            reference,
            source,
            rows,
            offset,
            media: count == 0,
            selection,
            selected_only: false,
            alignment: None,
            refine: false,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn close_track_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_none()
            && self.file_picker.is_none()
            && self.track_sync.take().is_some()
        {
            self.focus.focus(window);
            cx.notify();
        }
    }

    fn analyze_tracks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.track_sync else {
            return;
        };
        let (Some(source), Some(reference)) = (dialog.source.clone(), dialog.reference) else {
            return;
        };
        if self.media_job.is_some() {
            return;
        }
        dialog.error = None;
        let method = sync_method(cx);
        let cues = (!dialog.media).then(|| {
            self.document
                .project
                .cues
                .iter()
                .filter(|cue| {
                    dialog.includes(cue) && !cue.is_drawing() && !cue.text.trim().is_empty()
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
                if let Some(dialog) = &mut editor.track_sync {
                    match result {
                        Ok(Analysis::Editor(alignment)) => {
                            write_ms(&dialog.offset, alignment.global.milliseconds(), window, cx);
                            dialog.alignment = Some(alignment);
                            dialog.refine = false;
                        }
                        Ok(Analysis::Media(mut estimates)) => {
                            for row in &mut dialog.rows {
                                row.estimate = estimates.remove(&row.index);
                                match row.estimate {
                                    Some(Estimate::Offset(ms)) => {
                                        write_ms(&row.offset, ms, window, cx)
                                    }
                                    Some(Estimate::Reference) => {
                                        write_ms(&row.offset, 0, window, cx)
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Err(error) => dialog.error = Some(format!("{error:#}")),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_offsets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.track_sync else {
            return;
        };
        if dialog.media {
            match dialog.media_offsets(cx) {
                Ok(offsets) => self.save_synced_tracks(offsets, window, cx),
                Err(message) => {
                    dialog.error = Some(message);
                    cx.notify();
                }
            }
            return;
        }
        let ms = match read_ms(&dialog.offset, cx) {
            Ok(ms) => ms,
            Err(error) => {
                dialog.error = Some(error);
                cx.notify();
                return;
            }
        };
        let refined = dialog.alignment.as_ref().filter(|_| dialog.refine);
        let offsets = self
            .document
            .project
            .cues
            .iter()
            .filter(|cue| dialog.includes(cue))
            .map(|cue| {
                let delta = refined.map_or(0, |a| section_delta(a, cue.start));
                (cue.id, (f64::from(ms) + f64::from(delta)) / 1000.)
            })
            .collect();
        match self.document.project.shift_offsets(&offsets) {
            Ok(0) => {
                dialog.error = Some("Enter a nonzero offset or enable section adjustments.".into());
                cx.notify();
            }
            Ok(count) => {
                self.close_track_sync(window, cx);
                self.note_change(cx);
                self.sync_inspector(self.playback.time, true, window, cx);
                self.status(format!("Adjusted timing for {count} cues"), cx);
            }
            Err(error) => {
                dialog.error = Some(error.to_string());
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
                if let Some(dialog) = &mut editor.track_sync {
                    dialog.error = None;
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
                                if let Some(dialog) = editor.track_sync.as_mut() {
                                    dialog.error = Some(format!("{error:#}"));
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

    fn offset_controls(
        &self,
        field: &Entity<InputState>,
        id: usize,
        working: bool,
        cx: &Context<Self>,
    ) -> Div {
        let nudge = |key: &'static str, delta: i32| {
            let field = field.clone();
            Button::new((key, id))
                .small()
                .outline()
                .disabled(working)
                .label(if delta == 0 {
                    "Reset".to_owned()
                } else {
                    format!("{delta:+}")
                })
                .on_click(cx.listener(move |editor, _, window, cx| {
                    let result = if delta == 0 {
                        Ok(0)
                    } else {
                        read_ms(&field, cx).and_then(|ms| {
                            ms.checked_add(delta)
                                .ok_or_else(|| "Offset is too large.".to_owned())
                        })
                    };
                    if let Some(dialog) = &mut editor.track_sync {
                        dialog.error = match result {
                            Ok(value) => {
                                write_ms(&field, value, window, cx);
                                None
                            }
                            Err(error) => Some(error),
                        };
                    }
                    cx.notify();
                }))
        };
        div()
            .flex()
            .gap(px(4.))
            .items_center()
            .child(nudge("less100", -100))
            .child(nudge("less1", -1))
            .child(
                div()
                    .w(px(90.))
                    .child(Input::new(field).small().disabled(working)),
            )
            .child(div().text_color(rgb(palette(cx).muted)).child("ms"))
            .child(nudge("more1", 1))
            .child(nudge("more100", 100))
            .child(nudge("reset-offset", 0))
    }

    pub(super) fn track_sync_dialog(
        &self,
        dialog: &TrackSync,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = palette(cx);
        let working = self.media_job.is_some() || self.file_picker.is_some();
        let media = dialog.media;
        let count = self.document.project.cues.len();
        let tab = |id, label: &'static str, tracks| {
            button(
                id,
                label,
                tracks == media,
                cx.listener(move |editor, _, _, cx| {
                    if let Some(dialog) = &mut editor.track_sync {
                        dialog.media = tracks;
                        dialog.error = None;
                    }
                    cx.notify();
                }),
                cx,
            )
            .disabled(working)
        };
        let choices = self
            .playback
            .info
            .iter()
            .flat_map(|info| &info.audio_tracks)
            .map(|track| Choice::new(track.index, track.label()))
            .collect();
        let reference = Selector::new(
            "sync-reference",
            "Reference audio",
            cx.entity().downgrade(),
            |reference, editor, _, cx| {
                if let Some(dialog) = editor.track_sync.as_mut()
                    && dialog.reference != Some(reference)
                {
                    dialog.reference = Some(reference);
                    dialog.reset_analysis();
                }
                cx.notify();
            },
        )
        .group("", choices)
        .selected(dialog.reference)
        .width(px(275.))
        .disabled(working);
        let method = div().flex().gap(px(5.)).w(px(275.)).children(
            [
                (
                    Method::Subaligner,
                    "Subaligner AI",
                    "Use the embedded neural speech model",
                ),
                (
                    Method::Classic,
                    "Classic",
                    "Compare signal levels and frequency bands",
                ),
            ]
            .map(|(method, label, hint)| {
                Button::new(label)
                    .small()
                    .outline()
                    .flex_1()
                    .label(label)
                    .selected(method == sync_method(cx))
                    .disabled(working)
                    .tooltip(hint)
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        if method != sync_method(cx)
                            && let Some(dialog) = &mut editor.track_sync
                        {
                            dialog.reset_analysis();
                            editor.update_preferences(cx, |s| {
                                s.classic_sync = method == Method::Classic
                            });
                            cx.notify();
                        }
                    }))
            }),
        );
        let can_analyze = dialog.reference.is_some()
            && dialog.source.is_some()
            && (!media || dialog.rows.len() > 1);
        let heading = if media {
            "Media tracks"
        } else {
            "Open subtitles"
        };
        let controls = if media {
            div()
                .id("track-offsets")
                .max_h(px(242.))
                .overflow_y_scroll()
                .children(dialog.rows.iter().map(|row| {
                    let hint = match &row.estimate {
                        Some(Estimate::Reference) => "Reference".to_owned(),
                        Some(Estimate::Offset(ms)) => format!("Suggested {ms:+} ms"),
                        Some(Estimate::Uncertain) => "No reliable match".to_owned(),
                        Some(Estimate::Failed(error)) => error.clone(),
                        None => String::new(),
                    };
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .py(px(8.))
                        .border_b_1()
                        .border_color(rgb(p.line))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .items_center()
                                .child(div().flex_1().min_w_0().truncate().child(row.label.clone()))
                                .child(div().text_color(rgb(p.muted)).max_w(px(210.)).child(hint)),
                        )
                        .child(self.offset_controls(&row.offset, row.index, working, cx))
                }))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(if dialog.selected_only {
                            "Selected cues".to_owned()
                        } else {
                            format!("All {count} cues")
                        })
                        .when_some(dialog.selection.as_ref(), |row, ids| {
                            row.child(
                                Checkbox::new("selection-only")
                                    .label(format!("Only selected ({})", ids.len()))
                                    .checked(dialog.selected_only)
                                    .disabled(working)
                                    .on_click(cx.listener(|editor, checked, _, cx| {
                                        if let Some(dialog) = &mut editor.track_sync {
                                            dialog.selected_only = *checked;
                                            dialog.alignment = None;
                                            dialog.refine = false;
                                            dialog.error = None;
                                        }
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .child(self.offset_controls(&dialog.offset, 0, working, cx))
                .when_some(dialog.alignment.as_ref(), |panel, alignment| {
                    let panel = panel.child(div().text_color(rgb(p.muted)).child(format!(
                        "Suggested offset {:+} ms",
                        alignment.global.milliseconds()
                    )));
                    if alignment.sections.is_empty() {
                        return panel;
                    }
                    panel
                        .child(
                            Checkbox::new("sync-refine")
                                .label("Apply additional section corrections")
                                .checked(dialog.refine)
                                .disabled(working)
                                .on_click(cx.listener(|editor, checked, _, cx| {
                                    if let Some(dialog) = &mut editor.track_sync {
                                        dialog.refine = *checked;
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("sync-sections")
                                .max_h(px(96.))
                                .overflow_y_scroll()
                                .text_color(rgb(p.muted))
                                .children(alignment.sections.iter().map(|s| {
                                    div().child(format!(
                                        "{} – {}     {:+} ms",
                                        timecode(s.start, '.', 3),
                                        timecode(s.end, '.', 3),
                                        s.offset.milliseconds() - alignment.global.milliseconds()
                                    ))
                                })),
                        )
                })
                .into_any_element()
        };
        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(510., cx)
                .id("track-sync-dialog")
                .track_focus(&dialog.focus)
                .tab_group()
                .gap(px(12.))
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Track timing"),
                )
                .when(count > 0 && !dialog.rows.is_empty(), |panel| {
                    panel.child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(tab("sync-cues", "Open subtitles", false))
                            .child(tab("sync-media", "Media tracks", true)),
                    )
                })
                .when(count == 0 || dialog.rows.is_empty(), |panel| {
                    panel.child(heading)
                })
                .when(can_analyze, |panel| {
                    panel
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(div().w(px(74.)).child("Reference"))
                                .child(reference),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(div().w(px(74.)).child("Method"))
                                .child(method)
                                .child(
                                    Button::new("analyze-tracks")
                                        .label("Auto Sync")
                                        .small()
                                        .outline()
                                        .tooltip("Calculate editable offsets from audio activity")
                                        .disabled(working)
                                        .on_click(cx.listener(|editor, _, window, cx| {
                                            editor.analyze_tracks(window, cx)
                                        })),
                                ),
                        )
                })
                .child(
                    div()
                        .text_color(rgb(p.muted))
                        .child("Negative offsets move earlier. Positive offsets move later."),
                )
                .child(controls)
                .child(div().text_color(rgb(p.muted)).child(if media {
                    "Saves a separate copy. Content shifted before the start is trimmed."
                } else {
                    "Applies to the open subtitles. You can undo this edit."
                }))
                .when_some(dialog.error.as_ref(), |panel, error| {
                    panel.child(div().text_color(rgb(p.danger)).child(error.clone()))
                })
                .when_some(self.media_job.as_ref(), |panel, job| {
                    panel.child(div().text_color(rgb(p.muted)).child(job.caption()))
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            Button::new("close-sync-tracks")
                                .label("Cancel")
                                .small()
                                .outline()
                                .disabled(working)
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.close_track_sync(window, cx)
                                })),
                        )
                        .child(
                            Button::new("apply-offsets")
                                .label(if media {
                                    "Save synced copy…"
                                } else {
                                    "Apply offset"
                                })
                                .small()
                                .primary()
                                .disabled(working)
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.apply_offsets(window, cx)
                                })),
                        ),
                ),
        )
    }
}
