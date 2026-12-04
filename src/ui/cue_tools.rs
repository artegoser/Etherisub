use std::collections::BTreeSet;

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    input::{Input, InputEvent, InputState},
    menu::DropdownMenu,
};

use super::{
    Editor, Tab, button, button_base, button_label, theme::palette, window_chrome::menu_item,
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
    pub find_open: bool,
    pub issues_only: bool,
    pub speaker: Option<String>,
    pub layer: Option<i32>,
    pub visible: Vec<u64>,
    pub selected: BTreeSet<u64>,
    anchor: Option<u64>,
    batch_open: bool,
    scope: TimingScope,
    pub find: Entity<InputState>,
    replacement: Entity<InputState>,
    offset: Entity<InputState>,
    style_name: Entity<InputState>,
    _subscription: Subscription,
}

impl CueTools {
    pub fn new(window: &mut Window, cx: &mut Context<Editor>) -> Self {
        let find =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find text (case-sensitive)"));
        let subscription = cx.subscribe(&find, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            find_open: false,
            issues_only: false,
            speaker: None,
            layer: None,
            visible: Vec::new(),
            selected: BTreeSet::new(),
            anchor: None,
            batch_open: false,
            scope: TimingScope::default(),
            find,
            replacement: cx.new(|cx| InputState::new(window, cx).placeholder("Replace with")),
            offset: cx.new(|cx| InputState::new(window, cx).placeholder("Offset in ms")),
            style_name: cx.new(|cx| InputState::new(window, cx).placeholder("Style name")),
            _subscription: subscription,
        }
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        [
            &self.find,
            &self.replacement,
            &self.offset,
            &self.style_name,
        ]
        .iter()
        .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Editor>) {
        self.find_open = false;
        self.speaker = None;
        self.layer = None;
        self.find
            .update(cx, |input, cx| input.set_value("", window, cx));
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
        self.find
            .update(cx, |input, cx| input.set_value("", window, cx));
    }
}

