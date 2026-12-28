use std::borrow::Cow;
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AssetSource, BorderStyle, Context, Corners, Decorations, DismissEvent, Div,
    Edges, Entity, Focusable, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    Result, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, canvas, div,
    prelude::FluentBuilder, px, quad, rgb, transparent_black,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::{ActiveTheme, Icon, IconName, IconNamed, Sizable, TITLE_BAR_HEIGHT};

use super::session::RecentProject;
use super::theme::{palette, radii};
use super::{Editor, Open, Redo, Save, Tab, Undo, button_label};
use crate::formats::Format;
use crate::subtitle_tracks::Container;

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
    (
        "etherisub-mark.svg",
        include_bytes!("../../assets/etherisub-mark.svg"),
    ),
    tabler!("icons/window-minimize.svg", "minus"),
    tabler!("icons/window-maximize.svg", "square"),
    tabler!("icons/window-restore.svg", "squares"),
    tabler!("icons/window-close.svg", "x"),
    tabler!("icons/close.svg", "x"),
    tabler!("icons/chevron-down.svg", "chevron-down"),
    tabler!("icons/chevron-right.svg", "chevron-right"),
    tabler!("icons/check.svg", "check"),
    tabler!("adjustments"),
    tabler!("alert-triangle"),
    tabler!("align-center"),
    tabler!("align-left"),
    tabler!("align-right"),
    tabler!("arrows-maximize"),
    tabler!("arrows-move"),
    tabler!("bold"),
    tabler!("chart-bar"),
    tabler!("chart-line"),
    tabler!("check"),
    tabler!("chevron-down"),
    tabler!("chevron-right"),
    tabler!("chevron-up"),
    tabler!("circle-dot"),
    tabler!("copy"),
    tabler!("device-floppy"),
    tabler!("download"),
    tabler!("ellipse"),
    tabler!("file-text"),
    tabler!("filter"),
    tabler!("folder-open"),
    tabler!("folder-plus"),
    tabler!("focus-2"),
    tabler!("italic"),
    tabler!("keyframe"),
    tabler!("keyframe-filled"),
    tabler!("layout-align-bottom"),
    tabler!("layout-align-middle"),
    tabler!("layout-align-top"),
    tabler!("layout-sidebar"),
    tabler!("letter-case"),
    tabler!("list-details"),
    tabler!("minus"),
    tabler!("pipette"),
    tabler!("player-pause"),
    tabler!("player-play"),
    tabler!("player-track-next"),
    tabler!("player-track-prev"),
    tabler!("plus"),
    tabler!("pointer"),
    tabler!("polygon"),
    tabler!("repeat"),
    tabler!("regex"),
    tabler!("replace"),
    tabler!("scissors"),
    tabler!("search"),
    tabler!("skip-gaps"),
    tabler!("space"),
    tabler!("square"),
    tabler!("squares"),
    tabler!("strikethrough"),
    tabler!("timeline"),
    tabler!("trash"),
    tabler!("triangle"),
    tabler!("typography"),
    tabler!("underline"),
    tabler!("video"),
    tabler!("wave-sine"),
    tabler!("x"),
    tabler!("zoom-in"),
    tabler!("zoom-out"),
];

pub(super) fn icon(name: &str) -> Icon {
    Icon::empty().path(format!("tabler/{name}.svg"))
}

pub(super) struct MainMenu {
    id: &'static str,
    popup: Entity<PopupMenu>,
    _dismiss: gpui::Subscription,
}

