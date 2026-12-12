use std::{borrow::Cow, collections::BTreeSet, sync::Arc};

use gpui::*;

use crate::model::{
    Cue, Keyframe, Property, Track, Value, formatting::Change, vector::AnimatedPath,
};
use crate::ui::MONO;
use crate::ui::drawing::{diamond, fill_rect, label, line, offset, pixel_line, text_run};
use crate::ui::theme::{Palette, palette};
use crate::ui::{Editor, formatting::Address};

use super::{Axis, CURVE_LABEL_HEIGHT, TimelineDrag, selection::KeyId};

#[derive(Clone, Copy)]
pub(in crate::ui) struct Range {
    pub(super) min: f64,
    pub(super) max: f64,
}

impl Range {
    fn from_project(cue: &Cue, property: Option<Property>, keys: &[Keyframe]) -> Self {
        if property.is_some_and(Property::is_color) {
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
        let base = keys.first().map_or_else(
            || property.map_or(0., |p| cue.sample(p, cue.start)),
            |key| key.value.scalar(),
        );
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
        let padding = ((max - min) * 0.16).max(if property.is_none_or(Property::is_percent) {
            0.04
        } else {
            2.0
        });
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Cue(Property),
    Inline(Address),
    Shape,
}

impl Editor {
    // Graph edits preserve the selected indices, including the shape lane.
    pub(super) fn note_graph_change(&mut self, cx: &mut Context<Self>) {
        let selection = std::mem::take(&mut self.timeline_selection.keys);
        self.note_change(cx);
        self.timeline_selection.keys = selection;
    }

    pub(super) fn graph_target(&self) -> Target {
        if let Some((address, _)) = &self.formatting_editor.inline_key {
            Target::Inline(address.clone())
        } else if self
            .timeline_selection
            .keys
            .iter()
            .any(|k| k.property.is_none())
            && self.key.is_none()
        {
            Target::Shape
        } else {
            Target::Cue(self.property)
        }
    }

    pub(super) fn selected_graph_key(&self, playhead: bool) -> Option<usize> {
        if self.timeline_selection.keys.len() > 1 {
            return None;
        }
        match self.graph_target() {
            Target::Cue(_) => self.graph_key(playhead),
            Target::Inline(_) => self.formatting_editor.inline_key.as_ref().map(|(_, i)| *i),
            Target::Shape => self.timeline_selection.keys.first().map(|k| k.index),
        }
    }
}

pub(super) enum Editable<'a> {
    Values(Property, &'a mut Track),
    Geometry(&'a mut AnimatedPath),
}

impl Target {
    pub(super) fn editable<'a>(&self, cue: &'a mut Cue) -> Option<Editable<'a>> {
        match self {
            Self::Cue(p) => Some(Editable::Values(*p, cue.tracks.get_mut(p)?)),
            Self::Shape => Some(Editable::Geometry(&mut cue.shape.as_mut()?.geometry)),
            Self::Inline(address) => {
                let (list, j) = address.list(cue)?;
                match list.get_mut(j)? {
                    Change::Animated { property, track } => {
                        Some(Editable::Values(*property, track))
                    }
                    change => change.path_mut().map(Editable::Geometry),
                }
            }
        }
    }
}

impl Editable<'_> {
    pub(super) fn insert(self, at: f64) -> Option<usize> {
        match self {
            Self::Values(_, track) => Some(track.insert_sample(at)),
            Self::Geometry(path) => {
                path.add_key(at);
                path.key_at(at)
            }
        }
    }

    pub(super) fn move_key(self, index: usize, time: f64, value: f64) {
        match self {
            Self::Values(p, track) => {
                track.keys[index].at = time;
                if !p.is_color() {
                    let display = p.clamp(value + track.offset);
                    track.set_key_value(index, Value::Scalar(display - track.offset));
                }
            }
            Self::Geometry(path) => path.retime_key(index, time),
        }
    }

    pub(super) fn move_handle(
        self,
        index: usize,
        incoming: bool,
        at: f64,
        value: f64,
    ) -> Option<()> {
        match self {
            Self::Geometry(path) => {
                let count = path.keys.len().checked_sub(1)?;
                let b = path.keys.get(index + 1)?.at;
                let a = &mut Arc::make_mut(&mut path.keys)[index];
                let x = (at - a.at) / (b - a.at);
                a.curve
                    .set_handle(incoming, [x, value * count as f64 - index as f64]);
            }
            Self::Values(property, track) => {
                let [a, b] = track.keys.get(index..=index + 1)? else {
                    return None;
                };
                let x = (at - a.at) / (b.at - a.at);
                if property.is_color() {
                    let y = if index.is_multiple_of(2) {
                        value
                    } else {
                        1.0 - value
                    };
                    track.keys[index].curve.set_handle(incoming, [x, y]);
                } else {
                    let (a, b) = (a.value.scalar(), b.value.scalar());
                    let curve = &mut track.keys[index].curve;
                    curve.anchor_handles(a, b);
                    let handle = usize::from(incoming);
                    curve.tangents.as_mut()?[handle] = value - [a, b][handle];
                    let y = if incoming {
                        curve.incoming[1]
                    } else {
                        curve.out[1]
                    };
                    curve.set_handle(incoming, [x, y]);
                }
            }
        }
        Some(())
    }
}

// Geometry has no scalar value. Each segment spans an equal share of the
// progress axis, so its vertical handles edit interpolation without moving points.
fn progress_keys(path: &AnimatedPath) -> Vec<Keyframe> {
    let count = path.keys.len().saturating_sub(1).max(1) as f64;
    path.keys
        .iter()
        .enumerate()
        .map(|(i, k)| Keyframe {
            at: k.at,
            value: Value::Scalar(i as f64 / count),
            curve: k.curve,
        })
        .collect()
}

