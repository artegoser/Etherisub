use gpui::{App, Global, Window, px, rgb, transparent_black};
use gpui_component::{Theme, ThemeMode};
use serde::{Deserialize, Serialize};

use super::FONT;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Appearance {
    #[default]
    Dark,
    Light,
    Nord,
    CatppuccinLatte,
}

impl Global for Appearance {}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub(super) base: u32,
    pub(super) panel: u32,
    pub(super) field: u32,
    pub(super) line: u32,
    pub(super) text: u32,
    pub(super) muted: u32,
    pub(super) accent: u32,
    pub(super) on_accent: u32,
    pub(super) playhead: u32,
    pub(super) wave: u32,
    pub(super) danger: u32,
}

impl Palette {
    pub(super) fn accent_text(self) -> u32 {
        mix(self.accent, self.text, 45)
    }

    pub(super) fn selected(self) -> u32 {
        mix(self.panel, self.accent, 13)
    }

    pub(super) fn selected_hover(self) -> u32 {
        mix(self.panel, self.accent, 20)
    }

    pub(super) fn canvas(self) -> u32 {
        mix(self.base, self.text, 3)
    }

    pub(super) fn scroll_thumb(self) -> u32 {
        mix(self.panel, self.muted, 78)
    }

    pub(super) fn cue(self) -> u32 {
        mix(self.canvas(), self.accent, 13)
    }

    pub(super) fn cue_outline(self) -> u32 {
        mix(self.accent, self.muted, 40)
    }

    pub(super) fn warning_bg(self) -> u32 {
        mix(self.panel, self.playhead, 12)
    }

    pub(super) fn danger_bg(self) -> u32 {
        mix(self.panel, self.danger, 12)
    }
}

