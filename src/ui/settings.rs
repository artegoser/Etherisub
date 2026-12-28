mod custom_theme;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::{Disableable, Root, Sizable};
use serde::{Deserialize, Serialize};

use super::mcp::Session;
use super::scrolling::{ScrollThumb, WheelScroll};
use super::theme::{Appearance, Palette, Radii, ThemeStyle, palette, radii};
use super::window_chrome::{client_frame, client_title_bar, round_surface, window_corners};
use super::{APP_ID, Editor, button_label, icon};
use crate::mcp::agents::{Agent, Registration};
use custom_theme::ThemeDraft;

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Settings {
    theme: ThemeSelection,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    custom_themes: Vec<CustomTheme>,
    snap_grid_inset: Option<u8>,
    embedded_fonts_workflow: bool,
    pub(super) mcp_on_startup: bool,
    pub(super) remove_unused_styles_on_import: bool,
    pub(super) classic_sync: bool,
    pub(super) percent: std::collections::BTreeSet<super::number_input::Length>,
    #[serde(deserialize_with = "read_library")]
    pub(super) library: crate::model::StyleLibrary,
}

fn read_library<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<crate::model::StyleLibrary, D::Error> {
    use crate::model::{StyleLibrary, track_tools::CueStyle};
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Library(StyleLibrary),
        Flat(std::collections::BTreeMap<String, CueStyle>),
    }
    Ok(match Stored::deserialize(deserializer)? {
        Stored::Library(library) => library,
        Stored::Flat(styles) => StyleLibrary {
            styles,
            ..Default::default()
        },
    })
}

impl Global for Settings {}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeSelection::default(),
            custom_themes: Vec::new(),
            snap_grid_inset: Some(5),
            embedded_fonts_workflow: false,
            mcp_on_startup: false,
            remove_unused_styles_on_import: false,
            classic_sync: false,
            percent: Default::default(),
            library: Default::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
enum ThemeSelection {
    BuiltIn(Appearance),
    Custom { custom: u64 },
}

