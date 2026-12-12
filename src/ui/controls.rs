use gpui::{prelude::*, *};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};

use super::theme::{self, palette};
use super::window_chrome::icon;

pub(super) enum IconLabel {
    None,
    Text(&'static str),
    Hint(&'static str),
}

pub(super) fn icon_button(
    id: &'static str,
    glyph: &str,
    label: IconLabel,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let p = palette(cx);
    let foreground = if active { p.accent_text() } else { p.text };
    let button = button_base(id, active, p, foreground, cx)
        .icon(icon(glyph).text_color(rgb(foreground)))
        .on_click(click);
    match label {
        IconLabel::None => button,
        IconLabel::Text(text) => button.child(button_label(text, foreground)),
        IconLabel::Hint(hint) => button.tooltip(hint),
    }
}

pub(super) fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let p = palette(cx);
    let foreground = if active { p.accent_text() } else { p.text };
    button_base(id, active, p, foreground, cx)
        .child(button_label(label, foreground))
        .on_click(click)
}

// Pin content color across the component's hover styles.
pub(super) fn button_label(label: impl Into<SharedString>, foreground: u32) -> Div {
    div()
        .flex_none()
        .text_color(rgb(foreground))
        .child(label.into())
}

pub(super) fn button_base(
    id: impl Into<ElementId>,
    active: bool,
    p: theme::Palette,
    foreground: u32,
    cx: &App,
) -> Button {
    Button::new(id).small().custom(
        ButtonCustomVariant::new(cx)
            .color(if active {
                rgb(p.selected()).into()
            } else {
                transparent_black()
            })
            .foreground(rgb(foreground).into())
            .hover(rgb(if active { p.selected_hover() } else { p.field }).into())
            .active(rgb(p.selected_hover()).into()),
    )
}

/// Outlined actions for forms, where a transparent toolbar button reads as a label.
pub(super) fn form_button(id: &'static str, glyph: &str, label: &'static str) -> Button {
    Button::new(id)
        .small()
        .outline()
        .icon(icon(glyph))
        .label(label)
        .h(px(28.))
}
