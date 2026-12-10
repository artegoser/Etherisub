use std::collections::BTreeSet;

use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{Input, InputEvent, InputState},
};

use super::{
    Editor,
    selector::{Choice, Selector},
};

#[derive(Clone, PartialEq, Eq)]
enum SpeakerChoice {
    Add,
    Clear,
    Name(String),
}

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
        let current = (!batch)
            .then(|| self.cue())
            .flatten()
            .map(|cue| cue.layout.actor.as_str())
            .filter(|name| !name.is_empty());
        let mut actions = vec![Choice::new(SpeakerChoice::Add, "Add speaker…").icon("plus")];
        if batch || current.is_some() {
            actions.push(Choice::new(SpeakerChoice::Clear, "Clear speaker").icon("x"));
        }
        let names = self
            .document
            .project
            .speaker_names()
            .into_iter()
            .map(|name| Choice::new(SpeakerChoice::Name(name.to_owned()), name.to_owned()))
            .collect();
        Selector::new(
            if batch {
                "batch-speaker"
            } else {
                "cue-speaker"
            },
            if batch {
                "Assign speaker"
            } else {
                "No speaker"
            },
            cx.entity().downgrade(),
            move |choice, editor, window, cx| match choice {
                SpeakerChoice::Add => editor.begin_speaker_name(batch, window, cx),
                SpeakerChoice::Clear => {
                    let ids = editor.speaker_target(batch);
                    editor.set_selected_speaker(&ids, "", window, cx);
                }
                SpeakerChoice::Name(name) => {
                    let ids = editor.speaker_target(batch);
                    editor.set_selected_speaker(&ids, &name, window, cx);
                }
            },
        )
        .group("Actions", actions)
        .group("Speakers", names)
        .selected(current.map(|name| SpeakerChoice::Name(name.to_owned())))
        .menu_width(px(225.0))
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
        if self.document.project.set_speaker(ids, name) {
            self.note_change(cx);
        }
    }
}
