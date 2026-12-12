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
    character: usize,
    kind: std::mem::Discriminant<Change>,
    attribute: Option<crate::model::document::Attribute>,
    ordinal: usize,
}

impl Address {
    pub(super) fn mask_index(&self, cue: &Cue) -> Option<usize> {
        let Change::Mask(mask) = self.get(cue)? else {
            return None;
        };
        cue.masks()
            .position(|candidate| std::ptr::eq(candidate, mask))
    }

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

    pub(super) fn root(cue: &Cue, block: usize, operation: usize) -> Self {
        let markup = &cue.layout.formatting[block];
        let change = &markup.changes[operation];
        let mut address = Self {
            cue: cue.id,
            character: markup.character,
            kind: std::mem::discriminant(change),
            attribute: crate::model::document::Attribute::of(change),
            ordinal: 0,
        };
        address.ordinal = address
            .positions(cue)
            .take_while(|&pos| pos != (block, operation))
            .count();
        address
    }

    fn positions<'a>(&'a self, cue: &'a Cue) -> impl Iterator<Item = (usize, usize)> + 'a {
        let blocks = &cue.layout.formatting;
        let first = blocks.partition_point(|b| b.character < self.character);
        blocks[first..]
            .iter()
            .take_while(move |b| b.character == self.character)
            .enumerate()
            .flat_map(move |(i, b)| {
                b.changes.iter().enumerate().filter_map(move |(j, change)| {
                    (std::mem::discriminant(change) == self.kind
                        && crate::model::document::Attribute::of(change) == self.attribute)
                        .then_some((first + i, j))
                })
            })
    }

    fn locate(&self, cue: &Cue) -> Option<(usize, usize)> {
        if cue.id != self.cue {
            return None;
        }
        self.positions(cue).nth(self.ordinal)
    }

    pub(super) fn get<'a>(&self, cue: &'a Cue) -> Option<&'a Change> {
        let (block, operation) = self.locate(cue)?;
        Some(&cue.layout.formatting[block].changes[operation])
    }

    pub(super) fn list<'a>(&self, cue: &'a mut Cue) -> Option<(&'a mut Vec<Change>, usize)> {
        let (block, operation) = self.locate(cue)?;
        Some((&mut cue.layout.formatting[block].changes, operation))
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
        format!("format-{self:?}-{field}").into()
    }
}

type DragUpdate = std::rc::Rc<dyn Fn(f64, &mut Editor, &mut Window, &mut Context<Editor>)>;

pub(super) struct HorizontalDrag {
    origin: Pixels,
    scale: f64,
    initial: f64,
    cue: Option<u64>,
    update: DragUpdate,
    pub(super) slider: Option<(Property, (f64, f64))>,
    karaoke_view: Option<(f64, f64)>,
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
            slider: None,
            karaoke_view: None,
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
    pub(super) inline_keys: std::collections::BTreeSet<usize>,
    karaoke: Option<(u64, usize)>,
    karaoke_zoom: bool,
    pub(super) karaoke_scroll: ScrollHandle,
}

impl FormattingEditor {
    pub(super) fn mask_index(&self, cue: &Cue) -> usize {
        self.selected
            .as_ref()
            .and_then(|address| address.mask_index(cue))
            .unwrap_or(0)
    }
}

#[derive(Clone)]
pub(super) enum ColorSample {
    Property(Property),
    Inline(Address, usize),
    Style(String, Property),
}

impl ColorSample {
    pub(super) fn set(
        &self,
        color: u32,
        editor: &mut Editor,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        match self {
            Self::Inline(address, index) => address.set_color(*index, color, editor, cx),
            Self::Style(name, property) => {
                let [_, r, g, b] = color.to_be_bytes();
                editor.edit_shared_style(
                    name,
                    |s| s.set_value(*property, Value::Rgb([r, g, b].map(f64::from))),
                    cx,
                );
            }
            Self::Property(property) => editor
                .inspector
                .use_color_sample(*property, color, window, cx),
        }
    }
}

pub(super) fn style_color(
    name: &str,
    property: Property,
    color: [u8; 3],
    cx: &Context<Editor>,
) -> impl IntoElement + use<> {
    controls::EffectColor {
        source: ColorSample::Style(name.into(), property),
        id: format!("style-{name}-{property:?}").into(),
        color: u32::from_be_bytes([0, color[0], color[1], color[2]]),
        target: cx.entity().downgrade(),
    }
}

pub(super) fn mask_operations() -> Vec<Choice<crate::model::vector::MaskOperation>> {
    use crate::model::vector::MaskOperation::*;
    vec![
        Choice::new(Add, "Add"),
        Choice::new(Subtract, "Subtract"),
        Choice::new(Intersect, "Intersect"),
        Choice::new(Exclude, "Exclude overlap"),
    ]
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
    Masks,
    Text,
    Layout,
}