impl Editor {
    fn menu_trigger(
        &self,
        cx: &Context<Self>,
        id: &'static str,
        label: &'static str,
        build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> gpui::Stateful<Div> {
        let popup = self
            .main_menu
            .as_ref()
            .filter(|m| m.id == id)
            .map(|m| m.popup.clone());
        let build = Rc::new(build);
        let show = move |editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>| {
            let popup = PopupMenu::build(window, cx, |menu, window, cx| build(menu, window, cx));
            let dismiss = cx.subscribe_in(
                &popup,
                window,
                |editor, popup, _: &DismissEvent, window, cx| {
                    if popup.focus_handle(cx).contains_focused(window, cx) {
                        editor.focus.focus(window);
                    }
                    editor.main_menu = None;
                    cx.notify();
                },
            );
            popup.focus_handle(cx).focus(window);
            editor.main_menu = Some(MainMenu {
                id,
                popup,
                _dismiss: dismiss,
            });
            cx.notify();
        };
        let hover = show.clone();
        div()
            .id(id)
            .flex_none()
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_hover(cx.listener(move |editor, entered: &bool, window, cx| {
                if *entered && editor.main_menu.as_ref().is_some_and(|m| m.id != id) {
                    hover(editor, window, cx);
                }
            }))
            .child(
                Popover::new(id)
                    .appearance(false)
                    .overlay_closable(false)
                    // Opening on mouse-down can leave the inactive button looking pressed.
                    .trigger(
                        Button::new((id, usize::from(popup.is_some())))
                            .small()
                            .ghost()
                            .label(label),
                    )
                    .open(popup.is_some())
                    .on_open_change(cx.listener(move |editor, open, window, cx| {
                        if *open {
                            show(editor, window, cx);
                        } else {
                            editor.main_menu = None;
                            cx.notify();
                        }
                    }))
                    .children(popup),
            )
    }
}

pub(super) fn menu_item(
    target: &WeakEntity<Editor>,
    label: impl Into<SharedString>,
    run: impl Fn(&mut Editor, &mut Window, &mut Context<Editor>) + 'static,
) -> PopupMenuItem {
    let target = target.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = target.update(cx, |editor, cx| run(editor, window, cx));
    })
}

fn recent_project_menu(
    mut menu: PopupMenu,
    editor: &WeakEntity<Editor>,
    projects: &[RecentProject],
    current: Option<&Path>,
) -> PopupMenu {
    for project in projects {
        let path = &project.path;
        let filename = path.file_name().unwrap_or(path.as_os_str());
        let label = if projects
            .iter()
            .any(|other| other.path != *path && other.path.file_name() == Some(filename))
        {
            format!(
                "{} ({})",
                filename.to_string_lossy(),
                path.parent().unwrap_or(path).display()
            )
        } else {
            filename.to_string_lossy().into_owned()
        };
        let active = current == Some(path.as_path());
        let path = path.clone();
        menu = menu.item(
            menu_item(editor, label, move |editor, window, cx| {
                if editor.document.path.as_ref() != Some(&path) {
                    editor.confirm_open_path(path.clone(), window, cx);
                }
            })
            .checked(active),
        );
    }
    menu
}

pub(super) fn window_corners(window: &Window, cx: &App) -> Corners<Pixels> {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return Corners::default();
    };
    if window.is_maximized() || window.is_fullscreen() {
        return Corners::default();
    }
    let radius = radii(cx).containing(px(6.0));
    let corner = |tiled: bool| if tiled { px(0.0) } else { radius };
    Corners {
        top_left: corner(tiling.top || tiling.left),
        top_right: corner(tiling.top || tiling.right),
        bottom_left: corner(tiling.bottom || tiling.left),
        bottom_right: corner(tiling.bottom || tiling.right),
    }
}

pub(super) fn round_surface<T: Styled>(surface: T, corners: Corners<Pixels>) -> T {
    surface
        .rounded_tl(corners.top_left)
        .rounded_tr(corners.top_right)
        .rounded_bl(corners.bottom_left)
        .rounded_br(corners.bottom_right)
}

