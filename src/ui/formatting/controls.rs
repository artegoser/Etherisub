use gpui::{prelude::*, *};

use crate::model::{
    Cue, Property, Value,
    formatting::{Change, Highlight},
    vector::Geometry,
};

use super::{Add, Address, change_label, change_presentation};
use crate::ui::{
    Editor, IconLabel, button, icon_button,
    inspector_font::{FontRow, font_rows},
    selector::{Choice, Selector},
    settings::Settings,
    value_field::{self, ValueField},
};

pub(super) struct Controls {
    address: Address,
    duration: f64,
    at: f64,
    geometry_at: f64,
    styles: Vec<String>,
    fonts: Vec<FontRow>,
    point: (usize, usize),
    target: Option<usize>,
}

impl Controls {
    pub(super) fn new(address: Address, cue: &Cue, editor: &Editor, cx: &App) -> Self {
        let duration = cue.end - cue.start;
        let at = cue.local(editor.playback.time).clamp(0.0, duration);
        let fonts = if matches!(address.get(cue), Some(Change::Font(_))) {
            font_rows(
                &editor.document.project,
                editor.inspector.font.families(cx),
                cx.global::<Settings>().embedded_fonts_workflow(),
            )
        } else {
            Vec::new()
        };
        Self {
            point: editor
                .formatting_editor
                .point
                .as_ref()
                .filter(|(owner, _)| *owner == address)
                .map_or((0, 0), |(_, point)| *point),
            target: editor
                .formatting_editor
                .target
                .as_ref()
                .filter(|(owner, _)| *owner == address)
                .map(|(_, index)| *index),
            address,
            duration,
            at,
            geometry_at: at,
            styles: editor.document.project.styles.keys().cloned().collect(),
            fonts,
        }
    }

    fn child(&self, index: usize) -> Self {
        Self {
            address: self.address.target(index),
            duration: self.duration,
            at: self.at,
            geometry_at: self.geometry_at,
            styles: self.styles.clone(),
            fonts: Vec::new(),
            point: (0, 0),
            target: None,
        }
    }

    fn number(
        &self,
        name: &'static str,
        value: f64,
        unit: &'static str,
        decimals: usize,
        range: (f64, f64),
        cx: &Context<Editor>,
        write: impl Fn(&mut Change, f64) -> bool + 'static,
    ) -> ValueField {
        let address = self.address.clone();
        ValueField::number(
            address.key(name),
            name,
            value,
            unit,
            decimals,
            cx,
            move |value, editor, _, cx| {
                (range.0..=range.1).contains(&value)
                    && address.edit(editor, cx, |change| write(change, value))
            },
        )
    }

    fn time_field(
        &self,
        name: &'static str,
        value: f64,
        cx: &Context<Editor>,
        write: impl Fn(&mut Change, f64) -> bool + Clone + 'static,
    ) -> Div {
        let at = self.at;
        let address = self.address.clone();
        let use_at = write.clone();
        let seek = self.address.cue;
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .flex_col()
            .gap(px(4.0))
            .child(self.number(
                name,
                value,
                "s",
                3,
                (0.0, self.duration.max(value)),
                cx,
                write,
            ))
            .child(
                div()
                    .flex()
                    .gap(px(4.0))
                    .child(icon_button(
                        "use-playhead",
                        "timeline",
                        IconLabel::Hint("Use playhead"),
                        false,
                        cx.listener(move |editor, _, _, cx| {
                            address.edit(editor, cx, |change| use_at(change, at));
                        }),
                        cx,
                    ))
                    .child(icon_button(
                        "seek-effect",
                        "focus-2",
                        IconLabel::Hint("Go to time"),
                        false,
                        cx.listener(move |editor, _, window, cx| {
                            if let Some(start) = editor
                                .cue()
                                .filter(|cue| cue.id == seek)
                                .map(|cue| cue.start)
                            {
                                editor.seek(start + value, window, cx);
                            }
                        }),
                        cx,
                    )),
            )
    }

    fn toggle(
        &self,
        name: &'static str,
        value: bool,
        cx: &Context<Editor>,
        write: impl Fn(&mut Change, bool) -> bool + 'static,
    ) -> impl IntoElement {
        let address = self.address.clone();
        let target = cx.entity().downgrade();
        button(
            name,
            name,
            value,
            move |_, _, cx| {
                if let Some(editor) = target.upgrade() {
                    editor.update(cx, |editor, cx| {
                        address.edit(editor, cx, |change| write(change, !value));
                    });
                }
            },
            cx,
        )
    }

