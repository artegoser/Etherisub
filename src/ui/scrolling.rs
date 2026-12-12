use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, AvailableSpace, Axis, Bounds, CursorStyle, DispatchPhase, EntityId, HitboxBehavior,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, ScrollDelta, ScrollHandle, ScrollWheelEvent, StatefulInteractiveElement, Styled,
    Window, canvas, div, point, px, rgb, size,
};

use super::Editor;
use super::theme::palette;

pub(super) const THUMB_WIDTH: f32 = 5.0;
pub(super) const THUMB_TARGET: f32 = 12.0;

#[derive(Default)]
pub(super) struct ScrollThumb(Rc<Cell<Option<Pixels>>>);

impl ScrollThumb {
    pub fn dragging(&self) -> bool {
        self.0.get().is_some()
    }

    pub fn cancel(&self) {
        self.0.set(None);
    }

    pub fn vertical(
        &self,
        handle: ScrollHandle,
        view: EntityId,
        on_drag: impl Fn(&mut App) + Clone + 'static,
    ) -> impl IntoElement + Styled {
        let scroll = handle.clone();
        self.overlay(
            Axis::Vertical,
            view,
            move |_| {
                let extent = f64::from(f32::from(handle.bounds().size.height));
                (
                    extent,
                    extent + f64::from(f32::from(handle.max_offset().height)),
                    -f64::from(f32::from(handle.offset().y)),
                )
            },
            move |offset, _, cx| {
                on_drag(cx);
                scroll.set_offset(point(scroll.offset().x, px(-(offset as f32))));
            },
        )
        .top_0()
        .bottom_0()
        .right_0()
        .h_full()
        .w(px(THUMB_TARGET))
    }

