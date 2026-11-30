use std::borrow::Cow;
use std::path::Path;

use gpui::{
    AnyElement, AssetSource, Context, Div, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Result, SharedString, Styled, WeakEntity, Window, div, prelude::FluentBuilder,
    px, rgb,
};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::{Icon, Sizable, TITLE_BAR_HEIGHT, TitleBar};

use super::theme::palette;
use super::{Editor, Open, Redo, Save, Tab, Undo, button_label};
use crate::formats::Format;
use crate::matroska::SubtitleFormat;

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

fn menu_trigger(
    id: &'static str,
    label: &'static str,
    build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> Div {
    div()
        .flex_none()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .child(
            Button::new(id)
                .small()
                .ghost()
                .label(label)
                .dropdown_menu(build),
        )
}

fn menu_item(
    target: &WeakEntity<Editor>,
    label: impl Into<SharedString>,
    run: impl Fn(&mut Editor, &mut Window, &mut Context<Editor>) + 'static,
) -> PopupMenuItem {
    let target = target.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = target.update(cx, |editor, cx| run(editor, window, cx));
    })
}

impl Editor {
    pub(super) fn window_bar(&self, client: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let settings_color = if self.settings_open {
            p.accent_text()
        } else {
            p.text
        };
        let editor = cx.entity().downgrade();
        let file = editor.clone();
        let edit_focus = self.focus.clone();
        let project = editor.clone();
        let tracks = self.info.as_ref().map(|info| info.subtitles.clone());
        let selected_track = self.embedded.as_ref().map(|track| track.index);
        let embedded = self.embedded.is_some();
        let can_render =
            self.info.as_ref().is_some_and(|info| info.video) && !self.project.cues.is_empty();
        let title = self.embedded.as_ref().map_or_else(
            || {
                self.path
                    .as_deref()
                    .and_then(Path::file_stem)
                    .and_then(|name| name.to_str())
                    .unwrap_or("Untitled")
                    .to_owned()
            },
            |track| {
                format!(
                    "{} · Track {}",
                    track
                        .path
                        .file_name()
                        .unwrap_or(track.path.as_os_str())
                        .to_string_lossy(),
                    track.index
                )
            },
        );
        let contents = div()
            .w_full()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(16.0))
            .pr(px(12.0))
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Etherisub"),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(1.0))
                    .child(menu_trigger(
                        "main-file",
                        "File",
                        move |menu, window, cx| {
                            let export = file.clone();
                            menu.item(
                                menu_item(&file, "Open media…", |this, window, cx| {
                                    this.open_dialog(Open::Media, window, cx);
                                })
                                .icon(icon("folder-open")),
                            )
                            .item(
                                menu_item(
                                    &file,
                                    "Open subtitles or project…",
                                    |this, window, cx| {
                                        this.open_dialog(Open::Project, window, cx);
                                    },
                                )
                                .icon(icon("file-text")),
                            )
                            .separator()
                            .item(
                                menu_item(
                                    &file,
                                    if embedded {
                                        "Save track"
                                    } else {
                                        "Save project"
                                    },
                                    |this, window, cx| {
                                        this.save(Save::Project, window, cx);
                                    },
                                )
                                .icon(icon("device-floppy")),
                            )
                            .submenu(
                                "Export",
                                window,
                                cx,
                                move |menu, _, _| export_menu(menu, &export, embedded, can_render),
                            )
                        },
                    ))
                    .child(menu_trigger("main-edit", "Edit", move |menu, _, _| {
                        menu.action_context(edit_focus.clone())
                            .menu("Undo", Box::new(Undo))
                            .menu("Redo", Box::new(Redo))
                    }))
                    .child(menu_trigger(
                        "main-project",
                        "Project",
                        move |mut menu, window, cx| {
                            menu = menu.item(
                                menu_item(&project, "Add cue", Editor::add_cue).icon(icon("plus")),
                            );
                            if let Some(tracks) =
                                tracks.as_ref().filter(|tracks| !tracks.is_empty())
                            {
                                let target = project.clone();
                                let tracks = tracks.clone();
                                menu = menu.submenu(
                                    "Subtitle tracks",
                                    window,
                                    cx,
                                    move |mut menu, _, _| {
                                        for track in &tracks {
                                            let name = track.label();
                                            let glyph = if selected_track == Some(track.index) {
                                                "check"
                                            } else {
                                                "file-text"
                                            };
                                            let track = track.clone();
                                            menu = menu.item(
                                                menu_item(
                                                    &target,
                                                    name,
                                                    move |this, window, cx| {
                                                        this.confirm_open_track(
                                                            track.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )
                                                .icon(icon(glyph)),
                                            );
                                        }
                                        menu
                                    },
                                );
                            }
                            menu
                        },
                    ))
                    .child(menu_trigger("main-view", "View", move |menu, _, _| {
                        menu.item(menu_item(&editor, "Timeline", |this, window, cx| {
                            this.show_tab(Tab::Timeline, window, cx)
                        }))
                        .item(menu_item(&editor, "Cue list", |this, window, cx| {
                            this.show_tab(Tab::Cues, window, cx)
                        }))
                        .separator()
                        .item(menu_item(
                            &editor,
                            "Fit timeline",
                            |this, window, cx| this.toggle_timeline_fit(window, cx),
                        ))
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .text_color(rgb(p.muted))
                    .text_size(px(12.0))
                    .child(div().min_w_0().truncate().child(title))
                    .when(self.dirty, |name| {
                        name.child(
                            div()
                                .size(px(6.0))
                                .flex_none()
                                .rounded_full()
                                .bg(rgb(p.accent)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .child(
                        Button::new("settings")
                            .small()
                            .ghost()
                            .icon(icon("adjustments").text_color(rgb(settings_color)))
                            .child(button_label("Settings", settings_color))
                            .when(self.settings_open, |button| {
                                button.custom(
                                    ButtonCustomVariant::new(cx)
                                        .color(rgb(p.selected()).into())
                                        .foreground(rgb(settings_color).into())
                                        .hover(rgb(p.selected_hover()).into())
                                        .active(rgb(p.selected_hover()).into()),
                                )
                            })
                            .on_click(cx.listener(|editor, _, window, cx| {
                                editor.toggle_settings(window, cx);
                            })),
                    ),
            );
        if client {
            TitleBar::new().child(contents).into_any_element()
        } else {
            div()
                .h(TITLE_BAR_HEIGHT)
                .flex_none()
                .pl(px(12.0))
                .bg(rgb(p.panel))
                .border_b_1()
                .border_color(rgb(p.line))
                .child(contents)
                .into_any_element()
        }
    }
}

fn export_menu(
    mut menu: PopupMenu,
    target: &WeakEntity<Editor>,
    embedded: bool,
    can_render: bool,
) -> PopupMenu {
    for (label, format) in [
        ("Project (.ether)", Format::Project),
        ("SubRip (.srt)", Format::Srt),
        ("WebVTT (.vtt)", Format::Vtt),
        ("Advanced SubStation Alpha (.ass)", Format::Ass),
    ] {
        menu = menu.item(menu_item(target, label, move |this, window, cx| {
            this.save(Save::Export(format), window, cx);
        }));
    }
    if embedded {
        menu = menu.separator();
        for format in [
            SubtitleFormat::Ass,
            SubtitleFormat::Srt,
            SubtitleFormat::Vtt,
        ] {
            menu = menu.item(menu_item(
                target,
                format!("Save in MKV as {}", format.label()),
                move |this, window, cx| {
                    this.save_track(Some(format), window, cx);
                },
            ));
        }
    }
    if can_render {
        menu = menu.separator().item(
            menu_item(target, "Render video…", |this, window, cx| {
                this.focus.focus(window);
                this.render_settings_open = true;
                cx.notify();
            })
            .icon(icon("video")),
        );
    }
    menu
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
