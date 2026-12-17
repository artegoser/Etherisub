use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    menu::DropdownMenu,
};

use super::{Editor, Episodes, rename::Target};
use crate::ui::{
    button, controls::form_button, icon, palette, scrolling::ScrollThumb, value_field::row,
    window_chrome::menu_item,
};

const WIDTH: f32 = 250.;

struct Slide {
    open: bool,
    started: Instant,
    from: f32,
    progress: f32,
}

impl Slide {
    fn new(open: bool, from: f32) -> Self {
        Self {
            open,
            started: Instant::now(),
            from,
            progress: from,
        }
    }

    fn advance(&mut self, now: Instant) -> bool {
        let target = if self.open { 1. } else { 0. };
        let duration = if self.open { 0.22 } else { 0.17 };
        let t = (now.duration_since(self.started).as_secs_f32() / duration).min(1.);
        self.progress = target + (self.from - target) * (1. - t).powi(3);
        t < 1.
    }
}

pub(super) struct Navigator {
    slide: Slide,
    query: Entity<InputState>,
    name: Entity<InputState>,
    _subscriptions: [Subscription; 2],
    scroll: ScrollHandle,
    thumb: ScrollThumb,
    organizing: bool,
    selection: BTreeSet<usize>,
    anchor: Option<usize>,
}

impl Navigator {
    fn new(window: &mut Window, cx: &mut Context<Editor>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find by name, number or group"));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("New group"));
        let search = cx.subscribe_in(&query, window, |editor, _, event, window, cx| {
            let Some(nav) = &editor.episodes.navigator else {
                return;
            };
            match event {
                InputEvent::Change => {
                    nav.scroll.set_offset(Point::default());
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    let query = nav.query.read(cx).value();
                    let matches = editor.matching_episodes(query.trim());
                    let exact = query
                        .trim()
                        .parse::<usize>()
                        .ok()
                        .and_then(|n| n.checked_sub(1))
                        .filter(|index| matches.contains(index));
                    if let Some(index) = exact.or_else(|| matches.first().copied()) {
                        editor.pick_episode(index, false, window, cx);
                    }
                }
                _ => {}
            }
        });
        let create = cx.subscribe_in(&name, window, |editor, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                editor.create_group(window, cx);
            }
        });
        Self {
            slide: Slide::new(true, 0.),
            query,
            name,
            _subscriptions: [search, create],
            scroll: ScrollHandle::new(),
            thumb: ScrollThumb::default(),
            organizing: false,
            selection: Default::default(),
            anchor: None,
        }
    }

    fn select(&mut self, index: usize, range: bool, visible: &[usize]) {
        if range
            && let Some(anchor) = self.anchor
            && let Some(a) = visible.iter().position(|&i| i == anchor)
            && let Some(b) = visible.iter().position(|&i| i == index)
        {
            self.selection.extend(&visible[a.min(b)..=a.max(b)]);
        } else if !self.selection.insert(index) {
            self.selection.remove(&index);
        }
        self.anchor = Some(index);
    }
}

impl Episodes {
    pub(super) fn sidebar_open(&self) -> bool {
        self.navigator.as_ref().is_some_and(|nav| nav.slide.open)
    }

    pub(in crate::ui) fn advance_sidebar(&mut self, window: &Window) {
        if let Some(nav) = &mut self.navigator {
            if nav.slide.advance(Instant::now()) {
                window.request_animation_frame();
            } else if !nav.slide.open {
                self.navigator = None;
            }
        }
    }

    fn docked(window: &Window) -> bool {
        window.viewport_size().width >= px(1140.)
    }

    pub(in crate::ui) fn dock_width(&self, window: &Window) -> f32 {
        if let Some(nav) = &self.navigator
            && Self::docked(window)
        {
            WIDTH * nav.slide.progress
        } else {
            0.
        }
    }

    fn assign_group(&mut self, indices: &BTreeSet<usize>, group: Option<&str>) {
        for &index in indices {
            if let Some(name) = group {
                self.groups.insert(index, name.to_owned());
            } else {
                self.groups.remove(&index);
            }
        }
        self.changed();
    }

    pub(super) fn remove_membership(&mut self, removed: usize) {
        for map in [&mut self.groups, &mut self.titles] {
            *map = std::mem::take(map)
                .into_iter()
                .filter(|(index, _)| *index != removed)
                .map(|(index, name)| (index - usize::from(index > removed), name))
                .collect();
        }
        self.recent.retain_mut(|i| {
            if *i == removed {
                return false;
            }
            *i -= usize::from(*i > removed);
            true
        });
        if let Some(nav) = &mut self.navigator {
            nav.selection.clear();
            nav.anchor = None;
        }
    }

