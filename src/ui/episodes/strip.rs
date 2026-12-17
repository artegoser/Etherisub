use std::{cell::Cell, time::Instant};

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    tooltip::Tooltip,
};

use super::{
    Editor, Episodes,
    drops::{Destination, Dragged},
    rename::Target,
    slide::Position,
};
use crate::ui::{
    FONT,
    drawing::{snap_bounds, text_run},
    icon, palette,
    selector::{Choice, Selector},
    theme::mix,
    workspace::HEADER_HEIGHT,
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
const GROUP_GAP: f32 = 4.;

enum FolderJoin {
    Before(u32),
    After,
    Separate,
}

#[derive(Clone, Copy, Default)]
struct FolderHover {
    entered: bool,
    started: Option<Instant>,
    from: f32,
    shown: f32,
}

impl FolderHover {
    fn advance(&mut self, entered: bool, now: Instant) -> f32 {
        if self.entered != entered {
            self.entered = entered;
            self.from = self.shown;
            self.started = Some(now);
        }
        if let Some(started) = self.started {
            let (target, seconds) = if entered { (1., 0.145) } else { (0., 0.115) };
            let t = (now.duration_since(started).as_secs_f32() / seconds).min(1.);
            self.shown = target + (self.from - target) * (1. - t).powi(2);
            if t >= 1. || self.shown == target {
                self.started = None;
            }
        }
        self.shown
    }
}

fn paint_tab(window: &mut Window, bounds: Bounds<Pixels>, color: u32, extent: f32) {
    let bounds = snap_bounds(window, bounds);
    let x = bounds.left();
    let end = bounds.right();
    let inset = (bounds.size.height - px(24.)) / 2. * (1. - extent);
    let top = bounds.top() + inset + px(3. * extent);
    let bottom = bounds.bottom() - inset;
    // The badge's inward bottom corners unroll into the tab's outward curves.
    let foot = -5. + (FOOT + 5.) * extent;
    let bend = bottom - px(foot.abs());
    let radius = px(5. + (FOOT / 2. - 5.) * extent);
    let mut path = PathBuilder::fill();
    path.move_to(point(x - px(foot), bottom));
    path.curve_to(point(x, bend), point(x, bottom));
    path.line_to(point(x, top + radius));
    path.curve_to(point(x + radius, top), point(x, top));
    path.line_to(point(end - radius, top));
    path.curve_to(point(end, top + radius), point(end, top));
    path.line_to(point(end, bend));
    path.curve_to(point(end + px(foot), bottom), point(end, bottom));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(color));
    }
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
            step: ((available - FOOT) / visible as f32).min(202.),
        }
    }

    fn width(self) -> f32 {
        self.step * self.visible as f32 + FOOT
    }

    // Paint from right to left, regardless of which tab is selected. Extend
    // the background under the preceding curve without moving the hit targets.
    fn layers(
        self,
        grouped: bool,
        selected: u32,
        hovered: Option<(f32, u32)>,
    ) -> impl Iterator<Item = (f32, f32, u32)> {
        let active = (self.position.slot, selected);
        let (left, right) = match hovered {
            Some(h) if h.0 < active.0 => (h, Some(active)),
            _ => (active, hovered),
        };
        let mut previous_end = if grouped { 0. } else { -FOOT };
        let mut layer = |(slot, color): (f32, u32)| {
            let start = slot * self.step;
            let overlap = (FOOT - (start - previous_end)).clamp(0., FOOT);
            previous_end = start + self.step;
            (start - overlap, self.step + overlap, color)
        };
        let front = layer(left);
        right.map(layer).into_iter().chain([front])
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
            .h_full()
            .on_hover(cx.listener(|_, _, _, cx| cx.notify()))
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
        join: FolderJoin,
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
            .h_full()
            .when(!expanded, |row| {
                let hoverable = enabled && self.cue_popup.is_none();
                let hover = if active {
                    mix(tone, p.text, 18)
                } else {
                    mix(p.panel, tone, 18)
                };
                row.on_hover(cx.listener(|_, _, _, cx| cx.notify())).child(
                    canvas(
                        move |bounds, window, cx| {
                            let state =
                                window.use_keyed_state(("folder-hover", key), cx, |_, _| {
                                    Cell::new(FolderHover::default())
                                });
                            let mut motion = state.read(cx).get();
                            let entered = hoverable && bounds.contains(&window.mouse_position());
                            let extent = motion.advance(entered, Instant::now());
                            state.read(cx).set(motion);
                            if motion.started.is_some() {
                                window.request_animation_frame();
                            }
                            extent
                        },
                        move |mut bounds, extent, window, _| {
                            if extent > 0. {
                                match join {
                                    FolderJoin::Before(tone) => {
                                        // Continue the next folder's fill beneath this corner.
                                        let radius = px(FOOT / 2.);
                                        let bridge = Bounds::from_corners(
                                            point(bounds.right() - radius, bounds.top() + px(3.)),
                                            point(
                                                bounds.right() + px(GROUP_GAP) + radius,
                                                bounds.bottom(),
                                            ),
                                        );
                                        window.paint_quad(fill(
                                            snap_bounds(window, bridge),
                                            rgba((tone << 8) | (extent * 255.).round() as u32),
                                        ));
                                    }
                                    FolderJoin::After => {
                                        // Cross the last tab's foot and the inter-group gap.
                                        let inset = px((FOOT * 2. + GROUP_GAP) * extent);
                                        bounds.origin.x -= inset;
                                        bounds.size.width += inset;
                                    }
                                    FolderJoin::Separate => {}
                                }
                                let color = mix(background, hover, (extent * 100.).round() as u32);
                                paint_tab(window, bounds, color, extent);
                            } else {
                                bounds.origin.y += (bounds.size.height - px(24.)) / 2.;
                                bounds.size.height = px(24.);
                                window.paint_quad(
                                    fill(snap_bounds(window, bounds), rgb(background))
                                        .corner_radii(px(5.)),
                                );
                            }
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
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
                row.cursor_pointer()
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

    fn tab_background(
        &self,
        run: Run,
        label_width: f32,
        tint: Option<u32>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = palette(cx);
        let selected = tint.map_or(p.selected(), |tone| mix(p.panel, tone, 20));
        let hoverable =
            self.can_change_episode() && self.cue_popup.is_none() && !self.episodes.slide.moving();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let start = bounds.left() + px(label_width);
                let pointer = window.mouse_position();
                let slot = (f32::from(pointer.x - start) / run.step).floor();
                let active = run.position.slot;
                let hovered = (hoverable
                    && bounds.contains(&pointer)
                    && slot >= 0.
                    && slot < run.visible as f32
                    && slot != active)
                    .then_some(slot);
                let mut clip = bounds;
                clip.origin.x -= px(FOOT);
                clip.size.width += px(FOOT);
                window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                    for (left, width, color) in
                        run.layers(tint.is_some(), selected, hovered.map(|h| (h, p.field)))
                    {
                        let mut tab = bounds;
                        tab.origin.x = start + px(left);
                        tab.size.width = px(width);
                        paint_tab(window, tab, color, 1.);
                    }
                    if let Some(tone) = tint {
                        let mut label = bounds;
                        label.size.width = px(label_width);
                        paint_tab(window, label, tone, 1.);
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn tab_run(&self, indices: &[usize], run: Run, tint: Option<u32>, cx: &Context<Self>) -> Div {
        let first = run.position.first.floor() as usize;
        let end = (run.position.first.ceil() as usize + run.visible).min(indices.len());
        let offset = -run.position.first.fract() * run.step;
        let active = indices.contains(&self.episodes.active);
        div()
            .relative()
            .flex_none()
            .w(px(run.width()))
            .h_full()
            .when(tint.is_none(), |row| {
                row.child(self.tab_background(run, 0., None, cx))
            })
            .child(
                div()
                    .relative()
                    .w(px(run.width() - FOOT))
                    .h_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .left(px(offset))
                            .top_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .children(indices[first..end].iter().enumerate().map(|(index, &i)| {
                                let extent = if active {
                                    self.episodes.slide.close_extent(first + index)
                                } else {
                                    0.
                                };
                                self.episode_tab(i, run.step, extent, tint, cx)
                            })),
                    ),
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
        let active_key = sections
            .iter()
            .position(|(_, indices)| indices.contains(&tabs.active))
            .unwrap();
        let active_indices = &sections[active_key].1;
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
        let groups = sections.into_iter().zip(widths).enumerate().rev().map(
            |(key, ((name, indices), width))| {
                let active = indices.contains(&tabs.active);
                let expanded = active && !tabs.collapsed.contains(&name);
                let fraction = tabs.reveal.fraction(&name, expanded);
                let tone = p.tab_group(key);
                let join = if tabs.expanded() && key + 1 == active_key && fraction <= 0. {
                    FolderJoin::Before(p.tab_group(active_key))
                } else if tabs.expanded()
                    && key == active_key + 1
                    && active_run.position.slot == (active_run.visible - 1) as f32
                {
                    FolderJoin::After
                } else {
                    FolderJoin::Separate
                };
                let label = self.folder_label(key, name, &indices, width, join, cx);
                let group = div()
                    .relative()
                    .flex_none()
                    .flex()
                    .items_center()
                    .h_full()
                    .when(expanded, |row| {
                        row.child(self.tab_background(active_run, width, Some(tone), cx))
                    })
                    .child(label);
                if fraction <= 0. {
                    return group;
                }
                let run = if active {
                    active_run
                } else {
                    Run::new(&indices, tabs.resume_index(&indices), space)
                };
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
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .rounded(px(1.))
                            .bg(rgb(tone))
                            .opacity(fraction),
                    )
            },
        );
        // Keep the visual order while painting left-hand curves last.
        bar.child(
            div()
                .flex()
                .flex_row_reverse()
                .flex_none()
                .h_full()
                .gap(px(GROUP_GAP))
                .children(groups),
        )
    }

    pub(in crate::ui) fn episode_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let editor = cx.entity();
        // The splitter and sidebar both affect this width, including mid-drag.
        canvas(
            move |bounds, window, cx| {
                let mut strip = editor.update(cx, |editor, cx| {
                    editor
                        .tab_strip(f32::from(bounds.size.width), window, cx)
                        .into_any_element()
                });
                strip.prepaint_as_root(
                    bounds.origin,
                    bounds.size.map(AvailableSpace::Definite),
                    window,
                    cx,
                );
                strip
            },
            |_, mut strip, window, cx| strip.paint(window, cx),
        )
        .flex_1()
        .min_w_0()
        .h_full()
    }

    fn tab_strip(&mut self, width: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let opening = self.episodes.expanded();
        if self.episodes.reveal.advance(Instant::now(), opening) {
            window.request_animation_frame();
        }
        let enabled = self.can_change_episode();
        // Keep the first curve and group underline inside the divider as the sidebar slides.
        let sidebar_visible = self.episodes.navigator.is_some();
        let inset = if sidebar_visible { 0. } else { 2. };
        let bar = div()
            .flex()
            .w_full()
            .min_w_0()
            .when(sidebar_visible, |bar| bar.overflow_hidden())
            .items_center()
            .h(px(HEADER_HEIGHT))
            .pl(px(inset))
            .pr(px(8.))
            .gap(px(4.))
            .border_b_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.panel));
        let available = (width - inset - 44.).max(120.);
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
    use super::{super::Episode, Episodes, FolderHover, Run};
    use std::time::{Duration, Instant};

    #[test]
    fn folder_hover_reverses_at_the_visible_shape_and_stops_at_rest() {
        let mut hover = FolderHover::default();
        let now = Instant::now();
        assert_eq!(hover.advance(true, now), 0.);
        let mid = now + Duration::from_millis(55);
        let shown = hover.advance(true, mid);
        assert!(shown > 0. && shown < 1.);
        assert_eq!(hover.advance(false, mid), shown);
        let back = mid + Duration::from_millis(35);
        let returning = hover.advance(false, back);
        assert!(returning > 0. && returning < shown);
        assert!((hover.advance(true, back) - returning).abs() < 1e-6);
        let end = back + Duration::from_millis(150);
        assert_eq!(hover.advance(true, end), 1.);
        assert!(hover.started.is_none());
        hover.advance(false, end);
        assert_eq!(hover.advance(false, end + Duration::from_millis(120)), 0.);
        assert!(hover.started.is_none());
    }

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
    fn left_tab_overlaps_the_right_tab_regardless_of_hover_direction() {
        let mut run = Run::new(&[0, 1, 2, 3], 0, 620.);
        let width = run.step;
        let foot = super::FOOT;
        let expected = [(width - foot, width + foot, 2), (-foot, width + foot, 1)];
        assert!(run.layers(true, 1, Some((1., 2))).eq(expected));
        run.position.slot = 1.;
        assert!(run.layers(true, 2, Some((0., 1))).eq(expected));
        assert!(
            run.layers(false, 2, Some((0., 1)))
                .eq([(width - foot, width + foot, 2), (0., width, 1),])
        );
        assert!(
            run.layers(true, 2, Some((3., 3)))
                .eq([(3. * width, width, 3), (width, width, 2),])
        );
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
