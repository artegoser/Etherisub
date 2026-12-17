use std::collections::BTreeSet;

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState, SelectAll},
};

use super::{Editor, Episodes};
use crate::ui::{
    palette,
    unsaved::{modal_backdrop, modal_panel},
};

#[derive(Clone)]
pub(super) enum Target {
    Tabs(BTreeSet<usize>),
    Group(String),
    NewFolder(BTreeSet<usize>),
}

pub(super) struct Rename {
    target: Target,
    input: Entity<InputState>,
    _subscription: Subscription,
}

fn numbered(pattern: &str, index: usize) -> String {
    let n = format!("{:02}", index + 1);
    if pattern.contains("{n}") {
        pattern.replace("{n}", &n)
    } else {
        format!("{pattern} {n}")
    }
}

impl Episodes {
    pub(in crate::ui) fn renaming(&self) -> bool {
        self.rename.is_some()
    }

    fn rename_error(&self, target: &Target, name: &str) -> Option<&'static str> {
        if name.chars().any(char::is_control) {
            return Some("Use a single line.");
        }
        if !matches!(target, Target::Tabs(_)) {
            if name.is_empty() {
                return Some("Enter a folder name.");
            }
            if !matches!(target, Target::Group(old) if name == old)
                && (self.folders.contains(name) || self.groups.values().any(|g| g == name))
            {
                return Some("A folder with that name already exists.");
            }
        }
        None
    }

    pub(super) fn set_names(&mut self, target: Target, name: &str) {
        let mut changed = false;
        match target {
            Target::Tabs(indices) => {
                let batch = indices.len() > 1;
                for i in indices {
                    if name.is_empty() {
                        changed |= self.titles.remove(&i).is_some();
                    } else {
                        let title = if batch {
                            numbered(name, i)
                        } else {
                            name.to_owned()
                        };
                        if self.titles.get(&i) != Some(&title) {
                            self.titles.insert(i, title);
                            changed = true;
                        }
                    }
                }
            }
            Target::NewFolder(indices) => {
                self.assign_group(&indices, Some(name));
                self.collapsed.remove(name);
            }
            Target::Group(old) if name != old => {
                self.folders.remove(&old);
                self.folders.insert(name.to_owned());
                changed = true;
                for group in self.groups.values_mut().filter(|g| **g == old) {
                    *group = name.to_owned();
                }
                if self.collapsed.remove(&old) {
                    self.collapsed.insert(name.to_owned());
                }
            }
            _ => {}
        }
        if changed {
            self.changed();
        }
    }
}

