use std::time::Instant;

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    tooltip::Tooltip,
};

use super::{
    Editor, Episodes, HEIGHT,
    drops::{Destination, Dragged},
    rename::Target,
};
use crate::ui::{
    FONT,
    drawing::text_run,
    icon, palette,
    selector::{Choice, Selector},
    theme::mix,
};

fn group_title(name: &str) -> &str {
    if name.is_empty() { "Ungrouped" } else { name }
}

pub(super) fn clipped(title: &str, width: f32, cx: &App) -> SharedString {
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

    fn begin_reveal(&mut self) {
        let active = self.groups.get(&self.active).map_or("", String::as_str);
        let open = (!self.collapsed.contains(active)).then_some(active);
        self.reveal.begin(open, Instant::now());
    }

    pub(super) fn toggle_group(&mut self, name: &str) {
        if self.group(self.active) == name {
            self.begin_reveal();
        }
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
        Self::windowed(&self.siblings(), self.active, available).to_vec()
    }

    fn windowed(tabs: &[usize], active: usize, available: f32) -> &[usize] {
        let pos = tabs.iter().position(|&i| i == active).unwrap();
        let visible = ((available / 126.) as usize).clamp(1, tabs.len());
        let start = pos.saturating_sub(visible / 2).min(tabs.len() - visible);
        &tabs[start..start + visible]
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
    fn episode_tab(
        &self,
        i: usize,
        width: f32,
        tint: Option<u32>,
        cx: &Context<Self>,
    ) -> AnyElement {
        if self.episodes.rename.as_ref().is_some_and(|edit| {
            edit.in_strip && matches!(&edit.target, Target::Tabs(tabs) if tabs.contains(&i))
        }) {
            return self
                .name_field(cx)
                .w(px(width - 4.))
                .h(px(28.))
                .flex_none()
                .into_any_element();
        }
        let current = self.episodes.active == i;
        let count = self.episodes.others.len() + 1;
        let enabled = self.can_change_episode();
        let p = palette(cx);
        let color = if current {
            tint.map_or(p.accent_text(), |_| p.text)
        } else {
            p.muted
        };
        let label = self.episode_title(i);
        let short = clipped(
            &label,
            width - if current && count > 1 { 44. } else { 18. },
            cx,
        );
        let row = div()
            .id(("episode", i))
            .flex()
            .items_center()
            .w(px(width - 4.))
            .flex_none()
            .h(px(28.))
            .rounded(px(6.))
            .when(current, |row| {
                row.bg(rgb(tint.map_or(p.selected(), |tone| mix(p.panel, tone, 16))))
            })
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
                            .on_drag(Dragged(self.episodes.drag_indices(i)), |drag, _, _, cx| {
                                cx.new(|_| drag.clone())
                            })
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |editor, e: &MouseDownEvent, window, cx| {
                                    editor.video_menu(i, e.position, window, cx);
                                }),
                            )
                            .on_click(cx.listener(move |editor, event: &ClickEvent, window, cx| {
                                if current && event.click_count() == 2 {
                                    editor.start_rename(Target::Tabs([i].into()), window, cx);
                                } else {
                                    editor.switch_episode(i, window, cx);
                                }
                            }))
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
            });
        self.drop_target(row, Destination::Tab(i), cx)
            .into_any_element()
    }

    fn folder_label(
        &self,
        key: usize,
        name: String,
        indices: &[usize],
        width: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = palette(cx);
        let tabs = &self.episodes;
        let active = indices.contains(&tabs.active);
        let expanded = active && !tabs.collapsed.contains(&name);
        let index = tabs.resume_index(indices);
        let enabled = self.can_change_episode();
        let title = group_title(&name).to_owned();
        let short = clipped(&title, width - 58., cx);
        let tone = p.tab_group(key);
        let background = if active { tone } else { mix(p.panel, tone, 12) };
        let color = if active {
            p.panel
        } else {
            mix(tone, p.text, 45)
        };
        let dest = if name.is_empty() {
            Destination::Root
        } else {
            Destination::Folder(name.clone())
        };
        let row = div()
            .id(("tab-group", key))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(7.))
            .w(px(width))
            .h(px(24.))
            .rounded(px(5.))
            .bg(rgb(background))
            .text_color(rgb(color))
            .child(
                icon(if expanded {
                    "chevron-down"
                } else {
                    "chevron-right"
                })
                .xsmall()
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
                        editor.folder_menu(name.clone(), e.position, window, cx);
                    }),
                )
            })
            .when(enabled, |row| {
                let hover = if active {
                    mix(tone, p.text, 18)
                } else {
                    mix(p.panel, tone, 18)
                };
                row.cursor_pointer()
                    .hover(move |s| s.bg(rgb(hover)))
                    .on_click(cx.listener(move |editor, _, window, cx| {
                        if active {
                            editor.episodes.toggle_group(&name);
                        } else {
                            editor.episodes.begin_reveal();
                            editor.switch_episode(index, window, cx);
                        }
                        editor.clear_video_selection();
                        editor.focus.focus(window);
                        cx.notify();
                    }))
            });
        self.drop_target(row, dest, cx)
    }

    fn group_strip(&self, bar: Div, available: f32, window: &Window, cx: &Context<Self>) -> Div {
        let tabs = &self.episodes;
        let sections = tabs.sections(&(0..=tabs.others.len()).collect::<Vec<_>>());
        let limit = ((available - 260.) / sections.len() as f32).min(214.);
        if tabs.groups.is_empty() || limit < 122. {
            let (bar, available) = if tabs.groups.is_empty() {
                (bar, available)
            } else {
                let enabled = self.can_change_episode();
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
                    "Folder",
                    cx.entity().downgrade(),
                    |index, editor, window, cx| {
                        editor.switch_episode(index, window, cx);
                        editor.episodes.reveal_group();
                        cx.notify();
                    },
                )
                .icon("folder-open")
                .group("Folders", choices)
                .selected(selected)
                .width(px(width - 4.))
                .menu_width(px(320.))
                .disabled(!enabled);
                (bar.child(selector), available - width)
            };
            let indices = tabs.visible_tabs(available);
            let width = (available / indices.len().max(1) as f32).min(202.);
            return bar.children(
                indices
                    .into_iter()
                    .map(|i| self.episode_tab(i, width, None, cx)),
            );
        }

        let p = palette(cx);
        let widths = sections
            .iter()
            .map(|(name, _)| {
                let title = group_title(name);
                let run = text_run(title.len(), font(FONT), rgb(p.text).into());
                let line =
                    window
                        .text_system()
                        .shape_line(title.to_owned().into(), px(13.), &[run], None);
                (f32::from(line.width).ceil() + 58.).min(limit - 6.)
            })
            .collect::<Vec<_>>();
        let space = available - widths.iter().sum::<f32>() - sections.len() as f32 * 6.;
        bar.children(sections.into_iter().zip(widths).enumerate().map(
            |(key, ((name, indices), width))| {
                let active = indices.contains(&tabs.active);
                let expanded = active && !tabs.collapsed.contains(&name);
                let fraction = tabs.reveal.fraction(&name, expanded);
                let label = self.folder_label(key, name, &indices, width, cx);
                let group = div()
                    .relative()
                    .flex_none()
                    .flex()
                    .items_center()
                    .h_full()
                    .child(label);
                if fraction <= 0. {
                    return group;
                }
                let current = if active {
                    tabs.active
                } else {
                    tabs.resume_index(&indices)
                };
                let visible = Episodes::windowed(&indices, current, space);
                let tab_width = (space / visible.len() as f32).min(202.);
                let tone = p.tab_group(key);
                // Clip a run of full-size tabs so labels never reflow as the group opens.
                group
                    .child(
                        div()
                            .flex_none()
                            .overflow_hidden()
                            .w(px(tab_width * visible.len() as f32 * fraction))
                            .h_full()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .h_full()
                                    .gap(px(4.))
                                    .pl(px(4.))
                                    .opacity(fraction)
                                    .children(
                                        visible.iter().map(|&i| {
                                            self.episode_tab(i, tab_width, Some(tone), cx)
                                        }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left(px(1.))
                            .right_0()
                            .h(px(2.))
                            .rounded(px(1.))
                            .bg(rgb(tone))
                            .opacity(fraction),
                    )
            },
        ))
    }

    pub(in crate::ui) fn episode_bar(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let opening = !self
            .episodes
            .collapsed
            .contains(self.episodes.group(self.episodes.active));
        if self.episodes.reveal.advance(Instant::now(), opening) {
            window.request_animation_frame();
        }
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
        let available = (f32::from(window.viewport_size().width) - 88.).max(120.);
        self.group_strip(bar, available, window, cx).child(
            Button::new("new-episode")
                .small()
                .ghost()
                .icon(icon("plus"))
                .tooltip("New empty tab")
                .disabled(!enabled)
                .on_click(cx.listener(|editor, _, window, cx| editor.new_episode(window, cx))),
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
