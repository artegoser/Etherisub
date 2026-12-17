use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    tooltip::Tooltip,
};

use super::{Editor, Episodes, HEIGHT, rename::Target};
use crate::ui::{
    FONT,
    drawing::text_run,
    icon, palette,
    selector::{Choice, Selector},
};

fn group_title(name: &str) -> &str {
    if name.is_empty() { "Ungrouped" } else { name }
}

fn clipped(title: &str, width: f32, cx: &App) -> SharedString {
    let font = font(FONT);
    let mut runs = vec![text_run(
        title.len(),
        font.clone(),
        rgb(palette(cx).text).into(),
    )];
    cx.text_system().line_wrapper(font, px(13.)).truncate_line(
        title.to_owned().into(),
        px(width.max(0.)),
        "…",
        &mut runs,
    )
}

impl Episodes {
    fn group(&self, i: usize) -> &str {
        self.groups.get(&i).map_or("", String::as_str)
    }

    pub(super) fn reveal_group(&mut self) {
        let name = self.groups.get(&self.active).map_or("", String::as_str);
        self.collapsed.remove(name);
    }

    pub(super) fn toggle_group(&mut self, name: &str) {
        if !self.collapsed.remove(name) {
            self.collapsed.insert(name.to_owned());
        }
    }

    fn siblings(&self) -> Vec<usize> {
        (0..=self.others.len())
            .filter(|&i| self.group(i) == self.group(self.active))
            .collect()
    }

    pub(super) fn adjacent(&self, reverse: bool) -> usize {
        let tabs = self.siblings();
        let pos = tabs.iter().position(|&i| i == self.active).unwrap();
        tabs[(pos + if reverse { tabs.len() - 1 } else { 1 }) % tabs.len()]
    }

    fn visible_tabs(&self, available: f32) -> Vec<usize> {
        if !self.groups.is_empty() && self.collapsed.contains(self.group(self.active)) {
            return Vec::new();
        }
        let tabs = self.siblings();
        let pos = tabs.iter().position(|&i| i == self.active).unwrap();
        let visible = ((available / 126.) as usize).clamp(1, tabs.len());
        let start = pos.saturating_sub(visible / 2).min(tabs.len() - visible);
        tabs[start..start + visible].to_vec()
    }

    fn resume_index(&self, indices: &[usize]) -> usize {
        self.recent
            .iter()
            .rev()
            .copied()
            .find(|i| indices.contains(i))
            .unwrap_or(indices[0])
    }
}

