use std::time::{Duration, Instant};

use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{Input, InputState},
};

use super::{icon, theme::palette};

struct Drag {
    x: Pixels,
    edge: Option<Edge>,
    repeat: Option<Task<()>>,
}

impl Drag {
    fn new(x: Pixels) -> Self {
        Self {
            x,
            edge: None,
            repeat: None,
        }
    }

    fn update<T: 'static>(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<T>,
        apply: fn(&mut T, f64, &mut Window, &mut Context<T>) -> bool,
    ) -> f64 {
        let width = window.viewport_size().width;
        let x = event.position.x;
        let previous_x = std::mem::replace(&mut self.x, x);
        let edge = Edge::at(x, previous_x, width, self.edge);
        if edge != self.edge {
            self.edge = edge;
            self.repeat = edge.map(|edge| {
                cx.spawn_in(window, async move |view, cx| {
                    let executor = cx.background_executor().clone();
                    let delay = Duration::from_millis(140);
                    let mut previous = Instant::now() + delay;
                    executor.timer(delay).await;
                    loop {
                        executor.timer(Duration::from_millis(16)).await;
                        let now = Instant::now();
                        let delta = edge.delta(now.saturating_duration_since(previous));
                        previous = now;
                        if !matches!(
                            view.update_in(cx, |view, window, cx| apply(view, delta, window, cx)),
                            Ok(true)
                        ) {
                            break;
                        }
                    }
                })
            });
        }
        let inside = |x: Pixels| x.clamp(px(0.0), width);
        f64::from(f32::from(inside(x) - inside(previous_x)))
    }
}

mod units;
pub(super) use units::{FrameUnits, Length, NumberFormat};

pub(super) struct NumberInput {
    pub(super) state: Entity<InputState>,
    pub(super) format: NumberFormat,
}

impl NumberInput {
    pub(super) fn new(
        format: NumberFormat,
        initial: f64,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        Self {
            state: cx.new(|cx| InputState::new(window, cx).default_value(format.format(initial))),
            format,
        }
    }

    pub(super) fn value(&self, cx: &App) -> Option<f64> {
        self.format.parse(&self.state.read(cx).value())
    }

    pub(super) fn sync(&self, value: f64, window: &mut Window, cx: &mut App) {
        let text = self.format.format(value);
        if self.state.read(cx).value().as_str() != text {
            self.state
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }

    pub(super) fn view(
        &self,
        id: impl Into<ElementId>,
        begin: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> Input {
        let p = palette(cx);
        let unit = self.format.unit;
        Input::new(&self.state)
            .tab_index(0)
            .small()
            .text_size(px(13.0))
            .bg(rgb(p.field))
            .suffix(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .h(px(20.0))
                    .px(px(2.0))
                    .text_size(px(10.0))
                    .text_color(rgb(p.muted))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .hover(move |style| style.text_color(rgb(p.accent_text())))
                    .when(self.format.switch().is_some(), |suffix| {
                        suffix.tooltip(|_, cx| {
                            cx.new(|_| gpui_component::tooltip::Tooltip::new(
                                "Click to switch px / % · Drag to adjust · Shift for fine changes",
                            )).into()
                        })
                    })
                    .when_else(
                        unit.is_empty(),
                        |suffix| suffix.child(icon("arrows-move").size(px(11.0))),
                        |suffix| suffix.child(unit),
                    )
                    .capture_any_mouse_down(move |event, window, cx| {
                        if event.button == MouseButton::Left {
                            begin(event, window, cx);
                        }
                    }),
            )
    }

    pub(super) fn begin<K>(
        &self,
        target: K,
        value: f64,
        focus: &FocusHandle,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut App,
    ) -> Scrub<K> {
        focus.focus(window);
        cx.stop_propagation();
        window.prevent_default();
        Scrub {
            target,
            value,
            format: self.format,
            pointer: Drag::new(event.position.x),
            pending: self.format.switch().map(|_| 0.),
        }
    }
}

pub(super) struct Scrub<K> {
    pub(super) target: K,
    value: f64,
    format: NumberFormat,
    pointer: Drag,
    pending: Option<f64>,
}

impl<K: Copy> Scrub<K> {
    pub(super) fn click_unit(&self) -> Option<Length> {
        self.pending.and(self.format.switch())
    }

    pub(super) fn drag_delta(&mut self, delta: f64) -> f64 {
        let Some(distance) = &mut self.pending else {
            return delta;
        };
        *distance += delta;
        if distance.abs() < 3. {
            return 0.;
        }
        self.pending.take().unwrap()
    }

    pub(super) fn advance(&mut self, delta: f64) -> Option<(K, f64)> {
        let next = self.format.clamp(self.value + delta * self.format.step);
        if delta == 0.0 || next == self.value {
            return None;
        }
        self.value = next;
        Some((self.target, next))
    }
}

pub(super) fn capture<T: 'static, K: 'static>(
    entity: WeakEntity<T>,
    dragging: bool,
    drag: fn(&mut T) -> Option<&mut Scrub<K>>,
    apply: fn(&mut T, f64, &mut Window, &mut Context<T>) -> bool,
    finish: fn(&mut T, &mut Context<T>),
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            if !dragging {
                return;
            }
            window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                if let Some(view) = entity.upgrade() {
                    let handled = view.update(cx, |view, cx| {
                        let Some(scrub) = drag(view) else {
                            return false;
                        };
                        if event.pressed_button != Some(MouseButton::Left) {
                            finish(view, cx);
                            return false;
                        }
                        let delta = scrub.pointer.update(event, window, cx, apply);
                        apply(view, delta, window, cx);
                        true
                    });
                    if handled {
                        cx.stop_propagation();
                    }
                }
            });
        },
    )
    .absolute()
    .size_full()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Left,
    Right,
}

