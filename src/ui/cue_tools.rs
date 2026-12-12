mod styles;
use std::collections::BTreeSet;

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    input::{Input, InputState},
    menu::DropdownMenu,
};

use super::{
    Editor, IconLabel, Tab, button, button_base, button_label, cue_list::search::CueSearch,
    icon_button, theme::palette, window_chrome::menu_item,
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
        let current = if managing {
            self.managed_style_name().map(str::to_owned)
        } else {
            cue.and_then(|c| c.style.clone())
        };
        let list = div()
            .id("shared-styles")
            .max_h(px(132.0))
            .overflow_y_scroll()
            .children(project.styles.iter().enumerate().map(|(i, (name, style))| {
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
                    .h(px(44.0))
                    .cursor_pointer()
                    .when(active, |row| row.bg(rgb(p.selection())))
                    .hover(move |row| row.bg(rgb(p.selected_hover())))
                    .child(
                        div()
                            .w(px(42.0))
                            .h(px(30.0))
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
                        } else {
                            editor.apply_shared_style(Some(&name), window, cx)
                        }
                    }))
            }));
        let mut panel = div().flex().flex_col().gap(px(6.0));
        if managing {
            panel = panel.child(
                super::value_field::row()
                    .child(button(
                        "new-empty-style",
                        "New style",
                        false,
                        cx.listener(|editor, _, _, cx| {
                            let sample = editor.document.project.new_cue(1, 0., 1., "");
                            let style = CueStyle::from_cue(&sample, 0.);
                            if let Some(name) =
                                editor.document.project.insert_style_copy("Style", style)
                            {
                                editor.cue_tools.managed_style = Some(name);
                                editor.note_change(cx);
                            }
                        }),
                        cx,
                    ))
                    .child(button(
                        "paste-style",
                        "Paste style",
                        false,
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
                        cx,
                    )),
            );
        }
        if managing {
            panel = panel.child(self.library_controls(current.clone(), cx));
        }
        if !project.styles.is_empty() {
            panel = panel.child(list);
        }
        if let Some(name) = current
            && let Some(style) = project.styles.get(&name)
        {
            let changed = cue.is_some_and(|cue| style.has_local_changes(cue, self.playback.time));
            let edit = name.clone();
            let duplicate = name.clone();
            let copy = name.clone();
            let rename = name.clone();
            let update = name.clone();
            let reset = name.clone();
            let n = counts.get(&name).copied().unwrap_or_default();
            panel = panel.child(
                div()
                    .flex()
                    .min_w_0()
                    .gap(px(8.0))
                    .child(
                        div()
                            .truncate()
                            .text_color(rgb(p.accent_text()))
                            .child(name.clone()),
                    )
                    .when(changed, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_color(rgb(p.muted))
                                .child("Local changes"),
                        )
                    }),
            );
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .flex_wrap()
                    .when(!managing, |row| {
                        row.child(button(
                            "edit-shared",
                            "Edit style",
                            false,
                            cx.listener(move |editor, _, window, cx| {
                                editor.cue_tools.managed_style = Some(edit.clone());
                                editor.open_subtitle_settings(window, cx);
                                editor.cue_tools.managing_styles = true;
                            }),
                            cx,
                        ))
                        .child(
                            button(
                                "update-shared",
                                format!("Update style ({n})"),
                                false,
                                cx.listener(move |editor, _, window, cx| {
                                    editor.save_current_style(&update, window, cx)
                                }),
                                cx,
                            )
                            .disabled(!changed),
                        )
                        .child(
                            button(
                                "reset-shared",
                                "Reset",
                                false,
                                cx.listener(move |editor, _, window, cx| {
                                    editor.apply_shared_style(Some(&reset), window, cx)
                                }),
                                cx,
                            )
                            .disabled(!changed)
                            .tooltip("Restore style and keep animated tracks"),
                        )
                        .child(button(
                            "detach-style",
                            "Unlink",
                            false,
                            cx.listener(move |editor, _, window, cx| {
                                editor.apply_shared_style(None, window, cx)
                            }),
                            cx,
                        ))
                    })
                    .when(managing, |row| {
                        row.child(button(
                            "duplicate-style",
                            "Duplicate",
                            false,
                            cx.listener(move |editor, _, _, cx| {
                                let p = &mut editor.document.project;
                                if let Some(style) = p.styles.get(&duplicate).cloned()
                                    && let Some(new) = p.insert_style_copy(&duplicate, style)
                                {
                                    editor.cue_tools.managed_style = Some(new);
                                    editor.note_change(cx);
                                }
                            }),
                            cx,
                        ))
                        .child(
                            button(
                                "copy-style",
                                "Copy",
                                false,
                                cx.listener(move |editor, _, _, cx| {
                                    if let Some(style) = editor.document.project.styles.get(&copy)
                                        && let Ok(json) = serde_json::to_string(&(
                                            &copy,
                                            editor.document.project.portable_style(style),
                                        ))
                                    {
                                        cx.write_to_clipboard(ClipboardItem::new_string(json));
                                        editor.status("Style copied", cx);
                                    }
                                }),
                                cx,
                            )
                            .tooltip("Copy style to another project"),
                        )
                    })
                    .child(icon_button(
                        "delete-shared",
                        "trash",
                        IconLabel::Hint("Delete style and keep cue appearance"),
                        false,
                        cx.listener(move |editor, _, _, cx| {
                            if editor.document.project.remove_style(&name) {
                                editor.note_change(cx);
                            }
                        }),
                        cx,
                    )),
            );
            if !managing && changed {
                panel = panel.child(self.style_reset_menu(cx));
            }
            panel = panel.child(self.style_name_row(Some(rename.clone()), managing, cx));
            if managing {
                panel = panel.child(self.style_editor(&rename, style, cx));
            }
        } else if !managing {
            panel = panel.child(self.style_name_row(None, false, cx));
        }
        panel
    }

    fn library_controls(&self, current: Option<String>, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let mut row = super::value_field::row();
        if let Some(name) = current {
            row = row.child(
                button(
                    "save-library",
                    "Save to library",
                    false,
                    cx.listener(move |editor, _, _, cx| {
                        let project = &editor.document.project;
                        if let Some(style) = project.styles.get(&name) {
                            let style = project.portable_style(style);
                            editor.update_preferences(cx, |s| {
                                s.library.insert(name.clone(), style);
                            });
                        }
                    }),
                    cx,
                )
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
                row = row.child(
                    button_base(id, false, p, p.text, cx)
                        .child(button_label(label, p.text))
                        .dropdown_menu(move |mut menu, _, _| {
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
                        }),
                );
            }
        }
        row
    }

    fn style_reset_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use crate::model::track_tools::StyleField::*;
        let editor = cx.entity().downgrade();
        let p = palette(cx);
        button_base("reset-one-field", false, p, p.text, cx)
            .child(button_label("Reset one style field…", p.text))
            .dropdown_menu(move |mut menu, _, _| {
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
            })
    }

    fn style_name_row(
        &self,
        current: Option<String>,
        managing: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.cue_tools.style_name).small()),
            )
            .when(!managing, |row| {
                row.child(button(
                    "create-style",
                    "Create",
                    false,
                    cx.listener(|editor, _, window, cx| {
                        let name = editor.cue_tools.style_name.read(cx).value();
                        if editor.document.project.styles.contains_key(name.trim()) {
                            editor.report("That name is taken. Select the style to update it.", cx);
                            return;
                        }
                        editor.save_current_style(&name, window, cx);
                    }),
                    cx,
                ))
            })
            .when_some(current, |row, old| {
                row.child(button(
                    "rename-style",
                    "Rename",
                    false,
                    cx.listener(move |editor, _, window, cx| {
                        let name = editor.cue_tools.style_name.read(cx).value();
                        if editor.document.project.rename_style(&old, &name) {
                            editor.cue_tools.managed_style = Some(name.trim().to_owned());
                            editor.note_change(cx);
                            editor.focus.focus(window);
                        } else {
                            editor.report("Choose an unused name without commas, braces, backslashes or control characters", cx);
                        }
                    }),
                    cx,
                ))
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