    fn selector<T: Clone + Eq + 'static>(
        &self,
        id: &'static str,
        name: &'static str,
        value: T,
        choices: Vec<Choice<T>>,
        cx: &Context<Editor>,
        write: impl Fn(&mut Change, T) -> bool + 'static,
    ) -> Stateful<Div> {
        let address = self.address.clone();
        div()
            .id(address.key(id))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(value_field::label(name, cx))
            .child(
                Selector::new(
                    id,
                    name,
                    cx.entity().downgrade(),
                    move |value, editor, _, cx| {
                        address.edit(editor, cx, |change| write(change, value));
                    },
                )
                .group("", choices)
                .selected(Some(value)),
            )
    }

    pub(super) fn view(&self, change: &Change, cx: &mut Context<Editor>) -> Stateful<Div> {
        let column = || {
            div()
                .id(self.address.key("control"))
                .flex()
                .flex_col()
                .gap(px(8.0))
        };
        let dimension = (-100_000.0, 100_000.0);
        let address = self.address.clone();
        macro_rules! field {
            ($name:literal,$value:expr,$unit:literal,$decimals:literal,$range:expr,$pat:pat => $value_at:expr) => {
                self.number($name, $value, $unit, $decimals, $range, cx, |change, n| {
                    if let $pat = change {
                        $value_at = n;
                        true
                    } else {
                        false
                    }
                })
            };
        }
        match change {
            Change::Property { property, value } => {
                let mut form = column().child(self.property_picker(*property, cx));
                if property.is_color() {
                    let [r, g, b] = value.rgb();
                    form = form.child(value_field::label("Color", cx)).child(EffectColor {
                        address: address.clone(), color: u32::from_be_bytes([0, r, g, b]), target: cx.entity().downgrade(),
                    });
                } else {
                    let scale = if property.is_percent() { 100.0 } else { 1.0 };
                    let (lo, hi) = property.limits();
                    form = form.child(self.number("Value", value.scalar() * scale, if scale == 100.0 { "%" } else { "" }, 2, (lo * scale, hi * scale), cx, move |change, n| {
                        let Change::Property { value, .. } = change else { return false };
                        *value = Value::Scalar(n / scale);
                        true
                    }));
                }
                form
            }
            Change::ResetProperty(property) => column().child(self.property_picker(*property, cx)),
            Change::Font(family) => {
                let mut choices = self.fonts.clone();
                let selected = choices.iter().find(|row| row.family.as_ref() == family).cloned().unwrap_or_else(|| {
                    let row = FontRow::unavailable(family.clone().into());
                    choices.push(row.clone());
                    row
                });
                let owner = address.clone();
                column().child(value_field::label("Font family", cx)).child(
                    Selector::new("effect-font", "Font family", cx.entity().downgrade(), move |row, editor, window, cx| {
                        let address = owner.clone();
                        editor.choose_font(row, window, cx, move |editor, value, cx| {
                            address.edit(editor, cx, |change| {
                                let Change::Font(family) = change else { return false };
                                *family = value.to_owned();
                                true
                            });
                        });
                    })
                    .menu_width(px(380.0))
                    .group("", choices.into_iter().map(FontRow::choice).collect())
                    .selected(Some(selected)),
                ).child(ValueField::text(address.key("font"), "Family name", family.clone(), cx, move |text, editor, _, cx| {
                    address.edit(editor, cx, |change| {
                        let Change::Font(family) = change else { return false };
                        *family = text.trim().to_owned();
                        true
                    })
                }))
            }
            Change::FontWeight(weight) => column().child(self.selector("font-weight", "Weight", *weight,
                [100_u16, 200, 300, 400, 500, 600, 700, 800, 900].into_iter().chain((!matches!(*weight,100|200|300|400|500|600|700|800|900)).then_some(*weight))
                    .map(|w| Choice::new(w, match w { 400 => "Regular".to_owned(), 700 => "Bold".to_owned(), _ => w.to_string() })).collect(), cx,
                |change, new| { if let Change::FontWeight(value) = change { *value = new; true } else { false } })),
            Change::Italic(value) | Change::Underline(value) | Change::Strikethrough(value) => column().child(self.toggle(change_label(change), *value, cx, |change, next| {
                match change { Change::Italic(value) | Change::Underline(value) | Change::Strikethrough(value) => { *value = next; true }, _ => false }
            })),
            Change::FontSizeFactor(factor) => column().child(self.number("Size relative to previous text", factor * 100.0, "%", 1, (1.0, 1000.0), cx,
                |change, n| if let Change::FontSizeFactor(value) = change { *value = n / 100.0; true } else { false })),
            Change::Encoding(code) => column().child(self.number("Font encoding", f64::from(*code), "", 0, (0.0, 65535.0), cx,
                |change, n| if let Change::Encoding(value) = change { *value = n as u16; true } else { false })),
            Change::ResetStyle(name) => column().child(self.selector("reset-style", "Style", name.clone(), std::iter::once(Choice::new(None, "Cue style"))
                .chain(self.styles.iter().map(|name| Choice::new(Some(name.clone()), name.clone())))
                .chain(name.as_ref().filter(|name| !self.styles.contains(name)).map(|name| Choice::new(Some(name.clone()), name.clone()))).collect(), cx,
                |change, new| if let Change::ResetStyle(value) = change { *value = new; true } else { false })),
            Change::Alignment(value) => column().child(self.selector("effect-alignment", "Alignment", *value,
                ["Bottom left", "Bottom center", "Bottom right", "Middle left", "Center", "Middle right", "Top left", "Top center", "Top right"].into_iter().enumerate()
                    .map(|(i, label)| Choice::new(i as u8 + 1, label)).collect(), cx,
                |change, new| if let Change::Alignment(value) = change { *value = new; true } else { false })),
            Change::Wrapping(value) => column().child(self.selector("effect-wrapping", "Wrapping", *value,
                ["Smart top", "Word", "Manual", "Smart bottom"].into_iter().enumerate().map(|(i, label)| Choice::new(i as u8, label)).collect(), cx,
                |change, new| if let Change::Wrapping(value) = change { *value = new; true } else { false })),
            Change::Position(point) | Change::Origin(point) => column().child(value_field::row().children(["X", "Y"].into_iter().enumerate().map(|(axis, name)| {
                self.number(name, point[axis], "px", 2, dimension, cx, move |change, n| match change {
                    Change::Position(point) | Change::Origin(point) => { point[axis] = n; true }, _ => false
                })
            }))),
            Change::Motion { start, end, interval } => column()
                .child(value_field::row().child(field!("From X", start[0], "px", 2, dimension, Change::Motion { start, .. } => start[0]))
                    .child(field!("From Y", start[1], "px", 2, dimension, Change::Motion { start, .. } => start[1])))
                .child(value_field::row().child(field!("To X", end[0], "px", 2, dimension, Change::Motion { end, .. } => end[0]))
                    .child(field!("To Y", end[1], "px", 2, dimension, Change::Motion { end, .. } => end[1])))
                .child(self.interval(*interval, cx)),
            Change::RectangleClip { bounds, inverse } => column()
                .child(value_field::row().child(self.clip_edge("Left", *bounds, 0, cx)).child(self.clip_edge("Top", *bounds, 1, cx)))
                .child(value_field::row().child(self.clip_edge("Right", *bounds, 2, cx)).child(self.clip_edge("Bottom", *bounds, 3, cx)))
                .child(self.invert(*inverse, cx)),
            Change::Mask(mask) => column().child(self.invert(mask.inverse, cx))
                .child(button("edit-effect-mask", "Edit on video", false, cx.listener(|editor, _, window, cx| editor.toggle_mask_edit(window, cx)), cx))
                .child(self.geometry(&mask.path, cx)),
            Change::Graphic(shape) => {
                use crate::model::vector::{Kind, Shape};
                let primitives = [Kind::Rectangle, Kind::Ellipse, Kind::Triangle];
                let keep_custom = (!primitives.contains(&shape.kind)).then_some(shape.kind);
                column().child(self.selector("inline-shape-kind", "Shape", shape.kind, primitives.into_iter().chain(keep_custom).map(|kind| Choice::new(kind, kind.label())).collect(), cx, |change, next| {
                    let Change::Graphic(shape) = change else { return false };
                    if shape.kind == next { return true }
                    let reshape = |path: &mut Geometry| {
                        let [min, max] = path.bounds();
                        let width = (max[0] - min[0]).max(1.0);
                        let height = (max[1] - min[1]).max(1.0);
                        let mut replacement = Shape::primitive(next, width, height).path;
                        replacement.map_points(|[x, y]| [x + min[0], y + min[1]]);
                        *path = replacement;
                    };
                    reshape(&mut shape.path);
                    for key in std::sync::Arc::make_mut(&mut shape.keys) { reshape(&mut key.path); }
                    shape.kind = next;
                    true
                })).child(field!("Baseline offset", shape.baseline, "px", 2, dimension, Change::Graphic(shape) => shape.baseline))
                    .child(self.geometry(&shape.path_at(self.geometry_at), cx))
            }
            Change::Fade { enter, exit } => column().child(value_field::row()
                .child(field!("Fade in", *enter, "s", 3, (0.0,self.duration.max(*enter)), Change::Fade { enter, .. } => *enter))
                .child(field!("Fade out", *exit, "s", 3, (0.0,self.duration.max(*exit)), Change::Fade { exit, .. } => *exit))),
            Change::OpacityEnvelope { values, times } => {
                let mut form = column().child(value_field::row().children(["Initial", "Middle", "Final"].into_iter().enumerate().map(|(i, label)| {
                    self.number(label, values[i] * 100.0, "%", 1, (0.0,100.0), cx, move |change, n| if let Change::OpacityEnvelope { values, .. } = change { values[i] = n / 100.0; true } else { false })
                })));
                for (i, label) in ["Fade in starts", "Fade in ends", "Fade out starts", "Fade out ends"].into_iter().enumerate() {
                    form = form.child(self.time_field(label, times[i], cx, move |change, n| {
                        let Change::OpacityEnvelope { times, .. } = change else { return false };
                        if (i > 0 && n < times[i-1]) || (i < 3 && n > times[i+1]) { return false }
                        times[i] = n;
                        true
                    }));
                }
                form
            }
            Change::Transition { interval, exponent, target } => column().child(self.interval(*interval, cx))
                .child(field!("Acceleration", *exponent, "×", 2, (0.01,100.0), Change::Transition { exponent, .. } => *exponent))
                .child(self.transition_targets(target, cx)),
            Change::Highlight { mode, duration } => column()
                .child(self.selector("highlight-mode", "Highlight", *mode, vec![Choice::new(Highlight::Instant, "Instant"), Choice::new(Highlight::Sweep, "Sweep"), Choice::new(Highlight::Outline, "Outline"), Choice::new(Highlight::Offset, "Set start time")], cx,
                    |change, next| if let Change::Highlight { mode, .. } = change { *mode = next; true } else { false }))
                .child(field!("Duration / offset", *duration, "s", 2, (0.0,self.duration.max(*duration)), Change::Highlight { duration, .. } => *duration)),
        }
    }

    fn property_picker(&self, property: Property, cx: &Context<Editor>) -> Stateful<Div> {
        use Property::*;
        let properties = [
            Size,
            Spacing,
            FillColor,
            SecondaryColor,
            StrokeColor,
            ShadowColor,
            Opacity,
            FillOpacity,
            SecondaryOpacity,
            StrokeOpacity,
            ShadowOpacity,
            Outline,
            OutlineX,
            OutlineY,
            ShadowX,
            ShadowY,
            Blur,
            EdgeBlur,
            ScaleX,
            ScaleY,
            RotationX,
            RotationY,
            RotationZ,
            ShearX,
            ShearY,
        ];
        let choices = properties
            .into_iter()
            .chain((!properties.contains(&property)).then_some(property))
            .map(|property| Choice::new(property, property.label()))
            .collect();
        self.selector(
            "format-style-property",
            "Property",
            property,
            choices,
            cx,
            |change, next| match change {
                Change::Property { property, value } => {
                    if *property != next {
                        *property = next;
                        *value = next.default_value();
                    }
                    true
                }
                Change::ResetProperty(property) => {
                    *property = next;
                    true
                }
                _ => false,
            },
        )
    }

    fn interval(&self, interval: Option<[f64; 2]>, cx: &Context<Editor>) -> Div {
        let duration = self.duration;
        let address = self.address.clone();
        let mut row = div().flex().flex_col().gap(px(8.0)).child(button(
            "whole-cue-effect",
            "Use whole cue",
            interval.is_none(),
            cx.listener(move |editor, _, _, cx| {
                address.edit(editor, cx, |change| {
                    let interval = match change {
                        Change::Motion { interval, .. } | Change::Transition { interval, .. } => {
                            interval
                        }
                        _ => return false,
                    };
                    *interval = interval.is_none().then_some([0.0, duration]);
                    true
                });
            }),
            cx,
        ));
        if let Some([start, end]) = interval {
            let set = |index: usize| {
                move |change: &mut Change, n: f64| {
                    let interval = match change {
                        Change::Motion { interval, .. } | Change::Transition { interval, .. } => {
                            interval
                        }
                        _ => return false,
                    };
                    let Some(interval) = interval.as_mut() else {
                        return false;
                    };
                    if (index == 0 && n >= interval[1]) || (index == 1 && n <= interval[0]) {
                        return false;
                    }
                    interval[index] = n;
                    true
                }
            };
            row = row.child(
                value_field::row()
                    .child(self.time_field("Start in cue", start, cx, set(0)))
                    .child(self.time_field("End in cue", end, cx, set(1))),
            );
        }
        row
    }

    fn clip_edge(
        &self,
        name: &'static str,
        bounds: [f64; 4],
        index: usize,
        cx: &Context<Editor>,
    ) -> ValueField {
        self.number(
            name,
            bounds[index],
            "px",
            1,
            (-100000.0, 100000.0),
            cx,
            move |change, n| {
                let Change::RectangleClip { bounds, .. } = change else {
                    return false;
                };
                if (index < 2 && n > bounds[index + 2]) || (index >= 2 && n < bounds[index - 2]) {
                    return false;
                }
                bounds[index] = n;
                true
            },
        )
    }

    fn invert(&self, inverse: bool, cx: &Context<Editor>) -> impl IntoElement {
        self.toggle("Invert clip", inverse, cx, |change, next| match change {
            Change::RectangleClip { inverse, .. } => {
                *inverse = next;
                true
            }
            Change::Mask(mask) => {
                mask.inverse = next;
                true
            }
            _ => false,
        })
    }

    fn geometry(&self, path: &Geometry, cx: &mut Context<Editor>) -> Div {
        let address = self.address.clone();
        let points: Vec<_> = path
            .0
            .iter()
            .enumerate()
            .flat_map(|(segment, item)| {
                item.points
                    .iter()
                    .enumerate()
                    .map(move |(point, &coords)| ((segment, point), coords))
            })
            .collect();
        let Some((point, coords)) = points
            .iter()
            .find(|(point, _)| *point == self.point)
            .or_else(|| points.first())
            .copied()
        else {
            return div();
        };
        let cues = cx.entity().downgrade();
        let select = Selector::new(
            "choose-vector-point",
            "Point",
            cues,
            move |point, editor, _, cx| {
                editor.formatting_editor.point = Some((address.clone(), point));
                cx.notify();
            },
        )
        .group(
            "",
            points
                .iter()
                .enumerate()
                .map(|(i, (point, _))| Choice::new(*point, format!("Point {}", i + 1)))
                .collect(),
        )
        .selected(Some(point));
        let time = self.geometry_at;
        div().flex().flex_col().gap(px(6.0)).child(select).child(
            value_field::row().children(["Point X", "Point Y"].into_iter().enumerate().map(
                |(axis, label)| {
                    self.number(
                        label,
                        coords[axis],
                        "px",
                        2,
                        (-100_000.0, 100_000.0),
                        cx,
                        move |change, n| {
                            let set = |path: &mut Geometry| {
                                let Some(coord) = path
                                    .0
                                    .get_mut(point.0)
                                    .and_then(|segment| segment.points.get_mut(point.1))
                                else {
                                    return false;
                                };
                                coord[axis] = n;
                                true
                            };
                            match change {
                                Change::Mask(mask) => set(&mut mask.path),
                                Change::Graphic(shape) => {
                                    let mut path = shape.path_at(time).into_owned();
                                    if !set(&mut path) {
                                        return false;
                                    }
                                    shape.edit_path(time, path, !shape.keys.is_empty());
                                    true
                                }
                                _ => false,
                            }
                        },
                    )
                },
            )),
        )
    }

    fn transition_targets(&self, changes: &[Change], cx: &mut Context<Editor>) -> Div {
        let address = self.address.clone();
        let selected = self
            .target
            .filter(|&index| index < changes.len())
            .or_else(|| (!changes.is_empty()).then_some(0));
        let remove_button = |index, cx: &Context<Editor>| {
            let remove = self.address.target(index);
            icon_button(
                "remove-transition-target",
                "trash",
                IconLabel::None,
                false,
                cx.listener(move |editor, _, _, cx| editor.remove_format_change(&remove, cx)),
                cx,
            )
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(value_field::label("Transition targets", cx))
                    .when_some(selected.filter(|_| changes.len() == 1), |heading, index| {
                        heading.child(remove_button(index, cx))
                    }),
            )
            .child(
                Selector::new(
                    "add-transition-target",
                    "Add target",
                    cx.entity().downgrade(),
                    move |kind: Add, editor, _, cx| {
                        let canvas = [
                            f64::from(editor.document.project.width),
                            f64::from(editor.document.project.height),
                        ];
                        let Some(cue) = editor.cue() else { return };
                        let value = kind.make(cue, canvas, cue.local(editor.playback.time));
                        let mut selected = None;
                        address.edit(editor, cx, |change| {
                            let Change::Transition { target, .. } = change else {
                                return false;
                            };
                            selected = Some(target.len());
                            target.push(value);
                            true
                        });
                        if let Some(index) = selected {
                            editor.formatting_editor.target = Some((address.clone(), index));
                        }
                    },
                )
                .icon("plus")
                .group("", Add::choices(Add::TARGETS)),
            );
        if let Some(index) = selected {
            let address = self.address.clone();
            let child = self.child(index);
            panel = panel
                .when(changes.len() > 1, |panel| {
                    panel.child(
                        value_field::row()
                            .child(
                                Selector::new(
                                    "select-transition-target",
                                    "Target",
                                    cx.entity().downgrade(),
                                    move |index, editor, _, cx| {
                                        editor.formatting_editor.target =
                                            Some((address.clone(), index));
                                        cx.notify();
                                    },
                                )
                                .group(
                                    "",
                                    changes
                                        .iter()
                                        .enumerate()
                                        .map(|(i, change)| {
                                            let (label, glyph) = change_presentation(change);
                                            Choice::new(i, label).icon(glyph)
                                        })
                                        .collect(),
                                )
                                .selected(Some(index)),
                            )
                            .child(remove_button(index, cx)),
                    )
                })
                .child(child.view(&changes[index], cx));
        }
        panel
    }
}

