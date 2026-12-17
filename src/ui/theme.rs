use gpui::{App, Global, Pixels, px, rgb, transparent_black};
use gpui_component::{Theme, ThemeMode};
use serde::{Deserialize, Serialize};

use super::FONT;

pub(super) const DEFAULT_RADIUS: u8 = 6;
pub(super) const MAX_RADIUS: u8 = 12;

#[derive(Clone, Copy)]
pub(super) struct Radii {
    pub(super) control: Pixels,
    pub(super) compact: Pixels,
}

impl Radii {
    pub(super) fn new(control: Pixels) -> Self {
        Self {
            control,
            compact: control * (2.0 / 3.0),
        }
    }

    pub(super) fn containing(self, inset: Pixels) -> Pixels {
        if self.control == px(0.0) {
            self.control
        } else {
            self.control + inset
        }
    }
}

pub(super) fn radii(cx: &App) -> Radii {
    Radii::new(Theme::global(cx).radius)
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Appearance {
    #[default]
    #[serde(alias = "dark")]
    DarkModern,
    Light,
    Nord,
    CatppuccinLatte,
    CatppuccinMocha,
    Dracula,
    GruvboxDark,
    SolarizedLight,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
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
    pub(super) fn tab_group(self, index: usize) -> u32 {
        let colors = [self.accent, self.playhead, self.wave, self.danger];
        let base = colors[index % colors.len()];
        let panel = luminance(self.panel);
        (0..=10)
            .map(|step| mix(base, self.text, step * 10))
            .find(|&color| {
                let label = luminance(color);
                (panel.max(label) + 0.05) / (panel.min(label) + 0.05) >= 6.
            })
            .unwrap_or(self.text)
    }

    pub(super) fn accent_text(self) -> u32 {
        mix(self.accent, self.text, 45)
    }

    pub(super) fn selected(self) -> u32 {
        mix(self.panel, self.accent, 13)
    }

    pub(super) fn selected_hover(self) -> u32 {
        mix(self.panel, self.accent, 20)
    }

    pub(super) fn selection(self) -> u32 {
        mix(self.panel, self.accent, 28)
    }

    fn input_selection(self) -> u32 {
        let text = luminance(self.text);
        (0..=65)
            .rev()
            .map(|amount| mix(self.base, self.accent, amount))
            .find(|&color| {
                let background = luminance(color);
                (text.max(background) + 0.05) / (text.min(background) + 0.05) >= 4.5
            })
            .unwrap_or(self.selection())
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

pub(super) fn mix(from: u32, to: u32, percent: u32) -> u32 {
    let channel = |shift: u32| {
        (((from >> shift) & 0xff) * (100 - percent) + ((to >> shift) & 0xff) * percent) / 100
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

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

impl Appearance {
    pub(super) const ALL: [Self; 8] = [
        Self::DarkModern,
        Self::CatppuccinMocha,
        Self::Dracula,
        Self::Nord,
        Self::GruvboxDark,
        Self::Light,
        Self::CatppuccinLatte,
        Self::SolarizedLight,
    ];

    pub(super) fn is_dark(self) -> bool {
        !matches!(
            self,
            Self::Light | Self::CatppuccinLatte | Self::SolarizedLight
        )
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::DarkModern => "Dark Modern",
            Self::Light => "Light",
            Self::Nord => "Nord",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::Dracula => "Dracula",
            Self::GruvboxDark => "Gruvbox Dark",
            Self::SolarizedLight => "Solarized Light",
        }
    }

    pub(super) fn description(self) -> &'static str {
        match self {
            Self::DarkModern => "Charcoal and blue · Default",
            Self::Light => "Soft gray and blue",
            Self::Nord => "Cool slate and frost",
            Self::CatppuccinLatte => "Lilac gray and mauve",
            Self::CatppuccinMocha => "Deep slate and mauve",
            Self::Dracula => "Ink and pink",
            Self::GruvboxDark => "Warm charcoal and amber",
            Self::SolarizedLight => "Cream and teal",
        }
    }

    pub(super) fn palette(self) -> Palette {
        match self {
            // https://github.com/microsoft/vscode/blob/main/extensions/theme-defaults/themes/dark_modern.json
            Self::DarkModern => Palette {
                base: 0x1f1f1f,
                panel: 0x181818,
                field: 0x313131,
                line: 0x363636,
                text: 0xcccccc,
                muted: 0xa8a8a8,
                accent: 0x0078d4,
                on_accent: 0xffffff,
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
            // https://catppuccin.com/palette/#mocha
            Self::CatppuccinMocha => Palette {
                base: 0x181825,
                panel: 0x1e1e2e,
                field: 0x313244,
                line: 0x45475a,
                text: 0xcdd6f4,
                muted: 0xbac2de,
                accent: 0xcba6f7,
                on_accent: 0x181825,
                playhead: 0xf9e2af,
                wave: 0x94e2d5,
                danger: 0xf38ba8,
            },
            // https://spec.draculatheme.com/
            Self::Dracula => Palette {
                base: 0x21222c,
                panel: 0x282a36,
                field: 0x343746,
                line: 0x50546a,
                text: 0xf8f8f2,
                muted: 0xc6c8d7,
                accent: 0xff79c6,
                on_accent: 0x21222c,
                playhead: 0xffb86c,
                wave: 0x8be9fd,
                danger: 0xff929b,
            },
            // https://github.com/morhetz/gruvbox
            Self::GruvboxDark => Palette {
                base: 0x1d2021,
                panel: 0x282828,
                field: 0x3c3836,
                line: 0x504945,
                text: 0xebdbb2,
                muted: 0xc7b89e,
                accent: 0xfabd2f,
                on_accent: 0x1d2021,
                playhead: 0xfe8019,
                wave: 0x8ec07c,
                danger: 0xfb9687,
            },
            // https://ethanschoonover.com/solarized/
            Self::SolarizedLight => Palette {
                base: 0xeee8d5,
                panel: 0xfdf6e3,
                field: 0xe9e1cb,
                line: 0xc9bfaa,
                text: 0x073642,
                muted: 0x455c5e,
                accent: 0x146c68,
                on_accent: 0xfffaf0,
                playhead: 0x8c480c,
                wave: 0x256b7b,
                danger: 0x982820,
            },
        }
    }

    pub(super) fn style(self) -> ThemeStyle {
        ThemeStyle {
            palette: self.palette(),
            dark: self.is_dark(),
            radius: DEFAULT_RADIUS,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(super) struct ThemeStyle {
    pub(super) palette: Palette,
    pub(super) dark: bool,
    pub(super) radius: u8,
}

impl Global for ThemeStyle {}

impl ThemeStyle {
    pub(super) fn apply(self, cx: &mut App) {
        let mode = if self.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        let p = self.palette;
        cx.set_global(self);
        Theme::change(mode, None, cx);
        let theme = Theme::global_mut(cx);
        theme.font_family = FONT.into();
        theme.radius = px(f32::from(self.radius.min(MAX_RADIUS)));
        theme.radius_lg = Radii::new(theme.radius).containing(px(6.0));
        // App windows paint the surface and its corners. Popovers have a separate fill.
        theme.colors.background = transparent_black();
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
        theme.colors.primary_hover = rgb(mix(p.accent, p.panel, 8)).into();
        theme.colors.primary_active = rgb(mix(p.accent, p.panel, 14)).into();
        theme.colors.ring = rgb(p.accent).into();
        theme.colors.caret = rgb(p.text).into();
        theme.colors.selection = rgb(p.input_selection()).into();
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
        theme.colors.window_border = transparent_black();
        theme.colors.scrollbar = transparent_black();
        theme.colors.scrollbar_thumb = rgb(p.scroll_thumb()).into();
        theme.colors.scrollbar_thumb_hover = rgb(p.muted).into();
        cx.refresh_windows();
    }
}

pub(super) fn palette(cx: &App) -> Palette {
    cx.global::<ThemeStyle>().palette
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containing_radius_accounts_for_padding_and_border() {
        let inset = px(9.0) + px(1.0);
        assert_eq!(Radii::new(px(6.0)).containing(inset), px(16.0));
        assert_eq!(Radii::new(px(0.0)).containing(inset), px(0.0));
    }

    #[test]
    fn workspace_text_meets_normal_text_contrast() {
        for appearance in Appearance::ALL {
            let p = appearance.palette();
            let pairs = [
                (p.text, p.base),
                (p.text, p.panel),
                (p.text, p.canvas()),
                (p.text, p.cue()),
                (p.text, p.selected_hover()),
                (p.text, p.input_selection()),
                (p.muted, p.panel),
                (p.muted, p.canvas()),
                (p.muted, p.selected_hover()),
                (p.accent_text(), p.selected_hover()),
                (p.playhead, p.warning_bg()),
                (p.danger, p.danger_bg()),
                (p.on_accent, p.accent),
                (p.on_accent, mix(p.accent, p.panel, 8)),
                (p.on_accent, mix(p.accent, p.panel, 14)),
            ];
            for (foreground, background) in pairs.into_iter().chain((0..4).flat_map(|i| {
                let tone = p.tab_group(i);
                [
                    (p.panel, tone),
                    (p.text, mix(p.panel, tone, 16)),
                    (mix(tone, p.text, 45), mix(p.panel, tone, 18)),
                ]
            })) {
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
