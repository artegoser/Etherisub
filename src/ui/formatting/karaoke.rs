use gpui::{prelude::*, *};
use gpui_component::{Disableable, Sizable, button::Button};
use unicode_segmentation::UnicodeSegmentation;

use super::Address;
use crate::model::{
    Cue,
    formatting::{Change, FormatChange, Highlight},
};
use crate::ui::{
    Editor,
    controls::form_button,
    icon,
    selector::{Choice, Selector},
    theme::palette,
    value_field,
};

struct Word<'a> {
    address: Address,
    text: &'a str,
    bytes: std::ops::Range<usize>,
    mode: Highlight,
    start: f64,
    end: f64,
}

fn words(cue: &Cue) -> Vec<Word<'_>> {
    let bytes: Vec<_> = cue.text.char_indices().map(|(byte, _)| byte).collect();
    let mut result: Vec<Word<'_>> = Vec::new();
    let mut previous_byte = None;
    for (block, markup) in cue.layout.formatting.iter().enumerate() {
        for (index, change) in markup.changes.iter().enumerate() {
            let boundary = matches!(
                change,
                Change::Inherit(crate::model::document::Attribute::Highlight)
            );
            if !boundary && !matches!(change, Change::Highlight { .. }) {
                continue;
            }
            let byte = bytes
                .get(markup.character)
                .copied()
                .unwrap_or(cue.text.len());
            if let Some(previous) = result.last_mut()
                && let Some(from) = previous_byte.take()
            {
                previous.bytes.end = byte;
                previous.text = cue.text.get(from..byte).unwrap_or_default().trim();
            }
            let Change::Highlight { mode, start, end } = *change else {
                continue;
            };
            let address = Address::root(cue, block, index);
            previous_byte = Some(byte);
            result.push(Word {
                address,
                text: "",
                bytes: byte..cue.text.len(),
                mode,
                start,
                end,
            });
        }
    }
    if let Some(last) = result.last_mut()
        && let Some(previous_byte) = previous_byte
    {
        last.text = cue.text[previous_byte..].trim();
    }
    result
}

