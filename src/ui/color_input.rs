use gpui::{prelude::*, *};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::popover::Popover;

use super::MONO;
use super::theme::{Radii, palette, radii};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Area {
    Field,
    Hue,
}

#[derive(Clone, Copy)]
struct Hsv {
    hue: f32,
    saturation: f32,
    value: f32,
}

impl Hsv {
    fn from_rgb(color: u32, previous_hue: f32) -> Self {
        let Rgba { r, g, b, .. } = rgb(color);
        let value = r.max(g).max(b);
        let delta = value - r.min(g).min(b);
        let hue = if delta == 0.0 {
            previous_hue
        } else {
            let sector = if value == r {
                (g - b) / delta
            } else if value == g {
                2.0 + (b - r) / delta
            } else {
                4.0 + (r - g) / delta
            };
            sector.rem_euclid(6.0) / 6.0
        };
        Self {
            hue,
            saturation: if value == 0.0 { 0.0 } else { delta / value },
            value,
        }
    }

    fn rgb(self) -> u32 {
        let hue = self.hue.rem_euclid(1.0) * 6.0;
        let chroma = self.value * self.saturation;
        let second = chroma * (1.0 - (hue.rem_euclid(2.0) - 1.0).abs());
        let [r, g, b] = match hue as u32 {
            0 => [chroma, second, 0.0],
            1 => [second, chroma, 0.0],
            2 => [0.0, chroma, second],
            3 => [0.0, second, chroma],
            4 => [second, 0.0, chroma],
            _ => [chroma, 0.0, second],
        };
        let byte = |channel: f32| ((channel + self.value - chroma) * 255.0).round() as u8;
        u32::from_be_bytes([0, byte(r), byte(g), byte(b)])
    }
}

pub(super) enum ColorEvent {
    Opened,
    Changed(u32),
    Released,
    SampleRequested,
}

pub(super) struct ColorInput {
    value: u32,
    hsv: Hsv,
    hex: Entity<InputState>,
    open: bool,
    drag: Option<Area>,
    _subscription: Subscription,
}

impl EventEmitter<ColorEvent> for ColorInput {}

impl ColorInput {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hex = cx.new(|cx| InputState::new(window, cx).default_value("#000000"));
        let subscription = cx.subscribe_in(&hex, window, |view, input, event, window, cx| {
            let text = input.read(cx).value();
            match event {
                InputEvent::Change if view.open && view.drag.is_none() => {
                    if let Some(color) = parse_hex(&text)
                        && color != view.value
                    {
                        view.hsv = Hsv::from_rgb(color, view.hsv.hue);
                        view.value = color;
                        cx.emit(ColorEvent::Changed(color));
                    }
                    cx.notify();
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => view.sync_hex(window, cx),
                _ => {}
            }
        });
        Self {
            value: 0,
            hsv: Hsv::from_rgb(0, 0.0),
            hex,
            open: false,
            drag: None,
            _subscription: subscription,
        }
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn value(&self) -> u32 {
        self.value
    }

    pub(super) fn editing(&self, window: &Window, cx: &App) -> bool {
        self.open && self.hex.focus_handle(cx).is_focused(window)
    }

    pub(super) fn sync(&mut self, value: u32, window: &mut Window, cx: &mut Context<Self>) {
        if self.value != value {
            self.hsv = Hsv::from_rgb(value, self.hsv.hue);
            self.value = value;
            self.sync_hex(window, cx);
            cx.notify();
        }
    }

    pub(super) fn choose_sample(
        &mut self,
        value: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.value != value {
            self.sync(value, window, cx);
            cx.emit(ColorEvent::Changed(value));
        }
    }

    fn sync_hex(&self, window: &mut Window, cx: &mut App) {
        let text = format!("#{:06X}", self.value);
        if self.hex.read(cx).value().as_str() != text {
            self.hex
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    pub(super) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            self.release(cx);
            self.sync_hex(window, cx);
            cx.notify();
        }
    }

    fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if open && !self.open {
            self.open = true;
            cx.emit(ColorEvent::Opened);
            cx.notify();
        } else if !open {
            self.close(window, cx);
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.emit(ColorEvent::Released);
            cx.notify();
        }
    }

    fn point(
        &mut self,
        area: Area,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fraction = |position: Pixels, length: Pixels| {
            (f32::from(position) / f32::from(length)).clamp(0.0, 1.0)
        };
        let x = fraction(position.x - bounds.left(), bounds.size.width);
        match area {
            Area::Field => {
                self.hsv.saturation = x;
                self.hsv.value = 1.0 - fraction(position.y - bounds.top(), bounds.size.height);
            }
            Area::Hue => self.hsv.hue = x,
        }
        let color = self.hsv.rgb();
        if color != self.value {
            self.value = color;
            self.sync_hex(window, cx);
            cx.emit(ColorEvent::Changed(color));
        }
        cx.notify();
    }

    fn control(&self, area: Area, cx: &Context<Self>) -> Div {
        let hsv = self.hsv;
        let input = cx.entity().downgrade();
        div()
            .relative()
            .w_full()
            .h(px(match area {
                Area::Field => 150.0,
                Area::Hue => 16.0,
            }))
            .cursor(CursorStyle::Crosshair)
            .child(
                canvas(
                    |bounds, window, _| {
                        (bounds, window.insert_hitbox(bounds, HitboxBehavior::Normal))
                    },
                    move |_, (bounds, hitbox), window, _| {
                        let down_input = input.clone();
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.button == MouseButton::Left
                                && hitbox.is_hovered(window)
                            {
                                let _ = down_input.update(cx, |picker, cx| {
                                    picker.drag = Some(area);
                                    picker.point(area, bounds, event.position, window, cx);
                                });
                                cx.stop_propagation();
                            }
                        });
                        let move_input = input.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            if let Some(input) = move_input.upgrade()
                                && input.read(cx).drag == Some(area)
                            {
                                input.update(cx, |picker, cx| {
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        picker.point(area, bounds, event.position, window, cx);
                                    } else {
                                        picker.release(cx);
                                    }
                                });
                                cx.stop_propagation();
                            }
                        });
                        let release_input = input.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture
                                && event.button == MouseButton::Left
                                && let Some(input) = release_input.upgrade()
                                && input.read(cx).drag == Some(area)
                            {
                                input.update(cx, |picker, cx| picker.release(cx));
                            }
                        });
                        paint_control(area, bounds, hsv, window);
                    },
                )
                .size_full(),
            )
    }
}

