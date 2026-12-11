use std::collections::BTreeSet;

use gpui::*;

use crate::model::{Cue, Keyframe, Property};
use crate::ui::MONO;
use crate::ui::drawing::{diamond, fill_rect, label, line, offset, pixel_line, text_run};
use crate::ui::theme::{Palette, palette};

use super::{Axis, CURVE_LABEL_HEIGHT, TimelineDrag, selection::KeyId};

#[derive(Clone, Copy)]
pub(in crate::ui) struct Range {
    pub(super) min: f64,
    pub(super) max: f64,
}

impl Range {
    fn from_project(cue: &Cue, property: Property, keys: &[Keyframe]) -> Self {
        if property.is_color() {
            let (min, max) =
                keys.iter()
                    .enumerate()
                    .fold((0.0_f64, 1.0_f64), |(mut min, mut max), (i, key)| {
                        for value in [key.curve.out[1], key.curve.incoming[1]] {
                            let value = if i % 2 == 0 { value } else { 1.0 - value };
                            min = min.min(value);
                            max = max.max(value);
                        }
                        (min, max)
                    });
            let pad = (max - min) * 0.15;
            return Self {
                min: min - pad,
                max: max + pad,
            };
        }
        let base = keys
            .first()
            .map_or_else(|| cue.sample(property, cue.start), |key| key.value.scalar());
        let (mut min, mut max) = keys
            .iter()
            .map(|key| key.value.scalar())
            .fold((base, base), |(min, max), value| {
                (min.min(value), max.max(value))
            });
        for pair in keys.windows(2) {
            let a = pair[0].value.scalar();
            let b = pair[1].value.scalar();
            for value in pair[0].curve.control_values(a, b) {
                min = min.min(value);
                max = max.max(value);
            }
        }
        let padding = ((max - min) * 0.16).max(if property.is_percent() { 0.04 } else { 2.0 });
        Self {
            min: min - padding,
            max: max + padding,
        }
    }

    pub(super) fn y(self, axis: Axis, value: f64) -> Pixels {
        let top = axis.y(axis.graph_top() + CURVE_LABEL_HEIGHT);
        let height = (axis.bounds.bottom() - px(12.0) - top).max(px(1.0));
        top + height * ((self.max - value) / (self.max - self.min)) as f32
    }

    pub(super) fn value(self, axis: Axis, y: Pixels) -> f64 {
        let a = self.y(axis, self.min);
        let b = self.y(axis, self.max);
        self.max - f64::from(f32::from(y - b) / f32::from(a - b)) * (self.max - self.min)
    }

    fn guides(self) -> [f64; 3] {
        [self.max, self.min + (self.max - self.min) / 2.0, self.min]
    }
}