impl Default for ThemeSelection {
    fn default() -> Self {
        Self::BuiltIn(Appearance::default())
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct CustomTheme {
    id: u64,
    name: String,
    style: ThemeStyle,
}

impl Settings {
    fn persist(&self) -> Result<()> {
        let path = settings_path().context("No settings directory is available")?;
        save_settings(&path, self)
    }

    pub(super) fn embedded_fonts_workflow(&self) -> bool {
        self.embedded_fonts_workflow
    }

    pub(super) fn snap_grid_inset(&self) -> Option<f32> {
        self.snap_grid_inset
            .map(|inset| f32::from(inset.min(49)) / 100.0)
    }

    fn custom(&self, id: u64) -> Option<&CustomTheme> {
        self.custom_themes.iter().find(|theme| theme.id == id)
    }

    fn style(&self) -> ThemeStyle {
        match self.theme {
            ThemeSelection::BuiltIn(preset) => preset.style(),
            ThemeSelection::Custom { custom } => self
                .custom(custom)
                .map_or_else(|| Appearance::default().style(), |theme| theme.style),
        }
    }
}

pub(crate) fn config_dir() -> Option<PathBuf> {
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

pub(super) fn load() -> Settings {
    settings_path()
        .as_deref()
        .map(read_settings)
        .unwrap_or_default()
}

pub(super) fn init(settings: Settings, cx: &mut App) {
    settings.style().apply(cx);
    cx.set_global(settings);
}

fn read_settings(path: &Path) -> Settings {
    let mut settings: Settings = fs::read(path)
        .ok()
        .and_then(|contents| serde_json::from_slice(&contents).ok())
        .unwrap_or_default();
    if let ThemeSelection::Custom { custom } = settings.theme
        && settings.custom(custom).is_none()
    {
        settings.theme = ThemeSelection::default();
    }
    settings
}

fn save_settings(path: &Path, settings: &Settings) -> Result<()> {
    let directory = path.parent().context("Find settings directory")?;
    fs::create_dir_all(directory).context("Create settings directory")?;
    let mut file = tempfile::NamedTempFile::new_in(directory).context("Create settings file")?;
    serde_json::to_writer_pretty(&mut file, settings).context("Write settings")?;
    file.persist(path).context("Replace settings file")?;
    Ok(())
}

impl Editor {
    pub(super) fn update_preferences(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Settings),
    ) -> bool {
        let mut settings = cx.global::<Settings>().clone();
        edit(&mut settings);
        if let Err(error) = settings.persist() {
            self.report(error, cx);
            return false;
        }
        cx.set_global(settings);
        cx.notify();
        true
    }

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
                cx.observe_window_activation(window, |view: &mut SettingsView, window, cx| {
                    if !window.is_window_active() {
                        view.finish_radius_scrub(cx);
                        view.wheel_scroll.cancel();
                        view.scroll_thumb.cancel();
                    }
                })
                .detach();
                SettingsView {
                    focus,
                    error: None,
                    saving: false,
                    agents: Agent::installed()
                        .into_iter()
                        .map(|agent| {
                            let status = agent.registration();
                            (agent, status)
                        })
                        .collect(),
                    registering: None,
                    feedback: None,
                    draft: None,
                    scroll: ScrollHandle::new(),
                    scroll_thumb: ScrollThumb::default(),
                    wheel_scroll: WheelScroll::default(),
                }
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
    saving: bool,
    agents: Vec<(Agent, Registration)>,
    registering: Option<usize>,
    feedback: Option<(String, bool)>,
    draft: Option<ThemeDraft>,
    scroll: ScrollHandle,
    scroll_thumb: ScrollThumb,
    wheel_scroll: WheelScroll,
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let show_title_bar = cfg!(target_os = "linux")
            && matches!(window.window_decorations(), Decorations::Client { .. });
        let p = palette(cx);
        let corners = window_corners(window, cx);
        round_surface(div(), corners)
            .id("settings-view")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.panel))
            .text_size(px(13.0))
            .line_height(px(18.0))
            .track_focus(&self.focus)
            .tab_group()
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if view.draft.is_some() {
                        view.cancel_edit(window, cx);
                    } else {
                        window.remove_window();
                    }
                    cx.stop_propagation();
                }
            }))
            .capture_any_mouse_up(cx.listener(|view, event: &MouseUpEvent, _, cx| {
                if event.button == MouseButton::Left {
                    view.finish_radius_scrub(cx);
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.finish_radius_scrub(cx);
                }),
            )
            .when(show_title_bar, |view| {
                view.child(client_title_bar(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Etherisub Settings"),
                    corners,
                    window,
                    cx,
                    |window, _| window.remove_window(),
                ))
            })
            .child(if let Some(draft) = self.draft.as_ref() {
                self.theme_editor(draft, p, cx).into_any_element()
            } else {
                self.theme_list(p, corners.bottom_right, cx)
                    .into_any_element()
            })
            .children(client_frame(window, corners, cx))
            .child(super::number_input::capture(
                cx.entity().downgrade(),
                self.scrubbing_radius(),
                Self::radius_drag,
                Self::apply_radius_scrub,
                Self::finish_radius_scrub,
            ))
    }
}

