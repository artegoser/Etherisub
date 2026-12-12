mod styles;
use std::collections::BTreeSet;

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::ButtonVariants,
    input::{Input, InputState},
    menu::DropdownMenu,
};

use super::{
    Editor, IconLabel, Tab, button, button_base, button_label, controls::form_button,
    cue_list::search::CueSearch, icon_button, scrolling::ScrollThumb, theme::palette,
    window_chrome::menu_item,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum TimingScope {
    #[default]
    Selected,
    All,
    FromPlayhead,
}

impl TimingScope {
    fn label(self) -> &'static str {
        match self {
            Self::Selected => "Selected cues",
            Self::All => "All cues",
            Self::FromPlayhead => "From playhead",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StyleOrigin {
    Cue,
    Library,
}

pub(super) struct CueTools {
    pub search: CueSearch,
    pub issues_only: bool,
    pub speaker: Option<String>,
    pub layer: Option<i32>,
    pub visible: Vec<u64>,
    pub selected: BTreeSet<u64>,
    anchor: Option<u64>,
    pub(super) batch_open: bool,
    scope: TimingScope,
    offset: Entity<InputState>,
    style_name: Entity<InputState>,
    managed_style: Option<String>,
    pub(super) editing_from: Option<StyleOrigin>,
    creating_for: Option<u64>,
    pub(super) style_scroll: ScrollHandle,
    style_thumb: ScrollThumb,
    show_unused_styles: bool,
    revealed_style: std::cell::Cell<Option<(bool, usize)>>,
    pub(super) managing_styles: bool,
}

impl CueTools {
    pub fn new(window: &mut Window, cx: &mut Context<Editor>) -> Self {
        Self {
            search: CueSearch::new(window, cx),
            issues_only: false,
            speaker: None,
            layer: None,
            visible: Vec::new(),
            selected: BTreeSet::new(),
            anchor: None,
            batch_open: false,
            scope: TimingScope::default(),
            offset: cx.new(|cx| InputState::new(window, cx).placeholder("Offset in ms")),
            managed_style: None,
            editing_from: None,
            creating_for: None,
            style_scroll: ScrollHandle::new(),
            style_thumb: ScrollThumb::default(),
            show_unused_styles: false,
            revealed_style: Default::default(),
            managing_styles: false,
            style_name: cx.new(|cx| InputState::new(window, cx).placeholder("Style name")),
        }
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.search.has_focus(window, cx)
            || [&self.offset, &self.style_name]
                .iter()
                .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Editor>) {
        self.clear_selection();
        self.visible.clear();
        self.managed_style = None;
        self.editing_from = None;
        self.creating_for = None;
        self.style_scroll.set_offset(Point::default());
        self.show_unused_styles = false;
        self.revealed_style.set(None);
        self.managing_styles = false;
        self.speaker = None;
        self.layer = None;
        self.issues_only = false;
        self.search.open = false;
        self.search.clear(window, cx);
    }
}

impl Editor {
    pub(super) fn review_cue_issues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tab(Tab::Cues, window, cx);
        self.cue_tools.issues_only = true;
        self.cue_tools.speaker = None;
        self.cue_tools.layer = None;
        self.cue_tools.search.clear(window, cx);
        self.start_cue_review(window, cx);
    }

    pub(super) fn click_cue_row(
        &mut self,
        id: u64,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = event.modifiers();
        if keys.shift {
            let from = self.cue_tools.anchor.or(self.selected).unwrap_or(id);
            if let Some(a) = self.cue_tools.visible.iter().position(|&cue| cue == from)
                && let Some(b) = self.cue_tools.visible.iter().position(|&cue| cue == id)
            {
                if !(keys.control || keys.platform) {
                    self.cue_tools.selected.clear();
                }
                self.cue_tools
                    .selected
                    .extend(&self.cue_tools.visible[a.min(b)..=a.max(b)]);
            } else {
                self.cue_tools.selected.insert(id);
            }
            self.select(id, true, window, cx);
        } else if keys.control || keys.platform {
            if self.cue_tools.selected.is_empty()
                && let Some(current) = self.selected
            {
                self.cue_tools.selected.insert(current);
            }
            if !self.cue_tools.selected.insert(id) {
                self.cue_tools.selected.remove(&id);
            }
            self.cue_tools.anchor = Some(id);
            if self.cue_tools.selected.contains(&id) {
                self.select(id, true, window, cx);
            } else if self.selected == Some(id) {
                if let Some(next) = self.cue_tools.selected.iter().next().copied() {
                    self.select(next, false, window, cx);
                } else {
                    self.deselect(cx);
                }
            }
        } else {
            self.cue_tools.clear_selection();
            self.cue_tools.anchor = Some(id);
            self.select(id, true, window, cx);
        }
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn selected_cue_ids(&self) -> BTreeSet<u64> {
        if self.tab == Tab::Timeline && !self.timeline_selection.clips.is_empty() {
            self.timeline_selection.clips.clone()
        } else if self.tab != Tab::Cues || self.cue_tools.selected.is_empty() {
            self.selected.into_iter().collect()
        } else {
            self.cue_tools.selected.clone()
        }
    }

    pub(super) fn toggle_marker(&mut self, cx: &mut Context<Self>) {
        let t = self.playback.time;
        let markers = &mut self.document.project.markers;
        let index = markers.partition_point(|&at| at < t - 1e-6);
        if markers.get(index).is_some_and(|at| (*at - t).abs() <= 1e-6) {
            markers.remove(index);
        } else {
            markers.insert(index, t);
        }
        self.note_change(cx);
    }

    pub(super) fn quantize_cues(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_cue_list_edit(false, window, cx);
        self.finish_inline(false, window, cx);
        let ids = self.selected_cue_ids();
        if !all && ids.is_empty() {
            self.status("Select a cue to quantize", cx);
            return;
        }
        match self.document.project.quantize((!all).then_some(&ids)) {
            Ok(count) => {
                if count > 0 {
                    self.clear_key_selection();
                    self.note_change(cx);
                    self.sync_inspector(self.playback.time, true, window, cx);
                }
                self.status(format!("Quantized {count} cues to frames"), cx);
            }
            Err(error) => self.report(error, cx),
        }
    }

    pub(super) fn merge_selected_cues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_cue_list_edit(false, window, cx);
        self.finish_inline(false, window, cx);
        let ids = self.selected_cue_ids();
        match self.document.project.merge_cues(&ids) {
            Ok(id) => {
                self.cue_tools.clear_selection();
                self.select(id, true, window, cx);
                self.focus.focus(window);
                self.note_change(cx);
                self.status(format!("Merged {} cues", ids.len()), cx);
            }
            Err(error) => self.report(error, cx),
        }
    }

    fn shift_subtitle_times(
        &mut self,
        step: Option<i8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_cue_list_edit(false, window, cx);
        let ids = match self.cue_tools.scope {
            TimingScope::Selected => self.selected_cue_ids(),
            TimingScope::All => self
                .document
                .project
                .cues
                .iter()
                .map(|cue| cue.id)
                .collect(),
            TimingScope::FromPlayhead => self
                .document
                .project
                .cues
                .iter()
                .filter(|cue| cue.start >= self.playback.time)
                .map(|cue| cue.id)
                .collect(),
        };
        let project = &self.document.project;
        let delta = if let Some(step) = step {
            let Some(first) = project
                .cues
                .iter()
                .filter(|c| ids.contains(&c.id))
                .map(|c| c.start)
                .min_by(f64::total_cmp)
            else {
                self.status("Select cues to shift", cx);
                return;
            };
            let frame = project.frame(first);
            match step {
                0 => self.playback.time - first,
                1 => project.frame_time(frame + 1) - first,
                _ => project.frame_time(project.effective_frame(first).saturating_sub(1)) - first,
            }
        } else {
            let value = self.cue_tools.offset.read(cx).value();
            let Ok(ms) = value.trim().parse::<f64>() else {
                self.report("Enter a timing offset in milliseconds", cx);
                return;
            };
            ms / 1000.
        };
        let ms = delta * 1000.;
        match self.document.project.shift_cues(&ids, delta) {
            Ok(0) => self.status("No cues shifted", cx),
            Ok(count) => {
                self.note_change(cx);
                self.sync_inspector(self.playback.time, true, window, cx);
                self.status(format!("Shifted {count} cues by {ms:+.2} ms"), cx);
            }
            Err(error) => self.report(error, cx),
        }
    }

    fn save_current_style(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            return;
        };
        if !self
            .document
            .project
            .save_style(id, name, self.playback.time)
        {
            self.report(
                "Avoid commas, braces, backslashes and control characters in style names",
                cx,
            );
            return;
        }
        self.note_change(cx);
        self.sync_inspector(self.playback.time, true, window, cx);
        self.status(format!("Saved style {}", name.trim()), cx);
    }

    fn apply_shared_style(
        &mut self,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.selected_cue_ids();
        if self.document.project.assign_style(&ids, name) {
            self.note_change(cx);
            self.sync_inspector(self.playback.time, true, window, cx);
        }
    }

    fn begin_style_edit(
        &mut self,
        name: String,
        origin: StyleOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_subtitle_settings(window, cx);
        self.cue_tools
            .style_name
            .update(cx, |input, cx| input.set_value(name.clone(), window, cx));
        self.cue_tools.managed_style = Some(name);
        self.cue_tools.managing_styles = true;
        self.cue_tools.creating_for = None;
        self.cue_tools.editing_from = Some(origin);
        self.cue_tools.revealed_style.set(None);
        self.subtitle_settings_scroll.set_offset(Point::default());
        cx.notify();
    }

    pub(super) fn finish_style_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_font_picker_open(false, window, cx);
        self.subtitle_settings_scroll.set_offset(Point::default());
        if self.cue_tools.editing_from.take() == Some(StyleOrigin::Library) {
            self.focus.focus(window);
            cx.notify();
        } else {
            self.close_subtitle_settings(window, cx);
        }
    }

    pub(super) fn style_library(
        &self,
        cue: Option<&crate::model::Cue>,
        cx: &mut Context<Self>,
    ) -> Div {
        use crate::model::{Property, track_tools::CueStyle};
        let p = palette(cx);
        let project = &self.document.project;
        let counts = project.style_usage();
        let font_size = self.frame_units().property(Property::Size);
        let managing = cue.is_none();
        const ROW_HEIGHT: f32 = 48.;
        let visible_rows = if managing { 6 } else { 3 };
        let mut styles: Vec<_> = project.styles.iter().collect();
        let mut unused = 0;
        if !managing && styles.len() > visible_rows && !counts.is_empty() {
            styles.sort_by_key(|(name, _)| !counts.contains_key(*name));
            let used = styles.partition_point(|(name, _)| counts.contains_key(*name));
            if used > 0 {
                unused = styles.len() - used;
                if !self.cue_tools.show_unused_styles {
                    styles.truncate(used);
                }
            }
        }
        let current = if managing {
            self.cue_tools
                .managed_style
                .as_ref()
                .filter(|n| project.styles.contains_key(*n))
                .or_else(|| project.styles.keys().next())
                .cloned()
        } else {
            cue.and_then(|c| c.style.clone())
        };
        let scroll = &self.cue_tools.style_scroll;
        // Reveal a newly selected or reordered row once. Redraws while the user
        // scrolls through other styles must leave the list alone.
        let active_row = current
            .as_ref()
            .and_then(|current| styles.iter().position(|(name, _)| *name == current))
            .map(|index| (managing, index));
        if self.cue_tools.revealed_style.replace(active_row) != active_row
            && let Some((_, index)) = active_row
        {
            // On a track switch the scroll handle still has the old list's bounds.
            let top = px(index as f32 * ROW_HEIGHT);
            let bottom = top + px(ROW_HEIGHT);
            let height = px(visible_rows as f32 * ROW_HEIGHT);
            let offset = (-scroll.offset().y).clamp((bottom - height).max(px(0.)), top);
            scroll.set_offset(point(px(0.), -offset));
        }
        let list = div()
            .relative()
            .flex_none()
            .h(px(styles.len().min(visible_rows) as f32 * ROW_HEIGHT))
            .child(
                self.wheel_scroll
                    .scrollable(scroll.clone(), cx.entity_id(), |_| {}),
            )
            .child(
                div()
                    .id("shared-styles")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .when(styles.len() > visible_rows, |d| d.pr(px(12.)))
                    .children(styles.into_iter().enumerate().map(|(i, (name, style))| {
                        let active = Some(name) == current.as_ref();
                        let count = counts.get(name).copied().unwrap_or_default();
                        let name = name.clone();
                        let [r, g, b] = style
                            .value(Property::FillColor)
                            .unwrap_or(Property::FillColor.default_value())
                            .rgb();
                        let ink = u32::from_be_bytes([0, r, g, b]);
                        let size = style
                            .value(Property::Size)
                            .unwrap_or(Property::Size.default_value())
                            .scalar();
                        let label = format!(
                            "{} · {} {} · {count} {}",
                            style.font,
                            font_size.format(size),
                            font_size.unit,
                            if count == 1 { "cue" } else { "cues" }
                        );
                        div()
                            .id(("shared-style", i))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(6.0))
                            .h(px(ROW_HEIGHT - 4.))
                            .mb(px(4.))
                            .rounded(px(7.))
                            .border_1()
                            .border_color(rgb(if active { p.accent } else { p.line }))
                            .cursor_pointer()
                            .when(active, |row| row.bg(rgb(p.selection())))
                            .hover(move |row| row.bg(rgb(p.selected_hover())))
                            .child(
                                div()
                                    .w(px(42.0))
                                    .h(px(30.0))
                                    .rounded(px(5.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .overflow_hidden()
                                    .bg(rgb(
                                        if u32::from(r) + u32::from(g) * 2 + u32::from(b) > 550 {
                                            0x15181c
                                        } else {
                                            0xf6f7fa
                                        },
                                    ))
                                    .text_size(px(17.0))
                                    .text_color(rgb(ink))
                                    .when(!style.font.is_empty(), |d| {
                                        d.font_family(style.font.clone())
                                    })
                                    .when(style.emphasis[0], |d| d.font_weight(FontWeight::BOLD))
                                    .when(style.emphasis[1], |d| d.italic())
                                    .child("Aa"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().child(name.clone()))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(rgb(p.muted))
                                            .truncate()
                                            .child(label),
                                    ),
                            )
                            .when(active, |row| {
                                row.child(super::icon("check").small().text_color(rgb(p.accent)))
                            })
                            .on_click(cx.listener(move |editor, _, window, cx| {
                                if managing {
                                    editor.cue_tools.managed_style = Some(name.clone());
                                    cx.notify();
                                } else if !active || editor.selected_cue_ids().len() > 1 {
                                    editor.cue_tools.creating_for = None;
                                    editor.apply_shared_style(Some(&name), window, cx)
                                }
                            }))
                    })),
            )
            .child(
                self.cue_tools
                    .style_thumb
                    .vertical(scroll.clone(), cx.entity_id(), |_| {}),
            );
        let mut panel = div().flex().flex_col().gap(px(8.));
        if managing {
            panel = panel.child(
                super::value_field::row()
                    .child(
                        form_button("new-empty-style", "plus", "New style").on_click(cx.listener(
                            |editor, _, window, cx| {
                                let sample = editor.document.project.new_cue(1, 0., 1., "");
                                if let Some(name) = editor
                                    .document
                                    .project
                                    .insert_style_copy("Style", CueStyle::from_cue(&sample, 0.))
                                {
                                    editor.note_change(cx);
                                    editor.begin_style_edit(name, StyleOrigin::Library, window, cx);
                                }
                            },
                        )),
                    )
                    .child(form_button("paste-style", "copy", "Paste style").on_click(
                        cx.listener(|editor, _, _, cx| {
                            let item = cx.read_from_clipboard().and_then(|item| item.text());
                            if let Some((name, style)) = item.and_then(|text| {
                                serde_json::from_str::<(String, CueStyle)>(&text).ok()
                            }) && let Some(new) =
                                editor.document.project.import_style(&name, style)
                            {
                                editor.cue_tools.managed_style = Some(new);
                                editor.note_change(cx);
                            } else {
                                editor.report("Copy a shared style first", cx);
                            }
                        }),
                    )),
            );
        }
        if !project.styles.is_empty() {
            panel = panel.child(list);
        }
        if unused > 0 {
            let expanded = self.cue_tools.show_unused_styles;
            panel = panel.child(button(
                "unused-styles",
                if expanded {
                    "Hide unused styles".into()
                } else {
                    format!("Show unused styles ({unused})")
                },
                false,
                cx.listener(move |editor, _, _, cx| {
                    editor.cue_tools.show_unused_styles = !expanded;
                    if expanded {
                        editor.cue_tools.revealed_style.set(None);
                    } else {
                        let used = editor.document.project.styles.len().saturating_sub(unused);
                        editor
                            .cue_tools
                            .style_scroll
                            .set_offset(point(px(0.), -px(used as f32 * ROW_HEIGHT)));
                    }
                    cx.notify();
                }),
                cx,
            ));
        }
        let mut actions = super::value_field::row().flex_wrap();
        if let Some(name) = current.as_ref()
            && let Some(style) = project.styles.get(name)
        {
            let edit = name.clone();
            let origin = if managing {
                StyleOrigin::Library
            } else {
                StyleOrigin::Cue
            };
            actions = actions.child(
                form_button("edit-shared", "adjustments", "Edit style").on_click(cx.listener(
                    move |editor, _, window, cx| {
                        editor.begin_style_edit(edit.clone(), origin, window, cx)
                    },
                )),
            );
            if let Some(cue) = cue {
                let changed = style.has_local_changes(cue, self.playback.time);
                if changed {
                    let update = name.clone();
                    let reset = name.clone();
                    let n = counts.get(name).copied().unwrap_or_default();
                    let publish = form_button("update-shared", "device-floppy", "Update style")
                        .primary()
                        .tooltip("Use this cue’s appearance at the playhead for the shared style")
                        .on_click(cx.listener(move |editor, _, window, cx| {
                            editor.save_current_style(&update, window, cx);
                        }));
                    let restore = form_button("reset-shared", "repeat", "Reset")
                        .tooltip("Restore style and keep animated tracks")
                        .on_click(cx.listener(move |editor, _, window, cx| {
                            editor.apply_shared_style(Some(&reset), window, cx);
                        }));
                    let linked = if n == 1 {
                        "1 linked cue".to_owned()
                    } else {
                        format!("{n} linked cues")
                    };
                    panel = panel.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .p(px(8.))
                            .rounded(px(6.))
                            .bg(rgb(p.field))
                            .child(super::value_field::label(
                                format!("Local changes · Updating affects {linked}"),
                                cx,
                            ))
                            .child(
                                super::value_field::row()
                                    .flex_wrap()
                                    .child(publish)
                                    .child(restore)
                                    .child(self.style_reset_menu(cx)),
                            ),
                    );
                } else {
                    panel = panel.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_xs()
                            .text_color(rgb(p.muted))
                            .child(super::icon("check").small())
                            .child("Up to date · Edit this cue to update the style"),
                    );
                }
                actions = actions.child(
                    form_button("detach-style", "x", "Unlink")
                        .tooltip("Keep this cue’s appearance without linking it to the style")
                        .on_click(cx.listener(|editor, _, window, cx| {
                            editor.apply_shared_style(None, window, cx)
                        })),
                );
            } else {
                actions = actions.child(self.style_actions(name, cx));
            }
        }
        if let Some(cue) = cue {
            let id = cue.id;
            if self.cue_tools.creating_for == Some(id) {
                panel = panel.child(self.style_name_row(None, cx));
            } else {
                actions = actions.child(
                    form_button("new-cue-style", "plus", "New style")
                        .tooltip("Create a style from this cue at the playhead")
                        .on_click(cx.listener(move |editor, _, window, cx| {
                            editor.cue_tools.creating_for = Some(id);
                            editor.cue_tools.style_name.update(cx, |input, cx| {
                                input.set_value("", window, cx);
                                input.focus(window, cx);
                            });
                            cx.notify();
                        })),
                );
            }
        }
        panel = panel.child(actions);
        if managing {
            panel = panel.child(self.library_controls(current, cx));
        }
        panel
    }

    fn style_actions(&self, name: &str, cx: &Context<Self>) -> impl IntoElement + use<> {
        let target = cx.entity().downgrade();
        let name = name.to_owned();
        form_button("shared-actions", "chevron-down", "More").dropdown_menu(move |menu, _, _| {
            let copy = name.clone();
            let duplicate = name.clone();
            let delete = name.clone();
            menu.item(menu_item(
                &target,
                "Duplicate style",
                move |editor, _, cx| {
                    let p = &mut editor.document.project;
                    if let Some(style) = p.styles.get(&duplicate).cloned()
                        && let Some(new) = p.insert_style_copy(&duplicate, style)
                    {
                        editor.cue_tools.managed_style = Some(new);
                        editor.note_change(cx);
                    }
                },
            ))
            .item(menu_item(
                &target,
                "Copy to clipboard",
                move |editor, _, cx| {
                    if let Some(style) = editor.document.project.styles.get(&copy)
                        && let Ok(json) = serde_json::to_string(&(
                            &copy,
                            editor.document.project.portable_style(style),
                        ))
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(json));
                        editor.status("Style copied", cx);
                    }
                },
            ))
            .separator()
            .item(menu_item(
                &target,
                "Delete style and keep cue appearance",
                move |editor, _, cx| {
                    if editor.document.project.remove_style(&delete) {
                        editor.cue_tools.managed_style = None;
                        editor.note_change(cx);
                    }
                },
            ))
        })
    }

    fn library_controls(&self, current: Option<String>, cx: &mut Context<Self>) -> Div {
        let mut row = super::value_field::row().flex_wrap();
        if let Some(name) = current {
            row = row.child(
                form_button("save-library", "device-floppy", "Save to library")
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        let project = &editor.document.project;
                        if let Some(style) = project.styles.get(&name) {
                            let style = project.portable_style(style);
                            editor.update_preferences(cx, |s| {
                                s.library.insert(name.clone(), style);
                            });
                        }
                    }))
                    .tooltip("Save or replace this style for other projects"),
            );
        }
        let library = &cx.global::<super::settings::Settings>().library;
        if !library.is_empty() {
            for remove in [false, true] {
                let names = library.keys().cloned().collect::<Vec<_>>();
                let editor = cx.entity().downgrade();
                let (id, label) = if remove {
                    ("forget-style", "Remove…")
                } else {
                    ("load-style", "Load…")
                };
                row = row.child(form_button(id, "chevron-down", label).dropdown_menu(
                    move |mut menu, _, _| {
                        for name in &names {
                            let key = name.clone();
                            menu = menu.item(menu_item(
                                &editor,
                                name.clone(),
                                move |editor, _, cx| {
                                    if remove {
                                        editor.update_preferences(cx, |s| {
                                            s.library.remove(&key);
                                        });
                                    } else if let Some(style) = cx
                                        .global::<super::settings::Settings>()
                                        .library
                                        .get(&key)
                                        .cloned()
                                        && let Some(name) =
                                            editor.document.project.import_style(&key, style)
                                    {
                                        editor.cue_tools.managed_style = Some(name);
                                        editor.note_change(cx);
                                    }
                                },
                            ));
                        }
                        menu
                    },
                ));
            }
        }
        row
    }

    fn style_reset_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use crate::model::track_tools::StyleField::*;
        let editor = cx.entity().downgrade();
        form_button("reset-one-field", "chevron-down", "By field").dropdown_menu(
            move |mut menu, _, _| {
                for (field, label) in [
                    (Font, "Font"),
                    (Bold, "Bold"),
                    (Italic, "Italic"),
                    (Underline, "Underline"),
                    (Strike, "Strikethrough"),
                    (Alignment, "Alignment"),
                    (Margins, "Margins"),
                    (Border, "Border style"),
                ] {
                    menu = menu.item(menu_item(&editor, label, move |editor, window, cx| {
                        let ids = editor.selected_cue_ids();
                        editor.document.project.reset_style_field(&ids, field);
                        editor.sync_inspector(editor.playback.time, true, window, cx);
                        editor.note_change(cx);
                    }));
                }
                menu
            },
        )
    }

    fn style_name_row(&self, current: Option<String>, cx: &Context<Self>) -> Div {
        let rename = current.is_some();
        super::value_field::row()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(Input::new(&self.cue_tools.style_name).small()),
            )
            .child(
                form_button(
                    "save-style-name",
                    "check",
                    if rename { "Rename" } else { "Create" },
                )
                .on_click(cx.listener(move |editor, _, window, cx| {
                    let name = editor.cue_tools.style_name.read(cx).value();
                    let name = name.trim();
                    if name.is_empty() {
                        editor.report("Enter a style name", cx);
                        return;
                    }
                    if current.as_deref() == Some(name) {
                        editor.status("Style name unchanged", cx);
                        return;
                    }
                    if editor.document.project.styles.contains_key(name) {
                        editor.report("That style name is taken", cx);
                        return;
                    }
                    if let Some(old) = &current {
                        if !editor.document.project.rename_style(old, name) {
                            editor.report(
                                "Avoid commas, braces, backslashes and control characters",
                                cx,
                            );
                            return;
                        }
                        editor.cue_tools.managed_style = Some(name.to_owned());
                        editor.note_change(cx);
                    } else {
                        editor.save_current_style(name, window, cx);
                        if !editor.document.project.styles.contains_key(name) {
                            return;
                        }
                        editor.cue_tools.creating_for = None;
                    }
                    editor.focus.focus(window);
                })),
            )
            .when(!rename, |row| {
                row.child(
                    form_button("cancel-new-style", "x", "Cancel").on_click(cx.listener(
                        |editor, _, window, cx| {
                            editor.cue_tools.creating_for = None;
                            editor.focus.focus(window);
                            cx.notify();
                        },
                    )),
                )
            })
    }

    pub(super) fn cue_tools_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let editor = cx.entity().downgrade();
        let mut bar = div()
            .id("cue-tools")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_none()
            .flex_col()
            .px(px(8.0))
            .py(px(4.0))
            .gap(px(4.0))
            .bg(rgb(p.panel))
            .border_b_1()
            .border_color(rgb(p.line))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .flex_wrap()
                    .child(icon_button(
                        "cue-find",
                        "search",
                        IconLabel::None,
                        self.cue_tools.search.open,
                        cx.listener(|this, _, window, cx| {
                            if this.cue_tools.search.open {
                                this.close_cue_find(window, cx);
                            } else {
                                this.open_cue_find(window, cx);
                            }
                        }),
                        cx,
                    ))
                    .child(icon_button(
                        "cue-batch",
                        "adjustments",
                        IconLabel::Hint("Batch edit"),
                        self.cue_tools.batch_open,
                        cx.listener(|this, _, window, cx| {
                            this.cue_tools.batch_open = !this.cue_tools.batch_open;
                            if this.cue_tools.batch_open && this.cue_tools.search.open {
                                this.close_cue_find(window, cx);
                            }
                            cx.notify();
                        }),
                        cx,
                    ))
                    .child(icon_button(
                        "cue-issues",
                        "alert-triangle",
                        IconLabel::Hint("Issues only"),
                        self.cue_tools.issues_only,
                        cx.listener(|this, _, _, cx| {
                            this.cue_tools.issues_only = !this.cue_tools.issues_only;
                            cx.notify();
                        }),
                        cx,
                    ))
                    .child(div().ml_auto().text_xs().text_color(rgb(p.muted)).child(
                        if self.cue_tools.selected.is_empty() {
                            format!("{} shown", self.cue_tools.visible.len())
                        } else {
                            format!("{} selected", self.cue_tools.selected.len())
                        },
                    )),
            );
        if self.cue_tools.batch_open {
            let target = editor.clone();
            let scope = button_base("shift-scope", false, p, p.text, cx)
                .child(button_label(self.cue_tools.scope.label(), p.text))
                .dropdown_menu(move |mut menu, _, _| {
                    for scope in [
                        TimingScope::Selected,
                        TimingScope::All,
                        TimingScope::FromPlayhead,
                    ] {
                        menu =
                            menu.item(menu_item(&target, scope.label(), move |editor, _, cx| {
                                editor.cue_tools.scope = scope;
                                cx.notify();
                            }));
                    }
                    menu
                });
            let names: Vec<_> = self.document.project.styles.keys().cloned().collect();
            let current = self.cue().and_then(|cue| cue.style.as_ref()).map_or_else(
                || "Apply style…".to_owned(),
                |name| format!("Style: {name}"),
            );
            let styles = button_base("apply-cue-style", false, p, p.text, cx)
                .child(button_label(current, p.text))
                .dropdown_menu(move |mut menu, _, _| {
                    for name in &names {
                        let value = name.clone();
                        menu = menu.item(menu_item(
                            &editor,
                            name.clone(),
                            move |editor, window, cx| {
                                editor.apply_shared_style(Some(&value), window, cx);
                            },
                        ));
                    }
                    menu.item(menu_item(&editor, "Unlink style", |editor, window, cx| {
                        editor.apply_shared_style(None, window, cx);
                    }))
                });
            bar = bar
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .flex_wrap()
                        .child(
                            button(
                                "select-shown-cues",
                                "Select shown",
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.cue_tools.selected =
                                        this.cue_tools.visible.iter().copied().collect();
                                    cx.notify();
                                }),
                                cx,
                            )
                            .disabled(self.cue_tools.visible.is_empty()),
                        )
                        .child(scope)
                        .children(
                            [
                                ("prev-frame", "−1f", -1),
                                ("next-frame", "+1f", 1),
                                ("to-head", "To playhead", 0),
                            ]
                            .map(|(id, label, step)| {
                                button(
                                    id,
                                    label,
                                    false,
                                    cx.listener(move |editor, _, window, cx| {
                                        editor.shift_subtitle_times(Some(step), window, cx);
                                    }),
                                    cx,
                                )
                            }),
                        )
                        .child(
                            div()
                                .w(px(100.0))
                                .child(Input::new(&self.cue_tools.offset).small()),
                        )
                        .child(button(
                            "shift-cues",
                            "Shift timing",
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.shift_subtitle_times(None, window, cx)
                            }),
                            cx,
                        ))
                        .child(div().w(px(150.0)).child(self.speaker_select(true, cx))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .flex_wrap()
                        .child(styles),
                );
        }
        bar
    }
}
