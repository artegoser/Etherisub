use crate::model::channels::Composite;
use std::{borrow::Cow, collections::BTreeSet, sync::Arc};

use gpui::*;

use crate::model::{
    Cue, Keyframe, Property, Track, Value, formatting::Change, vector::AnimatedPath,
};
use crate::ui::drawing::{
    diamond, label, line, offset, pixel_line, selection_fill, text_run, time_fill,
};
use crate::ui::theme::{Palette, palette};
use crate::ui::{Editor, formatting::Address};
use crate::ui::{
    MONO,
    number_input::{Length, NumberFormat},
};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::ui) enum Channel {
    #[default]
    Default,
    Color(usize),
    Point(usize, usize),
}

impl Channel {
    fn axis(self) -> Option<usize> {
        if let Self::Point(i, a) = self {
            Some(i * 2 + a)
        } else {
            None
        }
    }
    pub(in crate::ui) fn color(self) -> usize {
        if let Self::Color(i) = self { i } else { 0 }
    }
    fn value(self, value: Value) -> f64 {
        match value {
            Value::Rgb(c) => c[self.color()],
            Value::Scalar(v) => v,
        }
    }
    fn coordinate(self, path: &crate::model::vector::Geometry) -> Option<f64> {
        let Self::Point(i, axis) = self else {
            return None;
        };
        Some(path.points().nth(i)?[axis])
    }
}

fn progress(a: f64, b: f64, value: f64) -> Option<f64> {
    ((b - a).abs() > 1e-8).then(|| (value - a) / (b - a))
}

// Split a device pixel at key times so even a held color covers only its
// fraction of the column. RGB channels can have independent key times.
fn swatch_sampler(track: &Track) -> impl Fn(f64, f64) -> [u8; 3] + '_ {
    let mut times = Vec::with_capacity(track.keys.len());
    for key in &track.keys {
        times.push(key.at);
        times.extend(key.channels.iter().map(|channel| channel.at));
    }
    times.sort_unstable_by(f64::total_cmp);
    times.dedup();
    move |start, end| {
        let mut left = start;
        let mut color = [0.; 3];
        let first = times.partition_point(|&t| t <= start);
        for &right in times[first..]
            .iter()
            .take_while(|&&t| t < end)
            .chain([&end])
        {
            let sample = track.sample((left + right) * 0.5).rgb();
            for (sum, channel) in color.iter_mut().zip(sample) {
                *sum += f64::from(channel) * (right - left);
            }
            left = right;
        }
        color.map(|sum| (sum / (end - start)).round() as u8)
    }
}

use super::{Axis, CURVE_LABEL_HEIGHT, TimelineDrag, selection::KeyId};

#[derive(Clone, Copy)]
pub(in crate::ui) struct Range {
    pub(super) min: f64,
    pub(super) max: f64,
}

