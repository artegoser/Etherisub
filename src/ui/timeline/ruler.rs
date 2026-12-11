use gpui::{prelude::*, *};

use crate::model::FrameGrid;
use crate::ui::drawing::{pixel_line, snap_pixel, text_run};
use crate::ui::theme::{Palette, palette};
use crate::ui::{Editor, IconLabel, MONO, icon_button};

use super::{Axis, RULER_HEIGHT, TimelineDrag, View, gutter_controls};

const LABEL_HEIGHT: f32 = 16.0;

#[derive(Clone, Copy)]
pub(super) struct TickScale {
    pub(super) seconds: f64,
    pub(super) divisions: i64,
}

impl TickScale {
    pub(super) fn new(axis: Axis) -> Self {
        let target = axis.view.span * 68.0 / axis.width();
        let unit = 10.0_f64.powf(target.log10().floor());
        let (step, divisions) = [(1.0, 5), (2.0, 4), (2.5, 5), (5.0, 5), (10.0, 5)]
            .into_iter()
            .find(|(step, _)| step * unit >= target)
            .unwrap_or((10.0, 5));
        Self {
            seconds: step * unit,
            divisions,
        }
    }

    pub(super) fn ticks(self, view: View) -> impl Iterator<Item = (f64, bool)> {
        let step = self.seconds / self.divisions as f64;
        let first = (view.start / step - 1e-8).ceil() as i64;
        let last = (view.end() / step + 1e-8).floor() as i64;
        (first..=last)
            .map(move |index| (index as f64 * step, index.rem_euclid(self.divisions) == 0))
    }

    pub(super) fn label(self, time: f64) -> SharedString {
        let precision = (0..=3)
            .find(|&digits| {
                let scaled = self.seconds * 10.0_f64.powi(digits);
                (scaled - scaled.round()).abs() < 1e-8
            })
            .unwrap_or(3) as usize;
        let resolution = 10_u64.pow(precision as u32);
        let ticks = (time * resolution as f64).round() as u64;
        let (minutes, seconds) = (ticks / (60 * resolution), ticks % (60 * resolution));
        if minutes != 0 {
            let seconds = seconds as f64 / resolution as f64;
            let width = if precision == 0 { 2 } else { 3 + precision };
            format!("{minutes:02}:{seconds:0width$.precision$}").into()
        } else {
            format!("{time:.precision$}s").into()
        }
    }
}

pub(super) fn visible_frame_ticks(axis: Axis, frames: &FrameGrid, fps: f64) -> Option<&[f64]> {
    let starts = frames.starts();
    if starts.is_empty() || axis.width() / (axis.view.span * fps) < 8.0 {
        return None;
    }
    let first = starts.partition_point(|&time| time < axis.view.start);
    let last = starts.partition_point(|&time| time <= axis.view.end());
    Some(&starts[first..last])
}

pub(super) fn ruler(axis: Axis, frames: &FrameGrid, fps: f64, window: &mut Window, cx: &mut App) {
    let p = palette(cx);
    let detailed = visible_frame_ticks(axis, frames, fps);
    let scale = if detailed.is_some() {
        TickScale {
            seconds: 0.001,
            divisions: 1,
        }
    } else {
        TickScale::new(axis)
    };
    let stride = (78.0 * axis.view.span * fps / axis.width()).ceil().max(1.0) as u64;
    let mut next_label = axis.start_x();
    let frame_ticks = detailed.into_iter().flatten().map(|&time| {
        let x = axis.x(time);
        let major = frames.frame_at(time, fps).is_multiple_of(stride) && x >= next_label;
        if major {
            next_label = x + px(78.0);
        }
        (time, major)
    });
    let time_ticks = scale.ticks(axis.view).take_while(|_| detailed.is_none());
    for (time, major) in frame_ticks.chain(time_ticks) {
        let x = axis.x(time);
        let y = axis.y(if major {
            RULER_HEIGHT - 10.0
        } else {
            RULER_HEIGHT - 6.0
        });
        pixel_line(
            window,
            point(x, y),
            point(x, axis.bounds.bottom()),
            if major { p.muted } else { p.scroll_thumb() },
            1.0 / window.scale_factor(),
        );
        if major {
            let text = scale.label(time);
            let run = text_run(text.len(), font(MONO), rgb(p.muted).into());
            let shape = window
                .text_system()
                .shape_line(text, px(10.5), &[run], None);
            let left = axis.start_x() + px(3.0);
            let right = axis.end_x() - shape.width - px(3.0);
            if right >= left {
                let at = point(
                    snap_pixel(window, (x - shape.width / 2.0).clamp(left, right)),
                    snap_pixel(window, axis.y(1.0)),
                );
                let _ = shape.paint(at, px(LABEL_HEIGHT), window, cx);
            }
        }
    }
}