impl Editor {
    pub(super) fn open_cue_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tab(Tab::Cues, window, cx);
        self.cue_tools.find_open = true;
        self.cue_tools.batch_open = false;
        let focus = self.cue_tools.find.read(cx).focus_handle(cx);
        window.on_next_frame(move |window, _| focus.focus(window));
        cx.notify();
    }

    pub(super) fn review_cue_issues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tab(Tab::Cues, window, cx);
        self.cue_tools.issues_only = true;
        self.cue_tools.speaker = None;
        self.cue_tools.layer = None;
        self.cue_tools
            .find
            .update(cx, |input, cx| input.set_value("", window, cx));
        let issues = self.project.cue_issues();
        if let Some(id) = self
            .project
            .sorted()
            .into_iter()
            .find(|cue| issues.contains_key(&cue.id))
            .map(|cue| cue.id)
        {
            self.select(id, true, window, cx);
        }
        let count = issues.len();
        self.status(format!("{count} cues to review"), cx);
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

    fn selected_cue_ids(&self) -> BTreeSet<u64> {
        if self.cue_tools.selected.is_empty() {
            self.selected.into_iter().collect()
        } else {
            self.cue_tools.selected.clone()
        }
    }

    fn next_visible_cue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let visible = &self.cue_tools.visible;
        let next = visible
            .iter()
            .position(|&id| Some(id) == self.selected)
            .map_or(0, |i| i + 1);
        if let Some(&id) = visible.get(next).or_else(|| visible.first()) {
            self.cue_tools.clear_selection();
            self.select(id, true, window, cx);
        }
    }

    fn replace_visible_cues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_cue_list_edit(false, window, cx);
        let find = self.cue_tools.find.read(cx).value();
        let replacement = self.cue_tools.replacement.read(cx).value();
        let ids = self.cue_tools.visible.iter().copied().collect();
        let count = self.project.replace_matches(&ids, &find, &replacement);
        if count > 0 {
            self.note_change(cx);
            self.inspector.sync(self.cue(), self.time, true, window, cx);
        }
        self.status(format!("Replaced {count} matches"), cx);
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
            TimingScope::All => self.project.cues.iter().map(|cue| cue.id).collect(),
            TimingScope::FromPlayhead => self
                .project
                .cues
                .iter()
                .filter(|cue| cue.start >= self.time)
                .map(|cue| cue.id)
                .collect(),
        };
        match self.project.shift_cues(&ids, ms / 1_000.0) {
            Ok(0) => self.status("No cues shifted", cx),
            Ok(count) => {
                self.note_change(cx);
                self.inspector.sync(self.cue(), self.time, true, window, cx);
                self.status(format!("Shifted {count} cues by {ms:+} ms"), cx);
            }
            Err(error) => self.report(error, cx),
        }
    }

    pub(super) fn choose_speaker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let names: Vec<_> = self
            .project
            .speaker_names()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let editor = cx.entity().downgrade();
        let p = palette(cx);
        button_base("choose-speaker", false, p, p.text, cx)
            .child(button_label("Choose speaker…", p.text))
            .dropdown_menu(move |mut menu, _, _| {
                for name in &names {
                    let speaker = name.clone();
                    menu = menu.item(menu_item(
                        &editor,
                        name.clone(),
                        move |editor, window, cx| {
                            editor.assign_speaker(&speaker, window, cx);
                        },
                    ));
                }
                menu.separator()
                    .item(menu_item(&editor, "Clear speaker", |editor, window, cx| {
                        editor.assign_speaker("", window, cx);
                    }))
            })
    }

    fn assign_speaker(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_cue_list_edit(false, window, cx);
        let ids = self.selected_cue_ids();
        if self.project.set_speaker(&ids, name) {
            self.note_change(cx);
        }
        self.inspector.sync(self.cue(), self.time, true, window, cx);
    }

    fn save_current_style(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.cue_tools.style_name.read(cx).value();
        let Some(id) = self.selected else {
            return;
        };
        if !self.project.save_style(id, &name, self.time) {
            self.report("Select a text cue and enter a style name", cx);
            return;
        }
        self.note_change(cx);
        self.inspector.sync(self.cue(), self.time, true, window, cx);
        self.status(format!("Saved style {}", name.trim()), cx);
    }

    fn apply_shared_style(
        &mut self,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.selected_cue_ids();
        if self.project.assign_style(&ids, name) {
            self.note_change(cx);
            self.inspector.sync(self.cue(), self.time, true, window, cx);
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
                    .child(button(
                        "cue-find",
                        "Find / Replace",
                        self.cue_tools.find_open
                            || self.cue_tools.speaker.is_some()
                            || self.cue_tools.layer.is_some()
                            || !self.cue_tools.find.read(cx).value().is_empty(),
                        cx.listener(|this, _, window, cx| {
                            if this.cue_tools.find_open {
                                this.cue_tools.close_find(window, cx);
                                this.focus.focus(window);
                                cx.notify();
                            } else {
                                this.open_cue_find(window, cx);
                            }
                        }),
                        cx,
                    ))
                    .child(button(
                        "cue-batch",
                        "Batch edit",
                        self.cue_tools.batch_open,
                        cx.listener(|this, _, _, cx| {
                            this.cue_tools.batch_open = !this.cue_tools.batch_open;
                            if this.cue_tools.batch_open {
                                this.cue_tools.find_open = false;
                            }
                            cx.notify();
                        }),
                        cx,
                    ))
                    .child(button(
                        "cue-issues",
                        "Issues only",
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
        if self.cue_tools.find_open {
            let speakers: Vec<_> = self
                .project
                .speaker_names()
                .into_iter()
                .map(str::to_owned)
                .collect();
            let layers: Vec<_> = self
                .project
                .layer_ids()
                .into_iter()
                .map(|id| (id, self.project.layer_label(id)))
                .collect();
            let target = editor.clone();
            let speaker = button_base(
                "filter-speaker",
                self.cue_tools.speaker.is_some(),
                p,
                p.text,
                cx,
            )
            .child(button_label(
                self.cue_tools.speaker.as_deref().map_or_else(
                    || "All speakers".to_owned(),
                    |name| format!("Speaker: {name}"),
                ),
                p.text,
            ))
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.item(menu_item(&target, "All speakers", |editor, _, cx| {
                    editor.cue_tools.speaker = None;
                    cx.notify();
                }));
                for name in &speakers {
                    let value = name.clone();
                    menu = menu.item(menu_item(&target, name.clone(), move |editor, _, cx| {
                        editor.cue_tools.speaker = Some(value.clone());
                        cx.notify();
                    }));
                }
                menu
            });
            let target = editor.clone();
            let layer = button_base(
                "filter-layer",
                self.cue_tools.layer.is_some(),
                p,
                p.text,
                cx,
            )
            .child(button_label(
                self.cue_tools.layer.map_or_else(
                    || "All layers".to_owned(),
                    |layer| self.project.layer_label(layer),
                ),
                p.text,
            ))
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.item(menu_item(&target, "All layers", |editor, _, cx| {
                    editor.cue_tools.layer = None;
                    cx.notify();
                }));
                for (id, label) in &layers {
                    let id = *id;
                    menu = menu.item(menu_item(&target, label.clone(), move |editor, _, cx| {
                        editor.cue_tools.layer = Some(id);
                        cx.notify();
                    }));
                }
                menu
            });
            let has_search = !self.cue_tools.find.read(cx).value().is_empty();
            bar = bar
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(Input::new(&self.cue_tools.find).small()),
                        )
                        .child(
                            button(
                                "cue-find-next",
                                "Next",
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.next_visible_cue(window, cx)
                                }),
                                cx,
                            )
                            .disabled(self.cue_tools.visible.is_empty()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(Input::new(&self.cue_tools.replacement).small()),
                        )
                        .child(
                            button(
                                "cue-replace",
                                "Replace shown",
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.replace_visible_cues(window, cx)
                                }),
                                cx,
                            )
                            .disabled(!has_search || self.cue_tools.visible.is_empty()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .flex_wrap()
                        .child(speaker)
                        .child(layer),
                );
        }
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
            let names: Vec<_> = self.project.styles.keys().cloned().collect();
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
                        .child(self.choose_speaker(cx)),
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