impl Range {
    fn from_project(cue: &Cue, property: Option<Property>, keys: &[Keyframe]) -> Self {
        if property.is_some_and(Property::is_color) {
            return Self {
                min: -20.,
                max: 275.,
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

    pub(super) fn graph_format(&self, target: &Target) -> NumberFormat {
        let units = self.frame_units();
        match target {
            Target::Cue(p) => return units.property(*p),
            Target::Inline(address) => {
                if let Some(Change::Animated { property, .. }) =
                    self.cue().and_then(|cue| address.get(cue))
                {
                    return units.property(*property);
                }
            }
            Target::Shape => {}
        }
        match self.graph_channel {
            Channel::Point(_, axis) => units.pixels(Length::Point, axis),
            _ => NumberFormat::percent(),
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

    pub(super) fn move_key(self, index: usize, time: f64, value: f64, channel: Channel) {
        match self {
            Self::Values(p, track) => {
                if let Value::Rgb(mut rgb) = track.keys[index].value {
                    let key = &mut track.keys[index];
                    let (_, curve) = key.channel(channel.color());
                    key.set_channel(channel.color(), time, curve);
                    rgb[channel.color()] = value.clamp(0., 255.);
                    track.set_key_value(index, Value::Rgb(rgb));
                } else {
                    track.keys[index].at = time;
                    track.set_key_value(index, Value::Scalar(p.clamp(value)));
                }
            }
            Self::Geometry(path) => {
                if let Some(axis) = channel.axis() {
                    let key = &mut Arc::make_mut(&mut path.keys)[index];
                    let (_, curve) = key.channel(axis);
                    key.set_channel(axis, time, curve);
                } else {
                    let old = path.keys[index].clone();
                    path.retime_key(index, time);
                    if !path.valid() {
                        Arc::make_mut(&mut path.keys)[index] = old;
                    }
                }
                if let Channel::Point(i, axis) = channel
                    && let Some(point) = Arc::make_mut(&mut path.keys)[index]
                        .path
                        .0
                        .iter_mut()
                        .flat_map(|s| &mut s.points)
                        .nth(i)
                {
                    point[axis] = value;
                }
            }
        }
    }

    pub(super) fn move_handle(
        self,
        index: usize,
        incoming: bool,
        at: f64,
        value: f64,
        channel: Channel,
    ) -> Option<()> {
        match self {
            Self::Geometry(path) => {
                let count = path.keys.len().checked_sub(1)?;
                let b = path.keys.get(index + 1)?;
                let a = path.keys.get(index)?;
                if let Some(axis) = channel.axis() {
                    let (start, mut curve) = a.channel(axis);
                    let end = b.channel(axis).0;
                    let y = progress(
                        channel.coordinate(&a.path)?,
                        channel.coordinate(&b.path)?,
                        value,
                    )?;
                    curve.set_handle(incoming, [(at - start) / (end - start), y]);
                    Arc::make_mut(&mut path.keys)[index].set_channel(axis, start, curve);
                } else {
                    let x = (at - a.at) / (b.at - a.at);
                    let y = value * count as f64 - index as f64;
                    Arc::make_mut(&mut path.keys)[index]
                        .curve
                        .set_handle(incoming, [x, y]);
                }
            }
            Self::Values(property, track) => {
                let [a, b] = track.keys.get(index..=index + 1)? else {
                    return None;
                };
                let x = (at - a.at) / (b.at - a.at);
                if property.is_color() {
                    let y = progress(channel.value(a.value), channel.value(b.value), value)?;
                    let (start, mut curve) = a.channel(channel.color());
                    let end = b.channel(channel.color()).0;
                    curve.set_handle(incoming, [(at - start) / (end - start), y]);
                    track.keys[index].set_channel(channel.color(), start, curve);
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

fn path_keys(path: &AnimatedPath, channel: Channel) -> Vec<Keyframe> {
    let count = path.keys.len().saturating_sub(1).max(1) as f64;
    path.keys
        .iter()
        .enumerate()
        .map(|(i, k)| Keyframe {
            at: channel.axis().map_or(k.at, |i| k.channel(i).0),
            channels: vec![],
            value: Value::Scalar(channel.coordinate(&k.path).unwrap_or(i as f64 / count)),
            curve: channel.axis().map_or(k.curve, |i| k.channel(i).1),
        })
        .collect()
}

pub(super) struct Graph<'a> {
    cue: &'a Cue,
    pub(super) property: Option<Property>,
    pub(super) inline: bool,
    label: SharedString,
    channel: Channel,
    color_track: Option<&'a Track>,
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
        channel: Channel,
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
                Some(Change::Graphic(shape)) => (
                    None,
                    "Drawing progress",
                    Cow::Owned(path_keys(shape, channel)),
                ),
                Some(Change::Mask(mask)) => {
                    (None, "Mask progress", Cow::Owned(path_keys(mask, channel)))
                }
                _ => (None, "Text range", Cow::Borrowed(&[])),
            },
            Target::Shape => (
                None,
                "Path progress",
                Cow::Owned(
                    cue.shape
                        .as_ref()
                        .map_or_else(Vec::new, |s| path_keys(s, channel)),
                ),
            ),
        };
        let color_track = if property.is_some_and(Property::is_color) {
            match target {
                Target::Cue(p) => cue.tracks.get(p),
                Target::Inline(a) => match a.get(cue) {
                    Some(Change::Animated { track, .. }) => Some(track),
                    _ => None,
                },
                _ => None,
            }
        } else {
            None
        };
        let keys = if color_track.is_some_and(Track::has_channels) {
            Cow::Owned(
                keys.iter()
                    .map(|k| {
                        let mut key = k.clone();
                        (key.at, key.curve) = k.channel(channel.color());
                        key
                    })
                    .collect(),
            )
        } else {
            keys
        };
        let label = match (property, channel) {
            (Some(p), _) if p.is_color() => {
                format!("{} · {}", label, ["R", "G", "B"][channel.color()]).into()
            }
            (None, Channel::Point(i, axis)) => {
                format!("Point {} · {}", i + 1, ["X", "Y"][axis]).into()
            }
            _ => SharedString::from(label),
        };
        let range = match drag {
            Some(TimelineDrag::Key { range, .. } | TimelineDrag::Handle { range, .. }) => range,
            _ => view.unwrap_or_else(|| Range::from_project(cue, property, &keys)),
        };
        Self {
            cue,
            property,
            inline,
            color_track,
            channel,
            label,
            keys,
            range,
            selected,
        }
    }

    fn value(&self, index: usize) -> f64 {
        self.channel.value(self.keys[index].value)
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
                let shared = self.property.is_none_or(Property::is_color);
                (!shared || (self.value(*index) - self.value(*index + 1)).abs() > 1e-8)
                    && !self.keys[*index].curve.hold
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
            selection_fill(
                window,
                Bounds::new(
                    point(from, axis.y(axis.graph_top())),
                    size(
                        to - from,
                        (axis.bounds.bottom() - axis.y(axis.graph_top())).max(px(0.0)),
                    ),
                ),
                px(0.),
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
                    self.channel
                        .value(self.cue.value(self.property.unwrap(), time))
                } else {
                    self.property.map_or(0., |p| self.cue.sample(p, time))
                },
            );
            if to > from {
                line(window, point(from, y), point(to, y), p.accent, 1.0);
            }
            return;
        }
        if let Some(track) = self.color_track.filter(|_| to > from) {
            let sample = swatch_sampler(track);
            let scale = window.scale_factor();
            let first = (f32::from(from) * scale).floor() as i32;
            let end = (f32::from(to) * scale).ceil() as i32;
            for column in first..end {
                let x = px(column as f32 / scale).max(from);
                let next = px((column + 1) as f32 / scale).min(to);
                let [r, g, b] = sample(
                    axis.time(x) - self.cue.start,
                    axis.time(next) - self.cue.start,
                );
                let width = next - x;
                time_fill(
                    window,
                    Bounds::new(point(x, axis.y(axis.graph_top() + 2.)), size(width, px(7.))),
                    rgb(u32::from_be_bytes([0, r, g, b])),
                );
            }
        }
        let first = self.point(axis, 0);
        let last = self.point(axis, self.keys.len() - 1);
        if first.x > from {
            line(window, point(from, first.y), first, p.accent, 1.6);
        }
        if last.x < to {
            line(window, last, point(to, last.y), p.accent, 1.6);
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
            selection_fill(
                window,
                Bounds::new(offset(at, -3.5, -3.5), size(px(7.0), px(7.0))),
                px(0.),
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

    pub(super) fn paint_scale(
        &self,
        axis: Axis,
        format: NumberFormat,
        window: &mut Window,
        cx: &mut App,
    ) {
        let p = palette(cx);
        let x = axis.bounds.left() + px(13.0);
        label(
            window,
            cx,
            point(x, axis.y(axis.graph_top() + 5.0)),
            self.label.clone(),
            11.0,
            p.text,
            false,
        );
        for value in self.range.guides() {
            let text = format!("{}{}", format.format(value), format.unit);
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
    use super::{Address, AnimatedPath, Arc, Change, Channel, Cue, Graph, Property, Target, Value};
    use crate::model::{
        formatting::FormatChange,
        vector::{Geometry, Mask},
    };

    #[test]
    fn held_swatch_colors_move_at_fractional_pixel_steps() {
        let mut cue = Cue::new(1, 0., 2., "ab");
        let track = cue.track_mut(Property::FillColor);
        track.set_key(0., Value::Rgb([255., 0., 0.]));
        track.set_key(1., Value::Rgb([0., 0., 255.]));
        track.keys[0].curve.hold = true;
        let sample = super::swatch_sampler(track);
        for phase in 0..=16 {
            let fraction = f64::from(phase) / 16.;
            let left = 1. - fraction / 64.;
            assert_eq!(
                sample(left, left + 1. / 64.),
                [
                    (fraction * 255.).round() as u8,
                    0,
                    ((1. - fraction) * 255.).round() as u8,
                ]
            );
        }
    }

    #[test]
    fn color_channel_keys_follow_values_and_keep_other_channels() {
        let mut cue = Cue::new(1, 0., 2., "ab");
        let p = Property::FillColor;
        let t = cue.track_mut(p);
        t.set_key(0., Value::Rgb([11., 20., 30.]));
        t.set_key(2., Value::Rgb([11., 80., 30.]));
        let target = Target::Cue(p);
        let green = Channel::Color(1);
        target
            .editable(&mut cue)
            .unwrap()
            .move_handle(0, false, 0.5, 50., green)
            .unwrap();
        let graph = Graph::new(&cue, &target, None, None, None, green);
        assert_eq!((graph.value(0), graph.value(1)), (20., 80.));
        assert_eq!(graph.keys[0].curve.out, [0.25, 0.5]);
        target
            .editable(&mut cue)
            .unwrap()
            .move_key(0, 0., 64., green);
        assert_eq!(cue.color(p, 0.), [11, 64, 30]);
        target
            .editable(&mut cue)
            .unwrap()
            .move_key(1, 1., 80., green);
        assert_eq!(cue.tracks[&p].keys[1].at, 2.);
        let red = Graph::new(&cue, &target, None, None, None, Channel::Color(0));
        assert_eq!(red.keys[1].at, 2.);
        assert_eq!(red.keys[0].curve, Default::default());
        assert_eq!(cue.color(p, 1.), [11, 80, 30]);
        let mut p = crate::model::Project {
            cues: vec![cue],
            ..Default::default()
        };
        p.validate().unwrap();
        let bytes = serde_json::to_vec(&p).unwrap();
        p = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(p.cues[0].color(Property::FillColor, 1.), [11, 80, 30]);
    }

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
            changes: vec![Change::Mask(Mask::new(path, false))],
        });
        let target = Target::Inline(Address::root(&cue, 0, 0));
        target
            .editable(&mut cue)
            .unwrap()
            .move_handle(1, false, 1.25, 0.875, Channel::Default)
            .unwrap();
        let graph = Graph::new(&cue, &target, Some(1), None, None, Channel::Default);
        assert_eq!(graph.keys[1].curve.out, [0.25, 0.75]);
        assert_eq!(graph.keys[1].value, Value::Scalar(0.5));
        assert_eq!(graph.keys[0].curve, Default::default());
        let Some(Change::Mask(mask)) = Address::root(&cue, 0, 0).get(&cue) else {
            panic!()
        };
        assert_eq!(mask.keys[2].path.points().next(), Some([20., 0.]));
        assert!(mask.path_at(1.5).points().next().unwrap()[0] > 10.);
        let x = Channel::Point(0, 0);
        target.editable(&mut cue).unwrap().move_key(2, 2., 18., x);
        let graph = Graph::new(&cue, &target, None, None, None, x);
        assert_eq!(graph.value(2), 18.);
        let y = Channel::Point(0, 1);
        let graph = Graph::new(&cue, &target, None, None, None, y);
        assert_eq!(graph.value(2), 0.);
        target.editable(&mut cue).unwrap().move_key(2, 1.5, 18., x);
        let Some(Change::Mask(mask)) = Address::root(&cue, 0, 0).get(&cue) else {
            panic!()
        };
        assert_eq!(mask.path_at(1.5).points().next().unwrap()[0], 18.);
        assert_eq!(mask.keys[2].at, 2.);
        assert!(mask.valid());
    }

    #[test]
    fn editing_text_keys_never_changes_the_cue_track() {
        let mut cue = Cue::new(1, 0., 2., "ab");
        let p = Property::Size;
        let track = cue.track_mut(p);
        track.set_key(0., Value::Scalar(10.));
        track.set_key(2., Value::Scalar(30.));
        let original = track.clone();
        let inline = original.clone();
        cue.layout.formatting.push(FormatChange {
            character: 1,
            changes: vec![Change::Animated {
                property: p,
                track: inline,
            }],
        });
        let target = Target::Inline(Address::root(&cue, 0, 0));
        assert_eq!(target.editable(&mut cue).unwrap().insert(1.), Some(1));
        target
            .editable(&mut cue)
            .unwrap()
            .move_key(1, 1.25, 26., Channel::Default);
        let graph = Graph::new(&cue, &target, Some(1), None, None, Channel::Default);
        assert_eq!(graph.keys[1].at, 1.25);
        assert_eq!(graph.keys[1].value, Value::Scalar(26.));
        assert_eq!(cue.tracks[&p], original);
    }
}
