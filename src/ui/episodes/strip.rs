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
    slide::Position,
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

const FOOT: f32 = 14.;
const GAP: f32 = 6.;
const RUN_PADDING: f32 = 2. * FOOT - GAP;

// The bottom corners bend out into the edge beneath the tab.
fn tab_shape(left: f32, width: f32, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x = bounds.left() + px(left);
            let right = x + px(width);
            let top = bounds.top() + px(3.);
            let bottom = bounds.bottom();
            let r = px(7.);
            let foot = px(FOOT);
            let mut path = PathBuilder::fill();
            path.move_to(point(x - foot, bottom));
            path.curve_to(point(x, bottom - foot), point(x, bottom));
            path.line_to(point(x, top + r));
            path.curve_to(point(x + r, top), point(x, top));
            path.line_to(point(right - r, top));
            path.curve_to(point(right, top + r), point(right, top));
            path.line_to(point(right, bottom - foot));
            path.curve_to(point(right + foot, bottom), point(right, bottom));
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[derive(Clone, Copy)]
struct Run {
    position: Position,
    visible: usize,
    step: f32,
}

impl Run {
    fn new(tabs: &[usize], active: usize, available: f32) -> Self {
        let rank = tabs.iter().position(|&i| i == active).unwrap();
        let visible = ((available / 126.) as usize).clamp(1, tabs.len());
        Self {
            position: Position::centered(rank, tabs.len(), visible),
            visible,
            step: ((available - RUN_PADDING) / visible as f32).min(202.),
        }
    }

    fn width(self) -> f32 {
        self.step * self.visible as f32 + RUN_PADDING
    }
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

    fn expanded(&self) -> bool {
        self.groups.is_empty() || !self.collapsed.contains(self.group(self.active))
    }

    fn active_run(&mut self, indices: &[usize], available: f32, window: &Window) -> Run {
        let mut run = Run::new(indices, self.active, available);
        let group = self.groups.get(&self.active).map_or("", String::as_str);
        run.position = self.slide.update(
            group,
            indices.len(),
            run.visible,
            run.position,
            Instant::now(),
        );
        if self.slide.moving() {
            window.request_animation_frame();
        }
        run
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
        close_extent: f32,
        tint: Option<u32>,
        cx: &Context<Self>,
    ) -> AnyElement {
        if self.episodes.rename.as_ref().is_some_and(|edit| {
            edit.in_strip && matches!(&edit.target, Target::Tabs(tabs) if tabs.contains(&i))
        }) {
            return self
                .name_field(cx)
                .w(px(width))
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
        // A tab keeps the same text box whether or not its close button is visible.
        let right = if count > 1 { 24. } else { 8. };
        // Give narrow tabs room for the episode number before centering the label.
        let left = (width - right - 78.).clamp(8., right);
        let short = clipped(&label, width - left - right, cx);
        let row = div()
            .id(("episode", i))
            .relative()
            .flex()
            .items_center()
            .w(px(width))
            .flex_none()
            .h(px(28.))
            .rounded(px(6.))
            .when(
                !current && enabled && !self.episodes.slide.moving(),
                |row| row.hover(|s| s.bg(rgb(p.field))),
            )
            .child(
                div()
                    .id(("episode-title", i))
                    .flex()
                    .h_full()
                    .items_center()
                    .justify_center()
                    .pl(px(left))
                    .pr(px(right))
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
            .when(count > 1 && close_extent > 0., |row| {
                let angle = radians((close_extent - 1.) * 0.55);
                let glyph = icon("x").small().transform(
                    Transformation::scale(size(close_extent, close_extent)).with_rotation(angle),
                );
                let slot = div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .h_full()
                    .w(px(24.))
                    .flex()
                    .items_center()
                    .justify_center();
                if current {
                    row.child(
                        slot.child(
                            Button::new("remove-episode")
                                .small()
                                .ghost()
                                .icon(glyph)
                                .tooltip("Remove tab from project")
                                .disabled(!enabled)
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.confirm_remove_episode(window, cx)
                                })),
                        ),
                    )
                } else {
                    row.child(slot.child(glyph))
                }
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
            .relative()
            .when(expanded, |row| {
                row.h_full().child(tab_shape(0., width, tone))
            })
            .when(!expanded, |row| {
                row.h(px(24.)).rounded(px(5.)).bg(rgb(background))
            })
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
                    .when(!expanded, |row| row.hover(move |s| s.bg(rgb(hover))))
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

    fn tab_run(&self, indices: &[usize], run: Run, tint: Option<u32>, cx: &Context<Self>) -> Div {
        let p = palette(cx);
        let first = run.position.first.floor() as usize;
        let end = (run.position.first.ceil() as usize + run.visible).min(indices.len());
        let offset = FOOT - run.position.first.fract() * run.step;
        let active = indices.contains(&self.episodes.active);
        let color = tint.map_or(p.selected(), |tone| mix(p.panel, tone, 20));
        div()
            .relative()
            .flex_none()
            .w(px(run.width()))
            .h_full()
            .overflow_hidden()
            .when(active, |row| {
                row.child(tab_shape(
                    FOOT + run.position.slot * run.step,
                    run.step - GAP,
                    color,
                ))
            })
            .child(
                div()
                    .absolute()
                    .left(px(offset))
                    .top_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .children(indices[first..end].iter().enumerate().map(|(index, &i)| {
                        let extent = if active {
                            self.episodes.slide.close_extent(first + index)
                        } else {
                            0.
                        };
                        self.episode_tab(i, run.step - GAP, extent, tint, cx)
                    })),
            )
    }

    fn group_strip(
        &mut self,
        bar: Div,
        available: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let tabs = &self.episodes;
        let sections = tabs.sections(&(0..=tabs.others.len()).collect::<Vec<_>>());
        let active_indices = &sections
            .iter()
            .find(|(_, indices)| indices.contains(&tabs.active))
            .unwrap()
            .1;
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
            if !tabs.expanded() {
                return bar;
            }
            let run = self.episodes.active_run(active_indices, available, window);
            return bar.child(self.tab_run(active_indices, run, None, cx));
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
        let active_run = self.episodes.active_run(active_indices, space, window);
        let tabs = &self.episodes;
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
                let run = if active {
                    active_run
                } else {
                    Run::new(&indices, tabs.resume_index(&indices), space)
                };
                let tone = p.tab_group(key);
                // Clip a run of full-size tabs so labels never reflow as the group opens.
                group
                    .child(
                        div()
                            .flex_none()
                            .overflow_hidden()
                            .w(px(run.width() * fraction))
                            .h_full()
                            .child(
                                self.tab_run(&indices, run, Some(tone), cx)
                                    .opacity(fraction),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left(px(-FOOT))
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
        let opening = self.episodes.expanded();
        if self.episodes.reveal.advance(Instant::now(), opening) {
            window.request_animation_frame();
        }
        let enabled = self.can_change_episode();
        let bar = div()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .h(px(HEIGHT))
            .pl(px(FOOT))
            .pr(px(8.))
            .gap(px(4.))
            .border_b_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.panel));
        let available =
            (f32::from(window.viewport_size().width) - self.episodes.header_width() - FOOT - 44.)
                .max(120.);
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
    use super::{super::Episode, Episodes, Run};

    fn visible_tabs(tabs: &Episodes, available: f32) -> Vec<usize> {
        if !tabs.expanded() {
            return vec![];
        }
        let indices = tabs.siblings();
        let run = Run::new(&indices, tabs.active, available);
        let start = run.position.first as usize;
        indices[start..start + run.visible].to_vec()
    }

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
        assert_eq!(visible_tabs(&tabs, 800.), [0, 2]);
        assert_eq!(tabs.adjacent(true), 2);
        let outgoing = tabs.exchange(2, Episode::default());
        assert_eq!(tabs.adjacent(false), 0);
        tabs.toggle_group("A");
        assert!(visible_tabs(&tabs, 800.).is_empty());
        let outgoing = tabs.exchange(4, outgoing);
        assert_eq!(visible_tabs(&tabs, 130.), [4]);
        let resume = tabs.resume_index(&[0, 2]);
        assert_eq!(resume, 2);
        let outgoing = tabs.exchange(resume, outgoing);
        assert_eq!(visible_tabs(&tabs, 800.), [0, 2]);
        tabs.exchange(1, outgoing);
        assert_eq!(visible_tabs(&tabs, 800.), [1, 5]);
    }
}
