use std::collections::BTreeSet;

use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{Input, InputEvent, InputState, SelectAll},
};

use super::{Editor, Episodes};
use crate::ui::{icon, palette};

#[derive(Clone)]
pub(super) enum Target {
    Tabs(BTreeSet<usize>),
    Group(String),
    NewFolder(BTreeSet<usize>),
}

pub(super) struct Rename {
    pub(super) target: Target,
    pub(super) in_strip: bool,
    initial: String,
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
                return Some("Folder name already in use.");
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
            Target::NewFolder(_) => String::new(),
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
        let in_strip = !self.episodes.sidebar_open()
            && matches!(&target, Target::Tabs(tabs) if tabs.len() == 1);
        if in_strip {
            self.episodes.reveal_group();
        } else {
            if !self.episodes.sidebar_open() {
                self.find_episode(window, cx);
            }
            self.reveal_rename_row(&target, window, cx);
        }
        let placeholder = if matches!(target, Target::Tabs(_)) {
            "Original name"
        } else {
            "Folder name"
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value.clone())
        });
        let initial = value;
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
            in_strip,
            initial,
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
            let target = if self.focus.is_focused(window) {
                Target::Tabs([self.episodes.active].into())
            } else if let Some(folder) = self
                .episodes
                .navigator
                .as_ref()
                .and_then(|nav| nav.folder.clone())
            {
                Target::Group(folder)
            } else {
                Target::Tabs(self.episodes.selected_or_active())
            };
            self.start_rename(target, window, cx);
            return true;
        }
        false
    }

    pub(super) fn name_field(&self, cx: &Context<Self>) -> Div {
        let edit = self.episodes.rename.as_ref().unwrap();
        let value = edit.input.read(cx).value();
        let name = value.trim();
        let p = palette(cx);
        let batch = match &edit.target {
            Target::Tabs(tabs) if tabs.len() > 1 => Some(tabs),
            _ => None,
        };
        let error = self
            .episodes
            .rename_error(&edit.target, name)
            .filter(|_| !value.is_empty());
        let hint = error.map(str::to_owned).or_else(|| {
            if matches!(edit.target, Target::Tabs(_)) && name.is_empty() {
                return Some("Restore original names".to_owned());
            }
            batch.map(|tabs| {
                format!(
                    "{}  …  {}",
                    numbered(name, *tabs.first().unwrap()),
                    numbered(name, *tabs.last().unwrap())
                )
            })
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .justify_center()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap(px(5.))
                    .when(!edit.in_strip, |row| {
                        let video = matches!(edit.target, Target::Tabs(_));
                        row.pl(px(if video { 27. } else { 20. })).child(
                            icon(if video { "video" } else { "folder-open" })
                                .small()
                                .text_color(rgb(p.accent_text())),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(Input::new(&edit.input).small()),
                    ),
            )
            .when(!edit.in_strip, |row| {
                row.children(hint.map(|text| {
                    div()
                        .pl(px(20.))
                        .w_full()
                        .overflow_hidden()
                        .text_xs()
                        .text_color(rgb(if error.is_some() { p.danger } else { p.muted }))
                        .child(super::strip::clipped(&text, 205., cx))
                }))
            })
            .on_mouse_down_out(cx.listener(|editor, _, window, cx| {
                let Some(edit) = &editor.episodes.rename else {
                    return;
                };
                let value = edit.input.read(cx).value();
                let apply = value.as_ref() != edit.initial
                    && !value.trim().is_empty()
                    && editor
                        .episodes
                        .rename_error(&edit.target, value.trim())
                        .is_none();
                editor.finish_rename(apply, window, cx);
            }))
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
