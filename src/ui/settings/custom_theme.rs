use gpui::{prelude::*, *};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};

use super::{Appearance, CustomTheme, Settings, SettingsView, ThemeSelection, button_label, icon};
use crate::ui::theme::{MAX_RADIUS, Palette, Radii, ThemeStyle, radii};
use crate::ui::{MONO, scrub};

type ColorRole = (&'static str, fn(&mut Palette) -> &mut u32);

const COLORS: [ColorRole; 11] = [
    ("Workspace", |p| &mut p.base),
    ("Panels", |p| &mut p.panel),
    ("Controls", |p| &mut p.field),
    ("Borders", |p| &mut p.line),
    ("Text", |p| &mut p.text),
    ("Secondary text", |p| &mut p.muted),
    ("Accent", |p| &mut p.accent),
    ("Text on accent", |p| &mut p.on_accent),
    ("Playhead and warnings", |p| &mut p.playhead),
    ("Audio signal", |p| &mut p.wave),
    ("Errors", |p| &mut p.danger),
];

struct RadiusDrag {
    value: f64,
    pointer: scrub::Drag,
}

pub(super) struct ThemeDraft {
    id: Option<u64>,
    style: ThemeStyle,
    name: Entity<InputState>,
    radius: Entity<InputState>,
    radius_drag: Option<RadiusDrag>,
    colors: Vec<Entity<InputState>>,
    _subscriptions: Vec<Subscription>,
    confirm_delete: bool,
}

impl SettingsView {
    pub(super) fn begin_edit(
        &mut self,
        duplicate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = cx.global::<Settings>();
        let style = settings.style();
        let (id, current_name) = match settings.theme {
            ThemeSelection::BuiltIn(theme) => (None, theme.name()),
            ThemeSelection::Custom { custom } => {
                let Some(theme) = settings.custom(custom) else {
                    return;
                };
                (Some(custom), theme.name.as_str())
            }
        };
        let id = id.filter(|_| !duplicate);
        let name = if id.is_some() {
            current_name.to_owned()
        } else {
            let base = format!("{current_name} Copy");
            let mut name = base.clone();
            for suffix in 2.. {
                if !settings
                    .custom_themes
                    .iter()
                    .any(|theme| theme.name.eq_ignore_ascii_case(&name))
                {
                    break;
                }
                name = format!("{base} {suffix}");
            }
            name
        };

        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let radius =
            cx.new(|cx| InputState::new(window, cx).default_value(style.radius.to_string()));
        let mut subscriptions = vec![cx.subscribe(&radius, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })];
        let mut sample = style.palette;
        let colors = COLORS
            .iter()
            .map(|&(_, channel)| {
                let value = format!("#{:06X}", channel(&mut sample));
                let state = cx.new(|cx| InputState::new(window, cx).default_value(value));
                subscriptions.push(cx.subscribe(&state, |_, _, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }));
                state
            })
            .collect();

        self.error = None;
        self.scroll.set_offset(Point::default());
        self.draft = Some(ThemeDraft {
            id,
            style,
            name: name.clone(),
            radius,
            radius_drag: None,
            colors,
            _subscriptions: subscriptions,
            confirm_delete: false,
        });
        name.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = None;
        self.scroll.set_offset(Point::default());
        self.error = None;
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn scrubbing_radius(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| draft.radius_drag.is_some())
    }

    fn begin_radius_scrub(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        let value = radius_value(&draft.radius.read(cx).value()).unwrap_or(draft.style.radius);
        draft.radius_drag = Some(RadiusDrag {
            value: f64::from(value),
            pointer: scrub::Drag::new(event.position.x),
        });
        self.focus.focus(window);
        cx.stop_propagation();
        window.prevent_default();
        cx.notify();
    }

    pub(super) fn move_radius_scrub(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_radius_scrub(cx);
            return false;
        }
        let Some(drag) = self
            .draft
            .as_mut()
            .and_then(|draft| draft.radius_drag.as_mut())
        else {
            return false;
        };
        let delta = drag
            .pointer
            .update(event, window, cx, Self::apply_radius_scrub);
        self.apply_radius_scrub(delta, window, cx);
        true
    }

    fn apply_radius_scrub(
        &mut self,
        delta: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(draft) = self.draft.as_mut() else {
            return false;
        };
        let Some(drag) = draft.radius_drag.as_mut() else {
            return false;
        };
        let next = (drag.value + delta / 8.0).clamp(0.0, f64::from(MAX_RADIUS));
        if next == drag.value {
            return false;
        }
        drag.value = next;
        let value = (next.round() as u8).to_string();
        if draft.radius.read(cx).value().as_str() != value {
            draft
                .radius
                .update(cx, |state, cx| state.set_value(value, window, cx));
        }
        true
    }

    pub(super) fn finish_radius_scrub(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.as_mut()
            && draft.radius_drag.take().is_some()
        {
            cx.notify();
        }
    }

    fn set_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.error = Some(message.into());
        cx.notify();
    }

    fn save_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_ref() else {
            return;
        };
        let name = draft.name.read(cx).value();
        let name = name.trim();
        if name.is_empty() {
            self.set_error("Enter a theme name.", cx);
            return;
        }
        let Some(radius) = radius_value(&draft.radius.read(cx).value()) else {
            self.set_error(
                format!("Enter a whole number from 0 to {MAX_RADIUS} for rounding."),
                cx,
            );
            return;
        };
        let (palette, invalid_color) = draft.colors(cx);
        if let Some(label) = invalid_color {
            self.set_error(format!("Enter a six-digit hex color for {label}."), cx);
            return;
        }
        let mut settings = cx.global::<Settings>().clone();
        if Appearance::ALL
            .iter()
            .any(|theme| theme.name().eq_ignore_ascii_case(name))
            || settings
                .custom_themes
                .iter()
                .any(|theme| Some(theme.id) != draft.id && theme.name.eq_ignore_ascii_case(name))
        {
            self.set_error("A theme already uses that name.", cx);
            return;
        }
        let id = if let Some(id) = draft.id {
            id
        } else {
            let maximum = settings
                .custom_themes
                .iter()
                .map(|theme| theme.id)
                .max()
                .unwrap_or(0);
            let Some(id) = maximum.checked_add(1) else {
                self.set_error("Couldn’t allocate a new theme.", cx);
                return;
            };
            id
        };
        let theme = CustomTheme {
            id,
            name: name.to_owned(),
            style: ThemeStyle {
                radius,
                palette,
                ..draft.style
            },
        };
        if let Some(existing) = settings
            .custom_themes
            .iter_mut()
            .find(|theme| theme.id == id)
        {
            *existing = theme;
        } else {
            settings.custom_themes.push(theme);
        }
        settings.theme = ThemeSelection::Custom { custom: id };
        if self.commit_settings(settings, cx) {
            self.cancel_edit(window, cx);
        }
    }

    fn delete_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.draft.as_ref().and_then(|draft| draft.id) else {
            return;
        };
        let mut settings = cx.global::<Settings>().clone();
        settings.custom_themes.retain(|theme| theme.id != id);
        if settings.theme == (ThemeSelection::Custom { custom: id }) {
            settings.theme = ThemeSelection::default();
        }
        if self.commit_settings(settings, cx) {
            self.cancel_edit(window, cx);
        }
    }

    pub(super) fn theme_editor(
        &self,
        draft: &ThemeDraft,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let radius = radius_value(&draft.radius.read(cx).value()).unwrap_or(draft.style.radius);
        let (mut sample, _) = draft.colors(cx);
        let theme_corners = radii(cx);
        let content =
            div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(
                    div()
                        .text_size(px(22.0))
                        .line_height(px(28.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if draft.id.is_some() {
                            "Edit theme"
                        } else {
                            "Customize theme"
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child("Name")
                        .child(Input::new(&draft.name).small()),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap(px(8.0))
                        .child("Appearance mode")
                        .child(div().flex().gap(px(4.0)).children(
                            [("Light", false), ("Dark", true)].map(|(label, dark)| {
                                Button::new(("theme-mode", usize::from(dark)))
                                    .small()
                                    .when(draft.style.dark == dark, |button| button.primary())
                                    .child(button_label(
                                        label,
                                        if draft.style.dark == dark {
                                            p.on_accent
                                        } else {
                                            p.text
                                        },
                                    ))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(draft) = view.draft.as_mut() {
                                            draft.style.dark = dark;
                                            cx.notify();
                                        }
                                    }))
                            }),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap(px(8.0))
                        .child("Corner radius")
                        .child(scrub::numeric_input(
                            Input::new(&draft.radius).tab_index(0).w(px(85.0)),
                            "scrub-radius",
                            "px",
                            cx.listener(Self::begin_radius_scrub),
                            cx,
                        )),
                )
                .child(theme_preview(sample, radius))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Colors"))
                        .children(COLORS.iter().zip(&draft.colors).map(
                            |(&(label, color), state)| {
                                div()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .gap(px(8.0))
                                    .border_b_1()
                                    .border_color(rgb(p.line))
                                    .py(px(3.0))
                                    .child(label)
                                    .child(
                                        Input::new(state)
                                            .small()
                                            .font_family(MONO)
                                            .w(px(114.0))
                                            .prefix(
                                                div()
                                                    .size(px(13.0))
                                                    .rounded(theme_corners.compact)
                                                    .border_1()
                                                    .border_color(rgb(p.line))
                                                    .bg(rgb(*color(&mut sample))),
                                            ),
                                    )
                            },
                        )),
                );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(self.scroll_pane("theme-editor-scroll", content, cx))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .px(px(22.0))
                    .py(px(12.0))
                    .children(
                        self.error
                            .as_ref()
                            .map(|message| div().text_color(rgb(p.danger)).child(message.clone())),
                    )
                    .when(draft.confirm_delete, |footer| {
                        footer.child(
                            div()
                                .text_color(rgb(p.danger))
                                .child("Delete this custom theme?"),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(draft.id.is_some(), |actions| {
                                actions.child(
                                    Button::new("delete-custom-theme")
                                        .small()
                                        .ghost()
                                        .icon(icon("trash").text_color(rgb(p.danger)))
                                        .tooltip("Delete theme")
                                        .when(draft.confirm_delete, |button| {
                                            button.child(button_label("Delete theme", p.danger))
                                        })
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            if view
                                                .draft
                                                .as_ref()
                                                .is_some_and(|draft| draft.confirm_delete)
                                            {
                                                view.delete_theme(window, cx);
                                            } else if let Some(draft) = view.draft.as_mut() {
                                                draft.confirm_delete = true;
                                                cx.notify();
                                            }
                                        })),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                Button::new("cancel-custom-theme")
                                    .small()
                                    .child(button_label(
                                        if draft.confirm_delete {
                                            "Keep theme"
                                        } else {
                                            "Cancel"
                                        },
                                        p.text,
                                    ))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        if let Some(draft) = view.draft.as_mut()
                                            && draft.confirm_delete
                                        {
                                            draft.confirm_delete = false;
                                            cx.notify();
                                        } else {
                                            view.cancel_edit(window, cx);
                                        }
                                    })),
                            )
                            .when(!draft.confirm_delete, |actions| {
                                actions.child(
                                    Button::new("save-custom-theme")
                                        .small()
                                        .primary()
                                        .child(button_label("Save and apply", p.on_accent))
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.save_draft(window, cx);
                                        })),
                                )
                            }),
                    ),
            )
    }
}