impl Edge {
    fn at(x: Pixels, previous_x: Pixels, width: Pixels, current: Option<Self>) -> Option<Self> {
        let margin = px(12.0).min(width / 4.0);
        if x <= margin && (x < previous_x || x == previous_x && current == Some(Self::Left)) {
            Some(Self::Left)
        } else if x >= width - margin
            && (x > previous_x || x == previous_x && current == Some(Self::Right))
        {
            Some(Self::Right)
        } else {
            None
        }
    }

    fn delta(self, elapsed: Duration) -> f64 {
        let distance = elapsed.as_secs_f64() * 300.0;
        match self {
            Self::Left => -distance,
            Self::Right => distance,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Edge, NumberFormat, px};

    #[test]
    fn typed_and_displayed_units_use_the_same_scale() {
        let mut opacity = NumberFormat::percent();
        opacity.limits = (0., 1.);
        assert_eq!(opacity.format(0.5), "50.00");
        assert_eq!(opacity.parse("50,00 %"), Some(0.5));
        assert_eq!(opacity.parse("50%%"), None);
        assert_eq!(opacity.parse("NaN"), None);
        assert_eq!(
            opacity.parse("110").map(|value| opacity.clamp(value)),
            Some(1.0)
        );

        let whole = NumberFormat::fixed("px", 0, 0.125);
        assert_eq!(whole.parse("5.5"), None);
        assert_eq!(whole.parse("12 px"), Some(12.0));
    }

    #[test]
    fn small_pointer_jitter_is_a_click_but_dragging_never_switches_units() {
        use super::{Drag, FrameUnits, Length, Scrub};
        let format = FrameUnits {
            size: [1920, 1080],
            percent: &Default::default(),
        }
        .property(crate::model::Property::X);
        let mut scrub = Scrub {
            target: (),
            value: 0.5,
            format,
            pointer: Drag::new(px(10.)),
            pending: Some(0.),
        };
        assert_eq!(scrub.drag_delta(1.), 0.);
        assert_eq!(scrub.click_unit(), Some(Length::Position));
        assert_eq!(scrub.drag_delta(4.), 5.);
        assert_eq!(scrub.drag_delta(-5.), -5.);
        assert_eq!(scrub.click_unit(), None);
    }

    #[test]
    fn reaching_an_edge_repeats_until_direction_reverses() {
        let at = |x, previous, edge| Edge::at(px(x), px(previous), px(800.0), edge);
        assert_eq!(at(798.0, 760.0, None), Some(Edge::Right));
        assert_eq!(at(798.0, 798.0, Some(Edge::Right)), Some(Edge::Right));
        assert_eq!(at(797.0, 798.0, Some(Edge::Right)), None);
        assert_eq!(at(2.0, 20.0, None), Some(Edge::Left));
        assert_eq!(at(2.0, 2.0, Some(Edge::Left)), Some(Edge::Left));
        assert_eq!(at(3.0, 2.0, Some(Edge::Left)), None);
        assert_eq!(at(2.0, 2.0, None), None);
    }
}
