use gpui::{prelude::*, *};
use gpui_component::Disableable;
use unicode_segmentation::UnicodeSegmentation;

use super::{Address, effect_section};
use crate::model::{
    Cue,
    formatting::{Change, FormatChange, Highlight},
};
use crate::ui::{
    Editor, IconLabel, icon_button,
    selector::{Choice, Selector},
    theme::palette,
    value_field,
};

struct Word<'a> {
    address: Address,
    text: &'a str,
    mode: Highlight,
    start: f64,
    end: f64,
}

fn words(cue: &Cue) -> Vec<Word<'_>> {
    let bytes: Vec<_> = cue.text.char_indices().map(|(byte, _)| byte).collect();
    let mut result: Vec<Word<'_>> = Vec::new();
    let mut previous_byte = 0;
    for (block, markup) in cue.layout.formatting.iter().enumerate() {
        for (index, change) in markup.changes.iter().enumerate() {
            let Change::Highlight { mode, start, end } = *change else {
                continue;
            };
            let address = Address::root(cue.id, block, index);
            let byte = bytes
                .get(markup.character)
                .copied()
                .unwrap_or(cue.text.len());
            if let Some(previous) = result.last_mut() {
                previous.text = cue.text.get(previous_byte..byte).unwrap_or_default().trim();
            }
            previous_byte = byte;
            result.push(Word {
                address,
                text: "",
                mode,
                start,
                end,
            });
        }
    }
    if let Some(last) = result.last_mut() {
        last.text = cue.text[previous_byte..].trim();
    }
    result
}

