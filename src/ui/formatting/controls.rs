use gpui::{prelude::*, *};

use crate::model::{Cue, Property, Track, Value, formatting::Change, vector::Geometry};

use super::Address;
use crate::ui::{
    Editor, IconLabel, button, icon_button,
    number_input::{FrameUnits, Length, NumberFormat},
    selector::{Choice, Selector},
    value_field::{self, ValueField},
};

pub(super) struct Controls<'a> {
    units: FrameUnits<'a>,
    address: Address,
    duration: f64,
    at: f64,
    point: (usize, usize),
    inline_key: Option<usize>,
    mask_operand: bool,
}

impl<'a> Controls<'a> {
    pub(super) fn new(address: Address, cue: &Cue, editor: &'a Editor) -> Self {
        let duration = cue.end - cue.start;
        let at = cue.local(editor.playback.time).clamp(0.0, duration);
        Self {
            units: editor.frame_units(),
            point: editor
                .formatting_editor
                .point
                .as_ref()
                .filter(|(owner, _)| *owner == address)
                .map_or((0, 0), |(_, point)| *point),
            inline_key: editor
                .formatting_editor
                .inline_key
                .as_ref()
                .filter(|(owner, _)| *owner == address)
                .map(|(_, index)| *index),
            mask_operand: address.mask_index(cue).is_some_and(|i| i > 0),
            address,
            duration,
            at,
        }
    }

