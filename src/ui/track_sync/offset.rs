use super::*;
use crate::ui::{
    icon,
    number_input::{NumberFormat, NumberInput},
    theme::palette,
};
use gpui_component::{Disableable, Sizable, button::Button};
use std::{cell::Cell, rc::Rc};

const MS_PER_PIXEL: f64 = 10.;

pub(super) struct OffsetDrag {
    x: Pixels,
    value: f64,
    scale: f64,
    limit: Option<f64>,
    quick: bool,
}

impl OffsetDrag {
    fn advance(&mut self, x: Pixels, fine: bool) -> i32 {
        let dx = f64::from(f32::from(x - self.x));
        self.x = x;
        let limit = self.limit.unwrap_or(i32::MAX as f64);
        self.value = (self.value + dx * if fine { 1. } else { self.scale }).clamp(-limit, limit);
        self.value.round() as i32
    }
}

impl TrackSync {
    fn field(&self) -> &Entity<InputState> {
        self.rows
            .iter()
            .find(|r| self.target == Target::Track(r.index))
            .map_or(&self.offset, |r| &r.offset)
    }

    fn update_drag(&mut self, x: Pixels, fine: bool, window: &mut Window, cx: &mut App) {
        if let Some(drag) = &mut self.drag {
            let value = drag.advance(x, fine);
            if read_ms(self.field(), cx) != Ok(value) {
                write_ms(self.field(), value, window, cx);
            }
        }
    }

    pub(super) fn quick(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.quick)
    }
}

