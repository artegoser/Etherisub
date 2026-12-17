use std::collections::BTreeSet;

use gpui::{prelude::*, *};

use super::{Editor, Episodes, drops::Destination, rename::Target};
use crate::ui::{icon, window_chrome::menu_item};

impl Episodes {
    pub(super) fn selected_or_active(&self) -> BTreeSet<usize> {
        self.navigator
            .as_ref()
            .filter(|nav| !nav.selection.is_empty())
            .map_or_else(|| [self.active].into(), |nav| nav.selection.clone())
    }

    pub(super) fn drag_indices(&self, index: usize) -> BTreeSet<usize> {
        self.navigator
            .as_ref()
            .filter(|nav| nav.selection.contains(&index))
            .map_or_else(|| [index].into(), |nav| nav.selection.clone())
    }

    fn delete_folder(&mut self, folder: &str) {
        self.groups.retain(|_, group| group != folder);
        self.collapsed.remove(folder);
        self.folders.remove(folder);
        self.changed();
    }
}

impl Editor {
    pub(super) fn new_folder(
        &mut self,
        indices: BTreeSet<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_rename(Target::NewFolder(indices), window, cx);
    }

    pub(super) fn folder_menu(
        &mut self,
        name: String,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_episode() {
            return;
        }
        let add = name.clone();
        let rename = name.clone();
        let indices = self
            .episodes
            .groups
            .iter()
            .filter_map(|(&i, n)| (n == &name).then_some(i))
            .collect::<BTreeSet<_>>();
        self.open_context_menu(at, window, cx, move |mut menu, editor, _, _| {
            menu = menu
                .item(
                    menu_item(&editor, "Add videos…", move |e, w, c| {
                        e.pick_videos(Destination::Folder(add.clone()), w, c)
                    })
                    .icon(icon("video")),
                )
                .item(menu_item(&editor, "Rename folder…", move |e, w, c| {
                    e.start_rename(Target::Group(rename.clone()), w, c)
                }));
            if !indices.is_empty() {
                menu = menu.item(menu_item(&editor, "Rename tabs…", move |e, w, c| {
                    e.start_rename(Target::Tabs(indices.clone()), w, c)
                }));
            }
            menu.separator().item(
                menu_item(&editor, "Delete folder, keep tabs", move |editor, _, cx| {
                    editor.episodes.delete_folder(&name);
                    editor.clear_video_selection();
                    cx.notify();
                })
                .icon(icon("trash")),
            )
        });
    }

    pub(super) fn video_menu(
        &mut self,
        index: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_episode() {
            return;
        }
        let tabs = self.episodes.drag_indices(index);
        if let Some(nav) = &mut self.episodes.navigator {
            nav.selection = tabs.clone();
            nav.anchor = Some(index);
        }
        let folders = self.episodes.folders.clone();
        let single = tabs.len() == 1;
        self.open_context_menu(at, window, cx, move |mut menu, editor, window, cx| {
            if single {
                menu = menu
                    .item(
                        menu_item(&editor, "Open", move |e, w, c| e.pick_episode(index, w, c))
                            .icon(icon("player-play")),
                    )
                    .item(
                        menu_item(&editor, "Replace video…", move |e, w, c| {
                            e.pick_videos(Destination::Tab(index), w, c)
                        })
                        .icon(icon("video")),
                    );
            }
            let target = tabs.clone();
            menu = menu.item(menu_item(
                &editor,
                if single {
                    "Rename tab…"
                } else {
                    "Rename selected…"
                },
                move |e, w, c| e.start_rename(Target::Tabs(target.clone()), w, c),
            ));
            let target = tabs.clone();
            menu = menu.item(
                menu_item(&editor, "Move to new folder…", move |e, w, c| {
                    e.new_folder(target.clone(), w, c)
                })
                .icon(icon("folder-open")),
            );
            if !folders.is_empty() {
                let target = tabs.clone();
                let owner = editor.clone();
                menu = menu.submenu("Move to folder", window, cx, move |mut list, _, _| {
                    for folder in &folders {
                        let group = folder.clone();
                        let selected = target.clone();
                        list = list.item(menu_item(&owner, folder.clone(), move |e, _, cx| {
                            e.move_videos(&selected, Some(&group), cx)
                        }));
                    }
                    let selected = target.clone();
                    list.separator()
                        .item(menu_item(&owner, "Ungroup", move |e, _, cx| {
                            e.move_videos(&selected, None, cx)
                        }))
                });
            }
            menu.separator().item(
                menu_item(
                    &editor,
                    if single {
                        "Remove tab…".to_owned()
                    } else {
                        format!("Remove {} tabs…", tabs.len())
                    },
                    move |e, w, c| e.confirm_remove_tabs(tabs.clone(), w, c),
                )
                .icon(icon("trash")),
            )
        });
    }

    pub(super) fn move_videos(
        &mut self,
        tabs: &BTreeSet<usize>,
        group: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_episode() {
            return;
        }
        self.episodes.assign_group(tabs, group);
        self.episodes.collapsed.remove(group.unwrap_or_default());
        self.clear_video_selection();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::Episodes;
    use crate::{
        model::Project,
        ui::episodes::{Episode, rename::Target},
    };

    #[test]
    fn empty_folders_survive_reload_and_deleting_a_folder_preserves_tabs() {
        let mut tabs = Episodes::default();
        tabs.others.push(Episode::default());
        tabs.set_names(Target::NewFolder(Default::default()), "Later");
        let mut saved = Project {
            workspace: tabs.snapshot(),
            ..Project::default()
        };
        let mut loaded = Episodes::from_project(&mut saved);
        assert!(loaded.folders.contains("Later"));
        loaded.assign_group(&[0, 1].into(), Some("Later"));
        loaded.delete_folder("Later");
        assert!(loaded.groups.is_empty() && loaded.folders.is_empty());
        assert!(loaded.multiple() && loaded.dirty());
    }
}
