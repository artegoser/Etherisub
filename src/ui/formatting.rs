mod controls;

use gpui::{prelude::*, *};
use unicode_segmentation::UnicodeSegmentation;

use crate::model::{
    Cue, Property, Value,
    formatting::{Change, FormatChange, Highlight, MotionEffect},
    vector::{Kind, Mask, Shape},
};

use super::{
    Editor, button, icon_button,
    selector::{Choice, Selector},
    theme::palette,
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
    Position,
    Origin,
    Clip,
    Mask,
    Graphic,
    Property,
    ResetProperty,
    Font,
    Weight,
    Italic,
    Underline,
    Strike,
    FontScale,
    Encoding,
    ResetStyle,
    Alignment,
    Wrapping,
}

impl Add {
    const TIMING: [Self; 5] = [
        Self::Fade,
        Self::Envelope,
        Self::Transition,
        Self::Highlight,
        Self::Move,
    ];
    const TYPOGRAPHY: [Self; 10] = [
        Self::Property,
        Self::ResetProperty,
        Self::Font,
        Self::Weight,
        Self::Italic,
        Self::Underline,
        Self::Strike,
        Self::FontScale,
        Self::Encoding,
        Self::ResetStyle,
    ];
    const LAYOUT: [Self; 7] = [
        Self::Position,
        Self::Origin,
        Self::Alignment,
        Self::Wrapping,
        Self::Clip,
        Self::Mask,
        Self::Graphic,
    ];
    const TARGETS: [Self; 3] = [Self::Property, Self::FontScale, Self::Clip];

    fn label(self) -> &'static str {
        match self {
            Self::Fade => "Fade in / out",
            Self::Envelope => "Opacity envelope",
            Self::Transition => "Transition",
            Self::Highlight => "Karaoke",
            Self::Move => "Move between points",
            Self::Position => "Position",
            Self::Origin => "Rotation origin",
            Self::Clip => "Rectangular clip",
            Self::Mask => "Vector mask",
            Self::Graphic => "Inline drawing",
            Self::Property => "Style property",
            Self::ResetProperty => "Reset property",
            Self::Font => "Font family",
            Self::Weight => "Font weight",
            Self::Italic => "Italic",
            Self::Underline => "Underline",
            Self::Strike => "Strikethrough",
            Self::FontScale => "Relative font size",
            Self::Encoding => "Font encoding",
            Self::ResetStyle => "Reset style",
            Self::Alignment => "Alignment",
            Self::Wrapping => "Wrapping",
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
            Self::Position => Change::Position(point),
            Self::Origin => Change::Origin(point),
            Self::Clip => Change::RectangleClip {
                bounds: [0.0, 0.0, canvas[0], canvas[1]],
                inverse: false,
            },
            Self::Mask => {
                let mut path =
                    Shape::primitive(Kind::Rectangle, canvas[0] * 0.5, canvas[1] * 0.5).path;
                path.map_points(|[x, y]| [x + canvas[0] * 0.25, y + canvas[1] * 0.25]);
                Change::Mask(Mask {
                    path,
                    inverse: false,
                    precision: 0,
                })
            }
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
            Self::Font => Change::Font(cue.font.clone()),
            Self::Weight => Change::FontWeight(if cue.bold { 700 } else { 400 }),
            Self::Italic => Change::Italic(true),
            Self::Underline => Change::Underline(true),
            Self::Strike => Change::Strikethrough(true),
            Self::FontScale => Change::FontSizeFactor(1.15),
            Self::Encoding => Change::Encoding(1),
            Self::ResetStyle => Change::ResetStyle(None),
            Self::Alignment => Change::Alignment(cue.layout.alignment),
            Self::Wrapping => Change::Wrapping(cue.layout.wrap),
        }
    }

    fn choices(kinds: impl IntoIterator<Item = Self>) -> Vec<Choice<Self>> {
        kinds
            .into_iter()
            .map(|kind| Choice::new(kind, kind.label()))
            .collect()
    }
}

