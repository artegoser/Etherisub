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
        if self.cue_tools.selected.is_empty() {
            self.selected.into_iter().collect()
        } else {
            self.cue_tools.selected.clone()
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

    fn shift_subtitle_times(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_cue_list_edit(false, window, cx);
        let value = self.cue_tools.offset.read(cx).value();
        let Ok(ms) = value.trim().parse::<f64>() else {
            self.report(
                "Enter a timing offset in milliseconds, such as -500 or 500",
                cx,
            );
            return;
        };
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
        match self.document.project.shift_cues(&ids, ms / 1_000.0) {
            Ok(0) => self.status("No cues shifted", cx),
            Ok(count) => {
                self.note_change(cx);
                self.inspector
                    .sync(self.cue(), self.playback.time, true, window, cx);
                self.status(format!("Shifted {count} cues by {ms:+} ms"), cx);
            }
            Err(error) => self.report(error, cx),
        }
    }

    fn save_current_style(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.cue_tools.style_name.read(cx).value();
        let Some(id) = self.selected else {
            return;
        };
        if !self
            .document
            .project
            .save_style(id, &name, self.playback.time)
        {
            self.report("Select a text cue and enter a style name", cx);
            return;
        }
        self.note_change(cx);
        self.inspector
            .sync(self.cue(), self.playback.time, true, window, cx);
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
            self.inspector
                .sync(self.cue(), self.playback.time, true, window, cx);
        }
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
                                this.shift_subtitle_times(window, cx)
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
                        .child(styles)
                        .child(
                            div()
                                .w(px(120.0))
                                .child(Input::new(&self.cue_tools.style_name).small()),
                        )
                        .child(
                            button(
                                "save-cue-style",
                                "Save / update style",
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.save_current_style(window, cx)
                                }),
                                cx,
                            )
                            .disabled(self.cue().is_none_or(|cue| cue.shape.is_some())),
                        ),
                );
        }
        bar
    }
}
