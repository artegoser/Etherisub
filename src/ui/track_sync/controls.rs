use super::*;
use crate::model::timecode;
use crate::ui::{
    controls::form_button,
    icon,
    selector::{Choice, Selector},
    theme::palette,
    value_field,
};
use gpui_component::{
    Disableable, Selectable, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
};

impl TrackSync {
    fn can_analyze(&self) -> bool {
        self.source.is_some() && self.reference.is_some() && (!self.media || self.rows.len() > 1)
    }

    pub(super) fn has_changes(&self, cx: &App) -> bool {
        if self.media {
            self.media_offsets(cx).is_ok()
        } else {
            read_ms(&self.offset, cx).is_ok_and(|ms| ms != 0 || self.refine)
        }
    }
}

impl Editor {
    pub(super) fn toggle_analysis(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        if let Some(sync) = &mut self.track_sync {
            sync.auto = !sync.auto;
            sync.scroll.set_offset(Point::default());
            sync.error = None;
            sync.drag = None;
            self.focus.focus(window);
            cx.notify();
        }
    }

    fn timing_scope(&self, sync: &TrackSync, cx: &Context<Self>) -> Div {
        let working = self.media_job.is_some();
        let count = self.document.project.cues.len();
        let mut scope = div().flex().flex_col().gap(px(12.));
        if count > 0 && !sync.rows.is_empty() {
            scope = scope.child(div().flex().gap(px(6.)).children(
                [(false, "Open subtitles"), (true, "Media tracks")].map(|(media, label)| {
                    Button::new(label)
                        .small()
                        .outline()
                        .label(label)
                        .flex_1()
                        .h(px(30.))
                        .selected(sync.media == media)
                        .disabled(working)
                        .on_click(cx.listener(move |editor, _, window, cx| {
                            editor.switch_timing_target(media, window, cx)
                        }))
                }),
            ));
        }
        if sync.media {
            let audio = self.playback.info.as_ref().and_then(|i| i.selected_audio);
            let scroll = &sync.tracks_scroll;
            let scrollable = sync.rows.len() > 3;
            let list = div()
                .id("timing-track-list")
                .overflow_y_scroll()
                .track_scroll(scroll)
                .when(scrollable, |list| list.h(px(166.)).pr(px(12.)))
                .children(sync.rows.iter().map(|r| {
                    let index = r.index;
                    let active = sync.active == Some(index);
                    let p = palette(cx);
                    let ms = read_ms(&r.offset, cx);
                    let label = ms.map_or_else(|_| "Invalid".to_owned(), |v| format!("{v:+} ms"));
                    div()
                        .id(("offset-track", index))
                        .mb(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(if active { p.accent } else { p.line }))
                        .when(active, |row| row.bg(rgb(p.selection())))
                        .when(!working, |row| {
                            row.cursor_pointer()
                                .hover(move |d| d.bg(rgb(p.selected_hover())))
                                .on_click(cx.listener(move |editor, _, window, cx| {
                                    editor.preview_stream(index, window, cx)
                                }))
                        })
                        .px(px(9.))
                        .py(px(8.))
                        .flex()
                        .gap(px(7.))
                        .items_center()
                        .child(
                            icon(if r.audio { "wave-sine" } else { "file-text" })
                                .small()
                                .text_color(rgb(if active || audio == Some(index) {
                                    p.accent_text()
                                } else {
                                    p.muted
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().truncate().child(r.label.clone()))
                                .when_some(r.estimate.as_ref(), |row, estimate| {
                                    row.child(value_field::label(
                                        match estimate {
                                            Estimate::Reference => "Reference".to_owned(),
                                            Estimate::Offset(ms) => {
                                                format!("Suggested {ms:+} ms")
                                            }
                                            Estimate::Failed(message) => message.clone(),
                                            Estimate::Uncertain => "No reliable match".to_owned(),
                                        },
                                        cx,
                                    ))
                                }),
                        )
                        .child(div().text_xs().child(label))
                }));
            scope = scope
                .child(value_field::label(
                    "Select a track to preview and adjust",
                    cx,
                ))
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .when(scrollable, |outer| {
                            outer.child(self.wheel_scroll.scrollable(
                                scroll.clone(),
                                cx.entity_id(),
                                |_| {},
                            ))
                        })
                        .child(list)
                        .when(scrollable, |outer| {
                            outer.child(sync.tracks_thumb.vertical(
                                scroll.clone(),
                                cx.entity_id(),
                                |_| {},
                            ))
                        }),
                );
        } else {
            scope = scope.child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(if sync.selected_only {
                        "Selected cues".to_owned()
                    } else {
                        format!("All {count} cues")
                    })
                    .when_some(sync.selection.as_ref(), |row, ids| {
                        row.child(
                            Checkbox::new("selected-offset")
                                .label(format!("Only selected ({})", ids.len()))
                                .checked(sync.selected_only)
                                .disabled(working)
                                .on_click(cx.listener(|editor, checked, _, cx| {
                                    if let Some(sync) = &mut editor.track_sync {
                                        sync.selected_only = *checked;
                                        sync.alignment = None;
                                        sync.refine = false;
                                        sync.error = None;
                                    }
                                    editor.refresh_timing_preview(cx);
                                })),
                        )
                    }),
            );
        }
        scope
    }