#[derive(IntoElement)]
struct EffectColor {
    address: Address,
    color: u32,
    target: WeakEntity<Editor>,
}

struct ColorState {
    picker: Entity<crate::ui::color_input::ColorInput>,
    _events: Subscription,
}

impl RenderOnce for EffectColor {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use crate::ui::color_input::{ColorEvent, ColorInput};
        let state = window.use_keyed_state(self.address.key("effect-color"), cx, |window, cx| {
            let picker = cx.new(|cx| ColorInput::new(window, cx));
            let target = self.target.clone();
            let address = self.address.clone();
            let events = cx.subscribe_in(
                &picker,
                window,
                move |_: &mut ColorState, picker, event, window, cx| {
                    let Some(editor) = target.upgrade() else {
                        return;
                    };
                    let dragging = picker.read(cx).dragging();
                    editor.update(cx, |editor, cx| match *event {
                        ColorEvent::Opened if editor.playback.clock.is_some() => {
                            editor.toggle_play(window, cx)
                        }
                        ColorEvent::Opened => {}
                        ColorEvent::Changed(color) => {
                            editor.formatting_editor.dragging_color = dragging;
                            address.set_color(color, editor, cx);
                        }
                        ColorEvent::Released => {
                            editor.formatting_editor.dragging_color = false;
                            editor.finish_history();
                        }
                        ColorEvent::SampleRequested => {
                            if editor.playback.picture.is_some() {
                                editor.color_sample =
                                    Some(super::ColorSample::Effect(address.clone()));
                                picker.update(cx, |picker, cx| picker.close(window, cx));
                                editor.focus.focus(window);
                                cx.notify();
                            } else {
                                editor.status("Open a video to sample a color", cx);
                            }
                        }
                    });
                },
            );
            ColorState {
                picker,
                _events: events,
            }
        });
        let picker = state.read(cx).picker.clone();
        if picker.read(cx).value() != self.color {
            picker.update(cx, |picker, cx| picker.sync(self.color, window, cx));
        }
        div().child(picker)
    }
}
