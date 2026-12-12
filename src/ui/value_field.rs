use std::rc::Rc;

use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{Input, InputEvent, InputState},
};

use super::{Editor, MONO, number_input::NumberFormat, theme::palette};

type Commit = Rc<dyn Fn(&str, &mut Editor, &mut Window, &mut Context<Editor>) -> bool>;

type CommitNumber = Rc<dyn Fn(f64, &mut Editor, &mut Window, &mut Context<Editor>) -> bool>;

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
    refresh: bool,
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
    numeric: Option<(f64, NumberFormat, CommitNumber)>,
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
            numeric: None,
            editor: cx.entity().downgrade(),
            commit: Rc::new(commit),
        }
    }

    pub(super) fn number(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        value: f64,
        format: NumberFormat,
        cx: &Context<Editor>,
        commit: impl Fn(f64, &mut Editor, &mut Window, &mut Context<Editor>) -> bool + 'static,
    ) -> Self {
        let adjust: CommitNumber = Rc::new(commit);
        let commit = adjust.clone();
        let mut field = Self::text(
            id,
            label,
            format.format(value),
            cx,
            move |value, editor, window, cx| {
                format
                    .parse(value)
                    .is_some_and(|value| commit(value, editor, window, cx))
            },
        );
        field.numeric = Some((value, format, adjust));
        field
    }
}

impl RenderOnce for ValueField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        let unit = self
            .numeric
            .as_ref()
            .map_or("", |(_, format, _)| format.unit);
        let switch = self
            .numeric
            .as_ref()
            .and_then(|(_, format, _)| format.switch());
        let target = self.editor.clone();
        let numeric = self.numeric.is_some();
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
                        state.refresh = numeric
                            && !state.issue
                            && matches!(event, InputEvent::PressEnter { .. });
                        cx.notify();
                    }
                },
            );
            State {
                input,
                issue: false,
                refresh: false,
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
            if (std::mem::take(&mut state.refresh) || (!focused && (changed || !state.issue)))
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
                    .id(id.clone())
                    .text_size(px(12.0))
                    .text_color(rgb(p.muted))
                    .child(self.label)
                    .when_some(self.numeric, |label, (value, format, commit)| {
                        let editor = self.editor;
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
                                            format.step,
                                            window,
                                            cx,
                                            move |next, editor, window, cx| {
                                                let value = if format.decimals == 0 {
                                                    next.round()
                                                } else {
                                                    next
                                                };
                                                commit(value, editor, window, cx);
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
                    .when(!unit.is_empty(), |input| {
                        input.font_family(MONO).suffix(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb(p.muted))
                                .child(unit)
                                .id(SharedString::from(format!("unit-{id}")))
                                .when_some(switch, |suffix, group| {
                                    suffix
                                        .cursor_pointer()
                                        .px(px(2.))
                                        .hover(move |style| style.text_color(rgb(p.accent_text())))
                                        .tooltip(|_, cx| {
                                            cx.new(|_| {
                                                gpui_component::tooltip::Tooltip::new(
                                                    "Switch between pixels and percent",
                                                )
                                            })
                                            .into()
                                        })
                                        .capture_any_mouse_down(move |event, window, cx| {
                                            if event.button == MouseButton::Left
                                                && let Some(editor) = target.upgrade()
                                            {
                                                window.prevent_default();
                                                cx.stop_propagation();
                                                editor.update(cx, |editor, cx| {
                                                    editor.focus.focus(window);
                                                    editor.toggle_unit(group, window, cx);
                                                });
                                            }
                                        })
                                }),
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
