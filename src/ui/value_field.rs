use std::rc::Rc;

use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{Input, InputEvent, InputState},
};

use super::{Editor, MONO, theme::palette};

type Commit = Rc<dyn Fn(&str, &mut Editor, &mut Window, &mut Context<Editor>) -> bool>;

struct ActiveField(WeakFocusHandle);
impl Global for ActiveField {}

pub(super) fn has_focus(window: &Window, cx: &App) -> bool {
    cx.try_global::<ActiveField>()
        .and_then(|field| field.0.upgrade())
        .is_some_and(|handle| handle.contains_focused(window, cx))
}

struct State {
    input: Entity<InputState>,
    issue: bool,
    model_value: String,
    commit: Commit,
    _subscription: Subscription,
}

/// A form field with a stable identity across preview and playback updates.
#[derive(IntoElement)]
pub(super) struct ValueField {
    id: SharedString,
    label: SharedString,
    value: String,
    unit: &'static str,
    numeric: Option<(f64, usize)>,
    editor: WeakEntity<Editor>,
    commit: Commit,
}

impl ValueField {
    pub(super) fn text(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        value: impl Into<String>,
        cx: &Context<Editor>,
        commit: impl Fn(&str, &mut Editor, &mut Window, &mut Context<Editor>) -> bool + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value: value.into(),
            unit: "",
            numeric: None,
            editor: cx.entity().downgrade(),
            commit: Rc::new(commit),
        }
    }

    pub(super) fn number(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        value: f64,
        unit: &'static str,
        decimals: usize,
        cx: &Context<Editor>,
        commit: impl Fn(f64, &mut Editor, &mut Window, &mut Context<Editor>) -> bool + 'static,
    ) -> Self {
        let mut field = Self::text(
            id,
            label,
            format!("{value:.decimals$}"),
            cx,
            move |value, editor, window, cx| {
                value
                    .trim()
                    .replace(',', ".")
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite() && (decimals > 0 || value.fract() == 0.0))
                    .is_some_and(|value| commit(value, editor, window, cx))
            },
        );
        field.unit = unit;
        field.numeric = Some((value, decimals));
        field
    }
}

impl RenderOnce for ValueField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        let commit = self.commit.clone();
        let state = window.use_keyed_state(self.id, cx, |window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(self.value.clone()));
            let editor = self.editor.clone();
            let subscription = cx.subscribe_in(
                &input,
                window,
                move |state: &mut State, input, event, window, cx| {
                    if matches!(event, InputEvent::Focus) {
                        let handle = input.focus_handle(cx).downgrade();
                        cx.set_global(ActiveField(handle));
                    }
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let value = input.read(cx).value();
                        if value.as_str() != state.model_value {
                            let commit = state.commit.clone();
                            state.issue = !editor.upgrade().is_some_and(|editor| {
                                editor.update(cx, |editor, cx| commit(&value, editor, window, cx))
                            });
                        } else {
                            state.issue = false;
                        }
                        cx.notify();
                    }
                },
            );
            State {
                input,
                issue: false,
                model_value: self.value.clone(),
                commit: self.commit.clone(),
                _subscription: subscription,
            }
        });
        let input = state.read(cx).input.clone();
        let changed = state.read(cx).model_value != self.value;
        let focused = input.focus_handle(cx).is_focused(window);
        state.update(cx, |state, cx| {
            state.commit = self.commit;
            if changed {
                state.model_value = self.value.clone();
                state.issue = false;
            }
            if (!focused && (changed || !state.issue))
                && input.read(cx).value().as_str() != self.value
            {
                input.update(cx, |input, cx| input.set_value(self.value, window, cx));
            }
        });
        let p = palette(cx);
        let error = state.read(cx).issue;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(4.0))
            .child(
                div()
                    .id(id)
                    .text_size(px(12.0))
                    .text_color(rgb(p.muted))
                    .child(self.label)
                    .when_some(self.numeric, |label, (value, decimals)| {
                        let editor = self.editor;
                        let step = match self.unit {
                            "s" => 0.01,
                            "%" => 0.25,
                            "px" if decimals > 0 => 0.25,
                            _ if decimals > 0 => 0.01,
                            _ => 1.0,
                        };
                        label
                            .cursor(CursorStyle::ResizeLeftRight)
                            .hover(move |label| label.text_color(rgb(p.accent_text())))
                            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                                let commit = commit.clone();
                                if let Some(editor) = editor.upgrade() {
                                    editor.update(cx, |editor, cx| {
                                        editor.begin_adjustment(
                                            event.position.x,
                                            value,
                                            step,
                                            window,
                                            cx,
                                            move |next, editor, window, cx| {
                                                commit(
                                                    &format!("{next:.decimals$}"),
                                                    editor,
                                                    window,
                                                    cx,
                                                );
                                            },
                                        );
                                    });
                                }
                            })
                    }),
            )
            .child(
                Input::new(&input)
                    .small()
                    .tab_index(0)
                    .h(px(28.0))
                    .when(error, |input| input.border_color(rgb(p.danger)))
                    .when(!self.unit.is_empty(), |input| {
                        input.font_family(MONO).suffix(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb(p.muted))
                                .child(self.unit),
                        )
                    }),
            )
            .when(error, |row| {
                row.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(p.danger))
                        .child("Check this value"),
                )
            })
    }
}

pub(super) fn row() -> Div {
    div().flex().items_start().gap(px(8.0))
}

pub(super) fn label(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(palette(cx).muted))
        .child(text.into())
}