impl ThemeDraft {
    fn colors(&self, cx: &App) -> (Palette, Option<&'static str>) {
        let mut palette = self.style.palette;
        let mut invalid = None;
        for (&(label, field), input) in COLORS.iter().zip(&self.colors) {
            match hex_color(&input.read(cx).value()) {
                Some(color) => *field(&mut palette) = color,
                None => {
                    invalid.get_or_insert(label);
                }
            }
        }
        (palette, invalid)
    }
}

fn hex_color(value: &str) -> Option<u32> {
    let value = value.trim();
    let digits = value.strip_prefix('#').unwrap_or(value);
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

fn radius_value(value: &str) -> Option<u8> {
    value
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|radius| *radius <= MAX_RADIUS)
}

fn theme_preview(p: Palette, radius: u8) -> Div {
    let corners = Radii::new(px(f32::from(radius)));
    div()
        .flex()
        .flex_col()
        .gap(px(7.0))
        .p(px(9.0))
        .rounded(corners.containing(px(10.0)))
        .border_1()
        .border_color(rgb(p.line))
        .bg(rgb(p.base))
        .text_color(rgb(p.text))
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Preview"))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .px(px(7.0))
                        .py(px(4.0))
                        .rounded(corners.control)
                        .border_1()
                        .border_color(rgb(p.line))
                        .bg(rgb(p.field))
                        .child("Subtitle text"),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(corners.control)
                        .bg(rgb(p.accent))
                        .text_color(rgb(p.on_accent))
                        .child("Play"),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::{hex_color, radius_value};

    #[test]
    fn theme_fields_reject_invalid_values_without_panicking() {
        assert_eq!(hex_color(" #Ab12E9 "), Some(0xab12e9));
        assert_eq!(hex_color("1c1c1c"), Some(0x1c1c1c));
        for value in ["", "#123", "12345678", "あxyz", "+01234"] {
            assert_eq!(hex_color(value), None);
        }
        assert_eq!(radius_value("0"), Some(0));
        assert_eq!(radius_value("12"), Some(12));
        assert_eq!(radius_value("13"), None);
    }
}
