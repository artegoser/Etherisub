use gpui::{prelude::*, *};
use gpui_component::Disableable;

use crate::model::timecode;

use crate::ui::{Editor, IconLabel, MONO, icon_button, palette, timeline};

pub(super) const HEIGHT: f32 = 42.0;

impl Editor {
    pub(super) fn transport(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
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
            .child(
                div()
                    .w(clock_width)
                    .flex_none()
                    .truncate()
                    .font_family(MONO)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.playhead))
                    .child(timecode(time, '.', 3)),
            )
            .child(
                div()
                    .w(frame_width)
                    .flex_none()
                    .truncate()
                    .font_family(MONO)
                    .text_color(rgb(p.muted))
                    .text_size(px(11.0))
                    .child(format!("F {}", self.document.project.frame(time))),
            )
            .when(
                !self.document.project.cues.is_empty()
                    || self.playback.info.as_ref().is_some_and(|info| {
                        !info.audio_tracks.is_empty() || !info.subtitles.is_empty()
                    }),
                |bar| {
                    bar.child(
                        icon_button(
                            "sync-tracks",
                            "wave-sine",
                            IconLabel::Text("Sync"),
                            self.track_sync.is_some(),
                            cx.listener(|editor, _, window, cx| editor.open_track_sync(window, cx)),
                            cx,
                        )
                        .tooltip("Timing and Auto Sync · D to adjust with the mouse")
                        .disabled(
                            self.media_job.is_some()
                                || (self.playback.loading && self.track_sync.is_none()),
                        ),
                    )
                },
            )
            .when(self.track_sync.is_none(), |bar| {
                bar.child(self.track_selectors(compact, cx))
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