impl Editor {
    pub(super) fn start_rename(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_episode() {
            return;
        }
        let value = match &target {
            Target::Group(name) => name.clone(),
            Target::NewFolder(_) => (1..)
                .map(|i| {
                    if i == 1 {
                        "New folder".into()
                    } else {
                        format!("New folder {i}")
                    }
                })
                .find(|s| !self.episodes.folders.contains(s))
                .unwrap(),
            Target::Tabs(tabs) if tabs.is_empty() => return,
            Target::Tabs(tabs) if tabs.len() > 1 => "Episode {n}".to_owned(),
            Target::Tabs(tabs) => {
                let i = *tabs.first().unwrap();
                self.episodes
                    .titles
                    .get(&i)
                    .cloned()
                    .unwrap_or_else(|| self.default_title(i))
            }
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let subscription =
            cx.subscribe_in(&input, window, |editor, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => editor.finish_rename(true, window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            });
        // A popup can restore editor focus as it closes. Dispatch SelectAll
        // once the focused input is present in the rendered action tree.
        let focus = input.focus_handle(cx);
        focus.focus(window);
        window.on_next_frame(move |window, _| {
            focus.focus(window);
            window.on_next_frame(move |window, cx| {
                if focus.is_focused(window) {
                    focus.dispatch_action(&SelectAll, window, cx);
                }
            });
        });
        self.episodes.rename = Some(Rename {
            target,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn finish_rename(&mut self, apply: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.episodes.rename else {
            return;
        };
        let value = edit.input.read(cx).value();
        let name = value.trim();
        if apply && self.episodes.rename_error(&edit.target, name).is_some() {
            return;
        }
        let edit = self.episodes.rename.take().unwrap();
        if apply {
            let reset = match &edit.target {
                Target::Tabs(tabs) if tabs.len() == 1 => {
                    self.default_title(*tabs.first().unwrap()) == name
                }
                _ => false,
            };
            if matches!(edit.target, Target::NewFolder(_)) {
                self.reset_video_filter(window, cx);
            }
            self.episodes
                .set_names(edit.target, if reset { "" } else { name });
            self.clear_video_selection();
        }
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn rename_input(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.episodes.rename.is_some() {
            if key.key == "escape" {
                self.finish_rename(false, window, cx);
                cx.stop_propagation();
            }
            return true;
        }
        if key.key == "f2"
            && (self.focus.is_focused(window)
                || self
                    .episodes
                    .navigator
                    .as_ref()
                    .is_some_and(|nav| nav.focus.is_focused(window)))
        {
            let tabs = if self.focus.is_focused(window) {
                [self.episodes.active].into()
            } else {
                self.episodes.selected_or_active()
            };
            self.start_rename(Target::Tabs(tabs), window, cx);
            return true;
        }
        false
    }

    pub(in crate::ui) fn rename_dialog(
        &self,
        corners: Corners<Pixels>,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let edit = self.episodes.rename.as_ref()?;
        let p = palette(cx);
        let value = edit.input.read(cx).value();
        let name = value.trim();
        let error = self.episodes.rename_error(&edit.target, name);
        let (heading, hint) = match &edit.target {
            Target::NewFolder(indices) => (
                "New folder".to_owned(),
                if indices.is_empty() {
                    "Drop videos here after creating the folder.".to_owned()
                } else {
                    format!("Move {} selected videos into this folder.", indices.len())
                },
            ),
            Target::Group(_) => (
                "Rename folder".to_owned(),
                "All tabs stay in this folder.".to_owned(),
            ),
            Target::Tabs(tabs) => {
                let count = tabs.len();
                let heading = if count == 1 {
                    "Rename tab".to_owned()
                } else {
                    format!("Rename {count} tabs")
                };
                let hint = if name.is_empty() {
                    "Restore the original tab names.".to_owned()
                } else if count > 1 {
                    format!(
                        "{{n}} uses the tab number.   {}  …  {}",
                        numbered(name, *tabs.first().unwrap()),
                        numbered(name, *tabs.last().unwrap())
                    )
                } else {
                    "Clear the name to restore the default.".to_owned()
                };
                (heading, hint)
            }
        };
        Some(
            modal_backdrop(corners).child(
                modal_panel(410., cx)
                    .gap(px(12.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child(heading),
                    )
                    .child(Input::new(&edit.input))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if error.is_some() { p.danger } else { p.muted }))
                            .overflow_hidden()
                            .max_h(px(48.))
                            .child(error.map(str::to_owned).unwrap_or(hint)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("rename-cancel")
                                    .small()
                                    .ghost()
                                    .label("Cancel")
                                    .on_click(cx.listener(|editor, _, window, cx| {
                                        editor.finish_rename(false, window, cx)
                                    })),
                            )
                            .child(
                                Button::new("rename-apply")
                                    .small()
                                    .primary()
                                    .disabled(error.is_some())
                                    .label(if matches!(edit.target, Target::NewFolder(_)) {
                                        "Create"
                                    } else if name.is_empty() {
                                        "Reset"
                                    } else {
                                        "Rename"
                                    })
                                    .on_click(cx.listener(|editor, _, window, cx| {
                                        editor.finish_rename(true, window, cx)
                                    })),
                            ),
                    ),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{super::Episode, Episodes, Target};
    use crate::model::Project;

    #[test]
    fn rename_keeps_group_membership_and_titles_with_their_files() {
        let mut tabs = Episodes::default();
        tabs.others.resize_with(3, Episode::default);
        tabs.groups = [(0, "A".into()), (2, "A".into()), (3, "B".into())].into();
        tabs.collapsed.insert("A".into());
        let target = Target::Group("A".into());
        assert!(tabs.rename_error(&target, "B").is_some());
        assert!(tabs.rename_error(&target, "").is_some());
        tabs.set_names(target, "Opening");
        assert!(tabs.collapsed.contains("Opening"));
        assert_eq!(tabs.groups[&2], "Opening");
        let before = tabs.snapshot().unwrap();
        tabs.set_names(Target::Tabs([0, 2].into()), "S2E{n}");
        assert_eq!(tabs.titles[&0], "S2E01");
        assert_eq!(tabs.titles[&2], "S2E03");
        assert!(before.titles.is_empty());
        assert_eq!(tabs.snapshot().unwrap().titles, tabs.titles);
        tabs.remove_membership(1);
        assert_eq!(tabs.titles[&1], "S2E03");
        tabs.set_names(Target::Tabs([0, 1].into()), "");
        assert!(tabs.titles.is_empty());
    }

    #[test]
    fn a_single_custom_title_round_trips_without_changing_the_media() {
        let mut tabs = Episodes::default();
        tabs.set_names(Target::Tabs([0].into()), "Pilot");
        assert!(tabs.dirty());
        let mut project = Project {
            media: Some("1.mkv".into()),
            workspace: tabs.snapshot(),
            ..Project::default()
        };
        let mut saved = project.clone();
        tabs.mark_saved(&mut saved);
        assert!(!tabs.dirty());
        let mut reopened = Episodes::from_project(&mut project);
        assert_eq!(reopened.titles[&0], "Pilot");
        assert_eq!(project.media.unwrap(), std::path::Path::new("1.mkv"));
        reopened.set_names(Target::Tabs([0].into()), "");
        assert!(reopened.snapshot().is_none());
    }
}
