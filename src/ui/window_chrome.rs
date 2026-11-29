use std::borrow::Cow;

use gpui::{App, AssetSource, ParentElement, Result, SharedString, Styled, div, px, rgb};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::{Icon, Sizable};

use super::{FIELD, LINE, MUTED, PANEL, TEXT};

pub(super) struct Icons;

macro_rules! tabler {
    ($name:literal) => {
        (
            concat!("tabler/", $name, ".svg"),
            include_bytes!(concat!("../../assets/tabler/", $name, ".svg")),
        )
    };
    ($path:literal, $name:literal) => {
        (
            $path,
            include_bytes!(concat!("../../assets/tabler/", $name, ".svg")),
        )
    };
}

const ICONS: &[(&str, &[u8])] = &[
    tabler!("icons/window-minimize.svg", "minus"),
    tabler!("icons/window-maximize.svg", "square"),
    tabler!("icons/window-restore.svg", "squares"),
    tabler!("icons/window-close.svg", "x"),
    tabler!("icons/close.svg", "x"),
    tabler!("icons/chevron-down.svg", "chevron-down"),
    tabler!("icons/chevron-right.svg", "chevron-right"),
    tabler!("icons/check.svg", "check"),
    tabler!("adjustments"),
    tabler!("arrows-maximize"),
    tabler!("arrows-move"),
    tabler!("chart-bar"),
    tabler!("check"),
    tabler!("chevron-down"),
    tabler!("chevron-right"),
    tabler!("circle-dot"),
    tabler!("copy"),
    tabler!("device-floppy"),
    tabler!("download"),
    tabler!("file-text"),
    tabler!("folder-open"),
    tabler!("keyframe"),
    tabler!("keyframe-filled"),
    tabler!("list-details"),
    tabler!("minus"),
    tabler!("player-pause"),
    tabler!("player-play"),
    tabler!("player-track-next"),
    tabler!("player-track-prev"),
    tabler!("plus"),
    tabler!("repeat"),
    tabler!("square"),
    tabler!("squares"),
    tabler!("timeline"),
    tabler!("trash"),
    tabler!("typography"),
    tabler!("video"),
    tabler!("wave-sine"),
    tabler!("x"),
    tabler!("zoom-in"),
    tabler!("zoom-out"),
];

pub(super) fn icon(name: &str) -> Icon {
    Icon::empty().path(format!("tabler/{name}.svg"))
}

pub(super) fn toolbar_button(
    id: &'static str,
    glyph: &str,
    label: &'static str,
    cx: &App,
) -> Button {
    Button::new(id)
        .small()
        .custom(
            ButtonCustomVariant::new(cx)
                .color(rgb(PANEL).into())
                .foreground(rgb(TEXT).into())
                .hover(rgb(FIELD).into())
                .active(rgb(LINE).into()),
        )
        .icon(icon(glyph).text_color(rgb(MUTED)))
        // Pin the label color across GPUI Component's button hover states.
        .child(
            div()
                .flex_none()
                .text_color(rgb(TEXT))
                .line_height(px(13.0))
                .child(label),
        )
}

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find_map(|&(name, svg)| (name == path).then_some(Cow::Borrowed(svg))))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|&(name, _)| SharedString::from(name))
            .collect())
    }
}