pub(super) struct Graph<'a> {
    cue: &'a Cue,
    pub(super) property: Option<Property>,
    pub(super) inline: bool,
    label: &'static str,
    pub(super) keys: Cow<'a, [Keyframe]>,
    pub(super) range: Range,
    selected: Option<usize>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(
        cue: &'a Cue,
        target: &Target,
        selected: Option<usize>,
        drag: Option<TimelineDrag>,
        view: Option<Range>,
    ) -> Self {
        let inline = matches!(target, Target::Inline(_));
        let (property, label, keys): (_, _, Cow<'_, [Keyframe]>) = match target {
            Target::Cue(p) => (
                Some(*p),
                p.label(),
                Cow::Borrowed(
                    cue.tracks
                        .get(p)
                        .map_or(&[][..], |track| track.keys.as_slice()),
                ),
            ),
            Target::Inline(address) => match address.get(cue) {
                Some(Change::Animated { property, track }) => (
                    Some(*property),
                    property.label(),
                    Cow::Borrowed(&track.keys),
                ),
                Some(Change::Graphic(shape)) => {
                    (None, "Drawing progress", Cow::Owned(progress_keys(shape)))
                }
                Some(Change::Mask(mask)) => {
                    (None, "Mask progress", Cow::Owned(progress_keys(mask)))
                }
                _ => (None, "Text range", Cow::Borrowed(&[])),
            },
            Target::Shape => (
                None,
                "Path progress",
                Cow::Owned(
                    cue.shape
                        .as_ref()
                        .map_or_else(Vec::new, |s| progress_keys(s)),
                ),
            ),
        };
        let range = match drag {
            Some(TimelineDrag::Key { range, .. } | TimelineDrag::Handle { range, .. }) => range,
            _ => view.unwrap_or_else(|| Range::from_project(cue, property, &keys)),
        };
        Self {
            cue,
            property,
            inline,
            label,
            keys,
            range,
            selected,
        }
    }

    fn value(&self, index: usize) -> f64 {
        if self.property.is_some_and(Property::is_color) {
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
                if self.property.is_some_and(Property::is_color) {
                    0.5
                } else {
                    self.property.map_or(0., |p| self.cue.sample(p, time))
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
                        || !self.inline
                            && selected.contains(&KeyId {
                                property: self.property,
                                index,
                            })
                    {
                        p.playhead
                    } else {
                        p.accent
                    },
                );
                if self.property.is_some_and(Property::is_color) {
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
            self.label,
            11.0,
            p.text,
            false,
        );
        for value in self.range.guides() {
            let text = if self.property.is_none_or(Property::is_percent)
                || self.property.is_some_and(Property::is_color)
            {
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

#[cfg(test)]
mod tests {
    use super::{Address, AnimatedPath, Arc, Change, Cue, Graph, Property, Target, Value};
    use crate::model::{
        formatting::FormatChange,
        vector::{Geometry, Mask},
    };

    #[test]
    fn mask_handles_scale_with_the_selected_segment_and_leave_points_intact() {
        let mut path = AnimatedPath::from(Geometry::polygon(&[[0., 0.], [8., 0.], [0., 10.]]));
        for at in [0., 1., 2.] {
            path.add_key(at);
        }
        Arc::make_mut(&mut path.keys)[2]
            .path
            .map_points(|[x, y]| [x + 20., y]);
        let mut cue = Cue::new(1, 0., 2., "ab");
        cue.layout.formatting.push(FormatChange {
            character: 0,
            changes: vec![Change::Mask(Mask {
                geometry: path,
                inverse: false,
            })],
        });
        let target = Target::Inline(Address::root(1, 0, 0));
        target
            .editable(&mut cue)
            .unwrap()
            .move_handle(1, false, 1.25, 0.875)
            .unwrap();
        let graph = Graph::new(&cue, &target, Some(1), None, None);
        assert_eq!(graph.keys[1].curve.out, [0.25, 0.75]);
        assert_eq!(graph.keys[1].value, Value::Scalar(0.5));
        assert_eq!(graph.keys[0].curve, Default::default());
        let Some(Change::Mask(mask)) = Address::root(1, 0, 0).get(&cue) else {
            panic!()
        };
        assert_eq!(mask.keys[2].path.points().next(), Some([20., 0.]));
        assert!(mask.path_at(1.5).points().next().unwrap()[0] > 10.);
    }

    #[test]
    fn editing_text_keys_never_changes_the_cue_track() {
        let mut cue = Cue::new(1, 0., 2., "ab");
        let p = Property::Size;
        let track = cue.track_mut(p);
        track.set_key(0., Value::Scalar(10.));
        track.set_key(2., Value::Scalar(30.));
        let original = track.clone();
        let mut inline = original.clone();
        inline.offset = 5.;
        cue.layout.formatting.push(FormatChange {
            character: 1,
            changes: vec![Change::Animated {
                property: p,
                track: inline,
            }],
        });
        let target = Target::Inline(Address::root(1, 0, 0));
        assert_eq!(target.editable(&mut cue).unwrap().insert(1.), Some(1));
        target.editable(&mut cue).unwrap().move_key(1, 1.25, 26.);
        let graph = Graph::new(&cue, &target, Some(1), None, None);
        assert_eq!(graph.keys[1].at, 1.25);
        assert_eq!(graph.keys[1].value, Value::Scalar(26.));
        assert_eq!(cue.tracks[&p], original);
    }
}