impl SettingsView {
    fn agent_options(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        theme_group("Local agents · MCP", p)
            .border_y_1()
            .border_color(rgb(p.line))
            .py(px(12.0))
            .gap(px(8.0))
            .child(
                Checkbox::new("agent-access")
                    .label("Allow access now")
                    .checked(Session::enabled(cx))
                    .on_click(cx.listener(|view, enabled, _, cx| {
                        view.feedback = Session::set(*enabled, cx)
                            .err()
                            .map(|e| (format!("Couldn’t change access. {e:#}"), true));
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("agent-startup")
                    .label("Allow access automatically on startup")
                    .checked(cx.global::<Settings>().mcp_on_startup)
                    .disabled(self.saving)
                    .on_click(cx.listener(|view, enabled, _, cx| {
                        let mut settings = cx.global::<Settings>().clone();
                        settings.mcp_on_startup = *enabled;
                        view.feedback = match settings.persist() {
                            Ok(()) => {
                                cx.set_global(settings);
                                Session::set(*enabled, cx)
                                    .err()
                                    .map(|e| (format!("Couldn’t change access. {e:#}"), true))
                            }
                            Err(e) => Some((format!("Couldn’t save startup setting. {e:#}"), true)),
                        };
                        cx.notify();
                    })),
            )
            .child(div().text_color(rgb(p.muted)).child(
                "Local agents can read video and audio and edit subtitles in the open project.",
            ))
            .when(self.agents.is_empty(), |d| {
                d.child(
                    div()
                        .text_color(rgb(p.muted))
                        .child("No supported agents found. Run etherisub mcp for manual setup."),
                )
            })
            .children(
                self.agents
                    .iter()
                    .enumerate()
                    .map(|(index, (agent, status))| {
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(agent.name())
                            .child(
                                Button::new(("add-agent", index))
                                    .small()
                                    .outline()
                                    .disabled(
                                        self.registering.is_some()
                                            || *status == Registration::Current,
                                    )
                                    .child(button_label(
                                        match (status, self.registering == Some(index)) {
                                            (Registration::Add, false) => "Add MCP",
                                            (Registration::Add, true) => "Adding…",
                                            (Registration::Update(_), false) => "Update MCP",
                                            (Registration::Update(_), true) => "Updating…",
                                            (Registration::Current, _) => "Up to date",
                                            (Registration::Unavailable, _) => "Check MCP",
                                        },
                                        p.text,
                                    ))
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.register_agent(index, window, cx)
                                    })),
                            )
                    }),
            )
            .children(self.feedback.as_ref().map(|(text, failed)| {
                div()
                    .text_color(rgb(if *failed { p.danger } else { p.text }))
                    .child(text.clone())
            }))
    }

