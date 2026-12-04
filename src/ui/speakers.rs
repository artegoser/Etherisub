use std::collections::BTreeSet;

use gpui::{prelude::*, *};
use gpui_component::{
    Side, Sizable,
    input::{Input, InputEvent, InputState},
    menu::DropdownMenu,
};

use super::{
    Editor,
    window_chrome::{icon, menu_item, selection_field},
};

pub(super) struct Speakers {
    input: Entity<InputState>,
    adding: Option<(bool, BTreeSet<u64>)>,
    _subscription: Subscription,
}

impl Speakers {
    pub fn new(window: &mut Window, cx: &mut Context<Editor>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("New speaker name"));
        let subscription = cx.subscribe_in(&input, window, |editor, input, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                && let Some((_, ids)) = editor.speakers.adding.take()
            {
                let name = input.read(cx).value();
                if !name.trim().is_empty() {
                    editor.set_selected_speaker(&ids, &name, window, cx);
                }
                if matches!(event, InputEvent::PressEnter { .. }) {
                    editor.focus.focus(window);
                }
                cx.notify();
            }
        });
        Self {
            input,
            adding: None,
            _subscription: subscription,
        }
    }

    pub fn cancel(&mut self, window: &mut Window, cx: &App) -> bool {
        if self.has_focus(window, cx) {
            self.adding = None;
            return true;
        }
        false
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.adding.is_some() && self.input.read(cx).focus_handle(cx).is_focused(window)
    }
}

impl Editor {
    pub(super) fn speaker_select(&self, batch: bool, cx: &mut Context<Self>) -> AnyElement {
        if self
            .speakers
            .adding
            .as_ref()
            .is_some_and(|(active, _)| *active == batch)
        {
            return Input::new(&self.speakers.input)
                .small()
                .w_full()
                .h(px(28.0))
                .into_any_element();
        }
        let current = if batch {
            None
        } else {
            self.cue().map(|cue| cue.layout.actor.as_str())
        };
        let label = current.filter(|name| !name.is_empty()).unwrap_or(if batch {
            "Assign speaker"
        } else {
            "No speaker"
        });
        let current = current.map(str::to_owned);
        let target = cx.entity().downgrade();
        selection_field(
            if batch {
                "batch-speaker"
            } else {
                "cue-speaker"
            },
            label.to_owned(),
            px(if batch { 108.0 } else { 216.0 }),
            cx,
        )
        .h(px(28.0))
        .dropdown_menu(move |mut menu, _, cx| {
            let names = target
                .read_with(cx, |editor, _| {
                    editor
                        .project
                        .speaker_names()
                        .into_iter()
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            menu = menu
                .min_w(px(192.0))
                .scrollable(true)
                .max_h(px(280.0))
                .check_side(Side::Right)
                .item(
                    menu_item(&target, "Add speaker…", move |editor, window, cx| {
                        editor.begin_speaker_name(batch, window, cx);
                    })
                    .icon(icon("plus")),
                )
                .item(
                    menu_item(&target, "Clear speaker", move |editor, window, cx| {
                        let ids = editor.speaker_target(batch);
                        editor.set_selected_speaker(&ids, "", window, cx);
                    })
                    .icon(icon("x"))
                    .disabled(current.as_deref() == Some("")),
                );
            if !names.is_empty() {
                menu = menu.separator();
            }
            for name in names {
                let checked = current.as_deref() == Some(name.as_str());
                let value = name.clone();
                menu = menu.item(
                    menu_item(&target, name, move |editor, window, cx| {
                        let ids = editor.speaker_target(batch);
                        editor.set_selected_speaker(&ids, &value, window, cx);
                    })
                    .checked(checked),
                );
            }
            menu
        })
        .into_any_element()
    }

    fn speaker_target(&self, batch: bool) -> BTreeSet<u64> {
        if batch {
            self.selected_cue_ids()
        } else {
            self.selected.into_iter().collect()
        }
    }

    fn begin_speaker_name(&mut self, batch: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.speakers.adding = Some((batch, self.speaker_target(batch)));
        let input = self.speakers.input.clone();
        input.update(cx, |input, cx| input.set_value("", window, cx));
        let focus = input.focus_handle(cx);
        window.on_next_frame(move |window, _| focus.focus(window));
        cx.notify();
    }

    fn set_selected_speaker(
        &mut self,
        ids: &BTreeSet<u64>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_cue_list_edit(false, window, cx);
        if self.project.set_speaker(ids, name) {
            self.note_change(cx);
        }
    }
}
