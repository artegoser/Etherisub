use std::ops::Range;

use gpui::{
    App, Entity, EntityInputHandler, Focusable, InteractiveElement, Modifiers, MouseButton,
    WeakEntity, Window,
};
use gpui_component::input::{InputState, RopeExt, SelectToNextWordEnd};
use unicode_segmentation::UnicodeSegmentation;

use super::Editor;

pub(super) fn split_on_input_click<E: InteractiveElement>(
    field: E,
    input: &Entity<InputState>,
    editor: WeakEntity<Editor>,
    cue: u64,
) -> E {
    let input = input.clone();
    field.on_mouse_up(MouseButton::Left, move |event, window, cx| {
        if event.click_count != 1 || event.modifiers != Modifiers::default() {
            return;
        }
        let state = input.read(cx);
        if !state.focus_handle(cx).is_focused(window) {
            return;
        }
        let caret = state.cursor();
        let _ = editor.update(cx, |editor, cx| {
            editor.split_at_caret(cue, caret, window, cx)
        });
        cx.stop_propagation();
    })
}

pub(super) fn word_at(text: &str, at: usize) -> Option<Range<usize>> {
    text.unicode_word_indices()
        .map(|(start, word)| start..start + word.len())
        .find(|word| word.contains(&at))
}

pub(super) fn selection(
    input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Range<usize>> {
    input.update(cx, |input, cx| {
        let range = input.selected_text_range(false, window, cx)?.range;
        let rope = input.text();
        Some(rope.offset_utf16_to_offset(range.start)..rope.offset_utf16_to_offset(range.end))
    })
}

pub(super) fn unicode_word_selection<E: InteractiveElement>(
    field: E,
    input: &Entity<InputState>,
) -> E {
    let input = input.clone();
    field.on_mouse_up(MouseButton::Left, move |event, window, cx| {
        if event.click_count != 2 || event.modifiers.shift {
            return;
        }
        let focus = input.update(cx, |state, cx| {
            let focus = state.focus_handle(cx);
            if !focus.is_focused(window) {
                return None;
            }
            // The component has already selected the clicked UTF-16 range.
            let selection = state.selected_text_range(false, window, cx)?.range;
            if selection.is_empty() {
                return None;
            }
            let rope = state.text();
            let start = rope.offset_utf16_to_offset(selection.start);
            let end = rope.offset_utf16_to_offset(selection.end);
            let text = state.value();
            let word = word_at(text.as_ref(), start)?;
            if word.end < end || word == (start..end) {
                return None;
            }
            state.set_cursor_position(rope.offset_to_position(word.start), window, cx);
            Some(focus)
        });
        if let Some(focus) = focus {
            focus.dispatch_action(&SelectToNextWordEnd, window, cx);
        }
    })
}