fn change_label(change: &Change) -> &'static str {
    match change {
        Change::Property { property, .. } => property.label(),
        Change::ResetProperty(_) => Add::ResetProperty.label(),
        Change::Font(_) => Add::Font.label(),
        Change::FontWeight(_) => Add::Weight.label(),
        Change::Italic(_) => Add::Italic.label(),
        Change::Underline(_) => Add::Underline.label(),
        Change::Strikethrough(_) => Add::Strike.label(),
        Change::FontSizeFactor(_) => Add::FontScale.label(),
        Change::Encoding(_) => Add::Encoding.label(),
        Change::ResetStyle(_) => Add::ResetStyle.label(),
        Change::Alignment(_) => Add::Alignment.label(),
        Change::Wrapping(_) => Add::Wrapping.label(),
        Change::Position(_) => Add::Position.label(),
        Change::Origin(_) => Add::Origin.label(),
        Change::Motion { .. } => Add::Move.label(),
        Change::RectangleClip { .. } => Add::Clip.label(),
        Change::Mask(_) => Add::Mask.label(),
        Change::Graphic(_) => Add::Graphic.label(),
        Change::Fade { .. } => Add::Fade.label(),
        Change::OpacityEnvelope { .. } => Add::Envelope.label(),
        Change::Transition { .. } => Add::Transition.label(),
        Change::Highlight { .. } => Add::Highlight.label(),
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

    pub(super) fn formatting_panel(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let id = cue.id;
        let selected = self
            .formatting_editor
            .selected
            .as_ref()
            .filter(|address| address.get(cue).is_some());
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
            .collect::<Vec<_>>();
        let selected = selected.or_else(|| list.first().map(|(address, _, _)| address));
        let add = Selector::new(
            "add-format-change",
            "Add effect or formatting",
            cx.entity().downgrade(),
            move |kind, editor, _, cx| editor.add_format_change(kind, id, cx),
        )
        .group("Timing", Add::choices(Add::TIMING))
        .group("Text", Add::choices(Add::TYPOGRAPHY))
        .group("Layout and graphics", Add::choices(Add::LAYOUT));
        let list_view = div()
            .id("formatting-list")
            .flex()
            .flex_col()
            .max_h(px(185.0))
            .overflow_y_scroll()
            .children(
                list.iter()
                    .enumerate()
                    .map(|(index, (address, character, change))| {
                        let text = if *character == 0 {
                            "Start".to_owned()
                        } else {
                            cue.text
                                .chars()
                                .skip(*character)
                                .take(16)
                                .collect::<String>()
                                .trim()
                                .to_owned()
                        };
                        let title = if text.is_empty() {
                            format!("At character {character}")
                        } else {
                            text
                        };
                        let address = address.clone();
                        let active = selected == Some(&address);
                        div()
                            .id(("format-row", index))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .h(px(27.0))
                            .px(px(6.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .when(active, |row| row.bg(rgb(p.selection())))
                            .hover(|row| row.bg(rgb(p.selected_hover())))
                            .on_click(cx.listener(move |editor, _, _, cx| {
                                editor.formatting_editor.selected = Some(address.clone());
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(change_label(change)),
                            )
                            .child(
                                div()
                                    .max_w(px(125.0))
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(rgb(p.muted))
                                    .child(title),
                            )
                    }),
            );
        let mut form = div().flex().flex_col().gap(px(12.0)).child(add);
        if !list.is_empty() {
            form = form.child(list_view);
        }
        if let Some(address) = selected
            && let Some(change) = address.get(cue)
        {
            let remove = address.clone();
            let edit = address.clone();
            let character = cue.layout.formatting[address.block].character;
            let mut range = div().flex().flex_col().gap(px(8.0));
            if cue.shape.is_none() && cue_wide(change).is_none() {
                range = range.child(ValueField::number(
                    address.key("character"),
                    "Text position",
                    character as f64,
                    "chars",
                    0,
                    cx,
                    move |value, editor, _, cx| {
                        value >= 0.0 && editor.set_format_position(&edit, value as usize, cx)
                    },
                ));
                let position = address.clone();
                let mut choices = Vec::new();
                let mut offset = 0;
                for word in cue.text.split_word_bounds() {
                    if !word.trim().is_empty() {
                        choices.push(Choice::new(offset, format!("Before {word}")));
                    }
                    offset += word.chars().count();
                }
                if !choices.is_empty() {
                    range = range.child(
                        Selector::new(
                            "format-text-boundary",
                            "Choose a word boundary",
                            cx.entity().downgrade(),
                            move |character, editor, _, cx| {
                                editor.set_format_position(&position, character, cx);
                            },
                        )
                        .group("", choices)
                        .selected(Some(character)),
                    );
                }
                if let Some(caret) = self.formatting_position(id) {
                    let address = address.clone();
                    range = range.child(button(
                        "format-use-selection",
                        "Use text selection",
                        false,
                        cx.listener(move |editor, _, _, cx| {
                            editor.set_format_position(&address, caret, cx);
                        }),
                        cx,
                    ));
                }
            }
            form = form.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(change_label(change)),
                            )
                            .child(icon_button(
                                "remove-format-change",
                                "trash",
                                "Remove effect",
                                false,
                                true,
                                cx.listener(move |editor, _, _, cx| {
                                    editor.remove_format_change(&remove, cx)
                                }),
                                cx,
                            )),
                    )
                    .child(range)
                    .child(
                        controls::Controls::new(address.clone(), cue, self, cx).view(change, cx),
                    ),
            );
        }
        form.child(self.motion_controls(cue, cx))
            .child(self.soft_break_controls(cue, cx))
    }

    fn motion_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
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
        let heading = div().font_weight(FontWeight::SEMIBOLD).child("Cue motion");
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
                Choice::new(Motion::Marquee, "Marquee"),
                Choice::new(Motion::Scroll, "Scroll"),
            ],
        )
        .selected(Some(current));
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .pt(px(10.0))
            .border_t_1()
            .border_color(rgb(palette(cx).line))
            .child(heading)
            .child(select);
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

    fn soft_break_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let id = cue.id;
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(7.0))
            .pt(px(10.0))
            .border_t_1()
            .border_color(rgb(palette(cx).line))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Line breaks"));
        let breaks: Vec<_> = cue
            .text
            .chars()
            .enumerate()
            .filter(|(_, c)| *c == '\n')
            .map(|(index, _)| index)
            .collect();
        if breaks.is_empty() {
            return panel.child(value_field::label(
                "Insert a line break in Caption to adjust it here.",
                cx,
            ));
        }
        for (index, character) in breaks.into_iter().enumerate() {
            let soft = cue.layout.soft_breaks.contains(&character);
            panel = panel.child(
                div()
                    .id(("line-break", index))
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
                    )
                    .child(value_field::label(format!("After line {}", index + 1), cx)),
            );
        }
        panel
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
