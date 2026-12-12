use super::*;
use crate::ui::{
    icon,
    selector::{Choice, Selector},
    theme::{palette, radii},
    unsaved, value_field,
};
use gpui_component::{
    Disableable, Selectable, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
};

impl TrackSync {
    pub(in crate::ui) fn analyzing(&self) -> bool {
        self.auto.is_some()
    }

    pub(super) fn can_analyze(&self) -> bool {
        self.source.is_some()
            && self.auto.is_some_and(|auto| {
                auto.reference.is_some() && (!auto.target.media() || self.rows.len() > 1)
            })
    }

    pub(super) fn has_changes(&self, cx: &App) -> bool {
        if self.target.media() {
            self.media_offsets(cx).is_ok()
        } else {
            read_ms(&self.offset, cx).is_ok_and(|ms| ms != 0 || self.refine)
        }
    }

    fn cue_choices(&self, count: usize) -> Vec<Choice<Target>> {
        let mut choices = Vec::new();
        if count > 0 {
            choices.push(Choice::new(Target::All, format!("All cues ({count})")).icon("file-text"));
        }
        if let Some(ids) = &self.selection {
            choices.push(
                Choice::new(Target::Selected, format!("Selected cues ({})", ids.len()))
                    .icon("focus-2"),
            );
        }
        choices
    }
}

impl Row {
    fn choice(&self, cx: &App) -> Choice<Target> {
        let offset = read_ms(&self.offset, cx)
            .map_or_else(|_| "Invalid".to_owned(), |ms| format!("{ms:+} ms"));
        let suffix = match &self.estimate {
            Some(Estimate::Reference) => " · Reference",
            Some(Estimate::Failed(_) | Estimate::Uncertain) => " · Unmatched",
            _ => "",
        };
        Choice::new(
            Target::Track(self.index),
            format!("{offset}{suffix} · {}", self.label),
        )
        .display(self.label.clone())
        .icon(if self.audio { "wave-sine" } else { "file-text" })
    }
}

impl Editor {
    pub(super) fn offset_target(&self, sync: &TrackSync, cx: &Context<Self>) -> impl IntoElement {
        let tracks = |audio| {
            sync.rows
                .iter()
                .filter(|row| row.audio == audio)
                .map(|row| row.choice(cx))
                .collect()
        };
        Selector::new(
            "offset-target",
            "Adjust timing",
            cx.entity().downgrade(),
            |target, editor, window, cx| {
                if let Some(sync) = &mut editor.track_sync
                    && sync.target != target
                    && !target.media()
                {
                    sync.alignment = None;
                    sync.refine = false;
                }
                editor.select_timing_target(target, window, cx);
            },
        )
        .group(
            "Open subtitles",
            sync.cue_choices(self.document.project.cues.len()),
        )
        .group("Audio tracks", tracks(true))
        .group("Subtitle tracks", tracks(false))
        .selected(Some(sync.target))
        .width(px(192.))
        .menu_width(px(364.))
        .disabled(self.media_job.is_some())
    }