fn start_karaoke(cue: &mut Cue) -> bool {
    let mut previous_byte = 0;
    let mut character = 0;
    let starts: Vec<_> = cue
        .text
        .unicode_word_indices()
        .map(|(byte, _)| {
            character += cue.text[previous_byte..byte].chars().count();
            previous_byte = byte;
            character
        })
        .collect();
    if starts.is_empty() || !words(cue).is_empty() {
        return false;
    }
    let count = starts.len() as f64;
    let duration = cue.end - cue.start;
    let timing = starts.into_iter().enumerate().map(|(index, character)| {
        let edge = |index| duration * index as f64 / count;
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
    cue.layout.formatting.sort_by_key(|block| block.character);
    true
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

impl Editor {
    pub(in crate::ui) fn karaoke_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Option<Div> {
        if cue.shape.is_some() || cue.text.trim().is_empty() {
            return None;
        }
        let p = palette(cx);
        let id = cue.id;
        let words = words(cue);
        let section = effect_section("Karaoke", "wave-sine", true, p);
        if words.is_empty() {
            return Some(
                section.child(
                    icon_button(
                        "karaoke-start",
                        "plus",
                        IconLabel::Text("Time words"),
                        false,
                        cx.listener(move |editor, _, _, cx| {
                            if let Some(cue) = editor.cue_mut().filter(|cue| cue.id == id)
                                && start_karaoke(cue)
                            {
                                editor.formatting_editor.karaoke = Some((id, 0));
                                editor.note_change(cx);
                            }
                        }),
                        cx,
                    )
                    .disabled(cue.text.unicode_words().next().is_none())
                    .w_full()
                    .justify_start()
                    .border_1()
                    .border_color(rgb(p.line)),
                ),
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
        let highlight_address = word.address.clone();
        let last = (selected + 1 == count).then(|| (word.address.clone(), word.start));
        let end = time;
        let can_set_end =
            self.playback.time >= start && self.playback.time <= cue.end && end > word.start;
        let word_list = div()
            .id("karaoke-words")
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .max_h(px(132.0))
            .overflow_y_scroll()
            .children(words.iter().enumerate().map(|(index, word)| {
                let at = (start + word.start).clamp(cue.start, cue.end);
                let label = if word.text.is_empty() {
                    "Pause"
                } else {
                    word.text
                };
                super::super::button_base(
                    ("karaoke-word", index),
                    index == selected,
                    p,
                    if index == selected {
                        p.accent_text()
                    } else {
                        p.text
                    },
                    cx,
                )
                .h(px(27.0))
                .max_w(px(220.0))
                .px(px(6.0))
                .border_1()
                .border_color(rgb(p.line))
                .child(div().truncate().child(label.to_owned()))
                .tooltip(format!("{} · {:.2} s from cue start", label, word.start))
                .on_click(cx.listener(move |editor, _, window, cx| {
                    if editor.selected == Some(id) {
                        editor.formatting_editor.karaoke = Some((id, index));
                        editor.seek(at, window, cx);
                    }
                }))
            }));
        Some(
            section
                .child(word_list)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(4.0))
                        .child(value_field::label(
                            format!("{:.2}–{:.2} s", word.start, word.end),
                            cx,
                        ))
                        .child(
                            Selector::new(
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
                            .width(px(108.0))
                            .group(
                                "Highlight",
                                vec![
                                    Choice::new(Highlight::Sweep, "Sweep"),
                                    Choice::new(Highlight::Instant, "Instant"),
                                    Choice::new(Highlight::Outline, "Outline"),
                                ],
                            )
                            .selected(Some(word.mode)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(4.0))
                        .child(
                            icon_button(
                                "karaoke-playhead",
                                "timeline",
                                IconLabel::Text("Set start at playhead"),
                                false,
                                cx.listener(move |editor, _, _, cx| {
                                    let time = editor.playback.time;
                                    if let Some(cue) = editor
                                        .cue_mut()
                                        .filter(|cue| cue.id == id && cue.contains(time))
                                        && move_boundary(cue, selected, cue.local(time))
                                    {
                                        editor.formatting_editor.karaoke =
                                            Some((id, (selected + 1).min(count - 1)));
                                        editor.note_change(cx);
                                    }
                                }),
                                cx,
                            )
                            .disabled(!can_set),
                        )
                        .when_some(last, |actions, (address, start)| {
                            actions.child(
                                icon_button(
                                    "karaoke-end",
                                    "player-track-next",
                                    IconLabel::Hint("Set end at playhead"),
                                    false,
                                    cx.listener(move |editor, _, _, cx| {
                                        let Some(cue) = editor.cue().filter(|cue| cue.id == id)
                                        else {
                                            return;
                                        };
                                        let time = editor.playback.time;
                                        let end = cue.local(time);
                                        if time <= cue.end && end > start {
                                            address.edit(editor, cx, |change| {
                                                let Change::Highlight { end: finish, .. } = change
                                                else {
                                                    return false;
                                                };
                                                *finish = end;
                                                true
                                            });
                                        }
                                    }),
                                    cx,
                                )
                                .disabled(!can_set_end),
                            )
                        })
                        .child(icon_button(
                            "remove-karaoke",
                            "trash",
                            IconLabel::None,
                            false,
                            cx.listener(move |editor, _, _, cx| {
                                if let Some(cue) = editor.cue_mut().filter(|cue| cue.id == id) {
                                    for block in &mut cue.layout.formatting {
                                        block.changes.retain(|change| {
                                            !matches!(change, Change::Highlight { .. })
                                        });
                                    }
                                    cue.layout
                                        .formatting
                                        .retain(|block| !block.changes.is_empty());
                                    editor.formatting_editor.karaoke = None;
                                    editor.note_change(cx);
                                }
                            }),
                            cx,
                        )),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, Cue, move_boundary, start_karaoke, words};

    #[test]
    fn word_timing_keeps_other_boundaries_and_styles() {
        let mut cue = Cue::new(1, 1.0, 4.0, "Привет, мир 🌙 снова!");
        cue.layout
            .formatting
            .push(crate::model::formatting::FormatChange {
                character: 0,
                changes: vec![Change::Italic(true)],
            });
        assert!(start_karaoke(&mut cue));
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