    fn analysis_controls(&self, sync: &TrackSync, cx: &Context<Self>) -> Div {
        let working = self.media_job.is_some();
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
            |index, editor, _, cx| {
                if let Some(sync) = &mut editor.track_sync
                    && sync.reference != Some(index)
                {
                    sync.reference = Some(index);
                    sync.reset_analysis();
                    editor.refresh_timing_preview(cx);
                }
            },
        )
        .group("Audio tracks", choices)
        .selected(sync.reference)
        .disabled(working);
        let description = if sync.media {
            "Match the other media tracks to the reference audio."
        } else if sync.selected_only {
            "Match the selected cues to the reference audio."
        } else {
            "Match all open subtitles to the reference audio."
        };
        let method = sync_method(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(value_field::label(description, cx))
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
                                        if target != sync_method(cx)
                                            && let Some(sync) = &mut editor.track_sync
                                        {
                                            sync.reset_analysis();
                                            editor.update_preferences(cx, |s| {
                                                s.classic_sync = target == Method::Classic
                                            });
                                            editor.refresh_timing_preview(cx);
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
            .child(value_field::label(
                "Review the suggested offsets in the preview before applying them.",
                cx,
            ))
    }

    fn manual_controls(&self, sync: &TrackSync, cx: &Context<Self>) -> Div {
        let p = palette(cx);
        let hint = if sync.quick() {
            "Move left or right · Shift for 1 ms · Click to pause"
        } else {
            "D to adjust with the mouse · Shift for fine control"
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(self.timing_scope(sync, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .pt(px(14.))
                    .child(self.offset_control(sync, cx))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if sync.quick() {
                                p.accent_text()
                            } else {
                                p.muted
                            }))
                            .child(hint),
                    ),
            );
        if !sync.media
            && let Some(alignment) = &sync.alignment
        {
            panel = panel.child(value_field::label(
                format!("Suggested offset {:+} ms", alignment.global.milliseconds()),
                cx,
            ));
            if !alignment.sections.is_empty() {
                panel = panel
                    .child(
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
                    .when(sync.refine, |d| {
                        d.children(alignment.sections.iter().map(|s| {
                            value_field::label(
                                format!(
                                    "{} – {}     {:+} ms",
                                    timecode(s.start, '.', 3),
                                    timecode(s.end, '.', 3),
                                    s.offset.milliseconds() - alignment.global.milliseconds()
                                ),
                                cx,
                            )
                        }))
                    });
            }
        }
        if sync.can_analyze() {
            panel = panel.child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .child(
                        form_button("open-analysis", "wave-sine", "Auto Sync…")
                            .w_full()
                            .disabled(self.media_job.is_some())
                            .on_click(cx.listener(|editor, _, window, cx| {
                                editor.toggle_analysis(window, cx)
                            })),
                    ),
            );
        }
        panel
    }

    pub(in crate::ui) fn timing_panel(&self, sync: &TrackSync, cx: &Context<Self>) -> Div {
        let p = palette(cx);
        let working = self.media_job.is_some();
        let auto = sync.auto;
        let scroll = &sync.scroll;
        let content = if auto {
            self.analysis_controls(sync, cx)
        } else {
            self.manual_controls(sync, cx)
        };
        let title = if auto { "Auto Sync" } else { "Track timing" };
        let action = if auto {
            "Analyze audio"
        } else if sync.media {
            "Save synced copy…"
        } else {
            "Apply offset"
        };
        let footnote = if sync.quick() && !sync.media {
            "Enter to apply · Esc to discard"
        } else if sync.media {
            "Saves a copy. Anything before zero is trimmed."
        } else {
            "Preview only until applied. Undo restores the original timing."
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(rgb(p.panel))
            .child(
                div()
                    .h(px(42.))
                    .px(px(12.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(p.line))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .child(title),
                    )
                    .child(
                        Button::new("close-timing")
                            .small()
                            .ghost()
                            .icon(icon("x"))
                            .tooltip(if auto {
                                "Discard all offsets"
                            } else {
                                "Discard preview · Esc"
                            })
                            .disabled(working)
                            .on_click(cx.listener(|editor, _, window, cx| {
                                editor.close_track_sync(window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        self.wheel_scroll.scrollable_except(
                            scroll.clone(),
                            cx.entity_id(),
                            |_| {},
                            (!auto && sync.media && sync.rows.len() > 3)
                                .then(|| sync.tracks_scroll.clone()),
                        ),
                    )
                    .child(
                        div()
                            .id("timing-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(scroll)
                            .p(px(14.))
                            .child(content),
                    )
                    .child(sync.thumb.vertical(scroll.clone(), cx.entity_id(), |_| {})),
            )
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .when_some(sync.error.as_ref(), |d, error| {
                        d.child(div().text_color(rgb(p.danger)).child(error.clone()))
                    })
                    .when_some(self.media_job.as_ref(), |d, job| {
                        d.child(value_field::label(job.caption(), cx))
                    })
                    .when(sync.loading.is_some(), |d| {
                        d.child(value_field::label("Loading subtitle preview…", cx))
                    })
                    .when(!auto && !working, |d| {
                        d.child(value_field::label(footnote, cx))
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("cancel-offset")
                                    .small()
                                    .outline()
                                    .label(if auto { "Back" } else { "Cancel" })
                                    .disabled(working)
                                    .on_click(cx.listener(move |editor, _, window, cx| {
                                        if auto {
                                            editor.toggle_analysis(window, cx);
                                        } else {
                                            editor.close_track_sync(window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new("apply-offsets")
                                    .small()
                                    .primary()
                                    .label(action)
                                    .disabled(working || (!auto && !sync.has_changes(cx)))
                                    .on_click(cx.listener(move |editor, _, window, cx| {
                                        if auto {
                                            editor.analyze_tracks(window, cx);
                                        } else {
                                            editor.apply_offsets(window, cx);
                                        }
                                    })),
                            ),
                    ),
            )
    }
}
