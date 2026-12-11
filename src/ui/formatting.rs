mod controls;
mod karaoke;

use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    button::{Button, ButtonCustomVariant, ButtonVariants},
};

use crate::model::{
    Cue, Property, Value,
    formatting::{Change, FormatChange},
};

use super::{
    Editor, IconLabel, icon, icon_button,
    selector::{Choice, Selector},
    theme::{Palette, palette, radii},
    value_field,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Address {
    cue: u64,
    block: usize,
    operation: usize,
}

impl Address {
    pub(super) fn set_color(
        &self,
        index: usize,
        rgb: u32,
        editor: &mut Editor,
        cx: &mut Context<Editor>,
    ) {
        let [_, r, g, b] = rgb.to_be_bytes();
        self.edit(editor, cx, |change| {
            let Change::Animated { property, track } = change else {
                return false;
            };
            if !property.is_color() || index >= track.keys.len() {
                return false;
            }
            track.set_key_value(index, Value::Rgb([r, g, b].map(f64::from)));
            true
        });
    }

    pub(super) fn root(cue: u64, block: usize, operation: usize) -> Self {
        Self {
            cue,
            block,
            operation,
        }
    }

    pub(super) fn get<'a>(&self, cue: &'a Cue) -> Option<&'a Change> {
        if cue.id != self.cue {
            return None;
        }
        cue.layout
            .formatting
            .get(self.block)?
            .changes
            .get(self.operation)
    }

    pub(super) fn list<'a>(&self, cue: &'a mut Cue) -> Option<(&'a mut Vec<Change>, usize)> {
        if cue.id != self.cue {
            return None;
        }
        Some((
            &mut cue.layout.formatting.get_mut(self.block)?.changes,
            self.operation,
        ))
    }

    fn edit(
        &self,
        editor: &mut Editor,
        cx: &mut Context<Editor>,
        apply: impl FnOnce(&mut Change) -> bool,
    ) -> bool {
        let Some((list, index)) = editor.cue_mut().and_then(|cue| self.list(cue)) else {
            return false;
        };
        let Some(change) = list.get_mut(index) else {
            return false;
        };
        if !apply(change) {
            return false;
        }
        editor.note_change(cx);
        true
    }

    fn key(&self, field: &str) -> SharedString {
        format!(
            "format-{}-{}-{:?}-{field}",
            self.cue, self.block, self.operation
        )
        .into()
    }
}

type DragUpdate = std::rc::Rc<dyn Fn(f64, &mut Editor, &mut Window, &mut Context<Editor>)>;

pub(super) struct HorizontalDrag {
    origin: Pixels,
    scale: f64,
    initial: f64,
    cue: Option<u64>,
    update: DragUpdate,
}
impl Editor {
    pub(super) fn begin_adjustment(
        &mut self,
        origin: Pixels,
        initial: f64,
        scale: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
        update: impl Fn(f64, &mut Editor, &mut Window, &mut Context<Editor>) + 'static,
    ) {
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.formatting_editor.drag = Some(HorizontalDrag {
            origin,
            scale,
            initial,
            cue: self.selected,
            update: std::rc::Rc::new(update),
        });
        window.prevent_default();
        cx.stop_propagation();
    }
    pub(super) fn drag_adjustment(
        &mut self,
        x: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = &self.formatting_editor.drag else {
            return false;
        };
        if self.selected == drag.cue {
            let value = drag.initial + f64::from(f32::from(x - drag.origin)) * drag.scale;
            let update = drag.update.clone();
            update(value, self, window, cx);
        }
        true
    }
}

#[derive(Default)]
pub(super) struct FormattingEditor {
    pub(super) drag: Option<HorizontalDrag>,
    pub(super) dragging_color: bool,
    anchor: Option<(u64, usize)>,
    pub(super) selected: Option<Address>,
    point: Option<(Address, (usize, usize))>,
    pub(super) inline_key: Option<(Address, usize)>,
    karaoke: Option<(u64, usize)>,
}

pub(super) enum ColorSample {
    Property(Property),
    Inline(Address, usize),
}