    fn number(
        &self,
        name: &'static str,
        value: f64,
        format: NumberFormat,
        range: (f64, f64),
        cx: &Context<Editor>,
        write: impl Fn(&mut Change, f64) -> bool + 'static,
    ) -> ValueField {
        let address = self.address.clone();
        ValueField::number(
            address.key(name),
            name,
            value,
            format,
            cx,
            move |value, editor, _, cx| {
                (range.0..=range.1).contains(&value)
                    && address.edit(editor, cx, |change| write(change, value))
            },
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
        match change {
            Change::Wrapping(value) => column().child(
                self.selector(
                    "effect-wrapping",
                    "Wrapping",
                    *value,
                    ["Smart top", "Word", "Manual", "Smart bottom"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, label)| Choice::new(i as u8, label))
                        .collect(),
                    cx,
                    |change, new| {
                        if let Change::Wrapping(value) = change {
                            *value = new;
                            true
                        } else {
                            false
                        }
                    },
                ),
            ),
            Change::Origin(point) => column().child(value_field::row().children(
                ["X", "Y"].into_iter().enumerate().map(|(axis, name)| {
                    self.number(
                        name,
                        point[axis],
                        self.units.pixels(Length::Origin, axis),
                        dimension,
                        cx,
                        move |change, n| match change {
                            Change::Origin(point) => {
                                point[axis] = n;
                                true
                            }
                            _ => false,
                        },
                    )
                }),
            )),
            Change::RectangleClip { bounds, inverse } => column()
                .child(
                    value_field::row()
                        .child(self.clip_edge("Left", *bounds, 0, cx))
                        .child(self.clip_edge("Top", *bounds, 1, cx)),
                )
                .child(
                    value_field::row()
                        .child(self.clip_edge("Right", *bounds, 2, cx))
                        .child(self.clip_edge("Bottom", *bounds, 3, cx)),
                )
                .child(self.invert(*inverse, cx)),
            Change::Mask(mask) => column()
                .when(self.mask_operand, |column| {
                    column
                        .child(self.selector(
                            "mask-operation",
                            "Combine",
                            mask.operation,
                            super::mask_operations(),
                            cx,
                            |change, next| {
                                let Change::Mask(mask) = change else {
                                    return false;
                                };
                                mask.operation = next;
                                true
                            },
                        ))
                        .child(self.invert(mask.inverse, cx))
                })
                .child(self.path_controls(&mask.geometry, cx))
                .child(self.geometry(&mask.path_at(self.at), cx)),
            Change::Graphic(shape) => {
                use crate::model::vector::{Kind, Shape};
                let primitives = [Kind::Rectangle, Kind::Ellipse, Kind::Triangle];
                let keep_custom = (!primitives.contains(&shape.kind)).then_some(shape.kind);
                column()
                    .child(
                        self.selector(
                            "inline-shape-kind",
                            "Shape",
                            shape.kind,
                            primitives
                                .into_iter()
                                .chain(keep_custom)
                                .map(|kind| Choice::new(kind, kind.label()))
                                .collect(),
                            cx,
                            |change, next| {
                                let Change::Graphic(shape) = change else {
                                    return false;
                                };
                                if shape.kind == next {
                                    return true;
                                }
                                let reshape = |path: &mut Geometry| {
                                    let [min, max] = path.bounds();
                                    let width = (max[0] - min[0]).max(1.0);
                                    let height = (max[1] - min[1]).max(1.0);
                                    let mut replacement =
                                        Shape::primitive(next, width, height).geometry.path;
                                    replacement.map_points(|[x, y]| [x + min[0], y + min[1]]);
                                    *path = replacement;
                                };
                                reshape(&mut shape.path);
                                for key in std::sync::Arc::make_mut(&mut shape.keys) {
                                    reshape(&mut key.path);
                                }
                                shape.kind = next;
                                true
                            },
                        ),
                    )
                    .child(self.number(
                        "Baseline offset",
                        shape.baseline,
                        self.units.pixels(Length::Baseline, 1),
                        dimension,
                        cx,
                        |change, value| {
                            let Change::Graphic(shape) = change else {
                                return false;
                            };
                            shape.baseline = value;
                            true
                        },
                    ))
                    .child(self.path_controls(&shape.geometry, cx))
                    .child(self.geometry(&shape.path_at(self.at), cx))
            }
            Change::Animated { property, track } => {
                column().child(self.inline_keys(*property, track, cx))
            }
            _ => unreachable!("Only listed formatting changes have controls"),
        }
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
            self.units.pixels(Length::Clip, index % 2),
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
        let label = if self.mask_operand {
            "Invert this path"
        } else {
            "Invert clip"
        };
        self.toggle(label, inverse, cx, |change, next| match change {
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
        let time = self.at;
        div().flex().flex_col().gap(px(6.0)).child(select).child(
            value_field::row().children(["Point X", "Point Y"].into_iter().enumerate().map(
                |(axis, label)| {
                    self.number(
                        label,
                        coords[axis],
                        self.units.pixels(Length::Point, axis),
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
                                op @ (Change::Mask(_) | Change::Graphic(_)) => {
                                    let shape = op.path_mut().unwrap();
                                    let mut path = shape.path_at(time).into_owned();
                                    if !set(&mut path) {
                                        return false;
                                    }
                                    shape.edit_path(time, path);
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

    fn path_controls(
        &self,
        path: &crate::model::vector::AnimatedPath,
        cx: &mut Context<Editor>,
    ) -> Div {
        let at = self.at;
        let address = self.address.clone();
        let keyed = path.key_at(at).is_some();
        let mut panel = div().flex().flex_col().gap(px(6.0)).child(icon_button(
            "toggle-geometry",
            if keyed { "keyframe-filled" } else { "keyframe" },
            IconLabel::Text(if keyed {
                "Remove path key"
            } else {
                "Add path key"
            }),
            keyed,
            cx.listener(move |editor, _, _, cx| {
                address.edit(editor, cx, |change| {
                    let Some(path) = change.path_mut() else {
                        return false;
                    };
                    if let Some(index) = path.key_at(at) {
                        path.remove_key(index);
                    } else {
                        path.add_key(at);
                    }
                    true
                });
            }),
            cx,
        ));
        if path.keys.len() > 1 {
            let i = path
                .keys
                .partition_point(|k| k.at <= at)
                .saturating_sub(1)
                .min(path.keys.len() - 2);
            let address = self.address.clone();
            panel = panel.child(super::curve_control(
                "geometry-easing",
                path.keys[i].curve,
                address.cue,
                cx,
                move |cue| {
                    let (list, j) = address.list(cue)?;
                    let path = list.get_mut(j)?.path_mut()?;
                    Some(&mut std::sync::Arc::make_mut(&mut path.keys).get_mut(i)?.curve)
                },
            ));
        }
        panel
    }

    fn inline_keys(&self, property: Property, track: &Track, cx: &mut Context<Editor>) -> Div {
        let index = self
            .inline_key
            .filter(|&i| i < track.keys.len())
            .unwrap_or_default();
        let address = self.address.clone();
        let at = self.at;
        let mut form = div().flex().flex_col().gap(px(8.0)).child(icon_button(
            "add-inline-key",
            "plus",
            IconLabel::Text("Key at playhead"),
            false,
            cx.listener(move |editor, _, _, cx| {
                let mut selected = None;
                address.edit(editor, cx, |change| {
                    let Change::Animated { track, .. } = change else {
                        return false;
                    };
                    selected = Some(track.insert_sample(at));
                    true
                });
                if let Some(i) = selected {
                    editor.select_inline_key(address.clone(), i);
                }
            }),
            cx,
        ));
        let Some(key) = track.keys.get(index) else {
            return form;
        };
        let address = self.address.clone();
        let remove = address.clone();
        let select = Selector::new(
            "inline-key",
            "Keyframe",
            cx.entity().downgrade(),
            move |index: usize, editor, window, cx| {
                let Some(cue) = editor.cue() else { return };
                let Some(Change::Animated { track, .. }) = address.get(cue) else {
                    return;
                };
                let Some(key) = track.keys.get(index) else {
                    return;
                };
                let time = cue.start + key.at;
                editor.select_inline_key(address.clone(), index);
                editor.seek(time, window, cx);
                cx.notify();
            },
        )
        .group(
            "",
            track
                .keys
                .iter()
                .enumerate()
                .map(|(i, k)| Choice::new(i, format!("Key {} · {:.3} s", i + 1, k.at)))
                .collect(),
        )
        .selected(Some(index));
        form = form
            .child(
                value_field::row()
                    .child(select)
                    .when(track.keys.len() > 1, |row| {
                        row.child(icon_button(
                            "delete-inline-key",
                            "trash",
                            IconLabel::Hint("Delete keyframe"),
                            false,
                            cx.listener(move |editor, _, _, cx| {
                                remove.edit(editor, cx, |change| {
                                    let Change::Animated { track, .. } = change else {
                                        return false;
                                    };
                                    if index >= track.keys.len() || track.keys.len() < 2 {
                                        return false;
                                    }
                                    track.remove_key(index);
                                    true
                                });
                            }),
                            cx,
                        ))
                    }),
            )
            .child(self.number(
                "Time in cue",
                key.at,
                NumberFormat::fixed("s", 3, 0.01),
                (0.0, self.duration.max(key.at)),
                cx,
                move |change, time| {
                    let Change::Animated { track, .. } = change else {
                        return false;
                    };
                    if index >= track.keys.len()
                        || (index > 0 && track.keys[index - 1].at >= time)
                        || track.keys.get(index + 1).is_some_and(|k| k.at <= time)
                    {
                        return false;
                    }
                    let old = track.keys[index].clone();
                    track.keys[index].retime(time);
                    if !crate::model::channels::valid(&track.keys, 3) {
                        track.keys[index] = old;
                        return false;
                    }
                    true
                },
            ));
        if index + 1 < track.keys.len() {
            let address = self.address.clone();
            form = form.child(super::curve_control(
                "inline-easing",
                key.curve,
                address.cue,
                cx,
                move |cue| {
                    let (list, j) = address.list(cue)?;
                    let Change::Animated { track, .. } = list.get_mut(j)? else {
                        return None;
                    };
                    Some(&mut track.keys.get_mut(index)?.curve)
                },
            ));
        }
        let value = key.value;
        if property.is_color() {
            let [r, g, b] = value.rgb();
            form.child(EffectColor {
                id: self.address.key(&format!("inline-color-{index}")),
                source: super::ColorSample::Inline(self.address.clone(), index),
                color: u32::from_be_bytes([0, r, g, b]),
                target: cx.entity().downgrade(),
            })
        } else {
            form.child(self.number(
                "Value",
                value.scalar(),
                self.units.property(property),
                property.limits(),
                cx,
                move |change, v| {
                    let Change::Animated { track, .. } = change else {
                        return false;
                    };
                    if index >= track.keys.len() {
                        return false;
                    }
                    track.set_key_value(index, Value::Scalar(v));
                    true
                },
            ))
        }
    }
}

#[derive(IntoElement)]
pub(super) struct EffectColor {
    pub(super) id: SharedString,
    pub(super) source: super::ColorSample,
    pub(super) color: u32,
    pub(super) target: WeakEntity<Editor>,
}

struct ColorState {
    picker: Entity<crate::ui::color_input::ColorInput>,
    _events: Subscription,
}

impl RenderOnce for EffectColor {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use crate::ui::color_input::{ColorEvent, ColorInput};
        let state = window.use_keyed_state(self.id, cx, |window, cx| {
            let picker = cx.new(|cx| ColorInput::new(window, cx));
            let target = self.target.clone();
            let source = self.source;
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
                            source.set(color, editor, window, cx);
                        }
                        ColorEvent::Released => {
                            editor.formatting_editor.dragging_color = false;
                            editor.finish_history();
                        }
                        ColorEvent::SampleRequested => {
                            if editor.playback.picture.is_some() {
                                editor.color_sample = Some(source.clone());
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