    pub(in crate::ui) fn auto_sync_dialog(
        &self,
        sync: &TrackSync,
        corners: Corners<Pixels>,
        cx: &Context<Self>,
    ) -> Div {
        let Some(auto) = sync.auto else { return div() };
        let working = self.media_job.is_some();
        let p = palette(cx);
        let mut targets = sync.cue_choices(self.document.project.cues.len());
        if sync.rows.len() > 1 {
            targets.push(Choice::new(Target::Media, "Media tracks").icon("video"));
        }
        let target = Selector::new(
            "sync-target",
            "No tracks to sync",
            cx.entity().downgrade(),
            |target, editor, _, cx| {
                if let Some(sync) = &mut editor.track_sync
                    && let Some(auto) = &mut sync.auto
                {
                    auto.target = target;
                    sync.error = None;
                    cx.notify();
                }
            },
        )
        .group("Sync", targets)
        .selected(Some(auto.target))
        .disabled(working);
        let choices = self
            .playback
            .info
            .iter()
            .flat_map(|info| &info.audio_tracks)
            .map(|track| Choice::new(track.index, track.label()))
            .collect();
        let reference = Selector::new(
            "sync-reference",
            "No reference audio",
            cx.entity().downgrade(),
            |index, editor, _, cx| {
                if let Some(sync) = &mut editor.track_sync
                    && let Some(auto) = &mut sync.auto
                {
                    auto.reference = Some(index);
                    sync.error = None;
                    cx.notify();
                }
            },
        )
        .group("Audio tracks", choices)
        .selected(auto.reference)
        .disabled(working);
        let method = sync_method(cx);
        let hint = if sync.source.is_none() || auto.reference.is_none() {
            "Open media with an audio track to use Auto Sync."
        } else if !sync.can_analyze() {
            "Open subtitles or add a second media track to sync with this audio."
        } else if auto.target.media() {
            "Review offsets for the other tracks before saving a synced copy."
        } else {
            "Preview the suggested offset on the timeline before applying it."
        };
        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(426., cx)
                .gap(px(14.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(16.))
                        .child("Auto Sync"),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child("Tracks to sync")
                        .child(target),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child("Reference audio")
                        .child(reference),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child("Detection method")
                        .child(
                            div().flex().gap(px(6.)).children(
                                [
                                    (Method::Subaligner, "Subaligner AI"),
                                    (Method::Classic, "Classic"),
                                ]
                                .map(|(target, label)| {
                                    Button::new(label)
                                        .small()
                                        .outline()
                                        .flex_1()
                                        .h(px(30.))
                                        .label(label)
                                        .selected(target == method)
                                        .disabled(working)
                                        .on_click(cx.listener(move |editor, _, _, cx| {
                                            if target != sync_method(cx) {
                                                if let Some(sync) = &mut editor.track_sync {
                                                    sync.error = None;
                                                }
                                                editor.update_preferences(cx, |s| {
                                                    s.classic_sync = target == Method::Classic
                                                });
                                                cx.notify();
                                            }
                                        }))
                                }),
                            ),
                        )
                        .child(value_field::label(
                            match method {
                                Method::Subaligner => {
                                    "Detect speech locally with the embedded neural model."
                                }
                                Method::Classic => "Compare audio levels and frequency bands.",
                            },
                            cx,
                        )),
                )
                .when_some(sync.error.as_ref(), |d, error| {
                    d.child(div().text_color(rgb(p.danger)).child(error.clone()))
                })
                .child(value_field::label(hint, cx))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Button::new("cancel-analysis")
                                .small()
                                .outline()
                                .label("Cancel")
                                .disabled(working)
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.cancel_analysis(window, cx)
                                })),
                        )
                        .child(
                            Button::new("analyze")
                                .small()
                                .primary()
                                .icon(icon("wave-sine"))
                                .label(if working {
                                    "Analyzing…"
                                } else {
                                    "Analyze audio"
                                })
                                .disabled(working || !sync.can_analyze())
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.analyze_tracks(window, cx)
                                })),
                        ),
                ),
        )
    }

    pub(in crate::ui) fn offset_popup(&self, sync: &TrackSync, cx: &Context<Self>) -> Div {
        let p = palette(cx);
        let working = self.media_job.is_some();
        let mut popup = div()
            .absolute()
            .right(px(16.))
            .bottom(px(15.))
            .w(px(350.))
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(11.))
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .rounded(radii(cx).containing(px(11.)))
            .child(self.offset_control(sync, cx));
        if let Target::Track(index) = sync.target {
            let row = sync.rows.iter().find(|r| r.index == index);
            let estimate = row.and_then(|r| r.estimate.as_ref());
            let note = match estimate {
                Some(Estimate::Reference) => Some("Reference audio".to_owned()),
                Some(Estimate::Offset(ms)) => Some(format!("Suggested {ms:+} ms")),
                Some(Estimate::Failed(error)) => Some(error.clone()),
                Some(Estimate::Uncertain) => Some("No reliable match. Adjust manually.".to_owned()),
                None => None,
            };
            let changes = sync
                .rows
                .iter()
                .filter(|r| read_ms(&r.offset, cx).is_ok_and(|ms| ms != 0))
                .count();
            popup = popup
                .when_some(note, |d, message| d.child(value_field::label(message, cx)))
                .when(changes > 1, |d| {
                    d.child(value_field::label(
                        format!("{changes} tracks with pending offsets"),
                        cx,
                    ))
                });
        } else if let Some(alignment) = &sync.alignment {
            popup = popup.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(value_field::label(
                        format!("Suggested {:+} ms", alignment.global.milliseconds()),
                        cx,
                    ))
                    .when(!alignment.sections.is_empty(), |d| {
                        d.child(
                            Checkbox::new("sync-refine")
                                .label("Correct drift by section")
                                .checked(sync.refine)
                                .on_click(cx.listener(|editor, checked, _, cx| {
                                    if let Some(sync) = &mut editor.track_sync {
                                        sync.refine = *checked;
                                    }
                                    editor.refresh_timing_preview(cx);
                                })),
                        )
                    }),
            );
        }
        let hint = if sync.quick() {
            "Click to set · Shift 1 ms"
        } else {
            "D to move · Shift 1 ms"
        };
        popup
            .when_some(sync.error.as_ref(), |d, error| {
                d.child(div().text_color(rgb(p.danger)).child(error.clone()))
            })
            .when(sync.loading.is_some(), |d| {
                d.child(value_field::label("Loading subtitle preview…", cx))
            })
            .child(
                div()
                    .flex()
                    .gap(px(7.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(rgb(if sync.quick() {
                                p.accent_text()
                            } else {
                                p.muted
                            }))
                            .child(hint),
                    )
                    .child(
                        Button::new("cancel-offset")
                            .small()
                            .outline()
                            .label("Cancel")
                            .tooltip("Discard preview · Esc")
                            .disabled(working)
                            .on_click(cx.listener(|editor, _, window, cx| {
                                editor.close_track_sync(window, cx)
                            })),
                    )
                    .child(
                        Button::new("apply-offsets")
                            .small()
                            .primary()
                            .label(if sync.target.media() {
                                "Save copy…"
                            } else {
                                "Apply"
                            })
                            .tooltip(if sync.target.media() {
                                "Save a synced copy. Anything before zero is trimmed."
                            } else {
                                "Apply offset · Enter"
                            })
                            .disabled(working || !sync.has_changes(cx))
                            .on_click(cx.listener(|editor, _, window, cx| {
                                editor.apply_offsets(window, cx)
                            })),
                    ),
            )
    }
}