pub(super) fn client_title_bar(
    contents: impl IntoElement,
    corners: Corners<Pixels>,
    window: &mut Window,
    cx: &mut App,
    close: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let dragging = window.use_state(cx, |_, _| Cell::new(false));
    let theme = cx.theme();
    let zoom_icon = if window.is_maximized() {
        IconName::WindowRestore
    } else {
        IconName::WindowMaximize
    };

    div()
        .id("title-bar")
        .h(TITLE_BAR_HEIGHT)
        .flex_none()
        .flex()
        .items_center()
        .pl(px(12.0))
        .border_b_1()
        .border_color(theme.title_bar_border)
        .bg(theme.title_bar)
        .rounded_tl(corners.top_left)
        .rounded_tr(corners.top_right)
        .on_mouse_down_out({
            let dragging = dragging.clone();
            move |_, _, cx| dragging.read(cx).set(false)
        })
        .on_mouse_down(MouseButton::Left, {
            let dragging = dragging.clone();
            move |_, _, cx| dragging.read(cx).set(true)
        })
        .on_mouse_up(MouseButton::Left, {
            let dragging = dragging.clone();
            move |_, _, cx| dragging.read(cx).set(false)
        })
        .on_mouse_move(move |_, window, cx| {
            if dragging.read(cx).replace(false) {
                window.start_window_move();
            }
        })
        .on_click(|event, window, _| {
            if event.click_count() == 2 {
                window.zoom_window();
            }
        })
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .items_center()
                .pl(if window.is_fullscreen() {
                    px(12.0)
                } else {
                    px(0.0)
                })
                .on_mouse_down(MouseButton::Right, |event, window, _| {
                    window.show_window_menu(event.position);
                })
                .child(contents),
        )
        .child(window_control(
            IconName::WindowMinimize,
            px(0.0),
            cx,
            |window, _| window.minimize_window(),
        ))
        .child(window_control(zoom_icon, px(0.0), cx, |window, _| {
            window.zoom_window()
        }))
        .child(window_control(
            IconName::WindowClose,
            corners.top_right,
            cx,
            close,
        ))
}

fn window_control(
    icon: IconName,
    corner: Pixels,
    cx: &App,
    action: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    const CLOSE_FILL: &str = "window-close-fill";
    let theme = cx.theme();
    let rounded = corner > px(0.0);
    let (hover, pressed, foreground) = if matches!(icon, IconName::WindowClose) {
        (theme.danger, theme.danger_active, theme.danger_foreground)
    } else {
        (
            theme.secondary_hover,
            theme.secondary_active,
            theme.secondary_foreground,
        )
    };
    let fill = move |color| if rounded { transparent_black() } else { color };
    div()
        .id(icon.clone().path())
        .w(TITLE_BAR_HEIGHT)
        .h_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.foreground)
        .hover(move |style| style.bg(fill(hover)).text_color(foreground))
        .active(move |style| style.bg(fill(pressed)).text_color(foreground))
        .when(rounded, |control| {
            // Inside the frame so the rounded window edge is only antialiased once.
            let border = px(1.0);
            control.relative().group(CLOSE_FILL).child(
                div()
                    .id(CLOSE_FILL)
                    .absolute()
                    .top(border)
                    .right(border)
                    .left_0()
                    .bottom_0()
                    .rounded_tr(corner - border)
                    .group_hover(CLOSE_FILL, move |style| style.bg(hover))
                    .group_active(CLOSE_FILL, move |style| style.bg(pressed)),
            )
        })
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            action(window, cx);
        })
        .child(Icon::new(icon).small())
}

pub(super) fn client_frame(
    window: &Window,
    corners: Corners<Pixels>,
    cx: &App,
) -> Option<impl IntoElement> {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return None;
    };
    let borders = Edges {
        top: px(if tiling.top { 0.0 } else { 1.0 }),
        right: px(if tiling.right { 0.0 } else { 1.0 }),
        bottom: px(if tiling.bottom { 0.0 } else { 1.0 }),
        left: px(if tiling.left { 0.0 } else { 1.0 }),
    };
    let color = rgb(palette(cx).line);
    Some(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                window.paint_quad(quad(
                    bounds,
                    corners,
                    transparent_black(),
                    borders,
                    color,
                    BorderStyle::Solid,
                ));
            },
        )
        .absolute()
        .size_full(),
    )
}

