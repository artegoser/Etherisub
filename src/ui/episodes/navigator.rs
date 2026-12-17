use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
};

use super::{
    Editor, Episodes,
    drops::{Destination, Dragged},
    rename::Target,
    strip::clipped,
};
use crate::ui::{icon, palette, scrolling::ScrollThumb};

const WIDTH: f32 = 250.;
const TOGGLE_WIDTH: f32 = 42.;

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
    pub(super) focus: FocusHandle,
    query: Entity<InputState>,
    _search: Subscription,
    scroll: ScrollHandle,
    thumb: ScrollThumb,
    pub(super) selection: BTreeSet<usize>,
    pub(super) anchor: Option<usize>,
    pub(super) folder: Option<String>,
}

impl Navigator {
    fn new(window: &mut Window, cx: &mut Context<Editor>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find by name, number or folder"));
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
                        editor.pick_episode(index, window, cx);
                    }
                }
                _ => {}
            }
        });
        Self {
            slide: Slide::new(true, 0.),
            focus: cx.focus_handle(),
            query,
            _search: search,
            scroll: ScrollHandle::new(),
            thumb: ScrollThumb::default(),
            selection: Default::default(),
            anchor: None,
            folder: None,
        }
    }

    fn select(&mut self, index: usize, range: bool, visible: &[usize]) {
        self.folder = None;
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

    pub(in crate::ui) fn header_width(&self) -> f32 {
        self.navigator.as_ref().map_or(TOGGLE_WIDTH, |nav| {
            (WIDTH * nav.slide.progress).max(TOGGLE_WIDTH)
        })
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

    pub(super) fn assign_group(&mut self, indices: &BTreeSet<usize>, group: Option<&str>) {
        if let Some(name) = group {
            self.folders.insert(name.to_owned());
        }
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
            nav.folder = None;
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
            nav.selection.clear();
            nav.anchor = None;
            nav.folder = None;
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
        nav.selection.clear();
        nav.anchor = None;
        nav.folder = None;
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
        let focused = nav.query.read(cx).focus_handle(cx).is_focused(window);
        if key.key == "escape"
            && nav.slide.open
            && (focused
                || !Episodes::docked(window)
                || !nav.selection.is_empty()
                || nav.folder.is_some())
        {
            if !nav.selection.is_empty() || nav.folder.is_some() {
                self.clear_video_selection();
                cx.notify();
            } else {
                self.toggle_navigator(window, cx);
            }
            cx.stop_propagation();
            return true;
        }
        if !focused && nav.slide.open && nav.focus.is_focused(window) {
            if key.key == "a"
                && (key.modifiers.control || key.modifiers.platform)
                && !nav.selection.is_empty()
            {
                self.select_all_videos(cx);
                return true;
            }
            if !nav.selection.is_empty() {
                match key.key.as_str() {
                    "delete" => self.confirm_remove_tabs(nav.selection.clone(), window, cx),
                    "enter" => self.pick_episode(*nav.selection.first().unwrap(), window, cx),
                    _ => return false,
                }
                return true;
            }
        }
        focused && !key.modifiers.control && !key.modifiers.platform
    }

    pub(super) fn pick_episode(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_episode() {
            return;
        }
        self.switch_episode(index, window, cx);
        self.episodes.reveal_group();
        if !Episodes::docked(window) && self.episodes.sidebar_open() {
            self.toggle_navigator(window, cx);
        }
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn reset_video_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(nav) = &self.episodes.navigator {
            nav.query
                .update(cx, |field, cx| field.set_value("", window, cx));
            nav.scroll.set_offset(Point::default());
        }
    }

    pub(super) fn clear_video_selection(&mut self) {
        if let Some(nav) = &mut self.episodes.navigator {
            nav.anchor = None;
            nav.folder = None;
            nav.selection.clear();
        }
    }

    pub(super) fn select_all_videos(&mut self, cx: &mut Context<Self>) {
        if let Some(nav) = &self.episodes.navigator {
            let matches = self.matching_episodes(nav.query.read(cx).value().trim());
            if let Some(nav) = &mut self.episodes.navigator {
                nav.folder = None;
                nav.selection = matches.into_iter().collect();
            }
            cx.notify();
        }
    }

    fn folder_rows(&self, query: &str) -> Vec<(String, Vec<usize>)> {
        let mut rows = self.episodes.sections(&self.matching_episodes(query));
        let root = rows
            .last()
            .is_some_and(|(name, _)| name.is_empty())
            .then(|| rows.pop().unwrap());
        for folder in &self.episodes.folders {
            if !rows.iter().any(|(name, _)| name == folder)
                && folder.to_lowercase().contains(&query.to_lowercase())
            {
                rows.insert(0, (folder.clone(), Vec::new()));
            }
        }
        rows.extend(root);
        rows
    }

    pub(super) fn reveal_rename_row(
        &mut self,
        target: &Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(nav) = &self.episodes.navigator else {
            return;
        };
        let scroll = nav.scroll.clone();
        let query = nav.query.read(cx).value();
        if matches!(target, Target::NewFolder(_)) {
            self.reset_video_filter(window, cx);
            return;
        }
        let (group, tab) = match target {
            Target::Group(folder) => (folder.clone(), None),
            Target::Tabs(tabs) if tabs.len() == 1 => {
                let i = *tabs.first().unwrap();
                (
                    self.episodes.groups.get(&i).cloned().unwrap_or_default(),
                    Some(i),
                )
            }
            _ => return,
        };
        if tab.is_some() {
            self.episodes.collapsed.remove(&group);
        }
        let filtered = !query.trim().is_empty();
        let mut row = 0;
        for (folder, indices) in self.folder_rows(query.trim()) {
            if folder == group && tab.is_none_or(|i| indices.contains(&i)) {
                if let Some(i) = tab {
                    row += usize::from(!self.episodes.folders.is_empty())
                        + indices.iter().position(|&n| n == i).unwrap();
                }
                scroll.scroll_to_item(row);
                return;
            }
            row += 1;
            if filtered || !self.episodes.collapsed.contains(&folder) {
                row += indices.len();
            }
        }
        if filtered {
            self.reset_video_filter(window, cx);
            self.reveal_rename_row(target, window, cx);
        }
    }

    fn video_click(
        &mut self,
        i: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if !self.can_change_episode() {
            return;
        }
        let mods = event.modifiers();
        if mods.control || mods.platform || mods.shift {
            let Some(nav) = &self.episodes.navigator else {
                return;
            };
            let query = nav.query.read(cx).value();
            let visible = self
                .folder_rows(query.trim())
                .into_iter()
                .filter(|(name, _)| {
                    !self.episodes.collapsed.contains(name) || !query.trim().is_empty()
                })
                .flat_map(|(_, indices)| indices)
                .collect::<Vec<_>>();
            if let Some(nav) = &mut self.episodes.navigator {
                nav.select(i, mods.shift, &visible);
                nav.focus.focus(window);
            }
            cx.notify();
        } else {
            self.pick_episode(i, window, cx);
            if let Some(nav) = &mut self.episodes.navigator
                && nav.slide.open
            {
                nav.anchor = Some(i);
                nav.selection.insert(i);
                nav.focus.focus(window);
            }
        }
    }

    fn video_row(&self, i: usize, nav: &Navigator, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let selected = nav.selection.contains(&i);
        let active = i == self.episodes.active && nav.selection.is_empty();
        let title = self.episode_title(i);
        let short = clipped(&title, 161., cx);
        let color = if active || selected {
            p.accent_text()
        } else {
            p.text
        };
        let drag = Dragged(self.episodes.drag_indices(i));
        let row = div()
            .id(("video-row", i))
            .flex_none()
            .flex()
            .items_center()
            .h(px(28.))
            .gap(px(7.))
            .pl(px(27.))
            .pr(px(6.))
            .rounded(px(5.))
            .cursor_pointer()
            .text_color(rgb(color))
            .when(active || selected, |r| {
                r.bg(rgb(if selected {
                    p.selection()
                } else {
                    p.selected()
                }))
            })
            .hover(move |r| r.bg(rgb(p.selected_hover())))
            .child(
                icon("video")
                    .xsmall()
                    .text_color(rgb(if active { color } else { p.muted })),
            )
            .child(div().min_w_0().flex_1().truncate().child(short.clone()))
            .when(short.as_ref() != title && self.cue_popup.is_none(), |r| {
                r.tooltip(move |_, cx| cx.new(|_| Tooltip::new(title.clone())).into())
            })
            .on_click(cx.listener(move |editor, event: &ClickEvent, window, cx| {
                editor.video_click(i, event, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |editor, e: &MouseDownEvent, window, cx| {
                    editor.video_menu(i, e.position, window, cx)
                }),
            )
            .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()));
        self.drop_target(row, Destination::Tab(i), cx)
    }

    fn folder_row(
        &self,
        index: usize,
        name: String,
        count: usize,
        filtered: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = palette(cx);
        let closed = self.episodes.collapsed.contains(&name) && !filtered;
        let title = if name.is_empty() {
            "Ungrouped".to_owned()
        } else {
            name.clone()
        };
        let short = clipped(&title, 151., cx);
        let dest = if name.is_empty() {
            Destination::Root
        } else {
            Destination::Folder(name.clone())
        };
        let context = name.clone();
        let row = div()
            .id(("video-folder", index))
            .flex_none()
            .flex()
            .h(px(30.))
            .items_center()
            .gap(px(5.))
            .px(px(5.))
            .rounded(px(5.))
            .cursor_pointer()
            .hover(move |r| r.bg(rgb(p.field)))
            .child(
                icon(if closed {
                    "chevron-right"
                } else {
                    "chevron-down"
                })
                .small()
                .text_color(rgb(p.muted)),
            )
            .child(icon("folder-open").small().text_color(rgb(p.accent_text())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(short.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child(count.to_string()),
            )
            .when(short.as_ref() != title && self.cue_popup.is_none(), |r| {
                r.tooltip(move |_, cx| cx.new(|_| Tooltip::new(title.clone())).into())
            })
            .when(!name.is_empty(), |r| {
                r.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |editor, e: &MouseDownEvent, window, cx| {
                        editor.folder_menu(context.clone(), e.position, window, cx);
                    }),
                )
            })
            .when(
                self.episodes
                    .navigator
                    .as_ref()
                    .and_then(|nav| nav.folder.as_ref())
                    == Some(&name),
                |row| row.bg(rgb(p.selected())),
            )
            .on_click(cx.listener(move |editor, _, window, cx| {
                cx.stop_propagation();
                editor.clear_video_selection();
                if let Some(nav) = &mut editor.episodes.navigator
                    && !name.is_empty()
                {
                    nav.folder = Some(name.clone());
                    nav.focus.focus(window);
                }
                if !filtered {
                    editor.episodes.toggle_group(&name);
                }
                cx.notify();
            }));
        self.drop_target(row, dest, cx)
    }

    pub(in crate::ui) fn sidebar_header(&self, cx: &Context<Self>) -> Div {
        let p = palette(cx);
        let enabled = self.can_change_episode();
        let width = self.episodes.header_width();
        div()
            .flex_none()
            .flex()
            .items_center()
            .w(px(width))
            .h_full()
            .overflow_hidden()
            .bg(rgb(p.panel))
            .border_color(rgb(p.line))
            .when_else(
                self.episodes.navigator.is_some(),
                |header| header.border_r_1(),
                |header| header.border_b_1(),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(TOGGLE_WIDTH))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        crate::ui::icon_button(
                            "episode-list",
                            "layout-sidebar",
                            crate::ui::IconLabel::Hint("Toggle video sidebar"),
                            false,
                            cx.listener(|editor, _, window, cx| {
                                editor.toggle_navigator(window, cx)
                            }),
                            cx,
                        )
                        .w(px(28.))
                        .h(px(28.))
                        .disabled(!enabled),
                    ),
            )
            .when(width > TOGGLE_WIDTH, |header| {
                header.child(
                    div()
                        .flex_none()
                        .w(px(WIDTH - TOGGLE_WIDTH - 1.))
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .pr(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Videos · {}", self.episodes.others.len() + 1)),
                        )
                        .child(
                            Button::new("sidebar-add-videos")
                                .small()
                                .ghost()
                                .icon(icon("plus"))
                                .tooltip("Add videos")
                                .disabled(!enabled)
                                .on_click(cx.listener(|e, _, w, c| e.add_videos(w, c))),
                        )
                        .child(
                            Button::new("sidebar-new-folder")
                                .small()
                                .ghost()
                                .icon(icon("folder-plus"))
                                .tooltip("New folder")
                                .disabled(!enabled)
                                .on_click(
                                    cx.listener(|e, _, w, c| {
                                        e.new_folder(Default::default(), w, c)
                                    }),
                                ),
                        )
                        .opacity((width - TOGGLE_WIDTH) / (WIDTH - TOGGLE_WIDTH)),
                )
            })
    }

    pub(in crate::ui) fn episode_navigator(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let nav = self.episodes.navigator.as_ref()?;
        let p = palette(cx);
        let query = nav.query.read(cx).value();
        let filtered = !query.trim().is_empty();
        let mut list = div()
            .id("episode-rows")
            .track_focus(&nav.focus)
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&nav.scroll)
            .pr(px(9.));
        let editing = self
            .episodes
            .rename
            .as_ref()
            .filter(|edit| !edit.in_strip)
            .map(|edit| &edit.target);
        if matches!(editing, Some(Target::NewFolder(_))) {
            list = list.child(self.name_field(cx).min_h(px(30.)));
        }
        let rows = self.folder_rows(query.trim());
        if rows.is_empty() {
            list = list.child(
                div()
                    .p(px(8.))
                    .text_color(rgb(p.muted))
                    .child("No matching videos"),
            );
        }
        for (index, (name, indices)) in rows.into_iter().enumerate() {
            if !self.episodes.folders.is_empty() {
                let collapsed = self.episodes.collapsed.contains(&name) && !filtered;
                if matches!(editing, Some(Target::Group(folder)) if *folder == name) {
                    list = list.child(self.name_field(cx).min_h(px(30.)));
                } else {
                    list = list.child(self.folder_row(index, name, indices.len(), filtered, cx));
                }
                if collapsed {
                    continue;
                }
            }
            for i in indices {
                if matches!(editing, Some(Target::Tabs(tabs)) if tabs.len() == 1 && tabs.contains(&i))
                {
                    list = list.child(self.name_field(cx).min_h(px(28.)));
                } else {
                    list = list.child(self.video_row(i, nav, cx));
                }
            }
        }
        let blank = div()
            .id("video-list-space")
            .flex_1()
            .min_h(px(46.))
            .w_full()
            .on_click(cx.listener(|editor, _, window, cx| {
                editor.clear_video_selection();
                editor.focus.focus(window);
                cx.notify();
            }));
        list = list.child(blank);
        let list = self.drop_target(list, Destination::Root, cx);
        let tabs = nav.selection.clone();
        let count = tabs.len();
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
                .child(div().pr(px(10.)).child(Input::new(&nav.query).small()))
                .when(
                    matches!(editing, Some(Target::Tabs(tabs)) if tabs.len() > 1),
                    |panel| panel.child(self.name_field(cx).pr(px(10.))),
                )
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
                )
                .when(count > 1 && editing.is_none(), |panel| {
                    panel.child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .items_center()
                            .pr(px(8.))
                            .child(div().flex_1().text_xs().child(format!("{count} selected")))
                            .child(
                                Button::new("select-all-tabs")
                                    .small()
                                    .ghost()
                                    .label("All")
                                    .on_click(cx.listener(|e, _, _, cx| e.select_all_videos(cx))),
                            )
                            .child(
                                Button::new("rename-selection")
                                    .small()
                                    .ghost()
                                    .label("Rename")
                                    .on_click(cx.listener(move |e, _, w, c| {
                                        e.start_rename(Target::Tabs(tabs.clone()), w, c)
                                    })),
                            )
                            .child(
                                Button::new("clear-selection")
                                    .small()
                                    .ghost()
                                    .icon(icon("x"))
                                    .on_click(cx.listener(|e, _, _, cx| {
                                        e.clear_video_selection();
                                        cx.notify();
                                    })),
                            ),
                    )
                }),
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