pub(super) struct Graph<'a> {
    cue: &'a Cue,
    pub(super) property: Property,
    pub(super) keys: &'a [Keyframe],
    pub(super) range: Range,
    selected: Option<usize>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(
        cue: &'a Cue,
        property: Property,
        selected: Option<usize>,
        drag: Option<TimelineDrag>,
        view: Option<Range>,
    ) -> Self {
        let keys = cue
            .tracks
            .get(&property)
            .map_or(&[][..], |track| track.keys.as_slice());
        let range = match drag {
            Some(TimelineDrag::Key { range, .. } | TimelineDrag::Handle { range, .. }) => range,
            _ => view.unwrap_or_else(|| Range::from_project(cue, property, keys)),
        };
        Self {
            cue,
            property,
            keys,
            range,
            selected,
        }
    }

    fn value(&self, index: usize) -> f64 {
        if self.property.is_color() {
            (index % 2) as f64
        } else {
            self.keys[index].value.scalar()
        }
    }

    pub(super) fn point(&self, axis: Axis, key: usize) -> Point<Pixels> {
        point(
            axis.x(self.cue.start + self.keys[key].at),
            self.range.y(axis, self.value(key)),
        )
    }

    pub(super) fn handle(&self, axis: Axis, index: usize, incoming: bool) -> Point<Pixels> {
        let start = &self.keys[index];
        let end = &self.keys[index + 1];
        let curve = if incoming {
            start.curve.incoming
        } else {
            start.curve.out
        };
        let at = self.cue.start + start.at + (end.at - start.at) * curve[0];
        let a = self.value(index);
        let b = self.value(index + 1);
        let value = start.curve.control_values(a, b)[usize::from(incoming)];
        point(axis.x(at), self.range.y(axis, value))
    }

    pub(super) fn handles(&self) -> impl Iterator<Item = (usize, bool)> + '_ {
        (0..self.keys.len().saturating_sub(1))
            .filter(|index| {
                !self.keys[*index].curve.hold
                    && self
                        .selected
                        .is_some_and(|key| *index == key || *index + 1 == key)
            })
            .flat_map(|index| [(index, false), (index, true)])
    }

    pub(super) fn paint(
        &self,
        axis: Axis,
        time: f64,
        selected: &BTreeSet<KeyId>,
        window: &mut Window,
        p: Palette,
    ) {
        let from = axis.x(self.cue.start).max(axis.start_x());
        let to = axis.x(self.cue.end).min(axis.end_x());
        if to > from {
            fill_rect(
                window,
                Bounds::new(
                    point(from, axis.y(axis.graph_top())),
                    size(
                        to - from,
                        (axis.bounds.bottom() - axis.y(axis.graph_top())).max(px(0.0)),
                    ),
                ),
                rgb(p.cue()),
            );
        }
        for value in self.range.guides() {
            let y = self.range.y(axis, value);
            pixel_line(
                window,
                point(axis.start_x(), y),
                point(axis.end_x(), y),
                p.line,
                1.0,
            );
        }
        if self.keys.is_empty() {
            let y = self.range.y(
                axis,
                if self.property.is_color() {
                    0.5
                } else {
                    self.cue.sample(self.property, time)
                },
            );
            if to > from {
                pixel_line(window, point(from, y), point(to, y), p.accent, 1.0);
            }
            return;
        }
        let first = self.point(axis, 0);
        let last = self.point(axis, self.keys.len() - 1);
        if first.x > from {
            pixel_line(window, point(from, first.y), first, p.accent, 1.6);
        }
        if last.x < to {
            pixel_line(window, last, point(to, last.y), p.accent, 1.6);
        }
        for index in 0..self.keys.len() - 1 {
            let left = self.point(axis, index);
            let right = self.point(axis, index + 1);
            if right.x < axis.start_x() || left.x > axis.end_x() {
                continue;
            }
            let mut path = PathBuilder::stroke(px(1.6));
            path.move_to(left);
            if self.keys[index].curve.hold {
                path.line_to(point(right.x, left.y));
                path.line_to(right);
            } else {
                path.cubic_bezier_to(
                    right,
                    self.handle(axis, index, false),
                    self.handle(axis, index, true),
                );
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(p.accent));
            }
        }
        for (index, incoming) in self.handles() {
            let at = self.handle(axis, index, incoming);
            line(
                window,
                self.point(axis, index + usize::from(incoming)),
                at,
                p.cue_outline(),
                1.0,
            );
            fill_rect(
                window,
                Bounds::new(offset(at, -3.5, -3.5), size(px(7.0), px(7.0))),
                rgb(p.accent),
            );
        }
        for (index, key) in self.keys.iter().enumerate() {
            let at = self.point(axis, index);
            if at.x >= axis.start_x() && at.x <= axis.end_x() {
                diamond(
                    window,
                    at,
                    6.0,
                    if self.selected == Some(index)
                        || selected.contains(&KeyId {
                            property: Some(self.property),
                            index,
                        })
                    {
                        p.playhead
                    } else {
                        p.accent
                    },
                );
                if self.property.is_color() {
                    let [r, g, b] = key.value.rgb();
                    diamond(window, at, 3.5, u32::from_be_bytes([0, r, g, b]));
                }
            }
        }
    }

    pub(super) fn paint_scale(&self, axis: Axis, window: &mut Window, cx: &mut App) {
        let p = palette(cx);
        let x = axis.bounds.left() + px(13.0);
        label(
            window,
            cx,
            point(x, axis.y(axis.graph_top() + 5.0)),
            self.property.label(),
            11.0,
            p.text,
            false,
        );
        for value in self.range.guides() {
            let text = if self.property.is_percent() || self.property.is_color() {
                format!("{:.1}%", value * 100.0)
            } else {
                format!("{value:.1}")
            };
            let text: SharedString = text.into();
            let run = text_run(text.len(), font(MONO), rgb(p.muted).into());
            let shape = window
                .text_system()
                .shape_line(text, px(10.0), &[run], None);
            let y = self.range.y(axis, value);
            let _ = shape.paint(
                point(axis.start_x() - shape.width - px(13.0), y - px(7.0)),
                px(14.0),
                window,
                cx,
            );
            pixel_line(
                window,
                point(axis.start_x() - px(5.0), y),
                point(axis.start_x(), y),
                p.line,
                1.0,
            );
        }
    }
}