impl Editor {
    pub(super) fn window_bar(
        &self,
        client: bool,
        corners: Corners<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let editor = cx.entity().downgrade();
        let file = editor.clone();
        let edit_menu = cx.entity().downgrade();
        let edit_focus = self.focus.clone();
        let project = editor.clone();
        let embedded = self.document.embedded.is_some();
        let container = self
            .document
            .project
            .media
            .as_deref()
            .and_then(Container::from_path);
        let can_mux = self.playback.info.is_some()
            && self.media_job.is_none()
            && !self.document.project.cues.is_empty();
        let can_recover = self.recovery.available();
        let recent_projects = self.session.recent_projects().to_vec();
        let current_project = self.document.path.clone();
        let can_render = self.playback.info.as_ref().is_some_and(|info| info.video)
            && !self.document.project.cues.is_empty();
        let title = self
            .document
            .path
            .as_deref()
            .and_then(Path::file_stem)
            .map(|name| name.to_string_lossy().into_owned())
            .or_else(|| {
                self.document.embedded.as_ref().map(|track| {
                    let name = track
                        .path
                        .file_name()
                        .unwrap_or(track.path.as_os_str())
                        .to_string_lossy();
                    format!("{name} · Track {}", track.index)
                })
            })
            .unwrap_or_else(|| "Untitled".to_owned());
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
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_none()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(
                        Icon::empty()
                            .path("etherisub-mark.svg")
                            .size(px(21.0))
                            .text_color(rgb(p.text)),
                    )
                    .child("Etherisub"),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(1.0))
                    .child(
                        self.menu_trigger(cx, "main-file", "File", move |menu, window, cx| {
                            let export = file.clone();
                            let mut menu = menu.item(
                                menu_item(&file, "New project", Editor::confirm_new_project)
                                    .icon(icon("plus")),
                            );
                            for kind in [Open::Project, Open::Media, Open::Subtitles] {
                                menu = menu.item(
                                    menu_item(
                                        &file,
                                        format!("{}…", kind.label()),
                                        move |this, window, cx| this.open_dialog(kind, window, cx),
                                    )
                                    .icon(icon(kind.icon())),
                                );
                            }
                            let menu = if recent_projects.is_empty() {
                                menu.item(PopupMenuItem::new("Open Recent").disabled(true))
                            } else {
                                let target = file.clone();
                                let projects = recent_projects.clone();
                                let current = current_project.clone();
                                menu.submenu("Open Recent", window, cx, move |menu, _, _| {
                                    recent_project_menu(
                                        menu,
                                        &target,
                                        &projects,
                                        current.as_deref(),
                                    )
                                })
                            };
                            menu.when(can_recover, |menu| {
                                menu.item(menu_item(
                                    &file,
                                    "Recover unsaved work…",
                                    Editor::show_recovery,
                                ))
                            })
                            .separator()
                            .item(
                                menu_item(&file, "Save project", |this, window, cx| {
                                    this.save(Save::Project, window, cx);
                                })
                                .icon(icon("device-floppy")),
                            )
                            .item(
                                menu_item(&file, "Save project as…", |this, window, cx| {
                                    this.save(Save::ProjectAs, window, cx);
                                })
                                .icon(icon("device-floppy")),
                            )
                            .when(embedded, |menu| {
                                menu.separator().item(menu_item(
                                    &file,
                                    "Save embedded subtitle track",
                                    |this, window, cx| {
                                        this.save_track(None, window, cx);
                                    },
                                ))
                            })
                            .submenu("Export", window, cx, move |menu, _, _| {
                                export_menu(
                                    menu,
                                    &export,
                                    if embedded { container } else { None },
                                    can_render,
                                )
                            })
                            .when(can_mux, |menu| {
                                menu.item(menu_item(
                                    &file,
                                    "Export with embedded subtitles…",
                                    Editor::show_mux_options,
                                ))
                            })
                        }),
                    )
                    .child(
                        self.menu_trigger(cx, "main-edit", "Edit", move |menu, _, _| {
                            menu.action_context(edit_focus.clone())
                                .menu("Undo", Box::new(Undo))
                                .menu("Redo", Box::new(Redo))
                                .separator()
                                .item(menu_item(
                                    &edit_menu,
                                    "Toggle marker at playhead",
                                    |editor, _, cx| editor.toggle_marker(cx),
                                ))
                                .item(menu_item(
                                    &edit_menu,
                                    "Quantize selected cues to frames",
                                    |editor, window, cx| editor.quantize_cues(false, window, cx),
                                ))
                                .item(menu_item(
                                    &edit_menu,
                                    "Quantize project to frames",
                                    |editor, window, cx| editor.quantize_cues(true, window, cx),
                                ))
                                .separator()
                                .item(menu_item(
                                    &edit_menu,
                                    "Find / Replace…",
                                    Editor::open_cue_find,
                                ))
                        }),
                    )
                    .child(self.menu_trigger(
                        cx,
                        "main-project",
                        "Project",
                        move |mut menu, _, _| {
                            menu = menu
                                .item(
                                    menu_item(&project, "Add videos…", Editor::add_videos)
                                        .icon(icon("video")),
                                )
                                .item(
                                    menu_item(&project, "Style library…", Editor::open_styles)
                                        .icon(icon("squares")),
                                )
                                .separator()
                                .item(
                                    menu_item(&project, "Add cue", Editor::add_cue)
                                        .icon(icon("plus")),
                                )
                                .item(
                                    menu_item(
                                        &project,
                                        "Subtitle settings…",
                                        Editor::open_subtitle_settings,
                                    )
                                    .icon(icon("adjustments")),
                                )
                                .item(
                                    menu_item(&project, "Edit karaoke…", Editor::open_karaoke)
                                        .icon(icon("wave-sine")),
                                )
                                .item(
                                    menu_item(
                                        &project,
                                        "Edit ASS source…",
                                        Editor::open_ass_source,
                                    )
                                    .icon(icon("file-text")),
                                )
                                .item(menu_item(
                                    &project,
                                    "Check subtitles",
                                    Editor::review_cue_issues,
                                ))
                                .item(
                                    menu_item(&project, "Manual offset…", Editor::open_offset)
                                        .icon(icon("adjustments")),
                                )
                                .item(
                                    menu_item(&project, "Auto Sync…", Editor::open_auto_sync)
                                        .icon(icon("wave-sine")),
                                );
                            if let Some(container) = container {
                                menu = menu.separator().item(menu_item(
                                    &project,
                                    "New subtitle track",
                                    Editor::confirm_new_track,
                                ));
                                if can_mux {
                                    for &format in container.formats() {
                                        menu = menu.item(menu_item(
                                            &project,
                                            format!("Add current as new {} track", format.label()),
                                            move |editor, window, cx| {
                                                editor.configure_subtitle_track(
                                                    Some(format),
                                                    None,
                                                    window,
                                                    cx,
                                                )
                                            },
                                        ));
                                    }
                                }
                            }
                            if container.is_some() {
                                menu = menu
                                    .item(menu_item(
                                        &project,
                                        "Add subtitle track from file…",
                                        Editor::choose_subtitle_source,
                                    ))
                                    .item(menu_item(
                                        &project,
                                        "Add audio track…",
                                        Editor::choose_audio_source,
                                    ));
                            }
                            menu
                        },
                    ))
                    .child(
                        self.menu_trigger(cx, "main-view", "View", move |menu, _, _| {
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
                        }),
                    ),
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
                    .when(self.project_dirty(), |name| {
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
                            .icon(icon("adjustments").text_color(rgb(p.text)))
                            .child(button_label("Settings", p.text))
                            .on_click(cx.listener(|editor, _, window, cx| {
                                editor.open_settings(window, cx);
                            })),
                    ),
            );
        if client {
            let editor = cx.entity().downgrade();
            client_title_bar(contents, corners, window, cx, move |window, cx| {
                if editor
                    .update(cx, |editor, cx| editor.close_with_recovery(window, cx))
                    .unwrap_or(true)
                {
                    window.remove_window();
                }
            })
            .into_any_element()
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
    embedded: Option<Container>,
    can_render: bool,
) -> PopupMenu {
    for (label, format) in [
        ("Etherisub subtitles (.eths)", Format::Eths),
        ("SubRip (.srt)", Format::Srt),
        ("WebVTT (.vtt)", Format::Vtt),
        ("Enhanced LRC (.lrc)", Format::Lrc),
        ("Timed Text (.ttml)", Format::Ttml),
        ("Advanced SubStation Alpha (.ass)", Format::Ass),
        ("SubStation Alpha (.ssa)", Format::Ssa),
    ] {
        menu = menu.item(menu_item(target, label, move |this, window, cx| {
            this.save(Save::Export(format), window, cx);
        }));
    }
    if let Some(container) = embedded {
        menu = menu.separator();
        for &format in container.formats() {
            menu = menu.item(menu_item(
                target,
                format!("Replace current track as {}", format.label()),
                move |editor, window, cx| editor.save_track(Some(format), window, cx),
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