pub(super) fn grid(axis: Axis, frames: &FrameGrid, fps: f64, window: &mut Window, p: Palette) {
    let detailed = visible_frame_ticks(axis, frames, fps);
    let time_ticks = TickScale::new(axis)
        .ticks(axis.view)
        .filter(|(_, major)| *major)
        .take_while(|_| detailed.is_none())
        .map(|(time, _)| time);
    for time in detailed.into_iter().flatten().copied().chain(time_ticks) {
        let x = axis.x(time);
        pixel_line(
            window,
            point(x, axis.bounds.top()),
            point(x, axis.bounds.bottom()),
            p.line,
            0.7,
        );
    }
}

pub(super) fn playhead(axis: Axis, time: f64, top: f32, window: &mut Window, p: Palette) {
    if time < axis.view.start || time > axis.view.end() {
        return;
    }
    let x = snap_pixel(window, axis.x(time));
    let ruler = top == 0.0;
    let y = axis.y(if ruler { LABEL_HEIGHT } else { top });
    pixel_line(
        window,
        point(x, y),
        point(x, axis.bounds.bottom()),
        p.playhead,
        1.3,
    );
    if ruler {
        let mut path = PathBuilder::fill();
        path.move_to(point(x - px(5.0), y));
        path.line_to(point(x + px(5.0), y));
        path.line_to(point(x + px(5.0), y + px(5.0)));
        path.line_to(point(x, y + px(10.0)));
        path.line_to(point(x - px(5.0), y + px(5.0)));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, rgb(p.playhead));
        }
    }
}

impl Editor {
    pub(in crate::ui) fn time_ruler(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let bounds = self.ruler_bounds.clone();
        let view = self.view;
        let time = self.timeline_position(self.playback.time);
        let frames = self.document.project.frames.clone();
        let fps = self.document.project.fps;
        div()
            .relative()
            .h(px(RULER_HEIGHT))
            .flex_none()
            .bg(rgb(p.panel))
            .border_b_1()
            .border_color(rgb(p.line))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::ruler_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::ruler_down))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                this.wheel(
                    event,
                    window,
                    cx,
                    window.line_height(),
                    Self::scroll_time_axis,
                );
            }))
            .child(
                canvas(
                    move |area, _, _| {
                        bounds.set(area);
                        Axis::new(view, area)
                    },
                    move |_, axis, window, cx| {
                        window.with_content_mask(
                            Some(ContentMask {
                                bounds: axis.audio_rect(),
                            }),
                            |window| {
                                ruler(axis, &frames, fps, window, cx);
                                playhead(axis, time, 0.0, window, p);
                            },
                        );
                        pixel_line(
                            window,
                            point(axis.start_x(), axis.bounds.top()),
                            point(axis.start_x(), axis.bounds.bottom()),
                            p.line,
                            1.0,
                        );
                    },
                )
                .size_full(),
            )
            .child(
                gutter_controls()
                    .absolute()
                    .left_0()
                    .top_0()
                    .child(icon_button(
                        "ruler-zoom-out",
                        "zoom-out",
                        IconLabel::None,
                        false,
                        cx.listener(|this, _, window, cx| this.zoom_view(1.5, window, cx)),
                        cx,
                    ))
                    .child(icon_button(
                        "ruler-zoom-in",
                        "zoom-in",
                        IconLabel::None,
                        false,
                        cx.listener(|this, _, window, cx| this.zoom_view(1.0 / 1.5, window, cx)),
                        cx,
                    ))
                    .child(icon_button(
                        "ruler-fit",
                        "arrows-maximize",
                        IconLabel::None,
                        false,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_timeline_fit(window, cx);
                        }),
                        cx,
                    )),
            )
    }

    fn ruler_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let axis = Axis::new(self.view, self.ruler_bounds.get());
        if event.position.x < axis.start_x() {
            return;
        }
        if event.button == MouseButton::Middle || (event.modifiers.shift && event.modifiers.alt) {
            self.begin_timeline_pan(event, window, cx);
            return;
        }
        self.focus.focus(window);
        self.view_transition = None;
        self.clear_key_selection();
        self.timeline_drag = Some(TimelineDrag::Scrub(event.button));
        let at = axis.time(event.position.x);
        self.start_scrub(
            if self.has_video_preview() {
                at
            } else {
                self.document.project.snap(at)
            },
            window,
            cx,
        );
        cx.stop_propagation();
    }
}