    pub fn overlay(
        &self,
        axis: Axis,
        view: EntityId,
        range: impl Fn(Bounds<Pixels>) -> (f64, f64, f64) + 'static,
        set_offset: impl Fn(f64, &mut Window, &mut App) + Clone + 'static,
    ) -> impl IntoElement + Styled {
        let grip = self.0.clone();
        let style = grip.clone();
        let coordinate = move |point: Point<Pixels>| match axis {
            Axis::Horizontal => point.x,
            Axis::Vertical => point.y,
        };
        canvas(
            move |bounds, window, cx| {
                let (visible, extent, offset) = range(bounds);
                let start = coordinate(bounds.origin);
                let height = coordinate(bounds.bottom_right()) - start;
                let limit = extent - visible;
                if limit <= 0.0 || height <= px(1.0) {
                    return None;
                }
                let length =
                    (height * (visible / extent) as f32).clamp(px(26.0).min(height), height);
                let travel = height - length;
                if travel <= px(0.0) {
                    return None;
                }
                let top = start + travel * (offset / limit).clamp(0.0, 1.0) as f32;
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll);
                let breadth = match axis {
                    Axis::Horizontal => bounds.size.height,
                    Axis::Vertical => bounds.size.width,
                };
                let thickness = px(THUMB_WIDTH).min(breadth / 2.0);
                let inset = (breadth - thickness) / 2.0;
                let thumb = match axis {
                    Axis::Horizontal => {
                        Bounds::new(point(top, bounds.top() + inset), size(length, thickness))
                    }
                    Axis::Vertical => {
                        Bounds::new(point(bounds.left() + inset, top), size(thickness, length))
                    }
                };
                let p = palette(cx);
                let dragging = style.get().is_some();
                let mut element = div()
                    .id(("scroll-thumb", Rc::as_ptr(&style) as usize))
                    .w(thumb.size.width)
                    .h(thumb.size.height)
                    .rounded(thickness / 2.0)
                    .bg(rgb(if dragging { p.accent } else { p.scroll_thumb() }))
                    .cursor(if dragging {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                    .hover(move |style| style.bg(rgb(if dragging { p.accent } else { p.muted })))
                    .on_hover(move |_, window, cx| {
                        cx.notify(view);
                        window.refresh();
                    })
                    .into_any_element();
                element.prepaint_as_root(
                    thumb.origin,
                    thumb.size.map(AvailableSpace::Definite),
                    window,
                    cx,
                );
                Some((hitbox, start, limit, length, travel, top, element))
            },
            move |_, geometry, window, cx| {
                let Some((hitbox, start, limit, length, travel, top, mut thumb)) = geometry else {
                    return;
                };
                thumb.paint(window, cx);
                let set_position =
                    move |position: Pixels, grab: Pixels, window: &mut Window, cx: &mut App| {
                        let proportion = ((position - start - grab) / travel).clamp(0.0, 1.0);
                        set_offset(limit * f64::from(proportion), window, cx);
                        cx.notify(view);
                    };
                let press = grip.clone();
                let jump_to = set_position.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Left
                        && hitbox.is_hovered(window)
                    {
                        let position = coordinate(event.position);
                        let grab = position - top;
                        let grab = if (px(0.0)..=length).contains(&grab) {
                            grab
                        } else {
                            length / 2.0
                        };
                        press.set(Some(grab));
                        jump_to(position, grab, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
                let drag = grip.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && let Some(grab) = drag.get()
                    {
                        if event.pressed_button == Some(MouseButton::Left) {
                            set_position(coordinate(event.position), grab, window, cx);
                            cx.stop_propagation();
                        } else {
                            drag.set(None);
                            cx.notify(view);
                        }
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && grip.replace(None).is_some()
                    {
                        cx.notify(view);
                    }
                });
            },
        )
        .absolute()
    }
}

#[derive(Clone, Default)]
pub(super) struct WheelScroll(Rc<RefCell<Option<Motion>>>);

type ScrollHandler = Box<dyn Fn(&ScrollWheelEvent, &mut Window, &mut App)>;

struct Motion {
    event: ScrollWheelEvent,
    remaining: Point<Pixels>,
    last_frame: Option<Instant>,
    apply: ScrollHandler,
}

impl Motion {
    fn add(&mut self, delta: Point<Pixels>) {
        let add = |pending: Pixels, amount: Pixels| {
            if f32::from(pending) * f32::from(amount) < 0.0 {
                amount
            } else {
                pending + amount
            }
        };
        self.remaining = point(
            add(self.remaining.x, delta.x),
            add(self.remaining.y, delta.y),
        );
    }

    fn step(&mut self, now: Instant) -> Point<Pixels> {
        let elapsed = self
            .last_frame
            .replace(now)
            .map_or(Duration::from_millis(16), |last| now - last);
        let fraction = 1.0 - (-elapsed.as_secs_f32() / 0.036).exp();
        let take = |pending: Pixels| {
            if pending.abs() <= px(0.4) {
                pending
            } else {
                pending * fraction
            }
        };
        let delta = point(take(self.remaining.x), take(self.remaining.y));
        self.remaining -= delta;
        delta
    }
}

impl WheelScroll {
    pub fn scrollable(
        &self,
        handle: ScrollHandle,
        view: EntityId,
        on_scroll: impl Fn(&mut App) + 'static,
    ) -> impl IntoElement {
        self.scrollable_except(handle, view, on_scroll, None)
    }

    pub fn scrollable_except(
        &self,
        handle: ScrollHandle,
        view: EntityId,
        on_scroll: impl Fn(&mut App) + 'static,
        nested: Option<ScrollHandle>,
    ) -> impl IntoElement {
        let wheel = self.clone();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let clicks = wheel.clone();
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        clicks.cancel();
                    }
                });
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                        return;
                    }
                    if nested.as_ref().is_some_and(|inner| {
                        inner.max_offset().height > px(0.)
                            && inner.bounds().contains(&event.position)
                    }) {
                        return;
                    }
                    if handle.max_offset().height > px(0.0) {
                        on_scroll(cx);
                    }
                    if event.delta.precise() {
                        wheel.cancel();
                        return;
                    }
                    if handle.max_offset().height > px(0.0) {
                        let handle = handle.clone();
                        wheel.handle(event, window.line_height(), window, move |event, _, cx| {
                            let offset = handle.offset();
                            let ScrollDelta::Pixels(delta) = event.delta else {
                                return;
                            };
                            let y = if delta.y == px(0.0) { delta.x } else { delta.y };
                            let next = (offset.y + y).clamp(-handle.max_offset().height, px(0.0));
                            if next != offset.y {
                                handle.set_offset(point(offset.x, next));
                                cx.notify(view);
                            }
                        });
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    pub fn cancel(&self) {
        self.0.borrow_mut().take();
    }

    fn handle(
        &self,
        event: &ScrollWheelEvent,
        line_height: Pixels,
        window: &mut Window,
        apply: impl Fn(&ScrollWheelEvent, &mut Window, &mut App) + 'static,
    ) {
        let delta = event.delta.pixel_delta(line_height);
        if delta == Point::default() {
            return;
        }
        let mut pending = self.0.borrow_mut();
        if let Some(motion) = pending.as_mut()
            && motion.event.position == event.position
            && motion.event.modifiers == event.modifiers
        {
            motion.add(delta);
        } else {
            if pending.is_none() {
                self.schedule(window);
                window.refresh();
            }
            *pending = Some(Motion {
                event: event.clone(),
                remaining: delta,
                last_frame: None,
                apply: Box::new(apply),
            });
        }
        crate::debug_log::event("wheel.input", format_args!("{delta:?}"));
    }

    fn schedule(&self, window: &Window) {
        let wheel = self.clone();
        window.on_next_frame(move |window, cx| {
            let Some(mut motion) = wheel.0.borrow_mut().take() else {
                return;
            };
            if !window.is_window_hovered() {
                return;
            }

            let delta = motion.step(Instant::now());
            crate::debug_log::event("wheel.frame", format_args!("{delta:?}"));
            let mut event = motion.event.clone();
            event.delta = ScrollDelta::Pixels(delta);
            (motion.apply)(&event, window, cx);
            if motion.remaining != Point::default() {
                *wheel.0.borrow_mut() = Some(motion);
                wheel.schedule(window);
            }
        });
    }
}

impl Editor {
    pub(super) fn wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
        line_height: Pixels,
        apply: fn(&mut Self, &ScrollWheelEvent, &mut Window, &mut gpui::Context<Self>),
    ) {
        if event.delta.precise() {
            self.wheel_scroll.cancel();
            apply(self, event, window, cx);
        } else {
            let target = cx.entity().downgrade();
            self.wheel_scroll
                .handle(event, line_height, window, move |event, window, cx| {
                    let _ = target.update(cx, |editor, cx| apply(editor, event, window, cx));
                });
            cx.stop_propagation();
        }
    }
}
