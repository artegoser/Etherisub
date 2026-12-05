mod controls;

use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    button::{Button, ButtonCustomVariant, ButtonVariants},
};
use unicode_segmentation::UnicodeSegmentation;

use crate::model::{
    Cue, Property, Value,
    formatting::{Change, FormatChange, Highlight, MotionEffect},
    vector::{Kind, Shape},
};

use super::{
    Editor, icon, icon_button,
    selector::{Choice, Selector},
    theme::{Palette, palette, radii},
    value_field::{self, ValueField},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Address {
    cue: u64,
    block: usize,
    operations: Vec<usize>,
}

impl Address {
    pub(super) fn set_color(&self, rgb: u32, editor: &mut Editor, cx: &mut Context<Editor>) {
        let [_, r, g, b] = rgb.to_be_bytes();
        self.edit(editor, cx, |change| {
            let Change::Property { property, value } = change else {
                return false;
            };
            if !property.is_color() {
                return false;
            }
            *value = Value::Rgb([r, g, b].map(f64::from));
            true
        });
    }

    fn root(cue: u64, block: usize, operation: usize) -> Self {
        Self {
            cue,
            block,
            operations: vec![operation],
        }
    }

    fn target(&self, index: usize) -> Self {
        let mut address = self.clone();
        address.operations.push(index);
        address
    }

    fn get<'a>(&self, cue: &'a Cue) -> Option<&'a Change> {
        if cue.id != self.cue {
            return None;
        }
        let (first, rest) = self.operations.split_first()?;
        let mut change = cue.layout.formatting.get(self.block)?.changes.get(*first)?;
        for &index in rest {
            let Change::Transition { target, .. } = change else {
                return None;
            };
            change = target.get(index)?;
        }
        Some(change)
    }

    fn list<'a>(&self, cue: &'a mut Cue) -> Option<(&'a mut Vec<Change>, usize)> {
        if cue.id != self.cue {
            return None;
        }
        let (last, parents) = self.operations.split_last()?;
        let mut list = &mut cue.layout.formatting.get_mut(self.block)?.changes;
        for &index in parents {
            let Change::Transition { target, .. } = list.get_mut(index)? else {
                return None;
            };
            list = target;
        }
        Some((list, *last))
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
            self.cue, self.block, self.operations
        )
        .into()
    }
}

#[derive(Default)]
pub(super) struct FormattingEditor {
    pub(super) dragging_color: bool,
    anchor: Option<(u64, usize)>,
    selected: Option<Address>,
    point: Option<(Address, (usize, usize))>,
    target: Option<(Address, usize)>,
}

pub(super) enum ColorSample {
    Property(Property),
    Effect(Address),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Add {
    Fade,
    Envelope,
    Transition,
    Highlight,
    Move,
    Clip,
    Graphic,
    Property,
    ResetProperty,
    Weight,
    FontScale,
    Encoding,
    ResetStyle,
}

impl Add {
    const TARGETS: [Self; 3] = [Self::Property, Self::FontScale, Self::Clip];

    fn presentation(self) -> (&'static str, &'static str) {
        match self {
            Self::Fade => ("Fade in / out", "chart-line"),
            Self::Envelope => ("Opacity envelope", "wave-sine"),
            Self::Transition => ("Transition", "keyframe"),
            Self::Highlight => ("Karaoke", "underline"),
            Self::Move => ("Move between points", "arrows-move"),
            Self::Clip => ("Rectangular clip", "square"),
            Self::Graphic => ("Inline drawing", "polygon"),
            Self::Property => ("Style property", "adjustments"),
            Self::ResetProperty => ("Reset property", "repeat"),
            Self::Weight => ("Font weight", "bold"),
            Self::FontScale => ("Relative font size", "typography"),
            Self::Encoding => ("Font encoding", "file-text"),
            Self::ResetStyle => ("Reset style", "repeat"),
        }
    }