impl Editor {
    fn group_strip(&self, bar: Div, available: f32, cx: &Context<Self>) -> (Div, f32) {
        let tabs = &self.episodes;
        if tabs.groups.is_empty() {
            return (bar, available);
        }
        let sections = tabs.sections(&(0..=tabs.others.len()).collect::<Vec<_>>());
        let width = ((available - 260.) / sections.len() as f32).min(198.);
        let enabled = self.can_change_episode();
        if width < 122. {
            let width = (available * 0.44).min(198.);
            let mut selected = None;
            let choices = sections
                .iter()
                .map(|(name, indices)| {
                    let i = if indices.contains(&tabs.active) {
                        tabs.active
                    } else {
                        tabs.resume_index(indices)
                    };
                    if i == tabs.active {
                        selected = Some(i);
                    }
                    Choice::new(i, group_title(name).to_owned())
                })
                .collect();
            let selector = Selector::new(
                "tab-groups",
                "Group",
                cx.entity().downgrade(),
                |index, editor, window, cx| {
                    editor.switch_episode(index, window, cx);
                    editor.episodes.reveal_group();
                    cx.notify();
                },
            )
            .icon("folder-open")
            .group("Groups", choices)
            .selected(selected)
            .width(px(width - 4.))
            .menu_width(px(320.))
            .disabled(!enabled);
            return (bar.child(selector), available - width);
        }
        let p = palette(cx);
        let remaining = available - width * sections.len() as f32;
        let bar = bar.children(
            sections
                .into_iter()
                .enumerate()
                .map(|(key, (name, indices))| {
                    let active = indices.contains(&tabs.active);
                    let expanded = active && !tabs.collapsed.contains(&name);
                    let index = tabs.resume_index(&indices);
                    let title = group_title(&name).to_owned();
                    let short = clipped(&title, width - 63., cx);
                    let color = if active { p.accent_text() } else { p.muted };
                    div()
                        .id(("tab-group", key))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .px(px(6.))
                        .w(px(width - 4.))
                        .h(px(28.))
                        .rounded(px(6.))
                        .text_color(rgb(color))
                        .child(
                            icon(if expanded {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            })
                            .small()
                            .text_color(rgb(color)),
                        )
                        .child(div().min_w_0().flex_1().truncate().child(short.clone()))
                        .child(div().text_xs().child(indices.len().to_string()))
                        .when(self.cue_popup.is_none() && short.as_ref() != title, |row| {
                            row.tooltip(move |_, cx| cx.new(|_| Tooltip::new(title.clone())).into())
                        })
                        .when(enabled && !name.is_empty(), |row| {
                            let name = name.clone();
                            row.on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |editor, e: &MouseDownEvent, window, cx| {
                                    editor.rename_menu(
                                        Target::Group(name.clone()),
                                        e.position,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                        })
                        .when(enabled, |row| {
                            row.cursor_pointer().hover(|s| s.bg(rgb(p.field))).on_click(
                                cx.listener(move |editor, _, window, cx| {
                                    if active {
                                        editor.episodes.toggle_group(&name);
                                        cx.notify();
                                    } else {
                                        editor.switch_episode(index, window, cx);
                                    }
                                }),
                            )
                        })
                }),
        );
        (
            bar.child(div().flex_none().h(px(16.)).w(px(1.)).bg(rgb(p.line))),
            remaining - 5.,
        )
    }

    pub(in crate::ui) fn episode_bar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let active = self.episodes.active;
        let count = self.episodes.others.len() + 1;
        let enabled = self.can_change_episode();
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(HEIGHT))
            .px(px(8.))
            .gap(px(4.))
            .border_b_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.panel));
        let bar = bar.child(
            crate::ui::icon_button(
                "episode-list",
                "layout-sidebar",
                crate::ui::IconLabel::Hint("Toggle video sidebar"),
                self.episodes.sidebar_open(),
                cx.listener(|editor, _, window, cx| editor.toggle_navigator(window, cx)),
                cx,
            )
            .w(px(28.))
            .h(px(28.))
            .disabled(!enabled),
        );
        let available = (f32::from(window.viewport_size().width) - 300.).max(120.);
        let (bar, available) = self.group_strip(bar, available, cx);
        let indices = self.episodes.visible_tabs(available);
        let width = (available / indices.len().max(1) as f32).min(202.);
        bar.children(indices.into_iter().map(|i| {
            let current = active == i;
            let color = if current { p.accent_text() } else { p.muted };
            let label = self.episode_title(i);
            let short = clipped(
                &label,
                width - if current && count > 1 { 44. } else { 18. },
                cx,
            );
            div()
                .id(("episode", i))
                .flex()
                .items_center()
                .w(px(width - 4.))
                .h(px(28.))
                .rounded(px(6.))
                .when(current, |row| row.bg(rgb(p.selected())))
                .when(!current && enabled, |row| row.hover(|s| s.bg(rgb(p.field))))
                .child(
                    div()
                        .id(("episode-title", i))
                        .flex()
                        .h_full()
                        .items_center()
                        .justify_center()
                        .px(px(6.))
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(color))
                        .when(self.cue_popup.is_none() && short.as_ref() != label, |row| {
                            row.tooltip(move |_, cx| cx.new(|_| Tooltip::new(label.clone())).into())
                        })
                        .child(div().min_w_0().truncate().child(short))
                        .when(enabled, |row| {
                            row.cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |editor, e: &MouseDownEvent, window, cx| {
                                        editor.rename_menu(
                                            Target::Tabs([i].into()),
                                            e.position,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .on_click(cx.listener(
                                    move |editor, event: &ClickEvent, window, cx| {
                                        if current && event.click_count() == 2 {
                                            editor.start_rename(
                                                Target::Tabs([i].into()),
                                                window,
                                                cx,
                                            );
                                        } else {
                                            editor.switch_episode(i, window, cx);
                                        }
                                    },
                                ))
                        }),
                )
                .when(current && count > 1, |row| {
                    row.child(
                        Button::new("remove-episode")
                            .small()
                            .ghost()
                            .icon(icon("x"))
                            .tooltip("Remove tab from project")
                            .disabled(!enabled)
                            .on_click(cx.listener(|editor, _, window, cx| {
                                editor.confirm_remove_episode(window, cx)
                            })),
                    )
                })
        }))
        .child(
            Button::new("new-episode")
                .small()
                .ghost()
                .icon(icon("plus"))
                .tooltip("New empty tab")
                .disabled(!enabled)
                .on_click(cx.listener(|editor, _, window, cx| editor.new_episode(window, cx))),
        )
        .child(div().flex_1())
        .child(
            crate::ui::controls::form_button("styles-library", "squares", "Styles")
                .disabled(!enabled)
                .on_click(cx.listener(|editor, _, window, cx| editor.open_styles(window, cx))),
        )
        .child(
            crate::ui::controls::form_button("add-videos", "video", "Add videos")
                .disabled(!enabled)
                .on_click(cx.listener(|editor, _, window, cx| editor.add_videos(window, cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{super::Episode, Episodes};

    #[test]
    fn strip_and_keyboard_stay_in_the_active_group_and_resume_the_last_tab() {
        let mut tabs = Episodes::default();
        tabs.others.resize_with(5, Episode::default);
        tabs.groups = [
            (0, "A".into()),
            (2, "A".into()),
            (3, "B".into()),
            (4, "B".into()),
        ]
        .into();
        assert_eq!(tabs.visible_tabs(800.), [0, 2]);
        assert_eq!(tabs.adjacent(true), 2);
        let outgoing = tabs.exchange(2, Episode::default());
        assert_eq!(tabs.adjacent(false), 0);
        tabs.toggle_group("A");
        assert!(tabs.visible_tabs(800.).is_empty());
        let outgoing = tabs.exchange(4, outgoing);
        assert_eq!(tabs.visible_tabs(130.), [4]);
        let resume = tabs.resume_index(&[0, 2]);
        assert_eq!(resume, 2);
        let outgoing = tabs.exchange(resume, outgoing);
        assert_eq!(tabs.visible_tabs(800.), [0, 2]);
        tabs.exchange(1, outgoing);
        assert_eq!(tabs.visible_tabs(800.), [1, 5]);
    }
}