fn change_presentation(change: &Change) -> (&'static str, &'static str) {
    match change {
        Change::Wrapping(_) => ("Wrapping", "list-details"),
        Change::Origin(_) => ("Rotation origin", "focus-2"),
        Change::RectangleClip { .. } => ("Rectangular clip", "square"),
        Change::Mask(_) => ("Vector mask", "polygon"),
        Change::Graphic(_) => ("Inline drawing", "polygon"),
        Change::Animated { property, .. } => (property.label(), "keyframe"),
        _ => unreachable!("Only listed formatting changes have controls"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Animation,
    Layout,
}

impl Section {
    fn for_change(change: &Change) -> Option<Self> {
        match change {
            Change::Animated { .. } => Some(Self::Animation),
            Change::Origin(_)
            | Change::Wrapping(_)
            | Change::RectangleClip { .. }
            | Change::Mask(_)
            | Change::Graphic(_) => Some(Self::Layout),
            _ => None,
        }
    }
}

fn cue_wide(change: &Change) -> bool {
    matches!(
        change,
        Change::Origin(_) | Change::RectangleClip { .. } | Change::Mask(_)
    )
}

fn position_label(cue: &Cue, change: &Change, character: usize) -> String {
    if cue_wide(change) {
        return "Whole cue".into();
    }
    if character == 0 {
        return "Cue start".into();
    }
    let text: String = cue
        .text
        .chars()
        .skip(character)
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| !matches!(c, '\n' | '\r'))
        .take(16)
        .collect();
    if text.is_empty() {
        format!("Character {character}")
    } else {
        text
    }
}

fn effect_section(title: &'static str, glyph: &'static str, divided: bool, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .when(divided, |section| {
            section.pt(px(12.0)).border_t_1().border_color(rgb(p.line))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(13.0))
                .text_color(rgb(p.text))
                .font_weight(FontWeight::SEMIBOLD)
                .child(icon(glyph).xsmall().text_color(rgb(p.muted)))
                .child(title),
        )
}

fn insert(cue: &mut Cue, character: usize, change: Change) -> Address {
    let block = cue
        .layout
        .formatting
        .partition_point(|block| block.character <= character);
    cue.layout.formatting.insert(
        block,
        FormatChange {
            character,
            changes: vec![change],
        },
    );
    Address::root(cue.id, block, 0)
}

fn animate_range(
    cue: &mut Cue,
    bytes: std::ops::Range<usize>,
    property: Property,
    time: f64,
) -> Option<(Address, usize)> {
    use crate::model::Track;
    if bytes.is_empty() || !property.inline() {
        return None;
    }
    let start = cue.text.get(..bytes.start)?.chars().count();
    let end = start + cue.text.get(bytes.clone())?.chars().count();
    let affects = |change: &Change| {
        matches!(change,
        Change::Animated { property: p, .. } | Change::Property { property: p, .. } | Change::ResetProperty(p)
        if *p == property)
    };
    let at = cue.local(time);
    let active = |character| {
        cue.layout
            .formatting
            .iter()
            .take_while(|block| block.character <= character)
            .flat_map(|block| &block.changes)
            .filter(|change| affects(change) || matches!(change, Change::ResetStyle(_)))
            .last()
            .cloned()
    };
    let value = crate::formats::ass::inline::value_at(cue, bytes.start, property, time);
    let mut track = match active(start) {
        Some(Change::Animated { track, .. }) => track,
        Some(Change::Property { .. }) => Track {
            value,
            offset: 0.,
            keys: Vec::new(),
        },
        _ => cue.tracks.get(&property).cloned().unwrap_or(Track {
            value,
            offset: 0.,
            keys: Vec::new(),
        }),
    };
    let index = track.set_key(at, track.sample(at));
    let restore = match active(end) {
        Some(change) if affects(&change) => change,
        _ => match cue.tracks.get(&property) {
            Some(track) if !track.keys.is_empty() => Change::Animated {
                property,
                track: track.clone(),
            },
            _ => Change::Property {
                property,
                value: crate::formats::ass::inline::value_at(cue, bytes.end, property, time),
            },
        },
    };
    let mut restore_needed = bytes.end < cue.text.len();
    for block in &mut cue.layout.formatting {
        if (start..end).contains(&block.character) {
            block.changes.retain(|change| !affects(change));
        } else if block.character == end
            && block
                .changes
                .iter()
                .any(|change| affects(change) || matches!(change, Change::ResetStyle(_)))
        {
            restore_needed = false;
        }
    }
    cue.layout.formatting.retain(|b| !b.changes.is_empty());
    if restore_needed {
        insert(cue, end, restore);
    }
    Some((
        insert(cue, start, Change::Animated { property, track }),
        index,
    ))
}

impl Editor {
    pub(super) fn animate_selection(
        &self,
        cue: &Cue,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let bytes = self.inspector.selected_text(cue)?.clone();
        let id = cue.id;
        let mut picker = Selector::new(
            "animate-selection",
            "Animate selected text",
            cx.entity().downgrade(),
            move |property, editor, window, cx| {
                let Some(cue) = editor.cue().filter(|cue| cue.id == id) else {
                    return;
                };
                let time = if cue.contains(editor.playback.time) {
                    editor.playback.time
                } else {
                    cue.start
                };
                let Some((address, index)) = editor
                    .cue_mut()
                    .and_then(|cue| animate_range(cue, bytes.clone(), property, time))
                else {
                    return;
                };
                editor.formatting_editor.selected = Some(address.clone());
                editor.formatting_editor.inline_key = Some((address, index));
                editor.select_inspector_tab(super::inspector::InspectorTab::Animation, window, cx);
                editor.seek(time, window, cx);
                editor.note_change(cx);
            },
        )
        .icon("keyframe");
        for (group, properties) in [
            ("Typography", Property::TYPE),
            ("Color", &Property::COLORS),
            ("Appearance", Property::EFFECTS),
            ("Transform", Property::TRANSFORM),
        ] {
            picker = picker.group(
                group,
                properties
                    .iter()
                    .filter(|p| p.inline())
                    .map(|&p| Choice::new(p, p.label()))
                    .collect(),
            );
        }
        Some(picker)
    }

    pub(super) fn remember_formatting_position(&mut self, window: &Window, cx: &App) {
        self.formatting_editor.anchor = self.cue().and_then(|cue| {
            let byte = self
                .inspector
                .selected_text(cue)
                .map(|selection| selection.start)
                .or_else(|| self.inspector.subtitle_caret(cue, window, cx))
                .or_else(|| {
                    self.inline_edit
                        .as_ref()
                        .filter(|edit| edit.id == cue.id)
                        .map(|_| self.inline_input.read(cx).split_index())
                })?;
            Some((cue.id, cue.text.get(..byte)?.chars().count()))
        });
    }

    fn remove_format_change(&mut self, address: &Address, cx: &mut Context<Self>) {
        let Some(cue) = self.cue_mut() else { return };
        let Some((list, index)) = address.list(cue) else {
            return;
        };
        if index >= list.len() {
            return;
        }
        list.remove(index);
        if cue.layout.formatting[address.block].changes.is_empty() {
            cue.layout.formatting.remove(address.block);
        }
        self.formatting_editor.selected = None;
        self.note_change(cx);
    }

    fn set_format_position(
        &mut self,
        address: &Address,
        character: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(cue) = self.cue_mut().filter(|cue| cue.id == address.cue) else {
            return false;
        };
        if character
            > cue
                .text
                .chars()
                .count()
                .max(usize::from(cue.shape.is_some()))
        {
            return false;
        }
        if address.get(cue).is_none() {
            return false;
        }
        let original = &mut cue.layout.formatting[address.block];
        if original.character == character {
            return true;
        }
        let change = original.changes.remove(address.operation);
        if original.changes.is_empty() {
            cue.layout.formatting.remove(address.block);
        }
        self.formatting_editor.selected = Some(insert(cue, character, change));
        self.note_change(cx);
        true
    }

    pub(super) fn formatting_section(
        &self,
        cue: &Cue,
        section: Section,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let p = palette(cx);
        let id = cue.id;
        let list = cue
            .layout
            .formatting
            .iter()
            .enumerate()
            .flat_map(|(block, markup)| {
                markup
                    .changes
                    .iter()
                    .enumerate()
                    .map(move |(operation, change)| {
                        (
                            Address::root(id, block, operation),
                            markup.character,
                            change,
                        )
                    })
            })
            .filter(|(_, _, change)| Section::for_change(change) == Some(section))
            .collect::<Vec<_>>();
        let (address, character, change) = list
            .iter()
            .find(|(address, _, _)| self.formatting_editor.selected.as_ref() == Some(address))
            .or_else(|| list.first())?;
        let (heading, glyph) = match section {
            Section::Animation => ("Inline keyframes", "keyframe"),
            Section::Layout => ("Layout overrides", "adjustments"),
        };
        let mut form = effect_section(heading, glyph, true, p);
        let list_view = div()
            .id("formatting-list")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(4.0))
            .rounded(radii(cx).control)
            .border_1()
            .border_color(rgb(p.line))
            .max_h(px(152.0))
            .overflow_y_scroll()
            .children(
                list.iter()
                    .enumerate()
                    .map(|(index, (row, character, change))| {
                        let (label, glyph) = change_presentation(change);
                        let active = row == address;
                        let foreground = if active { p.accent_text() } else { p.text };
                        let row = row.clone();
                        div()
                            .relative()
                            .flex_none()
                            .h(px(28.0))
                            .child(
                                Button::new(("format-row", index))
                                    .small()
                                    .size_full()
                                    .custom(
                                        ButtonCustomVariant::new(cx)
                                            .color(if active {
                                                rgb(p.selection()).into()
                                            } else {
                                                transparent_black()
                                            })
                                            .hover(rgb(p.selected_hover()).into())
                                            .active(rgb(p.selected_hover()).into()),
                                    )
                                    .on_click(cx.listener(move |editor, _, _, cx| {
                                        editor.formatting_editor.selected = Some(row.clone());
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .px(px(6.0))
                                    .text_size(px(13.0))
                                    .text_color(rgb(foreground))
                                    .child(icon(glyph).xsmall().text_color(rgb(foreground)))
                                    .child(div().flex_1().min_w_0().truncate().child(label))
                                    .child(
                                        div()
                                            .max_w(px(100.0))
                                            .truncate()
                                            .text_size(px(11.0))
                                            .text_color(rgb(p.muted))
                                            .child(position_label(cue, change, *character)),
                                    ),
                            )
                    }),
            );
        let (label, glyph) = change_presentation(change);
        let remove = address.clone();
        form = form
            .child(list_view)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .child(icon(glyph).xsmall().text_color(rgb(p.muted)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label),
                    )
                    .child(icon_button(
                        "remove-format-change",
                        "trash",
                        IconLabel::None,
                        false,
                        cx.listener(move |editor, _, _, cx| {
                            editor.remove_format_change(&remove, cx)
                        }),
                        cx,
                    )),
            )
            .child(controls::Controls::new(address.clone(), cue, self).view(change, cx));
        if cue.shape.is_none()
            && !cue_wide(change)
            && let Some((id, at)) = self.formatting_editor.anchor
            && cue.id == id
            && at != *character
        {
            let address = address.clone();
            form = form.child(icon_button(
                "move-inline-change",
                "focus-2",
                IconLabel::Text("Move to text cursor"),
                false,
                cx.listener(move |editor, _, _, cx| {
                    editor.set_format_position(&address, at, cx);
                }),
                cx,
            ));
        }
        Some(form)
    }

    pub(super) fn soft_break_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Option<Div> {
        let id = cue.id;
        let breaks: Vec<_> = cue
            .text
            .chars()
            .enumerate()
            .filter(|(_, c)| *c == '\n')
            .map(|(index, _)| index)
            .collect();
        if breaks.is_empty() {
            return None;
        }
        let mut panel = effect_section("Line breaks", "list-details", false, palette(cx));
        for (index, character) in breaks.into_iter().enumerate() {
            let soft = cue.layout.soft_breaks.contains(&character);
            panel = panel.child(
                div()
                    .id(("line-break", index))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(value_field::label(format!("After line {}", index + 1), cx))
                    .child(
                        Selector::new(
                            "line-break-mode",
                            "Hard break",
                            cx.entity().downgrade(),
                            move |soft, editor, _, cx| {
                                let Some(cue) = editor.cue_mut().filter(|cue| {
                                    cue.id == id && cue.text.chars().nth(character) == Some('\n')
                                }) else {
                                    return;
                                };
                                if soft {
                                    cue.layout.soft_breaks.insert(character);
                                } else {
                                    cue.layout.soft_breaks.remove(&character);
                                }
                                editor.note_change(cx);
                            },
                        )
                        .group(
                            "",
                            vec![
                                Choice::new(false, "Always break"),
                                Choice::new(true, "Wrap-dependent break"),
                            ],
                        )
                        .selected(Some(soft)),
                    ),
            );
        }
        Some(panel)
    }
}

pub(super) fn curve_control(
    id: &'static str,
    current: crate::model::Bezier,
    cue: u64,
    cx: &Context<Editor>,
    get: impl Fn(&mut Cue) -> Option<&mut crate::model::Bezier> + 'static,
) -> Div {
    use crate::model::Bezier;
    let presets = [
        ("Linear", Bezier::default()),
        (
            "Hold",
            Bezier {
                hold: true,
                ..Bezier::default()
            },
        ),
        (
            "Ease in",
            Bezier {
                out: [1.0 / 3.0, 0.0],
                incoming: [2.0 / 3.0, 1.0 / 3.0],
                ..Bezier::default()
            },
        ),
        (
            "Ease out",
            Bezier {
                out: [1.0 / 3.0, 2.0 / 3.0],
                incoming: [2.0 / 3.0, 1.0],
                ..Bezier::default()
            },
        ),
        (
            "Ease in and out",
            Bezier {
                out: [0.42, 0.0],
                incoming: [0.58, 1.0],
                ..Bezier::default()
            },
        ),
    ];
    let selected = presets.iter().position(|(_, curve)| *curve == current);
    let picker = Selector::new(
        id,
        "Custom curve",
        cx.entity().downgrade(),
        move |index: usize, editor, _, cx| {
            if let Some(curve) = editor.cue_mut().filter(|c| c.id == cue).and_then(&get) {
                *curve = presets[index].1;
                editor.note_change(cx);
            }
        },
    )
    .group(
        "",
        presets
            .iter()
            .enumerate()
            .map(|(i, (label, _))| Choice::new(i, *label))
            .collect(),
    )
    .selected(selected);
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(value_field::label("Interpolation to next key", cx))
        .child(picker)
}

#[cfg(test)]
mod tests {
    use super::{Change, Cue, Property, Value, animate_range};

    #[test]
    fn selected_word_gets_its_own_keys_without_freezing_the_following_text() {
        let mut cue = Cue::new(1, 2., 4., "а слово ещё");
        let p = Property::Size;
        let track = cue.track_mut(p);
        track.set_key(0., Value::Scalar(10.));
        track.set_key(2., Value::Scalar(30.));
        let original = track.clone();
        let bytes = "а ".len().."а слово".len();
        let (address, index) = animate_range(&mut cue, bytes.clone(), p, 3.).unwrap();
        let Some(Change::Animated { track, .. }) = address.get(&cue) else {
            panic!()
        };
        assert_eq!(track.keys[index].value, Value::Scalar(20.));
        animate_range(&mut cue, bytes, p, 3.5).unwrap();
        assert_eq!(cue.layout.formatting.len(), 2);
        assert_eq!(cue.layout.formatting[0].character, 2);
        let last = &cue.layout.formatting[1];
        assert_eq!(last.character, 7);
        assert_eq!(
            last.changes,
            [Change::Animated {
                property: p,
                track: original
            }]
        );
    }
}
