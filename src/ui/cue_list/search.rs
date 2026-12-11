use std::{collections::BTreeMap, ops::Range, sync::Arc};

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    input::{Input, InputEvent, InputState, SelectAll},
    menu::DropdownMenu,
};

use super::CueRow;
use crate::model::cue_search::{Matcher, Options, replace_spans};
use crate::ui::{
    Editor, IconLabel, Tab, button, button_base, button_label, icon_button,
    theme::{palette, radii},
    window_chrome::menu_item,
};

#[derive(Clone, PartialEq, Eq)]
struct Request {
    revision: u64,
    query: SharedString,
    options: Options,
    speaker: Option<String>,
    layer: Option<i32>,
    issues_only: bool,
}

struct Hit {
    cue: u64,
    range: Range<usize>,
}

pub(super) struct Matches {
    matcher: Matcher,
    hits: Vec<Hit>,
    pub(super) by_cue: BTreeMap<u64, Range<usize>>,
}

impl Matches {
    fn scan(request: &Request, rows: &[CueRow]) -> Result<Self, String> {
        let matcher = Matcher::new(&request.query, request.options).map_err(|error| {
            error
                .to_string()
                .lines()
                .last()
                .unwrap_or("Invalid search pattern")
                .to_owned()
        })?;
        let mut hits = Vec::new();
        let mut by_cue = BTreeMap::new();
        for row in rows.iter().filter(|row| {
            row.searchable
                && request
                    .speaker
                    .as_deref()
                    .is_none_or(|speaker| row.speaker.as_ref() == speaker)
                && request.layer.is_none_or(|layer| row.layer == layer)
                && (!request.issues_only || row.issues.is_some())
        }) {
            let first = hits.len();
            hits.extend(
                matcher
                    .ranges(&row.search_text)
                    .map(|range| Hit { cue: row.id, range }),
            );
            if first < hits.len() {
                by_cue.insert(row.id, first..hits.len());
            }
        }
        Ok(Self {
            matcher,
            hits,
            by_cue,
        })
    }

    pub(super) fn highlight(
        &self,
        cue: u64,
        active: Option<usize>,
        accent: u32,
        on_accent: u32,
    ) -> impl Iterator<Item = (Range<usize>, HighlightStyle)> + '_ {
        self.by_cue
            .get(&cue)
            .cloned()
            .into_iter()
            .flatten()
            .filter_map(move |index| {
                let hit = &self.hits[index];
                (!hit.range.is_empty()).then(|| {
                    (
                        hit.range.clone(),
                        HighlightStyle {
                            background_color: Some(if active == Some(index) {
                                rgb(accent).into()
                            } else {
                                rgba((accent << 8) | 0x55).into()
                            }),
                            color: (active == Some(index)).then(|| rgb(on_accent).into()),
                            ..Default::default()
                        },
                    )
                })
            })
    }
}

pub(in crate::ui) struct CueSearch {
    pub open: bool,
    pub(super) matches_only: bool,
    show_replace: bool,
    show_filters: bool,
    options: Options,
    query: Entity<InputState>,
    replacement: Entity<InputState>,
    request: Option<Request>,
    task: Option<Task<()>>,
    replace_task: Option<Task<()>>,
    output: Option<Result<Arc<Matches>, String>>,
    active: Option<usize>,
    _subscriptions: [Subscription; 2],
}

impl CueSearch {
    pub(in crate::ui) fn new(window: &mut Window, cx: &mut Context<Editor>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Find in subtitles"));
        let replacement = cx.new(|cx| InputState::new(window, cx).placeholder("Replace with"));
        let query_events =
            cx.subscribe_in(&query, window, |editor, _, event, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { secondary } => {
                    editor.navigate_cue_search(!secondary, window, cx)
                }
                _ => {}
            });
        let replacement_events =
            cx.subscribe_in(&replacement, window, |editor, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    editor.replace_cue_search(false, window, cx);
                }
            });
        Self {
            open: false,
            matches_only: false,
            show_replace: false,
            show_filters: false,
            options: Options::default(),
            query,
            replacement,
            request: None,
            task: None,
            replace_task: None,
            output: None,
            active: None,
            _subscriptions: [query_events, replacement_events],
        }
    }

    pub(in crate::ui) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        [&self.query, &self.replacement]
            .iter()
            .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(in crate::ui) fn clear(&mut self, window: &mut Window, cx: &mut Context<Editor>) {
        self.request = None;
        self.task = None;
        self.replace_task = None;
        self.output = None;
        self.active = None;
        self.query
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    pub(super) fn found(&self) -> Option<(&Arc<Matches>, Option<usize>)> {
        Some((self.output.as_ref()?.as_ref().ok()?, self.active))
    }
}

