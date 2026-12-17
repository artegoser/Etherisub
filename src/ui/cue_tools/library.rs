use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent},
    menu::DropdownMenu,
};

use crate::model::{
    StyleLibrary,
    track_tools::{CueStyle, valid_style_name},
};
use crate::ui::{
    Editor, button,
    controls::form_button,
    icon, palette,
    settings::Settings,
    unsaved::{modal_backdrop, modal_panel},
    value_field::{label, row},
    window_chrome::menu_item,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Project,
    Global,
}

impl Scope {
    fn title(self) -> &'static str {
        match self {
            Self::Project => "Project",
            Self::Global => "Global",
        }
    }
}

#[derive(Clone)]
enum Edit {
    NewFolder,
    RenameFolder,
    RenameStyle(String),
    DeleteStyle(String),
}

#[derive(Default)]
pub(super) struct Browser {
    pub scope: Option<Scope>,
    path: Vec<String>,
    pub selected: Option<String>,
    edit: Option<Edit>,
}

impl Browser {
    pub fn cancel_edit(&mut self) {
        self.edit = None;
    }

    pub fn editing(&self) -> bool {
        self.edit.is_some()
    }
}

pub(super) fn listen(
    input: &Entity<gpui_component::input::InputState>,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> Subscription {
    cx.subscribe_in(input, window, |editor, _, event, window, cx| {
        if !matches!(event, InputEvent::PressEnter { .. }) {
            return;
        }
        if editor.subtitle_settings_open
            && editor.cue_tools.managing_styles
            && editor.cue_tools.editing_from.is_none()
            && editor.cue_tools.browser.editing()
        {
            editor.finish_library_edit(window, cx);
        } else if let Some(old) = editor.managed_style_name().map(str::to_owned) {
            editor.commit_style_name(Some(&old), window, cx);
        } else if editor.cue_tools.creating_for.is_some()
            && editor.cue_tools.creating_for == editor.selected
        {
            editor.commit_style_name(None, window, cx);
        }
    })
}

fn path_label(path: &[String]) -> String {
    if path.is_empty() {
        "Root".into()
    } else {
        path.join(" / ")
    }
}

impl Editor {
    pub(in crate::ui) fn style_popup_open(&self) -> bool {
        self.subtitle_settings_open && self.cue_tools.managing_styles
    }

    pub(in crate::ui) fn style_dialog(
        &self,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.style_popup_open() {
            return None;
        }
        let editing = self.managed_style_name();
        let fields = if let Some(name) = editing {
            self.style_editor(name, &self.document.project.styles[name], cx)
        } else {
            self.style_library(None, cx)
        };
        let scroll = &self.subtitle_settings_scroll;
        let title = if editing.is_some() {
            "Edit shared style"
        } else {
            "Style library"
        };
        Some(
            modal_backdrop(corners).child(
                modal_panel(552., cx)
                    .h(px(if editing.is_some() { 700. } else { 540. }))
                    .max_h(relative(0.9))
                    .gap(px(14.))
                    .child(
                        row()
                            .flex_none()
                            .items_center()
                            .child(icon("squares").text_color(rgb(palette(cx).accent_text())))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                form_button("close-style-library", "check", "Done")
                                    .primary()
                                    .on_click(cx.listener(|editor, _, window, cx| {
                                        editor.finish_style_edit(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .min_h_0()
                            .child(
                                self.wheel_scroll.scrollable_except(
                                    scroll.clone(),
                                    cx.entity_id(),
                                    |_| {},
                                    editing
                                        .is_none()
                                        .then(|| self.cue_tools.style_scroll.clone()),
                                ),
                            )
                            .child(
                                div()
                                    .id("style-library-scroll")
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .track_scroll(scroll)
                                    .pr(px(10.))
                                    .child(fields),
                            )
                            .child(self.cue_tools.library_thumb.vertical(
                                scroll.clone(),
                                cx.entity_id(),
                                |_| {},
                            )),
                    ),
            ),
        )
    }

    pub(in crate::ui) fn open_styles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_subtitle_settings(window, cx);
        self.cue_tools.managing_styles = true;
        self.cue_tools.managed_style = self.cue().and_then(|cue| cue.style.clone());
        self.browse(None, Vec::new(), cx);
    }

    fn browse(&mut self, scope: Option<Scope>, path: Vec<String>, cx: &mut Context<Self>) {
        self.cue_tools.creating_for = None;
        self.cue_tools.browser = Browser {
            scope,
            path,
            ..Default::default()
        };
        self.cue_tools.revealed_style.set(None);
        self.cue_tools.style_scroll.set_offset(Point::default());
        self.subtitle_settings_scroll.set_offset(Point::default());
        cx.notify();
    }

    fn library<'a>(&'a self, scope: Scope, cx: &'a App) -> &'a StyleLibrary {
        match scope {
            Scope::Global => &cx.global::<Settings>().library,
            Scope::Project => &self.episodes.library,
        }
    }

    pub(super) fn current_folder<'a>(&'a self, cx: &'a App) -> Option<&'a StyleLibrary> {
        let browser = &self.cue_tools.browser;
        self.library(browser.scope?, cx).folder(&browser.path)
    }

    fn store_library(
        &mut self,
        scope: Scope,
        library: StyleLibrary,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Err(error) = library.validate() {
            self.report(error, cx);
            return false;
        }
        match scope {
            Scope::Global => self.update_preferences(cx, |s| s.library = library),
            Scope::Project => {
                self.episodes.library = library;
                self.episodes.changed();
                cx.notify();
                true
            }
        }
    }

    pub(super) fn library_tabs(&self, cx: &Context<Self>) -> Div {
        let scope = self.cue_tools.browser.scope;
        row().children(
            [None, Some(Scope::Project), Some(Scope::Global)].map(|target| {
                let name = target.map_or("Video", Scope::title);
                button(
                    name,
                    name,
                    scope == target,
                    cx.listener(move |editor, _, _, cx| {
                        editor.browse(target, Vec::new(), cx);
                    }),
                    cx,
                )
                .flex_1()
            }),
        )
    }

    fn start_library_edit(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        let browser = &mut self.cue_tools.browser;
        let name = match &edit {
            Edit::NewFolder => String::new(),
            Edit::RenameFolder => browser.path.last().cloned().unwrap_or_default(),
            Edit::RenameStyle(name) => name.clone(),
            Edit::DeleteStyle(_) => {
                browser.edit = Some(edit);
                cx.notify();
                return;
            }
        };
        browser.edit = Some(edit);
        self.cue_tools.style_name.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn finish_library_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let browser = &self.cue_tools.browser;
        let (Some(scope), Some(edit)) = (browser.scope, browser.edit.clone()) else {
            return;
        };
        let mut path = browser.path.clone();
        let name = self.cue_tools.style_name.read(cx).value().trim().to_owned();
        let mut library = self.library(scope, cx).clone();
        let mut selected = None;
        match edit {
            Edit::NewFolder | Edit::RenameFolder => {
                if name.is_empty() || name.contains('/') || name.chars().any(char::is_control) {
                    self.report(
                        "Enter a folder name without slashes or control characters",
                        cx,
                    );
                    return;
                }
                let old = if matches!(edit, Edit::RenameFolder) {
                    path.pop()
                } else {
                    None
                };
                let Some(parent) = library.folder_mut(&path) else {
                    return;
                };
                if parent.folders.contains_key(&name) {
                    self.report("This folder name is already in use", cx);
                    return;
                }
                let folder = old
                    .and_then(|key| parent.folders.remove(&key))
                    .unwrap_or_default();
                parent.folders.insert(name.clone(), folder);
                path.push(name);
            }
            Edit::RenameStyle(old) => {
                let Some(folder) = library.folder_mut(&path) else {
                    return;
                };
                if !valid_style_name(&name) || folder.styles.contains_key(&name) {
                    self.report("Choose a valid, unused style name", cx);
                    return;
                }
                let Some(style) = folder.styles.remove(&old) else {
                    return;
                };
                folder.styles.insert(name.clone(), style);
                selected = Some(name);
            }
            Edit::DeleteStyle(old) => {
                let Some(folder) = library.folder_mut(&path) else {
                    return;
                };
                folder.styles.remove(&old);
            }
        }
        if self.store_library(scope, library, cx) {
            self.browse(Some(scope), path, cx);
            self.cue_tools.browser.selected = selected;
            self.focus.focus(window);
        }
    }

    fn delete_empty_folder(&mut self, cx: &mut Context<Self>) {
        let browser = &self.cue_tools.browser;
        let mut path = browser.path.clone();
        let (Some(scope), Some(name)) = (browser.scope, path.pop()) else {
            return;
        };
        let mut library = self.library(scope, cx).clone();
        let Some(parent) = library.folder_mut(&path) else {
            return;
        };
        if parent.folders.get(&name) != Some(&StyleLibrary::default()) {
            return;
        }
        parent.folders.remove(&name);
        if self.store_library(scope, library, cx) {
            self.browse(Some(scope), path, cx);
        }
    }

    pub(super) fn folder_controls(&self, folder: &StyleLibrary, cx: &Context<Self>) -> Div {
        let browser = &self.cue_tools.browser;
        let scope = browser.scope;
        let p = palette(cx);
        let mut panel = div().flex().flex_col().gap(px(6.));
        if let Some(edit) = &browser.edit {
            let deleting = matches!(edit, Edit::DeleteStyle(_));
            let title = match edit {
                Edit::NewFolder => "New folder name".to_owned(),
                Edit::RenameFolder => "Rename folder".to_owned(),
                Edit::RenameStyle(_) => "Rename style".to_owned(),
                Edit::DeleteStyle(name) => format!("Remove “{name}” from this library?"),
            };
            return panel
                .child(label(title, cx))
                .when(!deleting, |d| {
                    d.child(Input::new(&self.cue_tools.style_name).small())
                })
                .child(
                    row()
                        .child(
                            form_button(
                                "library-confirm",
                                "check",
                                if deleting { "Remove" } else { "Save" },
                            )
                            .on_click(cx.listener(
                                |editor, _, window, cx| editor.finish_library_edit(window, cx),
                            )),
                        )
                        .child(
                            form_button("library-cancel", "x", "Cancel").on_click(cx.listener(
                                |editor, _, window, cx| {
                                    editor.cue_tools.browser.edit = None;
                                    editor.focus.focus(window);
                                    cx.notify();
                                },
                            )),
                        ),
                );
        }
        let parent = !browser.path.is_empty();
        let empty = folder.folders.is_empty() && folder.styles.is_empty();
        let editor = cx.entity().downgrade();
        let path = browser.path.clone();
        panel = panel.child(
            row()
                .items_center()
                .when(parent, |d| {
                    d.child(
                        Button::new("folder-up")
                            .small()
                            .ghost()
                            .icon(icon("chevron-up"))
                            .tooltip("Parent folder")
                            .on_click(cx.listener(move |editor, _, _, cx| {
                                let mut path = path.clone();
                                path.pop();
                                editor.browse(scope, path, cx);
                            })),
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .child(path_label(&browser.path)),
                )
                .child(
                    form_button("add-folder", "plus", "Folder").on_click(cx.listener(
                        |editor, _, window, cx| {
                            editor.start_library_edit(Edit::NewFolder, window, cx);
                        },
                    )),
                )
                .when(parent, |d| {
                    d.child(
                        Button::new("folder-menu")
                            .small()
                            .ghost()
                            .icon(icon("chevron-down"))
                            .tooltip("Folder actions")
                            .dropdown_menu(move |menu, _, _| {
                                let menu =
                                    menu.item(menu_item(&editor, "Rename folder", |e, w, c| {
                                        e.start_library_edit(Edit::RenameFolder, w, c)
                                    }));
                                if empty {
                                    menu.item(menu_item(
                                        &editor,
                                        "Delete empty folder",
                                        |e, _, c| e.delete_empty_folder(c),
                                    ))
                                } else {
                                    menu
                                }
                            }),
                    )
                }),
        );
        for (index, name) in folder.folders.keys().enumerate() {
            let mut path = browser.path.clone();
            path.push(name.clone());
            panel = panel.child(
                Button::new(("style-folder", index))
                    .small()
                    .outline()
                    .w_full()
                    .icon(icon("folder-open").text_color(rgb(p.accent)))
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .child(icon("chevron-right"))
                    .on_click(
                        cx.listener(move |editor, _, _, cx| editor.browse(scope, path.clone(), cx)),
                    ),
            );
        }
        if empty {
            panel = panel.child(label(
                "Choose a style in Video or the other library to copy it here.",
                cx,
            ));
        }
        panel
    }

    fn transfer_style(
        &mut self,
        target: Scope,
        destination: &[String],
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let browser = &self.cue_tools.browser;
        let moving = browser.scope == Some(target);
        let mut library = self.library(target, cx).clone();
        let new = if moving {
            library.move_style(&browser.path, name, destination)
        } else {
            let style = match self.current_folder(cx) {
                Some(folder) => folder.styles.get(name).cloned(),
                None => self
                    .document
                    .project
                    .styles
                    .get(name)
                    .map(|s| self.document.project.portable_style(s)),
            };
            style.and_then(|style| Some(library.folder_mut(destination)?.insert(name, style)))
        };
        let Some(new) = new else { return };
        if self.store_library(target, library, cx) {
            if moving {
                self.browse(Some(target), destination.to_vec(), cx);
                self.cue_tools.browser.selected = Some(new.clone());
            }
            self.status(
                format!(
                    "{} {new} to {} / {}",
                    if moving { "Moved" } else { "Copied" },
                    target.title(),
                    path_label(destination)
                ),
                cx,
            );
        }
    }

    pub(super) fn library_controls(&self, name: &str, cx: &Context<Self>) -> Div {
        let mut actions = row().flex_wrap();
        let browser = &self.cue_tools.browser;
        for target in [Scope::Project, Scope::Global] {
            let moving = browser.scope == Some(target);
            let (id, title) = if moving {
                ("move-style", "Move to")
            } else if target == Scope::Project {
                ("copy-project", "Copy to project")
            } else {
                ("copy-global", "Copy to global")
            };
            let mut paths = self.library(target, cx).paths();
            paths.retain(|path| !moving || path != &browser.path);
            if paths.is_empty() {
                continue;
            }
            let name = name.to_owned();
            let editor = cx.entity().downgrade();
            if paths.len() == 1 && !moving {
                actions = actions.child(form_button(id, "copy", title).on_click(cx.listener(
                    move |editor, _, _, cx| {
                        editor.transfer_style(target, &[], &name, cx);
                    },
                )));
            } else {
                actions = actions.child(form_button(id, "chevron-down", title).dropdown_menu(
                    move |mut menu, _, _| {
                        for path in &paths {
                            let name = name.clone();
                            let path = path.clone();
                            menu = menu.item(menu_item(
                                &editor,
                                path_label(&path),
                                move |editor, _, cx| {
                                    editor.transfer_style(target, &path, &name, cx);
                                },
                            ));
                        }
                        menu
                    },
                ));
            }
        }
        actions
    }

    fn use_style(
        &mut self,
        name: &str,
        style: CueStyle,
        apply: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = &mut self.document.project;
        let local = if project
            .styles
            .get(name)
            .is_some_and(|s| project.portable_style(s) == style)
        {
            name.to_owned()
        } else if let Some(local) = project.import_style(name, style) {
            local
        } else {
            self.report("This style cannot be used on this video", cx);
            return;
        };
        if apply {
            let ids = self.selected_cue_ids();
            self.document.project.assign_style(&ids, Some(&local));
        }
        self.cue_tools.managed_style = Some(local.clone());
        self.note_change(cx);
        self.sync_inspector(self.playback.time, true, window, cx);
        self.status(
            format!(
                "{} {local}",
                if apply { "Applied" } else { "Added to video" }
            ),
            cx,
        );
    }

    pub(super) fn library_actions(&self, name: &str, style: &CueStyle, cx: &Context<Self>) -> Div {
        let mut actions = row().flex_wrap();
        for apply in [false, true] {
            if apply && self.cue().is_none_or(|cue| cue.is_drawing()) {
                continue;
            }
            let (id, title) = if apply {
                ("apply-library", "Apply to cues")
            } else {
                ("load-library", "Add to video")
            };
            let name = name.to_owned();
            let style = style.clone();
            actions = actions.child(
                form_button(id, if apply { "check" } else { "plus" }, title).on_click(cx.listener(
                    move |editor, _, window, cx| {
                        editor.use_style(&name, style.clone(), apply, window, cx)
                    },
                )),
            );
        }
        let target = cx.entity().downgrade();
        let name = name.to_owned();
        actions.child(
            form_button("library-menu", "chevron-down", "More").dropdown_menu(move |menu, _, _| {
                let rename = name.clone();
                let delete = name.clone();
                menu.item(menu_item(&target, "Rename style", move |editor, w, cx| {
                    editor.start_library_edit(Edit::RenameStyle(rename.clone()), w, cx)
                }))
                .item(menu_item(
                    &target,
                    "Remove from library",
                    move |editor, w, cx| {
                        editor.start_library_edit(Edit::DeleteStyle(delete.clone()), w, cx)
                    },
                ))
            }),
        )
    }
}