impl Editor {
    pub(in crate::ui) fn quick_offset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.track_sync.is_none() {
            self.open_offset(window, cx);
        }
        if self.media_job.is_some() {
            return;
        }
        if let Some(sync) = &mut self.track_sync {
            if sync.auto.is_some() {
                return;
            }
            sync.drag = if sync.quick() {
                None
            } else {
                Some(OffsetDrag {
                    x: window.mouse_position().x,
                    value: read_ms(sync.field(), cx).unwrap_or_default() as f64,
                    scale: MS_PER_PIXEL,
                    limit: None,
                    quick: true,
                })
            };
            self.focus.focus(window);
            cx.notify();
        }
    }

    pub(in crate::ui) fn timing_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(sync) = &self.track_sync else {
            return false;
        };
        let key = &event.keystroke;
        if self.unsaved.is_some()
            || self.export_review.is_some()
            || self.video_render.is_some()
            || self.ass_source.is_some()
            || self.render_settings_open
            || self.mux_settings_open
            || self.track_settings.is_some()
            || self.recovery.open
            || self.inspector.font.confirming()
        {
            return false;
        }
        if self.file_picker.is_some() {
            if key.key == "escape" {
                self.cancel_file_picker(window, cx);
            }
            return true;
        }
        if key.key == "escape" {
            if sync.auto.is_some() {
                self.cancel_analysis(window, cx);
            } else {
                self.close_track_sync(window, cx);
            }
        } else if key.modifiers.control || key.modifiers.platform {
            if key.key == "s" {
                self.save(
                    if key.modifiers.shift {
                        crate::ui::Save::ProjectAs
                    } else {
                        crate::ui::Save::Project
                    },
                    window,
                    cx,
                );
            } else {
                return true;
            }
        } else if sync.auto.is_some() {
            if key.key == "enter" && !event.is_held {
                self.analyze_tracks(window, cx);
            } else {
                return true;
            }
        } else if sync.field().focus_handle(cx).is_focused(window) {
            return true;
        } else {
            match key.key.as_str() {
                "d" | "в" if !event.is_held => self.quick_offset(window, cx),
                "space" if !event.is_held => self.toggle_play(window, cx),
                "left" | "right" => self.step_frame(key.key == "right", window, cx),
                "enter" if !event.is_held && self.media_job.is_none() => {
                    if sync.has_changes(cx) {
                        self.apply_offsets(window, cx);
                    }
                }
                _ => return true,
            }
        }
        cx.stop_propagation();
        window.prevent_default();
        true
    }

    // The popup occludes the tracks. Capture motion across both surfaces so
    // scrubbing continues when the pointer crosses their boundary.
    fn offset_capture(&self, cx: &Context<Self>) -> impl IntoElement {
        let target = cx.entity().downgrade();
        let dragging = self
            .track_sync
            .as_ref()
            .is_some_and(|sync| sync.drag.is_some());
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                if dragging {
                    window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                }
                let press = target.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = press.update(cx, |editor, cx| {
                        if let Some(sync) = &mut editor.track_sync
                            && sync.quick()
                        {
                            sync.drag = None;
                            if event.button == MouseButton::Left {
                                cx.stop_propagation();
                                window.prevent_default();
                            }
                            cx.notify();
                        }
                    });
                });
                let movement = target.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = movement.update(cx, |editor, cx| {
                        let Some(sync) = &mut editor.track_sync else {
                            return;
                        };
                        let Some(drag) = &mut sync.drag else { return };
                        if !drag.quick && event.pressed_button != Some(MouseButton::Left) {
                            sync.drag = None;
                            cx.notify();
                            return;
                        }
                        sync.update_drag(event.position.x, event.modifiers.shift, window, cx);
                        cx.stop_propagation();
                    });
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                        return;
                    }
                    let _ = target.update(cx, |editor, cx| {
                        if let Some(sync) = &mut editor.track_sync
                            && !sync.quick()
                            && sync.drag.is_some()
                        {
                            sync.update_drag(event.position.x, event.modifiers.shift, window, cx);
                            sync.drag = None;
                            cx.notify();
                        }
                    });
                });
            },
        )
        .absolute()
        .size_full()
    }

    pub(super) fn offset_control(&self, sync: &TrackSync, cx: &Context<Self>) -> Div {
        let p = palette(cx);
        let field = sync.field();
        let value = read_ms(field, cx).unwrap_or_default();
        let limit = sync
            .drag
            .as_ref()
            .and_then(|d| d.limit)
            .unwrap_or_else(|| (f64::from(value).abs() / 1000.).ceil().max(2.) * 1000.);
        let fraction = (0.5 + f64::from(value) / (2. * limit)) as f32;
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let measure = bounds.clone();
        let input = NumberInput {
            state: field.clone(),
            format: NumberFormat::fixed("ms", 0, MS_PER_PIXEL),
        };
        let slider = div()
            .id("offset-slider")
            .relative()
            .h(px(30.))
            .mx(px(6.))
            .cursor(CursorStyle::ResizeLeftRight)
            .child(
                canvas(move |b, _, _| measure.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(px(13.))
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(rgb(p.line)),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(0.5))
                    .top(px(8.))
                    .h(px(14.))
                    .w(px(1.))
                    .bg(rgb(p.muted)),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(fraction.min(0.5)))
                    .top(px(13.))
                    .w(relative((fraction - 0.5).abs()))
                    .h(px(4.))
                    .bg(rgb(p.accent)),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(fraction))
                    .ml(px(-6.))
                    .top(px(9.))
                    .size(px(12.))
                    .rounded_full()
                    .bg(rgb(p.accent)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, event: &MouseDownEvent, window, cx| {
                    let b = bounds.get();
                    let width = f64::from(f32::from(b.size.width));
                    if width <= 0. || editor.media_job.is_some() {
                        return;
                    }
                    let Some(sync) = &mut editor.track_sync else {
                        return;
                    };
                    let x = event.position.x;
                    let local = f64::from(f32::from(x - b.left()));
                    let scale = limit * 2. / width;
                    let initial = if event.modifiers.shift
                        || (local - width * f64::from(fraction)).abs() <= 7.
                    {
                        f64::from(value)
                    } else {
                        (local * scale - limit).clamp(-limit, limit)
                    };
                    sync.drag = Some(OffsetDrag {
                        x,
                        value: initial,
                        scale,
                        limit: Some(limit),
                        quick: false,
                    });
                    editor.focus.focus(window);
                    write_ms(sync.field(), initial.round() as i32, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let reset = field.clone();
        let working = self.media_job.is_some();
        let row = div()
            .flex()
            .gap(px(6.))
            .items_center()
            .child(self.offset_target(sync, cx))
            .child(
                div().w(px(96.)).child(
                    input
                        .view(
                            "offset-ms",
                            cx.listener(move |editor, event: &MouseDownEvent, window, cx| {
                                if let Some(sync) = &mut editor.track_sync
                                    && editor.media_job.is_none()
                                {
                                    editor.focus.focus(window);
                                    sync.drag = Some(OffsetDrag {
                                        x: event.position.x,
                                        value: f64::from(value),
                                        scale: MS_PER_PIXEL,
                                        limit: None,
                                        quick: false,
                                    });
                                    window.prevent_default();
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }),
                            cx,
                        )
                        .disabled(working),
                ),
            )
            .child(
                Button::new("zero-offset")
                    .small()
                    .outline()
                    .icon(icon("repeat"))
                    .tooltip("Reset to zero")
                    .disabled(working)
                    .on_click(cx.listener(move |editor, _, window, cx| {
                        editor.focus.focus(window);
                        write_ms(&reset, 0, window, cx);
                    })),
            );
        let legend = div()
            .flex()
            .justify_between()
            .text_xs()
            .text_color(rgb(p.muted))
            .child(format!("Earlier  −{:.0} s", limit / 1000.))
            .child("0")
            .child(format!("+{:.0} s  Later", limit / 1000.));
        div()
            .flex()
            .flex_col()
            .child(self.offset_capture(cx))
            .child(row)
            .child(slider)
            .child(legend)
            .when_some(read_ms(field, cx).err(), |panel, error| {
                panel.child(div().text_color(rgb(p.danger)).child(error))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{MS_PER_PIXEL, OffsetDrag, px};
    #[test]
    fn quick_offset_changes_precision_without_jumping() {
        let mut drag = OffsetDrag {
            x: px(100.),
            value: 0.,
            scale: MS_PER_PIXEL,
            limit: None,
            quick: true,
        };
        assert_eq!(drag.advance(px(112.), false), 120);
        assert_eq!(drag.advance(px(109.), true), 117);
        assert_eq!(drag.advance(px(97.), false), -3);
    }
}