impl Section {
    fn for_change(change: &Change) -> Option<Self> {
        match change {
            Change::Animated { .. } => Some(Self::Text),
            Change::Mask(_) => Some(Self::Masks),
            Change::Origin(_)
            | Change::Wrapping(_)
            | Change::RectangleClip { .. }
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
    Address::root(cue, block, 0)
}

fn animate_range(
    cue: &mut Cue,
    bytes: std::ops::Range<usize>,
    property: Property,
    time: f64,
    mut track: crate::model::Track,
) -> Option<(Address, usize)> {
    if bytes.is_empty() || !property.inline() {
        return None;
    }
    let at = cue.local(time);
    let index = track.insert_sample(at);
    let block = crate::model::inline::apply(cue, bytes, Change::Animated { property, track })?;
    Some((Address::root(cue, block, 0), index))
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
                let run = editor.text_run(cue, bytes.start);
                let track = run.track(property, time);
                let Some((address, index)) = editor
                    .cue_mut()
                    .and_then(|cue| animate_range(cue, bytes.clone(), property, time, track))
                else {
                    return;
                };
                editor.formatting_editor.selected = Some(address.clone());
                editor.select_inline_key(address, index);
                editor.deselect_subtitle_text(window, cx);
                editor.show_tab(super::workspace::Tab::Timeline, window, cx);
                editor.focus.focus(window);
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
        let Some((block, _)) = address.locate(cue) else {
            return;
        };
        let removing_base = address.mask_index(cue) == Some(0);
        let Some((list, index)) = address.list(cue) else {
            return;
        };
        if index >= list.len() {
            return;
        }
        let removed = list.remove(index);
        if removing_base && matches!(removed, Change::Mask(_)) {
            if let Some(next) = cue.masks_mut().next() {
                next.operation = Default::default();
            }
            if cue.masks().next().is_none() {
                cue.tracks.remove(&Property::Feather);
                cue.layout.inverse_clip = false;
            }
        }
        if cue.layout.formatting[block].changes.is_empty() {
            cue.layout.formatting.remove(block);
        }
        self.clear_key_selection();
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
        let Some((block, operation)) = address.locate(cue) else {
            return false;
        };
        let original = &mut cue.layout.formatting[block];
        if original.character == character {
            return true;
        }
        let change = original.changes.remove(operation);
        if original.changes.is_empty() {
            cue.layout.formatting.remove(block);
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
                            Address::root(cue, block, operation),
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
        let mut form = match section {
            Section::Text => effect_section("Text range keys", "keyframe", true, p),
            Section::Layout => effect_section("Layout overrides", "adjustments", true, p),
            Section::Masks => div().flex().flex_col().gap(px(8.)),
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
                        let position = if let Change::Mask(mask) = change {
                            use crate::model::vector::MaskOperation::*;
                            let mode = match mask.operation {
                                _ if index == 0 => "Base",
                                Add => "Add",
                                Subtract => "Subtract",
                                Intersect => "Intersect",
                                Exclude => "Exclude",
                            };
                            format!("{mode} · {}", index + 1)
                        } else {
                            position_label(cue, change, *character)
                        };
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
                                            .child(position),
                                    ),
                            )
                    }),
            );
        let (label, glyph) = change_presentation(change);
        let remove = address.clone();
        form = form
            .when(list.len() > 1 || section != Section::Masks, |form| {
                form.child(list_view)
            })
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
                    .when(
                        section == Section::Masks && list.len() > 1,
                        |mut controls| {
                            let current = list
                                .iter()
                                .position(|(a, _, _)| a == address)
                                .unwrap_or_default();
                            for (name, icon, step) in [
                                ("mask-up", "chevron-up", -1),
                                ("mask-down", "chevron-down", 1),
                            ] {
                                if let Some(index) = current.checked_add_signed(step)
                                    && let Some((next, ..)) = list.get(index)
                                {
                                    let next = next.clone();
                                    controls = controls.child(icon_button(
                                        name,
                                        icon,
                                        IconLabel::None,
                                        false,
                                        cx.listener(move |editor, _, _, cx| {
                                            if let Some(cue) =
                                                editor.cue_mut().filter(|cue| cue.id == id)
                                                && cue.swap_masks(current.min(index))
                                            {
                                                editor.clear_key_selection();
                                                editor.formatting_editor.selected =
                                                    Some(next.clone());
                                                editor.note_change(cx);
                                            }
                                        }),
                                        cx,
                                    ));
                                }
                            }
                            controls
                        },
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

pub(super) fn curve_presets() -> [(&'static str, crate::model::Bezier); 5] {
    use crate::model::Bezier;
    [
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
    ]
}

pub(super) fn curve_control(
    id: &'static str,
    current: crate::model::Bezier,
    cue: u64,
    cx: &Context<Editor>,
    get: impl Fn(&mut Cue) -> Option<&mut crate::model::Bezier> + 'static,
) -> Div {
    let presets = curve_presets();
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
        let bytes = "а ".len().."а слово".len();
        let styles = Default::default();
        let track = crate::model::inline::Run::at(&cue, bytes.start, &styles).track(p, 3.);
        let (address, index) = animate_range(&mut cue, bytes.clone(), p, 3., track).unwrap();
        let Some(Change::Animated { track, .. }) = address.get(&cue) else {
            panic!()
        };
        assert_eq!(track.keys[index].value, Value::Scalar(20.));
        let track = crate::model::inline::Run::at(&cue, bytes.start, &styles).track(p, 3.5);
        animate_range(&mut cue, bytes, p, 3.5, track).unwrap();
        assert_eq!(cue.layout.formatting.len(), 2);
        assert_eq!(cue.layout.formatting[0].character, 2);
        let last = &cue.layout.formatting[1];
        assert_eq!(last.character, 7);
        assert_eq!(
            last.changes,
            [Change::Inherit(
                crate::model::document::Attribute::Property(p)
            )]
        );
    }
}

#[cfg(test)]
mod address_tests {
    use super::{Change, Cue, insert};
    #[test]
    fn unrelated_formatting_does_not_redirect_a_selection() {
        let mut cue = Cue::new(1, 0., 1., "abc");
        let address = insert(&mut cue, 1, Change::Italic(true));
        insert(&mut cue, 0, Change::Underline(true));
        cue.layout.formatting[1]
            .changes
            .insert(0, Change::Strikethrough(true));
        assert!(matches!(address.get(&cue), Some(Change::Italic(true))));
        cue.layout.formatting[1].changes.pop();
        assert!(address.get(&cue).is_none());
    }
}