    fn register_agent(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        let (agent, status) = self.agents[index].clone();
        let updating = matches!(status, Registration::Update(_));
        let name = agent.name();
        self.registering = Some(index);
        self.feedback = None;
        let task = cx.background_spawn(async move {
            let result = agent.register(&status);
            (agent.registration(), result)
        });
        cx.spawn_in(window, async move |view, cx| {
            let (status, result) = task.await;
            let _ = view.update(cx, |view, cx| {
                view.agents[index].1 = status;
                view.registering = None;
                view.feedback = Some(match result {
                    Ok(()) if updating => {
                        (format!("Path updated. Restart {name} to apply."), false)
                    }
                    Ok(()) => (
                        format!("Added to {name}. Restart the agent to load Etherisub."),
                        false,
                    ),
                    Err(error) => (format!("{name} MCP. {error:#}"), true),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn theme_list(&self, p: Palette, corner: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = cx.global::<Settings>().clone();
        let is_custom = matches!(settings.theme, ThemeSelection::Custom { .. });
        let content = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.snap_grid_options(&settings, p, cx))
            .child(
                Checkbox::new("remove-unused-styles-on-import")
                    .label("Remove unused styles on subtitle import")
                    .checked(settings.remove_unused_styles_on_import)
                    .disabled(self.saving)
                    .on_click(cx.listener(|view, enabled, window, cx| {
                        let mut settings = cx.global::<Settings>().clone();
                        settings.remove_unused_styles_on_import = *enabled;
                        view.commit_settings(settings, false, window, cx);
                    })),
            )
            .child(
                Checkbox::new("embedded-fonts-workflow")
                    .label("Embedded fonts workflow")
                    .checked(settings.embedded_fonts_workflow)
                    .disabled(self.saving)
                    .on_click(cx.listener(|view, enabled, window, cx| {
                        let mut settings = cx.global::<Settings>().clone();
                        settings.embedded_fonts_workflow = *enabled;
                        view.commit_settings(settings, false, window, cx);
                    })),
            )
            .child(self.agent_options(p, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(22.0))
                            .line_height(px(28.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Appearance"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                Button::new("customize-theme")
                                    .small()
                                    .child(button_label(
                                        if is_custom {
                                            "Edit theme…"
                                        } else {
                                            "Customize…"
                                        },
                                        p.text,
                                    ))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.begin_edit(false, window, cx);
                                    })),
                            )
                            .when(is_custom, |actions| {
                                actions.child(
                                    Button::new("duplicate-theme")
                                        .small()
                                        .ghost()
                                        .icon(icon("copy").text_color(rgb(p.text)))
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.begin_edit(true, window, cx);
                                        })),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .text_color(rgb(p.muted))
                    .child("Choose a theme or customize a copy."),
            )
            .children(
                self.error
                    .as_ref()
                    .map(|message| div().text_color(rgb(p.danger)).child(message.clone())),
            )
            .when(!settings.custom_themes.is_empty(), |body| {
                body.child(theme_group("Custom themes", p).children(
                    settings.custom_themes.iter().map(|theme| {
                        let choice = ThemeSelection::Custom { custom: theme.id };
                        Self::theme_option(
                            choice,
                            theme.name.clone().into(),
                            if theme.style.dark { "Dark" } else { "Light" },
                            theme.style,
                            settings.theme == choice,
                            cx,
                        )
                    }),
                ))
            })
            .children(
                [("Dark themes", true), ("Light themes", false)].map(|(label, dark)| {
                    theme_group(label, p).children(
                        Appearance::ALL
                            .into_iter()
                            .filter(|theme| theme.is_dark() == dark)
                            .map(|theme| {
                                let choice = ThemeSelection::BuiltIn(theme);
                                Self::theme_option(
                                    choice,
                                    theme.name().into(),
                                    theme.description(),
                                    theme.style(),
                                    settings.theme == choice,
                                    cx,
                                )
                            }),
                    )
                }),
            );
        self.scroll_pane("appearance-preferences", content, corner, cx)
    }

    fn scroll_pane(
        &self,
        id: &'static str,
        content: impl IntoElement,
        corner: Pixels,
        cx: &Context<Self>,
    ) -> Div {
        let wheel = self.wheel_scroll.clone();
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                self.wheel_scroll
                    .scrollable(self.scroll.clone(), cx.entity_id(), |_| {}),
            )
            .child(
                div()
                    .id(id)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(px(22.0))
                    .py(px(16.0))
                    .child(content),
            )
            .child(
                self.scroll_thumb
                    .vertical(self.scroll.clone(), cx.entity_id(), move |_| wheel.cancel())
                    .top(px(4.0))
                    .bottom(corner.max(px(4.0)))
                    .right(px(1.0))
                    .h_auto(),
            )
    }

    fn reset_theme_scroll(&self) {
        self.wheel_scroll.cancel();
        self.scroll_thumb.cancel();
        self.scroll.set_offset(Point::default());
    }

    fn commit_settings(
        &mut self,
        settings: Settings,
        close_draft: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving {
            return;
        }
        self.saving = true;
        self.error = None;
        let task = cx.background_spawn(async move {
            let result = settings.persist();
            (settings, result)
        });
        cx.spawn_in(window, async move |view, cx| {
            let (settings, result) = task.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.saving = false;
                match result {
                    Ok(()) => {
                        settings.style().apply(cx);
                        cx.set_global(settings);
                        if close_draft {
                            view.cancel_edit(window, cx);
                        }
                    }
                    Err(error) => view.error = Some(format!("Couldn’t save settings. {error:#}.")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn select_theme(&mut self, choice: ThemeSelection, window: &Window, cx: &mut Context<Self>) {
        let mut settings = cx.global::<Settings>().clone();
        if settings.theme != choice {
            settings.theme = choice;
            self.commit_settings(settings, false, window, cx);
        }
    }

    fn snap_grid_options(&self, settings: &Settings, p: Palette, cx: &mut Context<Self>) -> Div {
        theme_group("Canvas snap grid inset", p)
            .border_b_1()
            .border_color(rgb(p.line))
            .pb(px(12.0))
            .child(
                div().flex().flex_wrap().gap(px(4.0)).children(
                    [None, Some(0), Some(5), Some(10), Some(15), Some(20)]
                        .into_iter()
                        .enumerate()
                        .map(|(index, inset)| {
                            let selected = settings.snap_grid_inset == inset;
                            let label =
                                inset.map_or_else(|| "Off".into(), |inset| format!("{inset}%"));
                            Button::new(("snap-grid-inset", index))
                                .small()
                                .when_else(
                                    selected,
                                    |button| button.primary(),
                                    |button| button.outline(),
                                )
                                .child(button_label(
                                    label,
                                    if selected { p.on_accent } else { p.text },
                                ))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    let mut settings = cx.global::<Settings>().clone();
                                    if settings.snap_grid_inset != inset {
                                        settings.snap_grid_inset = inset;
                                        view.commit_settings(settings, false, window, cx);
                                    }
                                }))
                        }),
                ),
            )
    }

    fn theme_option(
        choice: ThemeSelection,
        name: SharedString,
        description: &'static str,
        sample: ThemeStyle,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = palette(cx);
        let id = match choice {
            ThemeSelection::BuiltIn(theme) => ("appearance-preset", theme as u64),
            ThemeSelection::Custom { custom } => ("appearance-custom", custom),
        };
        let background = if selected { p.selected() } else { p.panel };
        let hover = if selected {
            p.selected_hover()
        } else {
            p.field
        };
        let border = if selected { p.accent } else { p.line };
        div()
            .id(id)
            .tab_index(0)
            .flex()
            .items_center()
            .gap(px(10.0))
            .w_full()
            .min_h(px(46.0))
            .px(px(10.0))
            .py(px(5.0))
            .rounded(radii(cx).control)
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
            .child(theme_swatch(sample))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(16.0))
                            .text_color(rgb(p.muted))
                            .child(description),
                    ),
            )
            .when(selected, |row| {
                row.child(icon("check").small().flex_none().text_color(rgb(p.accent)))
            })
            .on_click(cx.listener(move |settings, _, window, cx| {
                settings.select_theme(choice, window, cx);
            }))
    }
}

fn theme_group(label: &'static str, p: Palette) -> Div {
    div().flex().flex_col().gap(px(4.0)).child(
        div()
            .text_color(rgb(p.muted))
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .mb(px(2.0))
            .child(label),
    )
}

fn theme_swatch(sample: ThemeStyle) -> Div {
    let corner = Radii::new(px(f32::from(sample.radius))).compact;
    let sample = sample.palette;
    div()
        .size(px(31.0))
        .flex_none()
        .rounded(corner)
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
    use super::{Appearance, CustomTheme, Settings, ThemeSelection, read_settings, save_settings};
    use std::fs;

    #[test]
    fn mcp_startup_requires_a_saved_opt_in() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        assert!(!read_settings(&path).mcp_on_startup);
        fs::write(&path, r#"{"classic_sync":true}"#).unwrap();
        let mut settings = read_settings(&path);
        assert!(!settings.mcp_on_startup);
        for enabled in [true, false] {
            settings.mcp_on_startup = enabled;
            save_settings(&path, &settings).unwrap();
            settings = read_settings(&path);
            assert_eq!(settings.mcp_on_startup, enabled);
            assert!(settings.classic_sync);
        }
        assert!(save_settings(&path.join("nested"), &settings).is_err());
    }

    #[test]
    fn built_in_and_custom_theme_preferences_round_trip() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("etherisub/settings.json");
        let mut settings = Settings::default();
        assert_eq!(read_settings(&path).theme, settings.theme);

        for theme in Appearance::ALL {
            settings.theme = ThemeSelection::BuiltIn(theme);
            save_settings(&path, &settings).unwrap();
            assert_eq!(read_settings(&path).theme, settings.theme);
        }

        let mut style = Appearance::Nord.style();
        style.radius = 0;
        style.palette.accent = 0x28715a;
        settings.custom_themes.push(CustomTheme {
            id: 1,
            name: "Custom".into(),
            style,
        });
        settings.theme = ThemeSelection::Custom { custom: 1 };
        save_settings(&path, &settings).unwrap();
        let restored = read_settings(&path);
        assert_eq!(restored.theme, settings.theme);
        assert_eq!(restored.style(), style);
        assert_eq!(restored.custom(1).unwrap().name, "Custom");

        settings.theme = ThemeSelection::Custom { custom: 2 };
        save_settings(&path, &settings).unwrap();
        let restored = read_settings(&path);
        assert_eq!(restored.theme, ThemeSelection::default());
        assert!(restored.custom(1).is_some());

        for contents in [
            br#"{"theme":"dark"}"#.as_slice(),
            br#"{"theme":"unknown"}"#,
            b"{",
        ] {
            fs::write(&path, contents).unwrap();
            assert_eq!(read_settings(&path).theme, ThemeSelection::default());
        }
    }
}