    fn make(self, cue: &Cue, canvas: [f64; 2], local: f64) -> Change {
        let duration = cue.end - cue.start;
        let point = [
            cue.sample(Property::X, cue.start + local) * canvas[0],
            cue.sample(Property::Y, cue.start + local) * canvas[1],
        ];
        let fade = (duration * 0.25).min(0.25);
        match self {
            Self::Fade => Change::Fade {
                enter: fade,
                exit: fade,
            },
            Self::Envelope => Change::OpacityEnvelope {
                values: [0.0, 1.0, 0.0],
                times: [0.0, fade, duration - fade, duration],
            },
            Self::Transition => Change::Transition {
                interval: Some([local.min(duration * 0.9), duration]),
                exponent: 1.0,
                target: vec![Change::Property {
                    property: Property::FillOpacity,
                    value: Value::Scalar(0.5),
                }],
            },
            Self::Highlight => Change::Highlight {
                mode: Highlight::Sweep,
                duration: duration.min(0.25),
            },
            Self::Move => Change::Motion {
                start: point,
                end: [point[0] + canvas[0] * 0.1, point[1]],
                interval: None,
            },
            Self::Clip => Change::RectangleClip {
                bounds: [0.0, 0.0, canvas[0], canvas[1]],
                inverse: false,
            },
            Self::Graphic => Change::Graphic(Shape::primitive(
                Kind::Rectangle,
                canvas[0] * 0.04,
                canvas[0] * 0.04,
            )),
            Self::Property => Change::Property {
                property: Property::Size,
                value: cue.value(Property::Size, cue.start + local),
            },
            Self::ResetProperty => Change::ResetProperty(Property::Size),
            Self::Weight => Change::FontWeight(if cue.bold { 700 } else { 400 }),
            Self::FontScale => Change::FontSizeFactor(1.15),
            Self::Encoding => Change::Encoding(1),
            Self::ResetStyle => Change::ResetStyle(None),
        }
    }

    fn choices(kinds: impl IntoIterator<Item = Self>) -> Vec<Choice<Self>> {
        kinds
            .into_iter()
            .map(|kind| {
                let (label, glyph) = kind.presentation();
                Choice::new(kind, label).icon(glyph)
            })
            .collect()
    }
}

fn change_label(change: &Change) -> &'static str {
    change_presentation(change).0
}