impl Editor {
    pub(in crate::ui) fn open_cue_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tab(Tab::Cues, window, cx);
        self.cue_tools.batch_open = false;
        let already_open = self.cue_tools.search.open;
        self.cue_tools.search.open = true;
        let focus = self.cue_tools.search.query.read(cx).focus_handle(cx);
        focus.focus(window);
        if already_open {
            window.on_next_frame(move |window, cx| {
                focus.dispatch_action(&SelectAll, window, cx);
            });
        }
        cx.notify();
    }

    pub(in crate::ui) fn close_cue_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cue_tools.search.open = false;
        self.cue_tools.search.clear(window, cx);
        self.cue_tools.speaker = None;
        self.cue_tools.layer = None;
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn request_cue_matches(&mut self, window: &Window, cx: &mut Context<Self>) {
        let search = &mut self.cue_tools.search;
        let query = search.query.read(cx).value();
        if !search.open || query.is_empty() || !self.cue_list_rows.ready() {
            if search.task.is_some() || search.output.is_some() {
                search.task = None;
                search.output = None;
                search.request = None;
                search.active = None;
            }
            return;
        }
        let request = Request {
            revision: self.cue_list_rows.revision,
            query,
            options: search.options,
            speaker: self.cue_tools.speaker.clone(),
            layer: self.cue_tools.layer,
            issues_only: self.cue_tools.issues_only,
        };
        if search.request.as_ref() == Some(&request) {
            return;
        }
        search.request = Some(request.clone());
        search.active = None;
        search.output = None;
        let worker_request = request.clone();
        let rows = self.cue_list_rows.rows.clone();
        let task =
            cx.background_spawn(async move { Matches::scan(&worker_request, &rows).map(Arc::new) });
        search.task = Some(cx.spawn_in(window, async move |editor, cx| {
            let output = task.await;
            let _ = editor.update(cx, |editor, cx| {
                let search = &mut editor.cue_tools.search;
                if search.request.as_ref() == Some(&request) {
                    search.task = None;
                    search.output = Some(output);
                    cx.notify();
                }
            });
        }));
    }

    fn navigate_cue_search(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((matches, active)) = self.cue_tools.search.found() else {
            return;
        };
        let count = matches.hits.len();
        if count == 0 {
            return;
        }
        let index = match active {
            Some(index) if forward => (index + 1) % count,
            Some(0) => count - 1,
            Some(index) => index - 1,
            None if forward => 0,
            None => count - 1,
        };
        let cue = matches.hits[index].cue;
        self.cue_tools.search.active = Some(index);
        self.cue_tools.clear_selection();
        self.select(cue, true, window, cx);
        if let Some(row) = self.cue_tools.visible.iter().position(|&id| id == cue) {
            // Leave room beneath the top-right search panel, including during manual scroll.
            self.cue_list_scroll
                .scroll_to_item(row, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn replace_cue_search(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_cue_list_edit(false, window, cx);
        let search = &mut self.cue_tools.search;
        if search.replace_task.is_some() || !self.cue_list_rows.ready() {
            return;
        }
        let Some(request) = search
            .request
            .clone()
            .filter(|request| request.revision == self.cue_list_rows.revision)
        else {
            return;
        };
        let Some((matches, active)) = search.found() else {
            return;
        };
        let Some(hit) = matches.hits.get(active.unwrap_or(0)) else {
            return;
        };
        let only = (!all).then(|| (hit.cue, hit.range.clone()));
        let matches = matches.clone();
        let rows = self.cue_list_rows.rows.clone();
        let replacement = search.replacement.read(cx).value();
        let task = cx.background_spawn(async move {
            rows.iter()
                .filter_map(|row| {
                    if !matches.by_cue.contains_key(&row.id)
                        || only.as_ref().is_some_and(|(id, _)| *id != row.id)
                    {
                        return None;
                    }
                    let spans = matches.matcher.replacement_spans(
                        &row.search_text,
                        only.as_ref().map(|(_, range)| range),
                        &replacement,
                    );
                    (!spans.is_empty()).then_some((row.id, spans))
                })
                .collect::<BTreeMap<_, _>>()
        });
        search.replace_task = Some(cx.spawn_in(window, async move |editor, cx| {
            let mut plan = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                let search = &mut editor.cue_tools.search;
                search.replace_task = None;
                if search.request.as_ref() != Some(&request)
                    || editor.cue_list_rows.revision != request.revision
                {
                    editor.status("Search changed. Run Replace again.", cx);
                    return;
                }
                let mut count = 0;
                for cue in &mut editor.document.project.cues {
                    if let Some(spans) = plan.remove(&cue.id) {
                        count += spans.len();
                        replace_spans(cue, spans);
                    }
                }
                if count > 0 {
                    editor.note_change(cx);
                    editor
                        .inspector
                        .sync(editor.cue(), editor.playback.time, true, window, cx);
                }
                editor.status(
                    format!(
                        "Replaced {count} {}",
                        if count == 1 { "match" } else { "matches" }
                    ),
                    cx,
                );
            });
        }));
    }

    pub(super) fn cue_find_panel(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette(cx);
        let search = &self.cue_tools.search;
        let count = search.found().map_or(0, |(matches, _)| matches.hits.len());
        let error = search
            .output
            .as_ref()
            .and_then(|output| output.as_ref().err());
        let summary = (!search.query.read(cx).value().is_empty()).then(|| {
            if error.is_some() {
                "Invalid pattern".into()
            } else if search.output.is_none() {
                "Searching…".into()
            } else if count == 0 {
                "No matches".into()
            } else if let Some(active) = search.active {
                format!("{} of {count}", active + 1)
            } else {
                format!("{count} found")
            }
        });
        let can_navigate = count > 0;
        let can_replace = can_navigate && search.replace_task.is_none();
        let nav = |forward: bool, cx: &mut Context<Self>| {
            let (id, icon) = if forward {
                ("find-next", "chevron-down")
            } else {
                ("find-prev", "chevron-up")
            };
            icon_button(
                id,
                icon,
                IconLabel::None,
                false,
                cx.listener(move |editor, _, window, cx| {
                    editor.navigate_cue_search(forward, window, cx);
                }),
                cx,
            )
            .disabled(!can_navigate)
            .when(!can_navigate, |button| button.opacity(0.38))
        };
        let replace = |all: bool, cx: &mut Context<Self>| {
            let (id, icon, label) = if all {
                ("replace-all", "list-details", "Replace all matches")
            } else {
                ("replace-match", "replace", "Replace match · Enter")
            };
            icon_button(
                id,
                icon,
                if can_replace {
                    IconLabel::Hint(label)
                } else {
                    IconLabel::None
                },
                false,
                cx.listener(move |editor, _, window, cx| {
                    editor.replace_cue_search(all, window, cx);
                }),
                cx,
            )
            .disabled(!can_replace)
            .when(!can_replace, |button| button.opacity(0.38))
        };
        type Toggle = fn(&mut Options) -> &mut bool;
        let options: [(_, _, _, bool, Toggle); 3] = [
            (
                "match-case",
                "letter-case",
                "Match case",
                search.options.case_sensitive,
                |options| &mut options.case_sensitive,
            ),
            (
                "whole-word",
                "space",
                "Match whole word",
                search.options.whole_word,
                |options| &mut options.whole_word,
            ),
            (
                "match-regex",
                "regex",
                "Use regular expression",
                search.options.regex,
                |options| &mut options.regex,
            ),
        ];
        div()
            .id("cue-find-panel")
            .key_context("CueFind")
            .absolute()
            .top_0()
            .right_0()
            .w(px(480.0))
            .max_w(relative(1.0))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .gap(px(5.0))
            .p(px(6.0))
            .bg(rgb(p.panel))
            .rounded_bl(radii(cx).control)
            .border_l_1()
            .border_b_1()
            .border_color(rgb(p.line))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(icon_button(
                        "show-replace",
                        if search.show_replace {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        IconLabel::None,
                        search.show_replace,
                        cx.listener(|editor, _, _, cx| {
                            editor.cue_tools.search.show_replace =
                                !editor.cue_tools.search.show_replace;
                            cx.notify();
                        }),
                        cx,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(Input::new(&search.query).small().h(px(26.0))),
                    )
                    .child(div().flex().children(options.map(
                        |(id, glyph, label, active, read)| {
                            icon_button(
                                id,
                                glyph,
                                IconLabel::Hint(label),
                                active,
                                cx.listener(move |editor, _, _, cx| {
                                    let flag = read(&mut editor.cue_tools.search.options);
                                    *flag = !*flag;
                                    cx.notify();
                                }),
                                cx,
                            )
                        },
                    )))
                    .when_some(summary, |row, summary| {
                        row.child(
                            div()
                                .max_w(px(86.0))
                                .px(px(4.0))
                                .flex_none()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(rgb(if error.is_some() { p.danger } else { p.muted }))
                                .child(summary),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .child(nav(false, cx))
                            .child(nav(true, cx))
                            .child(icon_button(
                                "find-filters",
                                "filter",
                                IconLabel::None,
                                search.show_filters
                                    || search.matches_only
                                    || self.cue_tools.speaker.is_some()
                                    || self.cue_tools.layer.is_some(),
                                cx.listener(|editor, _, _, cx| {
                                    editor.cue_tools.search.show_filters =
                                        !editor.cue_tools.search.show_filters;
                                    cx.notify();
                                }),
                                cx,
                            ))
                            .child(icon_button(
                                "close-find",
                                "x",
                                IconLabel::None,
                                false,
                                cx.listener(|editor, _, window, cx| {
                                    editor.close_cue_find(window, cx)
                                }),
                                cx,
                            )),
                    ),
            )
            .when_some(error, |panel, error| {
                panel.child(
                    div()
                        .px(px(27.0))
                        .text_size(px(11.0))
                        .text_color(rgb(p.danger))
                        .child(error.clone()),
                )
            })
            .when(search.show_replace, |panel| {
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .pl(px(28.0))
                        .pr(px(48.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(Input::new(&search.replacement).small().h(px(26.0))),
                        )
                        .child(replace(false, cx))
                        .child(replace(true, cx)),
                )
            })
            .when(search.show_filters, |panel| {
                panel.child(self.cue_search_filters(cx))
            })
    }

    fn cue_search_filters(&self, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let target = cx.entity().downgrade();
        let speakers: Vec<_> = self
            .document
            .project
            .speaker_names()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let layers: Vec<_> = self
            .document
            .project
            .layer_ids()
            .into_iter()
            .map(|id| (id, self.document.project.layer_label(id)))
            .collect();
        let speaker_target = target.clone();
        let speaker = button_base(
            "find-speaker",
            self.cue_tools.speaker.is_some(),
            p,
            p.text,
            cx,
        )
        .child(
            button_label(
                self.cue_tools
                    .speaker
                    .as_deref()
                    .unwrap_or("All speakers")
                    .to_owned(),
                p.text,
            )
            .max_w(px(125.0))
            .truncate(),
        )
        .dropdown_menu(move |mut menu, _, _| {
            menu = menu.item(menu_item(
                &speaker_target,
                "All speakers",
                |editor, _, cx| {
                    editor.cue_tools.speaker = None;
                    cx.notify();
                },
            ));
            for name in &speakers {
                let value = name.clone();
                menu = menu.item(menu_item(
                    &speaker_target,
                    name.clone(),
                    move |editor, _, cx| {
                        editor.cue_tools.speaker = Some(value.clone());
                        cx.notify();
                    },
                ));
            }
            menu
        });
        let layer = button_base("find-layer", self.cue_tools.layer.is_some(), p, p.text, cx)
            .child(
                button_label(
                    self.cue_tools.layer.map_or_else(
                        || "All layers".into(),
                        |layer| self.document.project.layer_label(layer),
                    ),
                    p.text,
                )
                .max_w(px(125.0))
                .truncate(),
            )
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.item(menu_item(&target, "All layers", |editor, _, cx| {
                    editor.cue_tools.layer = None;
                    cx.notify();
                }));
                for &(id, ref label) in &layers {
                    menu = menu.item(menu_item(&target, label.clone(), move |editor, _, cx| {
                        editor.cue_tools.layer = Some(id);
                        cx.notify();
                    }));
                }
                menu
            });
        div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(4.0))
            .pl(px(27.0))
            .child(speaker)
            .child(layer)
            .child(button(
                "only-show-matches",
                "Matches only",
                self.cue_tools.search.matches_only,
                cx.listener(|editor, _, _, cx| {
                    editor.cue_tools.search.matches_only = !editor.cue_tools.search.matches_only;
                    cx.notify();
                }),
                cx,
            ))
    }
}
