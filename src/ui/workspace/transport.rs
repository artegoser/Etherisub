use gpui::{prelude::*, *};
use gpui_component::Disableable;

use crate::model::timecode;

use crate::ui::{Editor, IconLabel, MONO, button, icon_button, palette, timeline};

pub(super) const HEIGHT: f32 = 42.0;

impl Editor {
    pub(super) fn transport(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let width_px = self.ruler_bounds.get().size.width;
        let compact = if width_px > px(0.) {
            width_px < px(750.)
        } else {
            compact
        };
        let playing = self.playback.clock.is_some();
        let time = self.timeline_position(self.playback.time);
        let duration = self.duration();
        let clock_width = px(timecode(duration, '.', 3).len() as f32 * 7.5);
        let frame_digits = self.document.project.frame(duration).max(99_999).ilog10() + 1;
        let frame_width = px((frame_digits + 2) as f32 * 7.0);
        let width = self
            .playback
            .info
            .as_ref()
            .filter(|_| !compact)
            .map(|info| format!("{} × {}  ·  {:.3} fps", info.width, info.height, info.fps));
        let clock = div()
            .flex_none()
            .flex()
            .font_family(MONO)
            .when_else(
                compact,
                |d| d.flex_col().justify_center(),
                |d| d.items_center().gap(px(6.)),
            )
            .child(
                div()
                    .w(clock_width)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.playhead))
                    .child(timecode(time, '.', 3)),
            )
            .child(
                div()
                    .w(frame_width)
                    .text_color(rgb(p.muted))
                    .text_size(px(11.))
                    .child(format!("F {}", self.document.project.frame(time))),
            );
        div()
            .flex()
            .items_center()
            .h(px(HEIGHT))
            .pr(px(12.0))
            .gap(px(6.0))
            .flex_none()
            .bg(rgb(p.panel))
            .border_y_1()
            .border_color(rgb(p.line))
            .child(
                timeline::gutter_controls()
                    .border_r_1()
                    .border_color(rgb(p.line))
                    .child(icon_button(
                        "previous",
                        "player-track-prev",
                        IconLabel::Hint("Prev cue"),
                        false,
                        cx.listener(|this, _, window, cx| this.adjacent_cue(false, window, cx)),
                        cx,
                    ))
                    .child(icon_button(
                        "play",
                        if playing {
                            "player-pause"
                        } else {
                            "player-play"
                        },
                        IconLabel::None,
                        true,
                        cx.listener(|this, _, window, cx| this.toggle_play(window, cx)),
                        cx,
                    ))
                    .child(icon_button(
                        "next",
                        "player-track-next",
                        IconLabel::Hint("Next cue"),
                        false,
                        cx.listener(|this, _, window, cx| this.adjacent_cue(true, window, cx)),
                        cx,
                    ))
                    .child(
                        icon_button(
                            "loop-cue",
                            "repeat",
                            IconLabel::Hint(if self.playback.loop_cue {
                                "Stop looping cue"
                            } else {
                                "Loop selected cue"
                            }),
                            self.playback.loop_cue,
                            cx.listener(|this, _, window, cx| this.toggle_cue_loop(window, cx)),
                            cx,
                        )
                        .disabled(self.cue().is_none())
                        .when(self.cue().is_none(), |button| button.opacity(0.55)),
                    ),
            )
            .child(clock)
            .when(self.track_sync.is_none(), |bar| {
                bar.child(
                    icon_button(
                        "skip-gaps",
                        "skip-gaps",
                        if width_px < px(850.) {
                            IconLabel::None
                        } else {
                            IconLabel::Text("Skip gaps")
                        },
                        self.playback.skip_gaps,
                        cx.listener(|editor, _, _, cx| editor.toggle_skip_gaps(cx)),
                        cx,
                    )
                    .tooltip("Skip gaps · G · Keep 1.5 s before and after each cue"),
                )
            })
            .when(
                !self.document.project.cues.is_empty()
                    || self.playback.info.as_ref().is_some_and(|info| {
                        !info.audio_tracks.is_empty() || !info.subtitles.is_empty()
                    }),
                |bar| {
                    let busy = self.media_job.is_some()
                        || (self.playback.loading && self.track_sync.is_none());
                    bar.child(
                        icon_button(
                            "sync-tracks",
                            "wave-sine",
                            if compact && width_px < px(600.) {
                                IconLabel::Hint("Auto Sync")
                            } else {
                                IconLabel::Text("Auto Sync")
                            },
                            self.track_sync.as_ref().is_some_and(|s| s.analyzing()),
                            cx.listener(|editor, _, window, cx| editor.open_auto_sync(window, cx)),
                            cx,
                        )
                        .disabled(busy),
                    )
                    .child(
                        button(
                            "offset-tracks",
                            "Offset",
                            self.track_sync.as_ref().is_some_and(|s| !s.analyzing()),
                            cx.listener(|editor, _, window, cx| editor.open_offset(window, cx)),
                            cx,
                        )
                        .tooltip("Manual timing offset · D")
                        .disabled(busy),
                    )
                },
            )
            .when(self.track_sync.is_none(), |bar| {
                bar.child(self.track_selectors(width_px < px(730.), cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_size(px(11.0))
                    .text_color(rgb(p.muted))
                    .children(width),
            )
    }
}