fn change_presentation(change: &Change) -> (&'static str, &'static str) {
    match change {
        Change::Property { property, .. } => (property.label(), "adjustments"),
        Change::ResetProperty(_) => Add::ResetProperty.presentation(),
        Change::Font(_) => ("Font family", "typography"),
        Change::FontWeight(_) => Add::Weight.presentation(),
        Change::Italic(_) => ("Italic", "italic"),
        Change::Underline(_) => ("Underline", "underline"),
        Change::Strikethrough(_) => ("Strikethrough", "strikethrough"),
        Change::FontSizeFactor(_) => Add::FontScale.presentation(),
        Change::Encoding(_) => Add::Encoding.presentation(),
        Change::ResetStyle(_) => Add::ResetStyle.presentation(),
        Change::Alignment(_) => ("Alignment", "align-center"),
        Change::Wrapping(_) => ("Wrapping", "list-details"),
        Change::Position(_) => ("Position", "arrows-move"),
        Change::Origin(_) => ("Rotation origin", "focus-2"),
        Change::Motion { .. } => Add::Move.presentation(),
        Change::RectangleClip { .. } => Add::Clip.presentation(),
        Change::Mask(_) => ("Vector mask", "polygon"),
        Change::Graphic(_) => Add::Graphic.presentation(),
        Change::Fade { .. } => Add::Fade.presentation(),
        Change::OpacityEnvelope { .. } => Add::Envelope.presentation(),
        Change::Transition { .. } => Add::Transition.presentation(),
        Change::Highlight { .. } => Add::Highlight.presentation(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Animation,
    Text,
    Layout,
}

impl Section {
    fn for_change(change: &Change) -> Self {
        match change {
            Change::Fade { .. }
            | Change::OpacityEnvelope { .. }
            | Change::Transition { .. }
            | Change::Highlight { .. }
            | Change::Motion { .. } => Self::Animation,
            Change::Position(_)
            | Change::Origin(_)
            | Change::Alignment(_)
            | Change::Wrapping(_)
            | Change::RectangleClip { .. }
            | Change::Mask(_)
            | Change::Graphic(_) => Self::Layout,
            Change::Property { .. }
            | Change::ResetProperty(_)
            | Change::Font(_)
            | Change::FontWeight(_)
            | Change::Italic(_)
            | Change::Underline(_)
            | Change::Strikethrough(_)
            | Change::FontSizeFactor(_)
            | Change::Encoding(_)
            | Change::ResetStyle(_) => Self::Text,
        }
    }
}

fn cue_wide(change: &Change) -> Option<u8> {
    match change {
        Change::Fade { .. } | Change::OpacityEnvelope { .. } => Some(0),
        Change::Position(_) | Change::Motion { .. } => Some(1),
        Change::Origin(_) => Some(2),
        Change::Alignment(_) => Some(3),
        Change::RectangleClip { .. } => Some(4),
        Change::Mask(_) => Some(5),
        _ => None,
    }
}

fn position_label(cue: &Cue, change: &Change, character: usize) -> String {
    if cue_wide(change).is_some() {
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
    let character = if let Some(group) = cue_wide(&change) {
        if let Some((block, operation)) =
            cue.layout
                .formatting
                .iter()
                .enumerate()
                .find_map(|(block, markup)| {
                    markup
                        .changes
                        .iter()
                        .position(|existing| cue_wide(existing) == Some(group))
                        .map(|operation| (block, operation))
                })
        {
            cue.layout.formatting[block].changes[operation] = change;
            return Address::root(cue.id, block, operation);
        }
        0
    } else {
        character
    };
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

impl Editor {
    pub(super) fn remember_formatting_position(&mut self) {
        let selection = self.inspector.text_selection.as_ref();
        self.formatting_editor.anchor = self.cue().and_then(|cue| {
            let selection = selection?;
            Some((cue.id, cue.text.get(..selection.start)?.chars().count()))
        });
    }
    fn formatting_position(&self, id: u64) -> Option<usize> {
        let cue = self.cue().filter(|cue| cue.id == id)?;
        self.inspector
            .text_selection
            .as_ref()
            .and_then(|selection| cue.text.get(..selection.start))
            .map(|prefix| prefix.chars().count())
            .or_else(|| {
                self.formatting_editor
                    .anchor
                    .filter(|(cue_id, _)| *cue_id == id)
                    .map(|(_, index)| index.min(cue.text.chars().count()))
            })
    }

    fn add_format_change(&mut self, kind: Add, id: u64, cx: &mut Context<Self>) {
        let canvas = [
            f64::from(self.project.width),
            f64::from(self.project.height),
        ];
        let time = self.time;
        let position = self.formatting_position(id);
        let Some(cue) = self.cue_mut().filter(|cue| cue.id == id) else {
            return;
        };
        let character = position.unwrap_or(0);
        let change = kind.make(cue, canvas, cue.local(time).clamp(0.0, cue.end - cue.start));
        self.formatting_editor.selected = Some(insert(cue, character, change));
        self.note_change(cx);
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
        if address.operations.len() == 1 {
            self.formatting_editor.selected = None;
        }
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
        let change = original.changes.remove(address.operations[0]);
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
            .filter(|(_, _, change)| Section::for_change(change) == section)
            .collect::<Vec<_>>();
        let selected = list
            .iter()
            .find(|(address, _, _)| self.formatting_editor.selected.as_ref() == Some(address))
            .or_else(|| list.first());
        let can_add = section == Section::Animation || cue.shape.is_none();
        if !can_add && list.is_empty() {
            return None;
        }
        let (heading, glyph, action) = match section {
            Section::Animation => ("Animation & timing", "keyframe", "Add effect"),
            Section::Text => ("Text overrides", "typography", "Add text override"),
            Section::Layout => ("Layout overrides", "adjustments", "Add inline drawing"),
        };
        let add = Selector::new(
            "add-format-change",
            action,
            cx.entity().downgrade(),
            move |kind, editor, _, cx| editor.add_format_change(kind, id, cx),
        )
        .menu_width(px(276.0))
        .icon("plus");
        let mut form = effect_section(heading, glyph, section != Section::Animation, p).when(
            can_add,
            |form| match section {
                Section::Animation => form.child(
                    add.group("Opacity", Add::choices([Add::Fade, Add::Envelope]))
                        .group("Animation", Add::choices([Add::Transition, Add::Move]))
                        .group("Text timing", Add::choices([Add::Highlight])),
                ),
                Section::Text => form.child(
                    add.group(
                        "Typography",
                        Add::choices([Add::Weight, Add::FontScale, Add::Encoding]),
                    )
                    .group("Reset", Add::choices([Add::ResetProperty, Add::ResetStyle])),
                ),
                Section::Layout => form.child(
                    icon_button(
                        "add-inline-drawing",
                        "plus",
                        action,
                        false,
                        false,
                        cx.listener(move |editor, _, _, cx| {
                            editor.add_format_change(Add::Graphic, id, cx);
                        }),
                        cx,
                    )
                    .w_full()
                    .justify_start()
                    .px(px(8.0))
                    .border_1()
                    .border_color(rgb(p.line)),
                ),
            },
        );
        let Some((address, character, change)) = selected else {
            return Some(form);
        };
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
                        "Remove change",
                        false,
                        true,
                        cx.listener(move |editor, _, _, cx| {
                            editor.remove_format_change(&remove, cx)
                        }),
                        cx,
                    )),
            )
            .child(controls::Controls::new(address.clone(), cue, self, cx).view(change, cx));
        if cue.shape.is_none() && cue_wide(change).is_none() {
            form = form.child(self.effect_text_position(cue, address, *character, cx));
        }
        Some(form)
    }

    fn effect_text_position(
        &self,
        cue: &Cue,
        address: &Address,
        character: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let edit = address.clone();
        let position = address.clone();
        let mut choices = Vec::new();
        let mut offset = 0;
        for word in cue.text.split_word_bounds() {
            if !word.trim().is_empty() {
                choices.push(Choice::new(offset, format!("Before {word}")));
            }
            offset += word.chars().count();
        }
        let caret = self.formatting_position(cue.id);
        let address = address.clone();
        effect_section("Text position", "typography", true, palette(cx))
            .child(
                value_field::row()
                    .child(ValueField::number(
                        address.key("character"),
                        "Character offset",
                        character as f64,
                        "chars",
                        0,
                        cx,
                        move |value, editor, _, cx| {
                            value >= 0.0 && editor.set_format_position(&edit, value as usize, cx)
                        },
                    ))
                    .when(!choices.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(value_field::label("Word boundary", cx))
                                .child(
                                    Selector::new(
                                        "format-text-boundary",
                                        "Choose a word",
                                        cx.entity().downgrade(),
                                        move |character, editor, _, cx| {
                                            editor.set_format_position(&position, character, cx);
                                        },
                                    )
                                    .group("", choices)
                                    .selected(Some(character)),
                                ),
                        )
                    }),
            )
            .when_some(caret, |group, caret| {
                group.child(div().flex().child(icon_button(
                    "format-use-selection",
                    "focus-2",
                    "Use text selection",
                    false,
                    false,
                    cx.listener(move |editor, _, _, cx| {
                        editor.set_format_position(&address, caret, cx);
                    }),
                    cx,
                )))
            })
    }

    pub(super) fn motion_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Motion {
            None,
            Marquee,
            Scroll,
        }
        let current = match cue.layout.motion {
            None => Motion::None,
            Some(MotionEffect::Marquee { .. }) => Motion::Marquee,
            Some(MotionEffect::Scroll { .. }) => Motion::Scroll,
        };
        let id = cue.id;
        let select = Selector::new(
            "cue-motion-type",
            "None",
            cx.entity().downgrade(),
            move |kind, editor, _, cx| {
                let h = f64::from(editor.project.height);
                let Some(cue) = editor.cue_mut().filter(|cue| cue.id == id) else {
                    return;
                };
                cue.layout.effect.clear();
                cue.layout.motion = match (kind, cue.layout.motion.take()) {
                    (Motion::Marquee, Some(motion @ MotionEffect::Marquee { .. }))
                    | (Motion::Scroll, Some(motion @ MotionEffect::Scroll { .. })) => Some(motion),
                    (Motion::Marquee, _) => Some(MotionEffect::Marquee {
                        step_time: 0.030,
                        left_to_right: false,
                        edge_fade: 0.0,
                    }),
                    (Motion::Scroll, _) => Some(MotionEffect::Scroll {
                        region: [0.0, h],
                        step_time: 0.030,
                        down: false,
                        edge_fade: 0.0,
                    }),
                    (Motion::None, _) => None,
                };
                editor.note_change(cx);
            },
        )
        .group(
            "",
            vec![
                Choice::new(Motion::None, "None"),
                Choice::new(Motion::Marquee, "Marquee").icon("align-left"),
                Choice::new(Motion::Scroll, "Scroll").icon("list-details"),
            ],
        )
        .selected(Some(current));
        let mut panel =
            effect_section("Marquee & scroll", "arrows-move", true, palette(cx)).child(select);
        let Some(effect) = &cue.layout.motion else {
            return panel;
        };
        let (time, fade, forward, directions) = match effect {
            MotionEffect::Marquee {
                step_time,
                edge_fade,
                left_to_right,
            } => (
                *step_time,
                *edge_fade,
                *left_to_right,
                ["Right to left", "Left to right"],
            ),
            MotionEffect::Scroll {
                step_time,
                edge_fade,
                down,
                ..
            } => (*step_time, *edge_fade, *down, ["Up", "Down"]),
        };
        panel = panel
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(value_field::label("Direction", cx))
                    .child(
                        Selector::new(
                            "cue-motion-direction",
                            "Direction",
                            cx.entity().downgrade(),
                            move |forward, editor, _, cx| {
                                if let Some(cue) = editor.cue_mut().filter(|cue| cue.id == id)
                                    && let Some(effect) = &mut cue.layout.motion
                                {
                                    match effect {
                                        MotionEffect::Marquee { left_to_right, .. } => {
                                            *left_to_right = forward
                                        }
                                        MotionEffect::Scroll { down, .. } => *down = forward,
                                    }
                                    editor.note_change(cx);
                                }
                            },
                        )
                        .group(
                            "",
                            directions
                                .into_iter()
                                .enumerate()
                                .map(|(i, label)| Choice::new(i == 1, label))
                                .collect(),
                        )
                        .selected(Some(forward)),
                    ),
            )
            .child(
                value_field::row()
                    .child(motion_number(
                        id,
                        "Step time",
                        time * 1000.0,
                        "ms/px",
                        1.0,
                        cx,
                        |effect, value| {
                            match effect {
                                MotionEffect::Marquee { step_time, .. }
                                | MotionEffect::Scroll { step_time, .. } => {
                                    *step_time = value / 1000.0
                                }
                            }
                            true
                        },
                    ))
                    .child(motion_number(
                        id,
                        "Edge fade",
                        fade,
                        "px",
                        0.0,
                        cx,
                        |effect, value| {
                            match effect {
                                MotionEffect::Marquee { edge_fade, .. }
                                | MotionEffect::Scroll { edge_fade, .. } => *edge_fade = value,
                            }
                            true
                        },
                    )),
            );
        if let MotionEffect::Scroll { region, .. } = effect {
            panel = panel.child(
                value_field::row().children(
                    ["Top edge", "Bottom edge"]
                        .into_iter()
                        .enumerate()
                        .map(|(index, title)| {
                            motion_number(
                                id,
                                title,
                                region[index],
                                "px",
                                0.0,
                                cx,
                                move |effect, value| {
                                    let MotionEffect::Scroll { region, .. } = effect else {
                                        return false;
                                    };
                                    if (index == 0 && value >= region[1])
                                        || (index == 1 && value <= region[0])
                                    {
                                        return false;
                                    }
                                    region[index] = value;
                                    true
                                },
                            )
                        }),
                ),
            );
        }
        panel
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

fn motion_number(
    id: u64,
    title: &'static str,
    value: f64,
    unit: &'static str,
    min: f64,
    cx: &Context<Editor>,
    apply: impl Fn(&mut MotionEffect, f64) -> bool + 'static,
) -> ValueField {
    ValueField::number(
        format!("motion-{id}-{title}"),
        title,
        value,
        unit,
        2,
        cx,
        move |value, editor, _, cx| {
            if value < min || value > 100_000.0 {
                return false;
            }
            let Some(effect) = editor
                .cue_mut()
                .filter(|cue| cue.id == id)
                .and_then(|cue| cue.layout.motion.as_mut())
            else {
                return false;
            };
            if !apply(effect, value) {
                return false;
            }
            editor.note_change(cx);
            true
        },
    )
}