impl Render for ColorInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let corners = radii(cx);
        let hex = self.hex.clone();
        let color = self.value;
        let invalid = parse_hex(&hex.read(cx).value()).is_none();
        let field = self.control(Area::Field, cx);
        let hue = self.control(Area::Hue, cx);
        Popover::new("pick-color")
            .anchor(Corner::TopRight)
            .open(self.open)
            .on_open_change(
                cx.listener(|picker, open, window, cx| picker.set_open(*open, window, cx)),
            )
            .track_focus(&hex.focus_handle(cx))
            .trigger(
                Button::new("color-swatch")
                    .small()
                    .outline()
                    .w_full()
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(Radii::new(corners.compact).containing(px(3.0)))
                    .child(
                        div()
                            .flex_none()
                            .size(px(14.0))
                            .rounded(corners.compact)
                            .bg(rgb(color))
                            .border_1()
                            .border_color(rgb(p.line)),
                    )
                    .child(
                        div()
                            .font_family(MONO)
                            .text_size(px(11.0))
                            .text_color(rgb(p.text))
                            .child(format!("#{color:06X}")),
                    )
                    .when(!self.open, |button| button.tooltip("Edit color"))
                    .on_click(cx.listener(|picker, event, window, cx| {
                        if matches!(event, ClickEvent::Keyboard(_)) {
                            picker.set_open(true, window, cx);
                            picker.hex.focus_handle(cx).focus(window);
                        }
                    })),
            )
            .p(px(12.0))
            .child(
                div()
                    .w(px(224.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(field)
                    .child(hue)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .size(px(24.0))
                                    .rounded(corners.compact)
                                    .bg(rgb(color))
                                    .border_1()
                                    .border_color(rgb(p.line)),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&hex)
                                        .small()
                                        .font_family(MONO)
                                        .when(invalid, |input| input.border_color(rgb(p.danger))),
                                ),
                            )
                            .child(
                                Button::new("sample-video-color")
                                    .small()
                                    .ghost()
                                    .icon(super::icon("pipette"))
                                    .tooltip("Sample a color from the video preview")
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(ColorEvent::SampleRequested)
                                    })),
                            ),
                    ),
            )
    }
}

fn paint_control(area: Area, bounds: Bounds<Pixels>, hsv: Hsv, window: &mut Window) {
    let gradient = |angle, left, right| {
        linear_gradient(
            angle,
            linear_color_stop(left, 0.0),
            linear_color_stop(right, 1.0),
        )
    };
    let marker = match area {
        Area::Field => {
            let hue = Hsv {
                saturation: 1.0,
                value: 1.0,
                ..hsv
            }
            .rgb();
            window.paint_quad(fill(bounds, gradient(90.0, white(), rgb(hue).into())));
            window.paint_quad(fill(bounds, gradient(180.0, transparent_black(), black())));
            point(
                bounds.left() + bounds.size.width * hsv.saturation,
                bounds.top() + bounds.size.height * (1.0 - hsv.value),
            )
        }
        Area::Hue => {
            let spectrum = [
                0xff0000, 0xffff00, 0x00ff00, 0x00ffff, 0x0000ff, 0xff00ff, 0xff0000,
            ];
            let width = bounds.size.width / 6.0;
            for (index, colors) in spectrum.windows(2).enumerate() {
                let left = bounds.left() + width * index as f32;
                let segment =
                    Bounds::new(point(left, bounds.top()), size(width, bounds.size.height));
                window.paint_quad(fill(
                    segment,
                    gradient(90.0, rgb(colors[0]).into(), rgb(colors[1]).into()),
                ));
            }
            point(
                bounds.left() + bounds.size.width * hsv.hue,
                bounds.center().y,
            )
        }
    };
    let center = point(
        marker
            .x
            .clamp(bounds.left() + px(5.0), bounds.right() - px(5.0)),
        marker
            .y
            .clamp(bounds.top() + px(5.0), bounds.bottom() - px(5.0)),
    );
    let ring = |radius, foreground: Hsla| {
        quad(
            Bounds::new(
                center - point(px(radius), px(radius)),
                size(px(radius * 2.0), px(radius * 2.0)),
            ),
            px(radius),
            transparent_black(),
            px(1.0),
            foreground,
            BorderStyle::Solid,
        )
    };
    window.paint_quad(ring(5.0, black()));
    window.paint_quad(ring(4.0, white()));
}

pub(super) fn parse_hex(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    (digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::{Hsv, parse_hex};

    #[test]
    fn hex_and_hsv_round_trip() {
        for color in [
            0x000000, 0xffffff, 0xff0000, 0x00ff00, 0x0000ff, 0x4ea2df, 0x7f7f7f,
        ] {
            assert_eq!(parse_hex(&format!("#{color:06X}")), Some(color));
            assert_eq!(Hsv::from_rgb(color, 0.3).rgb(), color);
        }
        assert_eq!(parse_hex("#12345"), None);
    }
}