fn mix(from: u32, to: u32, percent: u32) -> u32 {
    let channel = |shift: u32| {
        (((from >> shift) & 0xff) * (100 - percent) + ((to >> shift) & 0xff) * percent) / 100
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

impl Appearance {
    pub(super) const ALL: [Self; 4] = [Self::Dark, Self::Light, Self::Nord, Self::CatppuccinLatte];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::Nord => "Nord",
            Self::CatppuccinLatte => "Catppuccin Latte",
        }
    }

    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Dark => "Charcoal and blue",
            Self::Light => "Soft gray and blue",
            Self::Nord => "Cool slate and frost",
            Self::CatppuccinLatte => "Lilac gray and mauve",
        }
    }

    pub(super) fn palette(self) -> Palette {
        match self {
            Self::Dark => Palette {
                base: 0x171a1f,
                panel: 0x20242a,
                field: 0x2a3038,
                line: 0x3a424d,
                text: 0xecf1f7,
                muted: 0xadb8c6,
                accent: 0x91c8ff,
                on_accent: 0x142334,
                playhead: 0xffcd92,
                wave: 0x80c6d4,
                danger: 0xffaab5,
            },
            Self::Light => Palette {
                base: 0xf6f8fb,
                panel: 0xffffff,
                field: 0xe9edf3,
                line: 0xc6cfda,
                text: 0x192432,
                muted: 0x4e5c6e,
                accent: 0x185da8,
                on_accent: 0xffffff,
                playhead: 0x875016,
                wave: 0x21687a,
                danger: 0xa62b41,
            },
            // https://www.nordtheme.com/docs/colors-and-palettes/
            Self::Nord => Palette {
                base: 0x2e3440,
                panel: 0x3b4252,
                field: 0x434c5e,
                line: 0x555f73,
                text: 0xeceff4,
                muted: 0xc8d0dd,
                accent: 0x88c0d0,
                on_accent: 0x202734,
                playhead: 0xebcb8b,
                wave: 0x8fbcbb,
                danger: 0xf2b3b8,
            },
            // https://catppuccin.com/palette/?flavor=latte
            Self::CatppuccinLatte => Palette {
                base: 0xe6e9ef,
                panel: 0xeff1f5,
                field: 0xdce0e8,
                line: 0xbcc0cc,
                text: 0x33374f,
                muted: 0x515670,
                accent: 0x7429bd,
                on_accent: 0xffffff,
                playhead: 0x85451e,
                wave: 0x166779,
                danger: 0xa32347,
            },
        }
    }

    pub(super) fn active(cx: &App) -> Self {
        *cx.global::<Self>()
    }

    pub(super) fn apply(self, window: Option<&mut Window>, cx: &mut App) {
        let mode = match self {
            Self::Dark | Self::Nord => ThemeMode::Dark,
            Self::Light | Self::CatppuccinLatte => ThemeMode::Light,
        };
        let p = self.palette();
        cx.set_global(self);
        Theme::change(mode, None, cx);
        let theme = Theme::global_mut(cx);
        theme.font_family = FONT.into();
        theme.radius = px(6.0);
        theme.colors.background = rgb(p.panel).into();
        theme.colors.foreground = rgb(p.text).into();
        theme.colors.muted = rgb(p.field).into();
        theme.colors.muted_foreground = rgb(p.muted).into();
        theme.colors.border = rgb(p.line).into();
        theme.colors.input = rgb(p.line).into();
        theme.colors.accent = rgb(p.selected()).into();
        theme.colors.accent_foreground = rgb(p.accent_text()).into();
        theme.colors.secondary = rgb(p.field).into();
        theme.colors.secondary_foreground = rgb(p.text).into();
        theme.colors.secondary_hover = rgb(mix(p.field, p.text, 8)).into();
        theme.colors.secondary_active = rgb(mix(p.field, p.text, 15)).into();
        theme.colors.primary = rgb(p.accent).into();
        theme.colors.primary_foreground = rgb(p.on_accent).into();
        theme.colors.primary_hover = rgb(mix(p.accent, p.on_accent, 8)).into();
        theme.colors.primary_active = rgb(mix(p.accent, p.on_accent, 14)).into();
        theme.colors.ring = rgb(p.accent).into();
        theme.colors.caret = rgb(p.accent).into();
        theme.colors.selection = rgb(mix(p.panel, p.accent, 28)).into();
        theme.colors.drag_border = rgb(p.accent).into();
        theme.colors.popover = rgb(p.panel).into();
        theme.colors.popover_foreground = rgb(p.text).into();
        theme.colors.list = rgb(p.panel).into();
        theme.colors.list_even = rgb(p.canvas()).into();
        theme.colors.list_hover = rgb(p.field).into();
        theme.colors.list_active = rgb(p.selected()).into();
        theme.colors.list_active_border = rgb(p.accent).into();
        theme.colors.title_bar = rgb(p.panel).into();
        theme.colors.title_bar_border = rgb(p.line).into();
        theme.colors.window_border = rgb(p.line).into();
        theme.colors.scrollbar = transparent_black();
        theme.colors.scrollbar_thumb = rgb(p.scroll_thumb()).into();
        theme.colors.scrollbar_thumb_hover = rgb(p.muted).into();
        if let Some(window) = window {
            window.refresh();
        }
    }
}

pub(super) fn palette(cx: &App) -> Palette {
    Appearance::active(cx).palette()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: u32) -> f64 {
        let channel = |shift: u32| {
            let value = f64::from((color >> shift) & 0xff) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    #[test]
    fn workspace_text_meets_normal_text_contrast() {
        for appearance in Appearance::ALL {
            let p = appearance.palette();
            let pairs = [
                (p.text, p.base),
                (p.text, p.panel),
                (p.text, p.cue()),
                (p.text, p.selected_hover()),
                (p.muted, p.panel),
                (p.muted, p.selected_hover()),
                (p.accent_text(), p.selected_hover()),
                (p.playhead, p.warning_bg()),
                (p.danger, p.danger_bg()),
                (p.on_accent, mix(p.accent, p.on_accent, 14)),
            ];
            for (foreground, background) in pairs {
                let a = luminance(foreground);
                let b = luminance(background);
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(
                    ratio >= 4.5,
                    "{appearance:?}: #{foreground:06x} on #{background:06x} has {ratio:.2}:1 contrast"
                );
            }
        }
    }
}