fn insertion_index(words: &[Word<'_>], range: &std::ops::Range<usize>) -> Option<usize> {
    let i = words.partition_point(|word| word.bytes.end <= range.start);
    words
        .get(i)
        .is_none_or(|word| range.end <= word.bytes.start)
        .then_some(i)
}

fn start_karaoke(cue: &mut Cue, selection: Option<std::ops::Range<usize>>) -> bool {
    let range = selection.unwrap_or(0..cue.text.len());
    let Some(text) = cue.text.get(range.clone()) else {
        return false;
    };
    let first = cue.text[..range.start].chars().count();
    let limit = first + text.chars().count();
    let mut previous_byte = 0;
    let mut character = first;
    let starts: Vec<_> = text
        .unicode_word_indices()
        .map(|(byte, _)| {
            character += text[previous_byte..byte].chars().count();
            previous_byte = byte;
            character
        })
        .collect();
    let existing = words(cue);
    let Some(index) = insertion_index(&existing, &range) else {
        return false;
    };
    if starts.is_empty() {
        return false;
    }
    let count = starts.len() as f64;
    let prev = index.checked_sub(1).map(|i| &existing[i]);
    let next = existing.get(index);
    let restore = range.end < cue.text.len() && next.is_none_or(|w| w.bytes.start != range.end);
    let mut from = prev.map_or(0., |w| w.end);
    let mut to = next.map_or(cue.end - cue.start, |w| w.start);
    // Use a free interval first. If it is closed, share only the adjacent
    // word's interval so unrelated taps and intentional pauses stay intact.
    if from >= to {
        if let Some(word) = prev.filter(|w| w.start < to) {
            from = word.start + (to - word.start) / (count + 1.);
            if !resize_word(cue, index - 1, from, true, true) {
                return false;
            }
        } else if let Some(word) = next.filter(|w| w.end > from) {
            to = word.end - (word.end - from) / (count + 1.);
            if !resize_word(cue, index, to, false, true) {
                return false;
            }
        } else {
            return false;
        }
    }
    let timing = starts.into_iter().enumerate().map(|(index, character)| {
        let edge = |index| from + (to - from) * index as f64 / count;
        FormatChange {
            character,
            changes: vec![Change::Highlight {
                mode: Highlight::Sweep,
                start: edge(index),
                end: edge(index + 1),
            }],
        }
    });
    cue.layout.formatting.extend(timing);
    if restore {
        cue.layout.formatting.push(FormatChange {
            character: limit,
            changes: vec![Change::Inherit(
                crate::model::document::Attribute::Highlight,
            )],
        });
    }
    cue.layout.formatting.sort_by_key(|block| block.character);
    true
}

fn distribute(cue: &mut Cue) {
    let list = words(cue);
    let Some(first) = list.first() else {
        return;
    };
    let from = first.start;
    let to = list.last().unwrap().end;
    let count = list.len();
    let boundaries = |index: usize| from + (to - from) * index as f64 / count as f64;
    let addresses = list.into_iter().map(|w| w.address).collect::<Vec<_>>();
    for (i, address) in addresses.into_iter().enumerate() {
        if let Some((changes, j)) = address.list(cue)
            && let Change::Highlight { start, end, .. } = &mut changes[j]
        {
            *start = boundaries(i);
            *end = boundaries(i + 1);
        }
    }
}

fn resize_word(cue: &mut Cue, index: usize, at: f64, end_edge: bool, independent: bool) -> bool {
    if !independent {
        return if end_edge {
            set_word_end(cue, index, at)
        } else {
            move_boundary(cue, index, at)
        };
    }
    let list = words(cue);
    let Some(word) = list.get(index) else {
        return false;
    };
    let min = index.checked_sub(1).map_or(0., |i| list[i].end);
    let max = list.get(index + 1).map_or(cue.end - cue.start, |w| w.start);
    let address = word.address.clone();
    if let Some((changes, j)) = address.list(cue)
        && let Change::Highlight { start, end, .. } = &mut changes[j]
    {
        if end_edge && at > *start && at <= max {
            *end = at;
            return true;
        }
        if !end_edge && at >= min && at < *end {
            *start = at;
            return true;
        }
    }
    false
}

fn boundary_time(words: &[Word<'_>], index: usize, time: f64) -> Option<f64> {
    let word = words.get(index)?;
    let previous = index.checked_sub(1).map(|previous| &words[previous]);
    let first = previous.map_or(0.0, |previous| {
        if previous.end == word.start {
            previous.start + 1e-6
        } else {
            previous.end
        }
    });
    (time >= first && time < word.end).then_some(time)
}

fn move_boundary(cue: &mut Cue, index: usize, time: f64) -> bool {
    let words = words(cue);
    let Some(time) = boundary_time(&words, index, time) else {
        return false;
    };
    let word = &words[index];
    let address = word.address.clone();
    let previous = index
        .checked_sub(1)
        .map(|i| &words[i])
        .filter(|p| p.end == word.start)
        .map(|p| p.address.clone());
    if let Some((list, index)) = address.list(cue)
        && let Change::Highlight { start, .. } = &mut list[index]
    {
        *start = time;
    }
    if let Some(previous) = previous
        && let Some((list, index)) = previous.list(cue)
        && let Change::Highlight { end, .. } = &mut list[index]
    {
        *end = time;
    }
    true
}

fn set_word_end(cue: &mut Cue, index: usize, time: f64) -> bool {
    let words = words(cue);
    let Some(word) = words.get(index) else {
        return false;
    };
    if time <= word.start || time > cue.end - cue.start {
        return false;
    }
    if let Some(next) = words.get(index + 1) {
        if next.start == word.end {
            return move_boundary(cue, index + 1, time);
        }
        if time > next.start {
            return false;
        }
    }
    let address = word.address.clone();
    if let Some((list, index)) = address.list(cue)
        && let Change::Highlight { end, .. } = &mut list[index]
    {
        *end = time;
        return true;
    }
    false
}

fn split_word(cue: &mut Cue, index: usize, byte: usize) -> bool {
    let list = words(cue);
    let Some(word) = list.get(index) else {
        return false;
    };
    let Some(part) = word
        .text
        .grapheme_indices(true)
        .position(|(i, _)| i == byte)
    else {
        return false;
    };
    if part == 0 || word.start >= word.end {
        return false;
    }
    let start = word.address.character;
    let leading = cue
        .text
        .chars()
        .skip(start)
        .take_while(|c| c.is_whitespace())
        .count();
    let character = start + leading + word.text[..byte].chars().count();
    let mid = word.start
        + (word.end - word.start) * part as f64 / word.text.graphemes(true).count() as f64;
    let right = Change::Highlight {
        mode: word.mode,
        start: mid,
        end: word.end,
    };
    let address = word.address.clone();
    let Some((changes, i)) = address.list(cue) else {
        return false;
    };
    let Change::Highlight { end, .. } = &mut changes[i] else {
        return false;
    };
    *end = mid;
    super::insert(cue, character, right);
    true
}

fn join_next(cue: &mut Cue, index: usize) -> bool {
    let list = words(cue);
    let Some(next) = list.get(index + 1) else {
        return false;
    };
    let finish = next.end;
    let right = next.address.clone();
    let left = list[index].address.clone();
    if finish <= list[index].start {
        return false;
    }
    let Some((changes, i)) = left.list(cue) else {
        return false;
    };
    let Change::Highlight { end, .. } = &mut changes[i] else {
        return false;
    };
    *end = finish;
    let Some((block, i)) = right.locate(cue) else {
        return false;
    };
    let changes = &mut cue.layout.formatting[block].changes;
    changes.remove(i);
    if changes.is_empty() {
        cue.layout.formatting.remove(block);
    }
    true
}

// When a tap runs past the next provisional word, make room for the rest
// without changing any of the boundaries the user has already marked.
fn tap_end(cue: &mut Cue, index: usize, time: f64) -> bool {
    if set_word_end(cue, index, time) {
        return true;
    }
    let list = words(cue);
    let Some(word) = list.get(index) else {
        return false;
    };
    let duration = cue.end - cue.start;
    if time <= word.start || time >= duration || index + 1 >= list.len() {
        return false;
    }
    let rest = list[index..]
        .iter()
        .map(|w| w.address.clone())
        .collect::<Vec<_>>();
    let step = (duration - time) / (rest.len() - 1) as f64;
    for (i, address) in rest.iter().enumerate() {
        let Some((changes, j)) = address.list(cue) else {
            return false;
        };
        let Change::Highlight { start, end, .. } = &mut changes[j] else {
            return false;
        };
        if i > 0 {
            *start = time + step * (i - 1) as f64;
        }
        *end = if i + 1 == rest.len() {
            duration
        } else {
            time + step * i as f64
        };
    }
    true
}

impl Editor {
    pub(in crate::ui) fn karaoke_open(&self) -> bool {
        !self.subtitle_settings_open
            && self
                .formatting_editor
                .karaoke
                .is_some_and(|(id, _)| self.selected == Some(id))
    }

    pub(in crate::ui) fn close_karaoke(&mut self) {
        self.formatting_editor.karaoke = None;
        self.formatting_editor.karaoke_zoom = false;
    }

    pub(in crate::ui) fn open_karaoke(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        let Some(cue) = self
            .cue()
            .filter(|c| !c.is_drawing() && !c.text.trim().is_empty())
        else {
            self.report("Select a text cue to edit karaoke", cx);
            return;
        };
        let id = cue.id;
        let time = cue.local(self.playback.time);
        let index = words(cue)
            .iter()
            .position(|w| time >= w.start && time < w.end)
            .unwrap_or(0);
        if self.subtitle_settings_open {
            self.close_subtitle_settings(window, cx);
        }
        self.set_font_picker_open(false, window, cx);
        self.inspector.close_colors(window, cx);
        self.wheel_scroll.cancel();
        self.formatting_editor
            .karaoke_scroll
            .set_offset(Point::default());
        self.formatting_editor.karaoke = Some((id, index));
        self.formatting_editor.karaoke_zoom = false;
        self.focus.focus(window);
        cx.notify();
    }

    pub(in crate::ui) fn tap_karaoke(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.karaoke_open() {
            return false;
        }
        let Some(cue) = self.cue() else {
            return false;
        };
        let id = cue.id;
        let count = words(cue).len();
        if count == 0 || !(cue.start..=cue.end).contains(&self.playback.time) {
            return false;
        }
        let index = self
            .formatting_editor
            .karaoke
            .filter(|&(c, i)| c == id && i < count)
            .map_or(0, |(_, i)| i);
        let at = cue.local(self.document.project.snap(self.playback.time));
        if self.cue_mut().is_some_and(|cue| tap_end(cue, index, at)) {
            self.formatting_editor.karaoke = Some((id, (index + 1).min(count - 1)));
            self.note_change(cx);
        }
        true
    }

    fn word_timeline(
        &self,
        cue: &Cue,
        words: &[Word<'_>],
        selected: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = palette(cx);
        let id = cue.id;
        let duration = cue.end - cue.start;
        let start = cue.start;
        let current = &words[selected];
        let span = if self.formatting_editor.karaoke_zoom {
            ((current.end - current.start) * 2.).clamp(duration.min(0.4), duration)
        } else {
            duration
        };
        let offset = ((current.start + current.end - span) / 2.).clamp(0., duration - span);
        let (offset, span) = self
            .formatting_editor
            .drag
            .as_ref()
            .and_then(|drag| drag.karaoke_view)
            .unwrap_or((offset, span));
        let fraction = |t: f64| relative(((t - offset) / span).clamp(0.0, 1.0) as f32);
        let width = std::rc::Rc::new(std::cell::Cell::new(0.0_f64));
        let measure = width.clone();
        let handle = |index: usize, at: f64, end: bool, cx: &Context<Self>| {
            let width = width.clone();
            div()
                .id((if end { "word-end" } else { "word-start" }, index))
                .absolute()
                .top_0()
                .h_full()
                .left(fraction(at))
                .ml(px(-5.0))
                .w(px(10.0))
                .flex()
                .justify_center()
                .cursor(CursorStyle::ResizeLeftRight)
                .child(div().w(px(2.0)).h_full().bg(rgb(p.accent)))
                .hover(move |d| d.bg(rgb(p.selection())))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |editor, event: &MouseDownEvent, window, cx| {
                        let pixels = width.get();
                        if pixels <= 0.0 {
                            return;
                        }
                        editor.formatting_editor.karaoke = Some((id, index));
                        let independent = event.modifiers.alt;
                        editor.begin_adjustment(
                            event.position.x,
                            at,
                            span / pixels,
                            window,
                            cx,
                            move |local, editor, window, cx| {
                                let t = editor
                                    .document
                                    .project
                                    .snap(start + local.clamp(0.0, duration))
                                    .clamp(start, start + duration);
                                if let Some(cue) = editor.cue_mut().filter(|cue| cue.id == id)
                                    && resize_word(cue, index, t - start, end, independent)
                                {
                                    editor.note_change(cx);
                                    editor.seek(t, window, cx);
                                }
                            },
                        );
                        if let Some(drag) = &mut editor.formatting_editor.drag {
                            drag.karaoke_view = Some((offset, span));
                        }
                    }),
                )
        };
        let waveform = self.playback.waveform.clone();
        let audio = !waveform.peaks.is_empty() && waveform.bins_per_second > 0.;
        let height = if audio { 74. } else { 38. };
        div()
            .id("karaoke-lane")
            .relative()
            .h(px(height))
            .flex_none()
            .mx(px(5.0))
            .bg(rgb(p.field))
            .child(
                canvas(
                    move |bounds, _, _| measure.set(f64::from(f32::from(bounds.size.width))),
                    move |bounds, _, window, _| {
                        if !audio {
                            return;
                        }
                        let width = f32::from(bounds.size.width).floor() as usize;
                        let samples = span * waveform.bins_per_second / width.max(1) as f64;
                        let center = bounds.top() + px(18.);
                        for x in 0..width {
                            let from =
                                (start + offset) * waveform.bins_per_second + x as f64 * samples;
                            if from >= waveform.peaks.len() as f64 {
                                break;
                            }
                            let peak = waveform.peaks.peak(from, from + samples);
                            let h = px(16. * peak.clamp(0., 1.).sqrt());
                            let left = bounds.left() + px(x as f32);
                            crate::ui::drawing::fill_rect(
                                window,
                                Bounds::from_corners(
                                    point(left, center - h),
                                    point(left + px(1.), center + h),
                                ),
                                rgb(p.muted),
                            );
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(
                words
                    .iter()
                    .enumerate()
                    .filter(|(_, w)| w.end > offset && w.start < offset + span)
                    .map(|(index, word)| {
                        let t = (start + word.start).clamp(cue.start, cue.end);
                        div()
                            .id(("timed-word", index))
                            .absolute()
                            .left(fraction(word.start))
                            .right(relative(
                                ((offset + span - word.end) / span).clamp(0., 1.) as f32
                            ))
                            .top(px(height - 35.))
                            .bottom(px(3.0))
                            .overflow_hidden()
                            .bg(rgb(if selected == index {
                                p.selection()
                            } else {
                                p.panel
                            }))
                            .border_1()
                            .border_color(rgb(p.line))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .truncate()
                                    .child(word.text.to_owned()),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |editor, _, window, cx| {
                                    editor.formatting_editor.karaoke = Some((id, index));
                                    editor.seek(t, window, cx);
                                }),
                            )
                    }),
            )
            .when(
                (offset..=offset + span).contains(&cue.local(self.playback.time)),
                |d| {
                    d.child(
                        div()
                            .absolute()
                            .h_full()
                            .left(fraction(cue.local(self.playback.time)))
                            .w(px(1.0))
                            .bg(rgb(p.playhead)),
                    )
                },
            )
            .child(handle(selected, current.start, false, cx))
            .child(handle(selected, current.end, true, cx))
    }

    pub(in crate::ui) fn start_word_button(
        &self,
        cue: &Cue,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let selection = self.inspector.selected_text(cue).cloned();
        let text = selection
            .as_ref()
            .and_then(|r| cue.text.get(r.clone()))
            .unwrap_or(&cue.text);
        let id = cue.id;
        let index = insertion_index(&words(cue), &selection.clone().unwrap_or(0..cue.text.len()));
        let label = if index.is_none() {
            "Edit karaoke"
        } else if selection.is_some() {
            "Time selected words"
        } else {
            "Time all words"
        };
        form_button("karaoke-start", "wave-sine", label)
            .disabled(index.is_some() && text.unicode_words().next().is_none())
            .on_click(cx.listener(move |editor, _, window, cx| {
                if editor.selected != Some(id) {
                    return;
                }
                editor.open_karaoke(window, cx);
                if let Some(index) = index
                    && let Some(cue) = editor.cue_mut()
                    && start_karaoke(cue, selection.clone())
                {
                    editor.formatting_editor.karaoke = Some((id, index));
                    editor.note_change(cx);
                }
            }))
    }

    pub(in crate::ui) fn karaoke_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let id = cue.id;
        let words = words(cue);
        let section = div().flex().flex_col().gap(px(14.));
        let group = |label: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(px(9.))
                .p(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(p.line))
                .bg(rgb(p.base))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
        };
        if words.is_empty() {
            return section.child(
                group("Word timing")
                    .child(div().child(cue.text.clone()))
                    .child(value_field::label(
                        "Start with even timing, then drag word edges or tap K during playback.",
                        cx,
                    ))
                    .child(self.start_word_button(cue, cx)),
            );
        }
        let selected = self
            .formatting_editor
            .karaoke
            .filter(|&(cue, index)| cue == id && index < words.len())
            .map_or(0, |(_, index)| index);
        let time = cue.local(self.playback.time);
        let can_set =
            cue.contains(self.playback.time) && boundary_time(&words, selected, time).is_some();
        let start = cue.start;
        let count = words.len();
        let word = &words[selected];
        let splits = word
            .text
            .grapheme_indices(true)
            .skip(1)
            .map(|(byte, _)| {
                Choice::new(
                    byte,
                    format!("{} · {}", &word.text[..byte], &word.text[byte..]),
                )
            })
            .collect::<Vec<_>>();
        let split = Selector::new(
            "karaoke-split",
            "Split syllables",
            cx.entity().downgrade(),
            move |byte, editor, _, cx| {
                if editor
                    .cue_mut()
                    .filter(|cue| cue.id == id)
                    .is_some_and(|cue| split_word(cue, selected, byte))
                {
                    editor.formatting_editor.karaoke = Some((id, selected + 1));
                    editor.note_change(cx);
                }
            },
        )
        .icon("scissors")
        .disabled(splits.is_empty())
        .group("Split here", splits);
        let highlight_address = word.address.clone();
        let end = cue.local(self.document.project.snap(self.playback.time));
        let can_set_end =
            self.playback.time >= start && self.playback.time <= cue.end && end > word.start;
        let jump = |next: bool| {
            let index = if next {
                (selected + 1).min(count - 1)
            } else {
                selected.saturating_sub(1)
            };
            let at = (start + words[index].start).clamp(cue.start, cue.end);
            Button::new(if next { "next-word" } else { "previous-word" })
                .small()
                .outline()
                .icon(icon(if next {
                    "player-track-next"
                } else {
                    "player-track-prev"
                }))
                .tooltip(if next { "Next word" } else { "Previous word" })
                .disabled(index == selected)
                .on_click(cx.listener(move |editor, _, window, cx| {
                    if editor.selected == Some(id) {
                        editor.formatting_editor.karaoke = Some((id, index));
                        editor.seek(at, window, cx);
                    }
                }))
        };
        let zoom = self.formatting_editor.karaoke_zoom;
        let highlight = Selector::new(
            "karaoke-highlight",
            "Highlight",
            cx.entity().downgrade(),
            move |next, editor, _, cx| {
                highlight_address.edit(editor, cx, |change| {
                    let Change::Highlight { mode, .. } = change else {
                        return false;
                    };
                    if *mode == next {
                        return false;
                    }
                    *mode = next;
                    true
                });
            },
        )
        .group(
            "Highlight",
            vec![
                Choice::new(Highlight::Sweep, "Sweep"),
                Choice::new(Highlight::Instant, "Instant"),
                Choice::new(Highlight::Outline, "Outline"),
            ],
        )
        .selected(Some(word.mode));
        let timeline = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(jump(false))
                    .child(value_field::label(
                        format!("{} / {}", selected + 1, count),
                        cx,
                    ))
                    .child(jump(true))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                if word.text.is_empty() {
                                    "Pause"
                                } else {
                                    word.text
                                }
                                .to_owned(),
                            ),
                    )
                    .child(
                        form_button(
                            "zoom-word",
                            if zoom { "zoom-out" } else { "zoom-in" },
                            if zoom { "Fit cue" } else { "Zoom" },
                        )
                        .on_click(cx.listener(|editor, _, _, cx| {
                            editor.formatting_editor.karaoke_zoom =
                                !editor.formatting_editor.karaoke_zoom;
                            cx.notify();
                        })),
                    ),
            )
            .child(self.word_timeline(cue, &words, selected, cx))
            .child(value_field::label(
                "Drag a word edge to retime it. Hold Alt to leave a gap.",
                cx,
            ));
        let timing = group("Timing at the playhead")
            .child(value_field::label(
                format!(
                    "Start {:.3} s     End {:.3} s     Duration {:.3} s",
                    word.start,
                    word.end,
                    word.end - word.start
                ),
                cx,
            ))
            .child(
                value_field::row()
                    .flex_wrap()
                    .child(
                        form_button("karaoke-playhead", "timeline", "Set start")
                            .disabled(!can_set)
                            .on_click(cx.listener(move |editor, _, _, cx| {
                                let time = editor.playback.time;
                                if let Some(cue) = editor
                                    .cue_mut()
                                    .filter(|cue| cue.id == id && cue.contains(time))
                                    && move_boundary(cue, selected, cue.local(time))
                                {
                                    editor.note_change(cx);
                                }
                            })),
                    )
                    .child(
                        form_button("karaoke-end", "player-track-next", "End & next · K")
                            .disabled(!can_set_end)
                            .on_click(cx.listener(move |editor, _, _, cx| {
                                if editor.selected == Some(id) {
                                    editor.tap_karaoke(cx);
                                }
                            })),
                    ),
            );
        let selected_word = group("Selected word")
            .child(
                value_field::row().child(split).child(
                    form_button("karaoke-join", "squares", "Join next")
                        .disabled(selected + 1 == count)
                        .on_click(cx.listener(move |editor, _, _, cx| {
                            if editor
                                .cue_mut()
                                .filter(|cue| cue.id == id)
                                .is_some_and(|cue| join_next(cue, selected))
                            {
                                editor.note_change(cx);
                            }
                        })),
                ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .items_center()
                    .child(value_field::label("Highlight", cx))
                    .child(highlight),
            );
        let whole_cue = group("Whole cue").child(
            value_field::row()
                .flex_wrap()
                .child(
                    form_button("even-words", "space", "Space evenly")
                        .disabled(count < 2)
                        .on_click(cx.listener(move |editor, _, _, cx| {
                            if let Some(cue) = editor.cue_mut().filter(|cue| cue.id == id) {
                                distribute(cue);
                                editor.note_change(cx);
                            }
                        })),
                )
                .child(
                    form_button("remove-karaoke", "trash", "Remove timing").on_click(cx.listener(
                        move |editor, _, _, cx| {
                            if let Some(cue) = editor.cue_mut().filter(|cue| cue.id == id) {
                                for block in &mut cue.layout.formatting {
                                    block.changes.retain(|change| {
                                        !matches!(
                                            change,
                                            Change::Highlight { .. }
                                                | Change::Inherit(
                                                    crate::model::document::Attribute::Highlight
                                                )
                                        )
                                    });
                                }
                                cue.layout
                                    .formatting
                                    .retain(|block| !block.changes.is_empty());
                                editor.close_karaoke();
                                editor.note_change(cx);
                            }
                        },
                    )),
                ),
        );
        section
            .child(timeline)
            .child(timing)
            .child(selected_word)
            .child(whole_cue)
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, Cue, move_boundary, set_word_end, start_karaoke, words};

    #[test]
    fn adding_disjoint_ranges_preserves_pauses_and_rejects_overlap() {
        let mut cue = Cue::new(1, 0., 6., "one / два / end");
        let mid = "one / ".len().."one / два".len();
        let end = cue.text.len() - 3..cue.text.len();
        assert!(start_karaoke(&mut cue, Some(mid.clone())));
        assert!(super::resize_word(&mut cue, 0, 2., false, true));
        assert!(start_karaoke(&mut cue, Some(0..3)));
        assert!(start_karaoke(&mut cue, Some(end)));
        assert!(!start_karaoke(&mut cue, Some(mid)));
        let actual: Vec<_> = words(&cue)
            .into_iter()
            .map(|w| (w.text, w.start, w.end))
            .collect();
        assert_eq!(actual, [("one", 0., 2.), ("два", 2., 4.), ("end", 4., 6.)]);
    }

    #[test]
    fn selected_words_can_be_separated_and_redistributed() {
        let mut cue = Cue::new(1, 0., 4., "до один два после");
        assert!(start_karaoke(
            &mut cue,
            Some("до ".len().."до один два".len())
        ));
        assert_eq!(
            words(&cue).iter().map(|w| w.text).collect::<Vec<_>>(),
            ["один", "два"]
        );
        assert!(super::resize_word(&mut cue, 0, 1.5, true, true));
        assert_eq!(words(&cue)[1].start, 2.);
        assert!(!super::resize_word(&mut cue, 1, 1., false, true));
        super::distribute(&mut cue);
        assert_eq!(words(&cue)[0].end, 2.);
    }

    #[test]
    fn syllable_edits_respect_graphemes_and_late_taps_retime_only_future_words() {
        let mut cue = Cue::new(1, 0., 4., "При́вет мир снова");
        assert!(start_karaoke(&mut cue, None));
        assert!(!super::split_word(&mut cue, 0, "При".len()));
        assert!(super::split_word(&mut cue, 0, "При́".len()));
        assert_eq!(words(&cue)[1].text, "вет");
        assert!(super::join_next(&mut cue, 0));
        assert_eq!(words(&cue)[0].text, "При́вет");
        assert!(super::tap_end(&mut cue, 0, 3.0));
        assert_eq!(words(&cue)[1].start, 3.);
        assert_eq!(words(&cue)[2].end, 4.);
        assert!(super::tap_end(&mut cue, 1, 3.7));
        assert_eq!(words(&cue)[0].end, 3.);
        assert_eq!(words(&cue)[2].start, 3.7);
    }

    #[test]
    fn dragging_word_edges_keeps_neighbors_contiguous_and_preserves_gaps() {
        let mut cue = Cue::new(1, 10.0, 13.0, "One two three");
        assert!(start_karaoke(&mut cue, None));
        assert!(set_word_end(&mut cue, 0, 1.375));
        assert_eq!(words(&cue)[1].start, 1.375);
        assert!(!set_word_end(&mut cue, 0, 2.5));
        assert!(set_word_end(&mut cue, 2, 2.75));
        assert_eq!(words(&cue)[2].end, 2.75);
        assert!(!set_word_end(&mut cue, 2, 3.01));
    }

    #[test]
    fn word_timing_keeps_other_boundaries_and_styles() {
        let mut cue = Cue::new(1, 1.0, 4.0, "Привет, мир 🌙 снова!");
        cue.layout
            .formatting
            .push(crate::model::formatting::FormatChange {
                character: 0,
                changes: vec![Change::Italic(true)],
            });
        assert!(start_karaoke(&mut cue, None));
        assert_eq!(
            words(&cue).iter().map(|word| word.text).collect::<Vec<_>>(),
            ["Привет,", "мир 🌙", "снова!"]
        );
        assert!(move_boundary(&mut cue, 1, 1.4));
        assert!(move_boundary(&mut cue, 0, 0.2));
        assert!(!move_boundary(&mut cue, 1, 2.5));
        let times: Vec<_> = words(&cue)
            .iter()
            .map(|word| (word.start, word.end))
            .collect();
        for ((start, end), (expected_start, expected_end)) in
            times.into_iter().zip([(0.2, 1.4), (1.4, 2.0), (2.0, 3.0)])
        {
            assert!((start - expected_start).abs() < 1e-8 && (end - expected_end).abs() < 1e-8);
        }
        assert_eq!(cue.layout.formatting[0].changes, vec![Change::Italic(true)]);
    }
}