    pub(super) fn sections(&self, matching: &[usize]) -> Vec<(String, Vec<usize>)> {
        let mut sections = BTreeMap::<String, Vec<usize>>::new();
        for &i in matching {
            sections
                .entry(self.groups.get(&i).cloned().unwrap_or_default())
                .or_default()
                .push(i);
        }
        let mut sections = sections.into_iter().collect::<Vec<_>>();
        sections.sort_by_key(|(name, indices)| (name.is_empty(), indices[0]));
        sections
    }
}

impl Editor {
    fn episode_document(&self, i: usize) -> &super::Document {
        if i == self.episodes.active {
            &self.document
        } else {
            &self.episodes.others[self.episodes.inactive_index(i)].document
        }
    }

    pub(super) fn default_title(&self, i: usize) -> String {
        let name = self
            .episode_document(i)
            .project
            .media
            .as_deref()
            .and_then(|m| m.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled");
        if let Ok(number) = name.parse::<usize>() {
            format!("Episode {number:02}")
        } else {
            format!("{:02}  {name}", i + 1)
        }
    }

    pub(super) fn episode_title(&self, i: usize) -> String {
        let mut title = self
            .episodes
            .titles
            .get(&i)
            .cloned()
            .unwrap_or_else(|| self.default_title(i));
        if self.episode_document(i).dirty {
            title.push_str(" •");
        }
        title
    }

    fn matching_episodes(&self, query: &str) -> Vec<usize> {
        let query = query.to_lowercase();
        let numeric = query.bytes().all(|b| b.is_ascii_digit());
        (0..=self.episodes.others.len())
            .filter(|i| {
                query.is_empty()
                    || self.default_title(*i).to_lowercase().contains(&query)
                    || self
                        .episodes
                        .titles
                        .get(i)
                        .is_some_and(|title| title.to_lowercase().contains(&query))
                    || !numeric
                        && self
                            .episodes
                            .groups
                            .get(i)
                            .is_some_and(|group| group.to_lowercase().contains(&query))
            })
            .collect()
    }

    pub(super) fn toggle_navigator(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(nav) = &mut self.episodes.navigator
            && nav.slide.open
        {
            nav.slide = Slide::new(false, nav.slide.progress);
            self.focus.focus(window);
            cx.notify();
        } else {
            self.find_episode(window, cx);
        }
    }

    pub(in crate::ui) fn find_episode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_episode() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        let nav = self
            .episodes
            .navigator
            .get_or_insert_with(|| Navigator::new(window, cx));
        if !nav.slide.open {
            nav.slide = Slide::new(true, nav.slide.progress);
        }
        nav.query.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.focus(window, cx);
        });
        cx.notify();
    }

    pub(in crate::ui) fn episode_input(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.rename_input(key, window, cx) {
            return true;
        }
        let Some(nav) = &self.episodes.navigator else {
            return false;
        };
        let focused = [&nav.query, &nav.name]
            .iter()
            .any(|e| e.read(cx).focus_handle(cx).is_focused(window));
        if key.key == "escape"
            && nav.slide.open
            && (focused || !Episodes::docked(window) || nav.organizing)
        {
            if nav.organizing {
                self.organize(false, window, cx);
            } else {
                self.toggle_navigator(window, cx);
            }
            cx.stop_propagation();
            return true;
        }
        focused && !key.modifiers.control && !key.modifiers.platform
    }

    fn pick_episode(
        &mut self,
        index: usize,
        range: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_episode() {
            return;
        }
        let Some(nav) = &self.episodes.navigator else {
            return;
        };
        if nav.organizing {
            let matches = self.matching_episodes(nav.query.read(cx).value().trim());
            let visible = self
                .episodes
                .sections(&matches)
                .into_iter()
                .filter(|(name, _)| {
                    !self.episodes.collapsed.contains(name)
                        || !nav.query.read(cx).value().trim().is_empty()
                })
                .flat_map(|(_, indices)| indices)
                .collect::<Vec<_>>();
            if let Some(nav) = &mut self.episodes.navigator {
                nav.select(index, range, &visible);
            }
        } else {
            self.switch_episode(index, window, cx);
            self.episodes.reveal_group();
            if !Episodes::docked(window) && self.episodes.sidebar_open() {
                self.toggle_navigator(window, cx);
            }
            self.focus.focus(window);
        }
        cx.notify();
    }

    pub(super) fn organize(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(nav) = &mut self.episodes.navigator {
            nav.organizing = on;
            nav.selection.clear();
            nav.anchor = None;
            nav.name
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.focus.focus(window);
            cx.notify();
        }
    }

    fn create_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(nav) = &self.episodes.navigator else {
            return;
        };
        let value = nav.name.read(cx).value();
        let name = value.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            self.report("Enter a group name", cx);
            return;
        }
        self.move_episodes(Some(name), window, cx);
    }

    fn move_episodes(&mut self, group: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_episode() {
            return;
        }
        let Some(nav) = &mut self.episodes.navigator else {
            return;
        };
        if nav.selection.is_empty() {
            self.report("Select videos to group", cx);
            return;
        }
        let selected = std::mem::take(&mut nav.selection);
        nav.query
            .update(cx, |field, cx| field.set_value("", window, cx));
        if let Some(group) = group {
            self.episodes.collapsed.remove(group);
        }
        self.episodes.assign_group(&selected, group);
        self.organize(false, window, cx);
    }

    fn group_controls(&self, nav: &Navigator, cx: &Context<Self>) -> Div {
        let selected = nav.selection.len();
        let groups = self
            .episodes
            .groups
            .values()
            .cloned()
            .collect::<BTreeSet<_>>();
        let editor = cx.entity().downgrade();
        let matches = self.matching_episodes(nav.query.read(cx).value().trim());
        let all_selected = !matches.is_empty() && matches.iter().all(|i| nav.selection.contains(i));
        let tabs = nav.selection.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                row()
                    .items_center()
                    .child(button(
                        "select-all-tabs",
                        if all_selected { "Clear" } else { "Select all" },
                        false,
                        cx.listener(move |editor, _, _, cx| {
                            if let Some(nav) = &mut editor.episodes.navigator {
                                if all_selected {
                                    nav.selection.clear();
                                } else {
                                    nav.selection.extend(matches.iter().copied());
                                }
                                nav.anchor = None;
                                cx.notify();
                            }
                        }),
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(
                        Button::new("rename-tabs")
                            .small()
                            .outline()
                            .label("Rename")
                            .disabled(selected == 0)
                            .on_click(cx.listener(move |editor, _, window, cx| {
                                editor.start_rename(Target::Tabs(tabs.clone()), window, cx)
                            })),
                    ),
            )
            .child(
                row()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(Input::new(&nav.name).small()),
                    )
                    .child(
                        form_button("create-episode-group", "check", "Group")
                            .disabled(selected == 0)
                            .on_click(
                                cx.listener(|editor, _, window, cx| {
                                    editor.create_group(window, cx)
                                }),
                            ),
                    ),
            )
            .child(
                row()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .child(format!("{selected} selected")),
                    )
                    .when(!groups.is_empty(), |r| {
                        r.child(
                            form_button("move-episodes", "chevron-down", "Move to")
                                .disabled(selected == 0)
                                .dropdown_menu(move |mut menu, _, _| {
                                    for name in &groups {
                                        let name = name.clone();
                                        menu = menu.item(menu_item(
                                            &editor,
                                            name.clone(),
                                            move |e, w, c| e.move_episodes(Some(&name), w, c),
                                        ));
                                    }
                                    menu.separator().item(menu_item(
                                        &editor,
                                        "Ungroup",
                                        |e, w, c| e.move_episodes(None, w, c),
                                    ))
                                }),
                        )
                    }),
            )
    }

    pub(in crate::ui) fn episode_navigator(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let nav = self.episodes.navigator.as_ref()?;
        let p = palette(cx);
        let query = nav.query.read(cx).value();
        let matches = self.matching_episodes(query.trim());
        let enabled = self.can_change_episode() && nav.slide.open;
        let mut list = div()
            .id("episode-rows")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&nav.scroll)
            .pr(px(10.));
        if matches.is_empty() {
            list = list.child(
                div()
                    .p(px(8.))
                    .text_color(rgb(p.muted))
                    .child("No matching videos"),
            );
        }
        for (group_index, (name, indices)) in
            self.episodes.sections(&matches).into_iter().enumerate()
        {
            if !self.episodes.groups.is_empty() {
                let collapsed = self.episodes.collapsed.contains(&name) && query.trim().is_empty();
                let title = if name.is_empty() {
                    "Ungrouped".to_owned()
                } else {
                    name.clone()
                };
                let active = indices.contains(&self.episodes.active);
                let label = format!("{} · {}", title, indices.len());
                let rename = name.clone();
                list = list.child(
                    div()
                        .when(!rename.is_empty(), |r| {
                            r.on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |editor, e: &MouseDownEvent, window, cx| {
                                    editor.rename_menu(
                                        Target::Group(rename.clone()),
                                        e.position,
                                        window,
                                        cx,
                                    )
                                }),
                            )
                        })
                        .child(
                            Button::new(("episode-group", group_index))
                                .small()
                                .ghost()
                                .w_full()
                                .when(self.cue_popup.is_none(), |row| row.tooltip(label.clone()))
                                .icon(icon(if collapsed {
                                    "chevron-right"
                                } else {
                                    "chevron-down"
                                }))
                                .child(
                                    div()
                                        .w(px(180.))
                                        .truncate()
                                        .text_color(rgb(if active {
                                            p.accent_text()
                                        } else {
                                            p.text
                                        }))
                                        .child(label),
                                )
                                .disabled(!query.trim().is_empty())
                                .on_click(cx.listener(move |editor, _, _, cx| {
                                    editor.episodes.toggle_group(&name);
                                    cx.notify();
                                })),
                        ),
                );
                if collapsed {
                    continue;
                }
            }
            for i in indices {
                let active = i == self.episodes.active;
                let checked = nav.selection.contains(&i);
                let foreground = if active { p.accent_text() } else { p.text };
                let title = self.episode_title(i);
                list = list.child(
                    div()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |editor, e: &MouseDownEvent, window, cx| {
                                editor.rename_menu(Target::Tabs([i].into()), e.position, window, cx)
                            }),
                        )
                        .child(
                            crate::ui::button_base(("video-row", i), active, p, foreground, cx)
                                .w_full()
                                .h(px(27.))
                                .disabled(!enabled)
                                .when(self.cue_popup.is_none(), |row| row.tooltip(title.clone()))
                                .when(nav.organizing, |b| {
                                    b.icon(icon(if checked { "check" } else { "square" }))
                                })
                                .child(div().w(px(174.)).truncate().child(title))
                                .on_click(cx.listener(
                                    move |editor, event: &ClickEvent, window, cx| {
                                        editor.pick_episode(i, event.modifiers().shift, window, cx);
                                    },
                                )),
                        ),
                );
            }
        }
        let organizing = nav.organizing;
        Some(
            div()
                .flex_none()
                .w(px(WIDTH))
                .h_full()
                .bg(rgb(p.panel))
                .border_r_1()
                .border_color(rgb(p.line))
                .flex()
                .flex_col()
                .gap(px(7.))
                .pl(px(10.))
                .py(px(8.))
                .ml(px(WIDTH * (nav.slide.progress - 1.)))
                .when(!Episodes::docked(window), |panel| {
                    panel.absolute().top_0().left_0().occlude()
                })
                .child(
                    row()
                        .items_center()
                        .pr(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Videos · {}", self.episodes.others.len() + 1)),
                        )
                        .child(button(
                            "organize-episodes",
                            if organizing { "Done" } else { "Organize" },
                            organizing,
                            cx.listener(move |editor, _, window, cx| {
                                editor.organize(!organizing, window, cx)
                            }),
                            cx,
                        ))
                        .child(
                            Button::new("close-episodes")
                                .small()
                                .ghost()
                                .icon(icon("x"))
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.toggle_navigator(window, cx)
                                })),
                        ),
                )
                .child(div().pr(px(10.)).child(Input::new(&nav.query).small()))
                .when(organizing, |panel| {
                    panel.child(self.group_controls(nav, cx).pr(px(10.)))
                })
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(list)
                        .child(
                            nav.thumb
                                .vertical(nav.scroll.clone(), cx.entity_id(), |_| {}),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Episodes, Slide};
    use std::time::Duration;

    #[test]
    fn sidebar_reverses_from_the_current_position_and_settles() {
        let mut slide = Slide::new(true, 0.);
        assert!(slide.advance(slide.started + Duration::from_millis(70)));
        assert!(slide.progress > 0. && slide.progress < 1.);
        let mut closing = Slide::new(false, slide.progress);
        assert!(closing.advance(closing.started));
        assert_eq!(closing.progress, slide.progress);
        assert!(!closing.advance(closing.started + Duration::from_millis(180)));
        assert_eq!(closing.progress, 0.);
        assert!(!slide.advance(slide.started + Duration::from_millis(230)));
        assert_eq!(slide.progress, 1.);
    }

    #[test]
    fn removing_a_tab_keeps_its_neighbors_in_their_groups() {
        let mut tabs = Episodes::default();
        tabs.assign_group(&[0, 1, 2].into(), Some("Review"));
        tabs.assign_group(&[3, 4].into(), Some("Draft"));
        tabs.remove_membership(1);
        tabs.assign_group(&[1].into(), None);
        assert_eq!(
            tabs.sections(&[0, 1, 2, 3]),
            [
                ("Review".into(), vec![0]),
                ("Draft".into(), vec![2, 3]),
                (String::new(), vec![1]),
            ]
        );
        assert_eq!(tabs.sections(&[3]), [("Draft".into(), vec![3])]);
    }
}
