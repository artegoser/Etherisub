use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use gpui_component::{Root, Sizable, TitleBar};
use serde::{Deserialize, Serialize};

use super::theme::{Appearance, Palette, palette};
use super::{APP_ID, Editor, icon};

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Settings {
    theme: Appearance,
}

fn config_dir() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        env::var_os("APPDATA").map(PathBuf::from)
    } else {
        let home = env::var_os("HOME").map(PathBuf::from);
        if cfg!(target_os = "macos") {
            home.map(|home| home.join("Library/Application Support"))
        } else {
            env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .or_else(|| home.map(|home| home.join(".config")))
        }
    }
}

fn settings_path() -> Option<PathBuf> {
    Some(config_dir()?.join("etherisub").join("settings.json"))
}

pub(super) fn load_theme() -> Appearance {
    settings_path()
        .as_deref()
        .map(read_theme)
        .unwrap_or_default()
}

fn read_theme(path: &Path) -> Appearance {
    fs::read(path)
        .ok()
        .and_then(|contents| serde_json::from_slice::<Settings>(&contents).ok())
        .unwrap_or_default()
        .theme
}

fn save_theme(path: &Path, theme: Appearance) -> Result<()> {
    let directory = path.parent().context("Find settings directory")?;
    fs::create_dir_all(directory).context("Create settings directory")?;
    let mut file = tempfile::NamedTempFile::new_in(directory).context("Create settings file")?;
    serde_json::to_writer_pretty(&mut file, &Settings { theme }).context("Write settings")?;
    file.persist(path).context("Replace settings file")?;
    Ok(())
}

impl Editor {
    pub(super) fn open_settings(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.settings_window
            && handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }

        let display_id = window.display(cx).map(|display| display.id());
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("Etherisub Settings".into()),
                ..Default::default()
            }),
            display_id,
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                display_id,
                size(px(460.0), px(640.0)),
                cx,
            ))),
            window_min_size: Some(size(px(360.0), px(600.0))),
            app_id: Some(APP_ID.into()),
            window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
            ..Default::default()
        };
        match cx.open_window(options, |window, cx| {
            let settings = cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window);
                SettingsView { focus, error: None }
            });
            cx.new(|cx| Root::new(settings, window, cx))
        }) {
            Ok(handle) => self.settings_window = Some(handle),
            Err(error) => self.report(format!("Couldn’t open Settings. {error:#}."), cx),
        }
    }
}

struct SettingsView {
    focus: FocusHandle,
    error: Option<String>,
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let client_title_bar = cfg!(target_os = "linux")
            && matches!(window.window_decorations(), Decorations::Client { .. });
        let current = Appearance::active(cx);
        let p = palette(cx);
        div()
            .id("settings-view")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.panel))
            .text_size(px(13.0))
            .line_height(px(18.0))
            .track_focus(&self.focus)
            .tab_group()
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                    cx.stop_propagation();
                }
            })
            .when(client_title_bar, |view| {
                view.child(
                    TitleBar::new().child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Etherisub Settings"),
                    ),
                )
            })
            .child(
                div()
                    .id("appearance-preferences")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(22.0))
                    .py(px(16.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(22.0))
                                            .line_height(px(28.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("Appearance"),
                                    )
                                    .child(div().text_color(rgb(p.muted)).child(
                                        "Choose a theme. Your choice is saved automatically.",
                                    )),
                            )
                            .children(self.error.as_ref().map(|message| {
                                div().text_color(rgb(p.danger)).child(message.clone())
                            }))
                            .children([("Dark themes", true), ("Light themes", false)].map(
                                |(label, dark)| {
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .text_color(rgb(p.muted))
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .mb(px(2.0))
                                                .child(label),
                                        )
                                        .children(
                                            Appearance::ALL
                                                .into_iter()
                                                .filter(|theme| theme.is_dark() == dark)
                                                .map(|theme| {
                                                    Self::theme_option(
                                                        theme,
                                                        current == theme,
                                                        p,
                                                        cx,
                                                    )
                                                }),
                                        )
                                },
                            )),
                    ),
            )
    }
}

impl SettingsView {
    fn select_theme(&mut self, choice: Appearance, cx: &mut Context<Self>) {
        if choice == Appearance::active(cx) {
            self.error = None;
            cx.notify();
            return;
        }
        let result = settings_path()
            .context("No settings directory is available")
            .and_then(|path| save_theme(&path, choice));
        match result {
            Ok(()) => {
                choice.apply(cx);
                self.error = None;
            }
            Err(error) => {
                self.error = Some(format!("Couldn’t save the theme. {error:#}."));
            }
        }
        cx.notify();
    }

    fn theme_option(
        theme: Appearance,
        selected: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let background = if selected { p.selected() } else { p.panel };
        let hover = if selected {
            p.selected_hover()
        } else {
            p.field
        };
        let border = if selected { p.accent } else { p.line };
        div()
            .id(("appearance", theme as usize))
            .tab_index(0)
            .flex()
            .items_center()
            .gap(px(10.0))
            .w_full()
            .min_h(px(46.0))
            .px(px(10.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(rgb(border))
            .bg(rgb(background))
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(hover)))
            .active(move |style| style.bg(rgb(p.selected_hover())))
            .focus(move |style| {
                style
                    .border_color(rgb(p.accent))
                    .bg(rgb(p.selected_hover()))
            })
            .child(theme_swatch(theme.palette()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(theme.name()))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(16.0))
                            .text_color(rgb(p.muted))
                            .child(theme.description()),
                    ),
            )
            .when(selected, |row| {
                row.child(icon("check").small().flex_none().text_color(rgb(p.accent)))
            })
            .on_click(cx.listener(move |settings, _, _, cx| {
                settings.select_theme(theme, cx);
            }))
    }
}

fn theme_swatch(sample: Palette) -> Div {
    div()
        .size(px(31.0))
        .flex_none()
        .rounded(px(5.0))
        .border_1()
        .border_color(rgb(sample.line))
        .bg(rgb(sample.base))
        .flex()
        .flex_col()
        .justify_between()
        .p(px(6.0))
        .child(
            div()
                .h(px(3.0))
                .w_full()
                .rounded_full()
                .bg(rgb(sample.muted)),
        )
        .child(
            div()
                .h(px(3.0))
                .w(px(12.0))
                .rounded_full()
                .bg(rgb(sample.accent)),
        )
}

#[cfg(test)]
mod tests {
    use super::{Appearance, read_theme, save_theme};
    use std::fs;

    #[test]
    fn theme_preference_survives_replacing_the_settings_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("etherisub/settings.json");
        assert_eq!(read_theme(&path), Appearance::DarkModern);

        for theme in Appearance::ALL {
            save_theme(&path, theme).unwrap();
            assert_eq!(read_theme(&path), theme);
        }

        fs::write(&path, br#"{"theme":"dark"}"#).unwrap();
        assert_eq!(read_theme(&path), Appearance::DarkModern);
        fs::write(&path, br#"{"theme":"solarized_light"}"#).unwrap();
        assert_eq!(read_theme(&path), Appearance::SolarizedLight);

        fs::write(&path, br#"{"theme":"unknown"}"#).unwrap();
        assert_eq!(read_theme(&path), Appearance::DarkModern);
        fs::write(&path, b"{").unwrap();
        assert_eq!(read_theme(&path), Appearance::DarkModern);
    }
}
