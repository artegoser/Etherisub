use std::time::{Duration, Instant};

use gpui::{prelude::*, *};
use gpui_component::{Sizable, input::Input};

use super::{icon, theme::palette};

pub(super) struct Drag {
    x: Pixels,
    edge: Option<Edge>,
    repeat: Option<Task<()>>,
}

impl Drag {
    pub(super) fn new(x: Pixels) -> Self {
        Self {
            x,
            edge: None,
            repeat: None,
        }
    }

    pub(super) fn update<T: 'static>(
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

pub(super) fn numeric_input(
    input: Input,
    id: impl Into<ElementId>,
    unit: &'static str,
    begin: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Input {
    let p = palette(cx);
    input.small().text_size(px(13.0)).bg(rgb(p.field)).suffix(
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

pub(super) fn capture<T: 'static>(
    entity: WeakEntity<T>,
    dragging: bool,
    is_dragging: fn(&T) -> bool,
    update: fn(&mut T, &MouseMoveEvent, &mut Window, &mut Context<T>) -> bool,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            if dragging {
                window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
            }
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && let Some(view) = entity.upgrade()
                    && is_dragging(view.read(cx))
                    && view.update(cx, |view, cx| update(view, event, window, cx))
                {
                    cx.stop_propagation();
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
    use super::{Edge, px};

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
