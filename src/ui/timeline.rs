mod motion;
mod selection;

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub(super) use motion::DragMotion;
pub(super) use selection::Selection;
use selection::{Area, DragTarget, GroupDrag, KeyId, Marquee, clip_hits, key_hits, key_points};

use gpui::{prelude::*, *};

use super::drawing::{
    contains, diamond, fill_rect, label, line, offset, pixel_line, snap_bounds, snap_pixel,
    text_run,
};
use super::scrolling::THUMB_TARGET;
use super::theme::{Palette, mix, palette, radii};
use super::{Editor, IconLabel, MONO, Tab, icon_button};
use crate::model::vector::PathKeyframe;
use crate::model::{Cue, FrameGrid, Keyframe, Project, Property, Track, Value};

pub(super) const GUTTER: f32 = 126.0;
pub(super) const RULER_HEIGHT: f32 = 30.0;
const RULER_LABEL_HEIGHT: f32 = 16.0;
const SCROLLBAR: f32 = THUMB_TARGET;
const MIN_GRAPH_HEIGHT: f32 = 250.0;
const CURVE_GAP: f32 = 8.0;
const CURVE_LABEL_HEIGHT: f32 = 24.0;
const LANE: f32 = 21.0;
const KEY_LANE: f32 = 18.0;
const LAYER_NAME_SIZE: f32 = 11.0;
const LAYER_NAME_LINE: f32 = LAYER_NAME_SIZE + 4.0;
const CUE_RANGE_HOLD: Duration = Duration::from_millis(200);
const CLIP_SNAP_DISTANCE: f64 = 14.0;
const DETAIL_PIXELS_PER_SECOND: f64 = 10.0;
const MIN_EDITABLE_CLIP_WIDTH: Pixels = px(30.0);

pub(super) fn gutter_controls() -> Div {
    div()
        .w(px(GUTTER))
        .h_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(3.0))
}

fn key_lanes_top(lane: f32, cue_lanes: usize) -> f32 {
    lane * cue_lanes as f32 + 7.0
}

fn timeline_height(
    visible: Pixels,
    selected: bool,
    lane: f32,
    cue_lanes: usize,
    key_lanes: usize,
) -> Pixels {
    let graph_height = if selected {
        CURVE_GAP + MIN_GRAPH_HEIGHT
    } else {
        0.0
    };
    visible.max(px(key_lanes_top(lane, cue_lanes)
        + KEY_LANE * key_lanes as f32
        + graph_height))
}

fn animated_tracks(cue: &Cue) -> impl Iterator<Item = (Property, &Track)> {
    cue.tracks
        .iter()
        .filter(|(_, track)| !track.keys.is_empty())
        .map(|(&property, track)| (property, track))
}

fn path_keys(cue: &Cue) -> &[PathKeyframe] {
    cue.shape
        .as_ref()
        .map_or(&[], |shape| shape.keys.as_slice())
}

fn cue_key_lanes(cue: &Cue) -> usize {
    animated_tracks(cue).count() + usize::from(!path_keys(cue).is_empty())
}

#[derive(Clone, Copy, PartialEq)]
pub struct View {
    pub start: f64,
    pub span: f64,
}

impl Default for View {
    fn default() -> Self {
        Self {
            start: 0.0,
            span: 10.0,
        }
    }
}

impl View {
    pub fn end(self) -> f64 {
        self.start + self.span
    }

    pub fn fit(&mut self, duration: f64) {
        self.start = 0.0;
        self.span = (duration * 1.02).max(10.0);
    }

    pub fn zoom(&mut self, factor: f64, anchor: f64) {
        let anchor = anchor.clamp(self.start, self.end());
        let fraction = (anchor - self.start) / self.span;
        self.span = (self.span * factor).clamp(0.25, 172_800.0);
        self.start = (anchor - self.span * fraction).max(0.0);
    }

    pub fn follow_playhead(&mut self, time: f64) {
        // Scroll only by the overflow past the right-hand margin.
        let minimum = (time - self.span * 0.85).max(0.0);
        self.start = self.start.clamp(minimum, time.max(0.0));
    }
}

#[derive(Clone, Copy)]
pub(super) struct Axis {
    pub view: View,
    pub bounds: Bounds<Pixels>,
    lane: f32,
    cue_lanes: usize,
    key_lanes: usize,
}

#[derive(Clone, Copy)]
enum WheelShortcut {
    Zoom,
    Time,
    Tracks,
}

impl WheelShortcut {
    fn for_modifiers(modifiers: Modifiers) -> Option<Self> {
        match (
            modifiers.control || modifiers.platform,
            modifiers.shift,
            modifiers.alt,
        ) {
            (true, false, false) => Some(Self::Zoom),
            (false, true, false) => Some(Self::Time),
            (false, false, true) => Some(Self::Tracks),
            _ => None,
        }
    }
}

fn wheel_axis(delta: Point<Pixels>) -> Pixels {
    // X11 exposes Shift + vertical wheel as a horizontal delta.
    if delta.y == px(0.0) { delta.x } else { delta.y }
}

#[derive(Clone, Copy)]
struct TickScale {
    seconds: f64,
    divisions: i64,
}

impl TickScale {
    fn new(axis: Axis) -> Self {
        let target = axis.view.span * 68.0 / axis.width();
        let unit = 10.0_f64.powf(target.log10().floor());
        let (step, divisions) = [(1.0, 5), (2.0, 4), (2.5, 5), (5.0, 5), (10.0, 5)]
            .into_iter()
            .find(|(step, _)| step * unit >= target)
            .unwrap_or((10.0, 5));
        Self {
            seconds: step * unit,
            divisions,
        }
    }

    fn ticks(self, view: View) -> impl Iterator<Item = (f64, bool)> {
        let step = self.seconds / self.divisions as f64;
        let first = (view.start / step - 1e-8).ceil() as i64;
        let last = (view.end() / step + 1e-8).floor() as i64;
        (first..=last)
            .map(move |index| (index as f64 * step, index.rem_euclid(self.divisions) == 0))
    }

    fn label(self, time: f64) -> SharedString {
        let precision = (0..=3)
            .find(|&digits| {
                let scaled = self.seconds * 10.0_f64.powi(digits);
                (scaled - scaled.round()).abs() < 1e-8
            })
            .unwrap_or(3) as usize;
        let resolution = 10_u64.pow(precision as u32);
        let ticks = (time * resolution as f64).round() as u64;
        let (minutes, seconds) = (ticks / (60 * resolution), ticks % (60 * resolution));
        if minutes != 0 {
            let seconds = seconds as f64 / resolution as f64;
            let width = if precision == 0 { 2 } else { 3 + precision };
            format!("{minutes:02}:{seconds:0width$.precision$}").into()
        } else {
            format!("{time:.precision$}s").into()
        }
    }
}

impl Axis {
    pub(super) fn new(view: View, bounds: Bounds<Pixels>) -> Self {
        Self {
            view,
            bounds,
            lane: LANE,
            cue_lanes: 1,
            key_lanes: 0,
        }
    }

    fn with_lanes(mut self, lane: f32, cue_lanes: usize, key_lanes: usize) -> Self {
        self.lane = lane;
        self.cue_lanes = cue_lanes;
        self.key_lanes = key_lanes;
        self
    }

    fn graph_top(self) -> f32 {
        self.key_lane_top(self.key_lanes) + CURVE_GAP
    }

    fn key_lane_top(self, index: usize) -> f32 {
        key_lanes_top(self.lane, self.cue_lanes) + KEY_LANE * index as f32
    }

    fn cue_lane_at(self, y: Pixels) -> Option<usize> {
        let row = f32::from(y - self.bounds.top()) / self.lane;
        (row >= 0.0 && row < self.cue_lanes as f32).then_some(row as usize)
    }

    fn key_lane_at(self, y: Pixels) -> Option<usize> {
        let offset = f32::from(y - self.y(self.key_lane_top(0)));
        (offset >= 0.0 && y < self.y(self.key_lane_top(self.key_lanes)))
            .then_some((offset / KEY_LANE) as usize)
    }

    pub(super) fn width(self) -> f64 {
        f64::from(f32::from(self.bounds.size.width - px(GUTTER + SCROLLBAR))).max(1.0)
    }

    pub(super) fn start_x(self) -> Pixels {
        self.bounds.origin.x + px(GUTTER)
    }

    pub(super) fn end_x(self) -> Pixels {
        self.start_x() + px(self.width() as f32)
    }

    pub(super) fn x(self, time: f64) -> Pixels {
        self.start_x() + px(((time - self.view.start) / self.view.span * self.width()) as f32)
    }

    pub(super) fn time(self, x: Pixels) -> f64 {
        self.view.start + f64::from(f32::from(x - self.start_x())) / self.width() * self.view.span
    }

    pub(super) fn y(self, y: f32) -> Pixels {
        self.bounds.origin.y + px(y)
    }

    pub(super) fn audio_rect(self) -> Bounds<Pixels> {
        Bounds::new(
            point(self.start_x(), self.bounds.top()),
            size(px(self.width() as f32), self.bounds.size.height),
        )
    }

    pub(super) fn shows_cue_overview(self) -> bool {
        self.width() / self.view.span < DETAIL_PIXELS_PER_SECOND
    }

    fn overview_column_duration(self) -> f64 {
        4.0 * self.view.span / self.width()
    }

    pub(super) fn cue_paint_view(self) -> View {
        if !self.shows_cue_overview() {
            return self.view;
        }
        let padding = self.overview_column_duration();
        View {
            start: self.view.start - padding,
            span: self.view.span + 2.0 * padding,
        }
    }
}

pub(super) fn paint_cue_overview(
    axis: Axis,
    intervals: impl Iterator<Item = (f64, f64)>,
    y: Pixels,
    height: Pixels,
    color: impl Into<Hsla>,
    window: &mut Window,
) {
    let mut path = PathBuilder::fill();
    for (left, right) in cue_columns(axis, intervals) {
        path.move_to(point(left, y));
        path.line_to(point(right, y));
        path.line_to(point(right, y + height));
        path.line_to(point(left, y + height));
        path.close();
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color.into());
    }
}

fn cue_columns(axis: Axis, intervals: impl Iterator<Item = (f64, f64)>) -> Vec<(Pixels, Pixels)> {
    let mut columns: Vec<(f64, f64)> = Vec::new();
    let duration = axis.overview_column_duration();
    // Keep bucket boundaries fixed on the media timeline as the viewport moves.
    for (a, b) in intervals {
        let left = (a / duration).floor();
        let right = (b / duration).ceil().max(left + 1.0);
        if let Some(previous) = columns.last_mut()
            && left <= previous.1
        {
            previous.1 = previous.1.max(right);
        } else {
            columns.push((left, right));
        }
    }
    columns
        .into_iter()
        .filter_map(|(left, right)| {
            let left = axis.x(left * duration).max(axis.start_x());
            let right = axis.x(right * duration).min(axis.end_x());
            (left < right).then_some((left, right))
        })
        .collect()
}

#[derive(Clone)]
struct Clip {
    id: u64,
    start: f64,
    end: f64,
    text: String,
    lane: usize,
    vector: bool,
}

impl Clip {
    fn new(cue: &Cue, lane: usize) -> Self {
        Self {
            id: cue.id,
            start: cue.start,
            end: cue.end,
            text: crate::formats::ass::drawing::display_text(cue)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned(),
            vector: crate::formats::ass::drawing::is_drawing(cue),
            lane,
        }
    }
}

fn clips(project: &Project, layers: &[i32], view: View) -> Vec<Clip> {
    cues_in_view(project, view)
        .into_iter()
        .filter_map(|cue| {
            let lane = layers.binary_search_by(|probe| cue.layer.cmp(probe)).ok()?;
            Some(Clip::new(cue, lane))
        })
        .collect()
}

pub(super) fn cues_in_view(project: &Project, view: View) -> Vec<&Cue> {
    let end = view.end();
    let mut cues: Vec<_> = project
        .cues
        .iter()
        .filter(|cue| cue.end > view.start && cue.start < end)
        .collect();
    cues.sort_unstable_by(|a, b| a.start.total_cmp(&b.start).then(a.id.cmp(&b.id)));
    cues
}

fn clip_bounds(axis: Axis, clip: &Clip) -> Bounds<Pixels> {
    clip_bounds_at(axis, clip, clip.lane as f32)
}

fn editable_clip_bounds(axis: Axis, clip: &Clip) -> Option<Bounds<Pixels>> {
    let bounds = clip_bounds(axis, clip);
    (!axis.shows_cue_overview() && bounds.size.width >= MIN_EDITABLE_CLIP_WIDTH).then_some(bounds)
}

fn clip_bounds_at(axis: Axis, clip: &Clip, row: f32) -> Bounds<Pixels> {
    let x = axis.x(clip.start).max(axis.start_x());
    let end = axis.x(clip.end).min(axis.end_x());
    let y = axis.y(3.0 + row * axis.lane);
    Bounds::new(
        point(x, y),
        size((end - x).max(px(2.0)), px(axis.lane - 3.0)),
    )
}

fn trim_handles(
    axis: Axis,
    clip: &Clip,
    bounds: Bounds<Pixels>,
) -> impl Iterator<Item = (i8, Bounds<Pixels>)> {
    let width = (bounds.size.width / 3.0).min(px(10.0));
    [
        (-1, clip.start, bounds.left()),
        (1, clip.end, bounds.right() - width),
    ]
    .into_iter()
    .filter(move |&(_, time, _)| (axis.view.start..=axis.view.end()).contains(&time))
    .map(move |(edge, _, x)| {
        (
            edge,
            Bounds::new(point(x, bounds.top()), size(width, bounds.size.height)),
        )
    })
}

#[derive(Clone, Copy)]
pub(super) struct Range {
    min: f64,
    max: f64,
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

    fn y(self, axis: Axis, value: f64) -> Pixels {
        let top = axis.y(axis.graph_top() + CURVE_LABEL_HEIGHT);
        let height = (axis.bounds.bottom() - px(12.0) - top).max(px(1.0));
        top + height * ((self.max - value) / (self.max - self.min)) as f32
    }

    fn value(self, axis: Axis, y: Pixels) -> f64 {
        let a = self.y(axis, self.min);
        let b = self.y(axis, self.max);
        self.max - f64::from(f32::from(y - b) / f32::from(a - b)) * (self.max - self.min)
    }

    fn guides(self) -> [f64; 3] {
        [self.max, self.min + (self.max - self.min) / 2.0, self.min]
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum RangePane {
    Audio,
    Timeline,
}

#[derive(Clone, Copy)]
pub(super) struct CueRangeDrag {
    pub pane: RangePane,
    axis: Axis,
    origin: Pixels,
    start: f64,
    end: f64,
    layer: i32,
    jump_to: Option<(u64, Instant)>,
}

impl CueRangeDrag {
    fn update(&mut self, x: Pixels, project: &Project, now: Instant) {
        let drawing = match self.jump_to {
            Some((_, pressed)) => now.duration_since(pressed) >= CUE_RANGE_HOLD,
            None => (x - self.origin).abs() >= px(4.0),
        };
        self.end = if drawing {
            project.snap(
                self.axis
                    .time(x.clamp(self.axis.start_x(), self.axis.end_x())),
            )
        } else {
            self.start
        };
    }

    pub fn paint(self, axis: Axis, top: Pixels, bottom: Pixels, window: &mut Window, p: Palette) {
        if self.start == self.end {
            return;
        }
        let left = snap_pixel(window, axis.x(self.start.min(self.end)));
        let right = snap_pixel(window, axis.x(self.start.max(self.end)));
        fill_rect(
            window,
            Bounds::from_corners(point(left, top), point(right, bottom)),
            rgba((p.playhead << 8) | 0x40),
        );
        for x in [left, right] {
            pixel_line(window, point(x, top), point(x, bottom), p.playhead, 1.0);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NewLayer {
    Above,
    Below,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct ClipPlacement {
    start: f64,
    end: f64,
    layer: i32,
    allowed: bool,
    swap_cue: Option<u64>,
    new_layer: Option<NewLayer>,
    snap: Option<f64>,
}

impl ClipPlacement {
    fn retime(
        &mut self,
        project: &Project,
        axis: Axis,
        id: u64,
        edge: i8,
        raw_delta: f64,
        snap: bool,
    ) {
        let (start, end) = (self.start, self.end);
        (self.start, self.end) = if project.frames.starts().is_empty() {
            let interval = 1.0 / project.fps;
            let min_length = interval.min(end - start);
            let delta = (raw_delta / interval).round() * interval;
            match edge {
                -1 => ((start + delta).clamp(0.0, end - min_length), end),
                1 => (start, (end + delta).max(start + min_length)),
                _ => {
                    let next_start = (start + delta).max(0.0);
                    (next_start, end + (next_start - start))
                }
            }
        } else {
            let first = project.frame(start);
            let last = project.frame(end).max(first.saturating_add(1));
            let from = project.frame(project.snap(start + raw_delta));
            let to = project.frame(project.snap(end + raw_delta));
            let (first, last) = match edge {
                -1 => (from.min(last - 1), last),
                1 => (first, to.max(first.saturating_add(1))),
                _ => (from, from.saturating_add(last - first)),
            };
            (project.frame_time(first), project.frame_time(last))
        };
        // Compare unsnapped pointer positions so nearby edges remain reachable.
        if snap && raw_delta.abs() > 1e-8 {
            self.snap_to_edges(
                project,
                axis,
                id,
                edge,
                [start + raw_delta, end + raw_delta],
            );
        }
        if edge == 0
            && let Some(other) = project.cue_layer_swap(id, self.layer, self.start, self.end)
        {
            if project.cue_layer_swap(id, self.layer, start, end) == Some(other) {
                (self.start, self.end) = (start, end);
            }
            self.allowed = true;
            self.swap_cue = Some(other);
            return;
        }
        self.allowed = project.can_place_cue(id, self.layer, self.start, self.end);
    }

    fn snap_to_edges(&mut self, project: &Project, axis: Axis, id: u64, edge: i8, raw: [f64; 2]) {
        let tolerance = (CLIP_SNAP_DISTANCE * axis.view.span / axis.width()).min(0.5);
        let length = self.end - self.start;
        let frame_length = project
            .frame(self.end)
            .saturating_sub(project.frame(self.start));
        let indexed = !project.frames.starts().is_empty();
        let mut closest = tolerance;
        for cue in project.cues.iter().filter(|cue| cue.id != id) {
            for mut time in [cue.start, cue.end] {
                if indexed {
                    time = project.snap(time);
                }
                if !(axis.view.start..=axis.view.end()).contains(&time) {
                    continue;
                }
                for (left, position) in [(true, raw[0]), (false, raw[1])] {
                    if (left && edge > 0) || (!left && edge < 0) {
                        continue;
                    }
                    let distance = (position - time).abs();
                    if distance >= closest {
                        continue;
                    }
                    let (start, end) = match edge {
                        -1 => (time, self.end),
                        1 => (self.start, time),
                        _ if indexed => {
                            let frame = project.frame(time);
                            if left {
                                (time, project.frame_time(frame.saturating_add(frame_length)))
                            } else if let Some(first) = frame.checked_sub(frame_length) {
                                (project.frame_time(first), time)
                            } else {
                                continue;
                            }
                        }
                        _ if left => (time, time + length),
                        _ => (time - length, time),
                    };
                    if start >= 0.0
                        && end > start
                        && project.can_place_cue(id, self.layer, start, end)
                    {
                        closest = distance;
                        self.snap = Some(time);
                        (self.start, self.end) = (start, end);
                    }
                }
            }
        }
    }
}

fn retime_key(
    project: &Project,
    cue: &Cue,
    at: f64,
    previous: Option<f64>,
    next: Option<f64>,
    separation: f64,
) -> Option<f64> {
    if project.frames.starts().is_empty() {
        let first = previous.map_or(cue.start, |time| cue.start + time + separation);
        let last = next.map_or(cue.end, |time| cue.end.min(cue.start + time - separation));
        return (first <= last).then(|| project.snap(at).clamp(first, last));
    }
    let first = previous.map_or_else(
        || project.frame(cue.start),
        |time| project.frame(cue.start + time).saturating_add(1),
    );
    let last = project.frame(cue.end);
    let last = next.map_or(last, |time| {
        last.min(project.frame(cue.start + time).saturating_sub(1))
    });
    project.snap_between(at, first, last)
}

#[derive(Clone, Copy)]
pub(super) enum TimelineDrag {
    Scrub(MouseButton),
    Pan {
        button: MouseButton,
        origin: Point<Pixels>,
        time: f64,
        tracks: Pixels,
    },
    Clip {
        id: u64,
        start: f64,
        end: f64,
        mouse_at: f64,
        edge: i8,
        layer: i32,
        press_y: Pixels,
        draft: Option<ClipPlacement>,
    },
    Layer {
        from: i32,
        to: i32,
        press: Pixels,
    },
    Key {
        index: usize,
        range: Range,
        press: Option<Point<Pixels>>,
    },
    Group(GroupDrag),
    Marquee(Marquee),
    Handle {
        index: usize,
        incoming: bool,
        range: Range,
    },
}

impl TimelineDrag {
    fn button(self) -> MouseButton {
        match self {
            Self::Scrub(button) | Self::Pan { button, .. } => button,
            _ => MouseButton::Left,
        }
    }
}

struct Graph<'a> {
    cue: &'a Cue,
    property: Property,
    keys: &'a [Keyframe],
    range: Range,
    selected: Option<usize>,
}

impl<'a> Graph<'a> {
    fn new(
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

    fn point(&self, axis: Axis, key: usize) -> Point<Pixels> {
        point(
            axis.x(self.cue.start + self.keys[key].at),
            self.range.y(axis, self.value(key)),
        )
    }

    fn handle(&self, axis: Axis, index: usize, incoming: bool) -> Point<Pixels> {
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

    fn handles(&self) -> impl Iterator<Item = (usize, bool)> + '_ {
        (0..self.keys.len().saturating_sub(1))
            .filter(|index| {
                self.selected
                    .is_some_and(|key| *index == key || *index + 1 == key)
            })
            .flat_map(|index| [(index, false), (index, true)])
    }

    fn paint(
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
            path.cubic_bezier_to(
                right,
                self.handle(axis, index, false),
                self.handle(axis, index, true),
            );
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

    fn paint_scale(&self, axis: Axis, window: &mut Window, cx: &mut App) {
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

fn vector_color(p: Palette) -> u32 {
    mix(p.panel, 0x9b58bb, 35)
}

fn paint_trim_handle(
    window: &mut Window,
    handle: Bounds<Pixels>,
    edge: i8,
    radius: Pixels,
    color: u32,
) {
    let width = px(3.0).min(handle.size.width / 2.0);
    let inset = width / 2.0;
    let (x, direction) = if edge < 0 {
        (handle.left() + inset, 1.0)
    } else {
        (handle.right() - inset, -1.0)
    };
    let top = handle.top() + inset;
    let bottom = handle.bottom() - inset;
    let cap = handle.size.width - width;
    let turn = radius.max(px(2.0)).min(cap).min(handle.size.height / 3.0);
    let mut path = PathBuilder::stroke(width);
    path.move_to(point(x + cap * direction, bottom));
    path.line_to(point(x + turn * direction, bottom));
    path.curve_to(point(x, bottom - turn), point(x, bottom));
    path.line_to(point(x, top + turn));
    path.curve_to(point(x + turn * direction, top), point(x, top));
    path.line_to(point(x + cap * direction, top));
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(color));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipStyle {
    Normal,
    Selected,
    Trim,
    Blocked,
}

fn cue_rect(
    window: &mut Window,
    cx: &mut App,
    axis: Axis,
    bounds: Bounds<Pixels>,
    clip: &Clip,
    style: ClipStyle,
) {
    let selected = style != ClipStyle::Normal;
    let p = palette(cx);
    let bounds = snap_bounds(window, bounds);
    let radius = radii(cx).control / 2.0;
    if clip.vector && !selected {
        window.paint_quad(fill(bounds, rgb(vector_color(p))).corner_radii(radius));
    } else {
        window.paint_quad(quad(
            bounds,
            radius,
            rgb(match style {
                ClipStyle::Blocked => p.danger_bg(),
                ClipStyle::Selected | ClipStyle::Trim => p.accent,
                ClipStyle::Normal => p.cue(),
            }),
            px(1.0),
            rgb(match style {
                ClipStyle::Blocked => p.danger,
                ClipStyle::Selected | ClipStyle::Trim => p.on_accent,
                ClipStyle::Normal => p.cue_outline(),
            }),
            BorderStyle::Solid,
        ));
    }
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        if style == ClipStyle::Trim {
            for (edge, handle) in trim_handles(axis, clip, bounds) {
                paint_trim_handle(window, handle, edge, radius, p.on_accent);
            }
        }
        if bounds.size.width < px(17.0) || bounds.size.height < px(10.0) {
            return;
        }
        let at = point(bounds.left() + px(10.0), bounds.center().y);
        let label_color = if selected { p.on_accent } else { p.text };
        if clip.vector {
            diamond(window, at, 4.0, label_color);
        } else {
            let color = if selected { p.on_accent } else { p.muted };
            pixel_line(
                window,
                offset(at, -3.0, -3.0),
                offset(at, 3.0, -3.0),
                color,
                1.0,
            );
            pixel_line(
                window,
                offset(at, 0.0, -3.0),
                offset(at, 0.0, 3.0),
                color,
                1.0,
            );
        }
        if bounds.size.width >= px(30.0) {
            let text = if clip.text.is_empty() {
                format!("Cue {}", clip.id)
            } else {
                clip.text.clone()
            };
            label(
                window,
                cx,
                point(bounds.left() + px(20.0), bounds.center().y - px(7.5)),
                text,
                10.5,
                label_color,
                selected,
            );
        }
    });
}

fn layer_name_bounds(header: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(header.left() + px(10.0), header.center().y - px(8.0)),
        size(header.size.width - px(34.0), px(LAYER_NAME_LINE)),
    )
}

fn paint_layer_header(
    window: &mut Window,
    cx: &mut App,
    bounds: Bounds<Pixels>,
    name: &str,
    active: bool,
    p: Palette,
) {
    if active {
        fill_rect(window, bounds, rgb(p.selected()));
    }
    let at = point(bounds.right() - px(13.0), bounds.center().y);
    let color = if active { p.accent_text() } else { p.muted };
    for y in [-3.0, 0.0, 3.0] {
        pixel_line(window, offset(at, -4.0, y), offset(at, 4.0, y), color, 1.0);
    }
    if name.is_empty() {
        return;
    }
    let title = layer_name_bounds(bounds);
    window.with_content_mask(
        Some(ContentMask {
            bounds: title.intersect(&bounds),
        }),
        |window| {
            label(
                window,
                cx,
                title.origin,
                name.to_owned(),
                LAYER_NAME_SIZE,
                if active { p.accent_text() } else { p.text },
                false,
            );
        },
    );
}

fn visible_frame_ticks(axis: Axis, frames: &FrameGrid, fps: f64) -> Option<&[f64]> {
    let starts = frames.starts();
    if starts.is_empty() || axis.width() / (axis.view.span * fps) < 8.0 {
        return None;
    }
    let first = starts.partition_point(|&time| time < axis.view.start);
    let last = starts.partition_point(|&time| time <= axis.view.end());
    Some(&starts[first..last])
}

fn ruler(axis: Axis, frames: &FrameGrid, fps: f64, window: &mut Window, cx: &mut App) {
    let p = palette(cx);
    let detailed = visible_frame_ticks(axis, frames, fps);
    let scale = if detailed.is_some() {
        TickScale {
            seconds: 0.001,
            divisions: 1,
        }
    } else {
        TickScale::new(axis)
    };
    let stride = (78.0 * axis.view.span * fps / axis.width()).ceil().max(1.0) as u64;
    let mut next_label = axis.start_x();
    let frame_ticks = detailed.into_iter().flatten().map(|&time| {
        let x = axis.x(time);
        let major = frames.frame_at(time, fps).is_multiple_of(stride) && x >= next_label;
        if major {
            next_label = x + px(78.0);
        }
        (time, major)
    });
    let time_ticks = scale.ticks(axis.view).take_while(|_| detailed.is_none());
    for (time, major) in frame_ticks.chain(time_ticks) {
        let x = axis.x(time);
        let y = axis.y(if major {
            RULER_HEIGHT - 10.0
        } else {
            RULER_HEIGHT - 6.0
        });
        pixel_line(
            window,
            point(x, y),
            point(x, axis.bounds.bottom()),
            if major { p.muted } else { p.scroll_thumb() },
            1.0 / window.scale_factor(),
        );
        if major {
            let text = scale.label(time);
            let run = text_run(text.len(), font(MONO), rgb(p.muted).into());
            let shape = window
                .text_system()
                .shape_line(text, px(10.5), &[run], None);
            let left = axis.start_x() + px(3.0);
            let right = axis.end_x() - shape.width - px(3.0);
            if right >= left {
                let at = point(
                    snap_pixel(window, (x - shape.width / 2.0).clamp(left, right)),
                    snap_pixel(window, axis.y(1.0)),
                );
                let _ = shape.paint(at, px(RULER_LABEL_HEIGHT), window, cx);
            }
        }
    }
}

fn grid(axis: Axis, frames: &FrameGrid, fps: f64, window: &mut Window, p: Palette) {
    let detailed = visible_frame_ticks(axis, frames, fps);
    let time_ticks = TickScale::new(axis)
        .ticks(axis.view)
        .filter(|(_, major)| *major)
        .take_while(|_| detailed.is_none())
        .map(|(time, _)| time);
    for time in detailed.into_iter().flatten().copied().chain(time_ticks) {
        let x = axis.x(time);
        pixel_line(
            window,
            point(x, axis.bounds.top()),
            point(x, axis.bounds.bottom()),
            p.line,
            0.7,
        );
    }
}

fn playhead(axis: Axis, time: f64, top: f32, window: &mut Window, p: Palette) {
    if time < axis.view.start || time > axis.view.end() {
        return;
    }
    let x = snap_pixel(window, axis.x(time));
    let ruler = top == 0.0;
    let y = axis.y(if ruler { RULER_LABEL_HEIGHT } else { top });
    pixel_line(
        window,
        point(x, y),
        point(x, axis.bounds.bottom()),
        p.playhead,
        1.3,
    );
    if ruler {
        let mut path = PathBuilder::fill();
        path.move_to(point(x - px(5.0), y));
        path.line_to(point(x + px(5.0), y));
        path.line_to(point(x + px(5.0), y + px(5.0)));
        path.line_to(point(x, y + px(10.0)));
        path.line_to(point(x - px(5.0), y + px(5.0)));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, rgb(p.playhead));
        }
    }
}

impl Editor {
    pub(super) fn toggle_timeline_fit(&mut self, window: &Window, cx: &mut Context<Self>) {
        let current = self
            .view_transition
            .map_or(self.view, |(_, _, target)| target);
        let mut fitted = View::default();
        fitted.fit(self.duration());
        let next = if current == fitted {
            self.timeline_before_fit.take().unwrap_or(fitted)
        } else {
            self.timeline_before_fit = Some(current);
            fitted
        };
        self.animate_view(next, window, cx);
    }

    fn time_extent(&self) -> f64 {
        (self.duration() * 1.02).max(10.0).max(self.view.span)
    }

    pub(super) fn clamp_time_scroll(&mut self) {
        self.view.start = self
            .view
            .start
            .clamp(0.0, self.time_extent() - self.view.span);
    }

    fn track_lane_height(&self) -> f32 {
        LANE * self.timeline_track_scale
    }

    fn track_height(&self, visible_height: Pixels) -> Pixels {
        timeline_height(
            visible_height,
            self.selected.is_some(),
            self.track_lane_height(),
            self.cue_lanes.get(),
            self.key_lane_count(),
        )
    }

    fn key_lane_count(&self) -> usize {
        self.cue().map_or(0, cue_key_lanes)
    }

    fn timeline_axis(&self) -> Axis {
        Axis::new(self.view, self.timeline_bounds.get()).with_lanes(
            self.track_lane_height(),
            self.cue_lanes.get(),
            self.key_lane_count(),
        )
    }

    fn scroll_track(&mut self, value: Pixels) {
        let viewport = self.timeline_viewport.get();
        let limit = self.track_height(viewport.size.height) - viewport.size.height;
        self.timeline_y = value.clamp(px(0.0), limit.max(px(0.0)));
    }

    pub(super) fn reveal_layer(&mut self, layer: i32) {
        let layers = self.document.project.layer_ids();
        self.cue_lanes.set(layers.len());
        let Some(row) = layers.iter().position(|&id| id == layer) else {
            return;
        };
        let row_top = px(row as f32 * self.track_lane_height());
        let viewport = self.timeline_viewport.get().size.height;
        let row_bottom = row_top + px(self.track_lane_height());
        if row_top < self.timeline_y {
            self.scroll_track(row_top);
        } else if row_bottom > self.timeline_y + viewport {
            self.scroll_track(row_bottom - viewport);
        }
    }

    pub(super) fn reveal_key(&mut self, index: usize) {
        let Some(cue) = self.cue() else {
            return;
        };
        let viewport = self.timeline_viewport.get();
        if viewport.size.height <= px(0.0) {
            return;
        }
        let axis = self.timeline_axis();
        let graph = Graph::new(cue, self.property, self.key, None, self.graph_range);
        let y = animated_tracks(cue)
            .position(|(property, _)| property == self.property)
            .map_or_else(
                || graph.point(axis, index).y,
                |lane| axis.y(axis.key_lane_top(lane) + KEY_LANE / 2.0),
            );
        let margin = (viewport.size.height / 2.0).min(px(10.0));
        let visible = y.clamp(viewport.top() + margin, viewport.bottom() - margin);
        self.scroll_track(self.timeline_y + y - visible);
    }

    fn track_scrollbars(&self, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let view = self.view;
        let extent = self.time_extent();
        let offset_y = self.timeline_y;
        let selected = self.selected.is_some();
        let key_lanes = self.key_lane_count();
        let cue_lanes = self.cue_lanes.get();
        let lane = self.track_lane_height();
        let time_target = cx.entity().downgrade();
        let tracks_target = time_target.clone();
        let time = self
            .timeline_time_thumb
            .overlay(
                gpui::Axis::Horizontal,
                cx.entity_id(),
                move |_| (view.span, extent, view.start),
                move |offset, window, cx| {
                    let _ = time_target.update(cx, |editor, _| {
                        editor.focus.focus(window);
                        editor.view_transition = None;
                        editor.view.start = offset;
                        editor.clamp_time_scroll();
                    });
                },
            )
            .left(px(GUTTER))
            .right(px(SCROLLBAR))
            .bottom_0()
            .h(px(SCROLLBAR));
        let tracks = self
            .timeline_tracks_thumb
            .overlay(
                gpui::Axis::Vertical,
                cx.entity_id(),
                move |bounds| {
                    let height = bounds.size.height;
                    let extent = timeline_height(height, selected, lane, cue_lanes, key_lanes);
                    (
                        f64::from(f32::from(height)),
                        f64::from(f32::from(extent)),
                        f64::from(f32::from(offset_y)),
                    )
                },
                move |offset, window, cx| {
                    let _ = tracks_target.update(cx, |editor, _| {
                        editor.focus.focus(window);
                        editor.scroll_track(px(offset as f32));
                    });
                },
            )
            .top_0()
            .bottom(px(SCROLLBAR))
            .right_0()
            .w(px(SCROLLBAR));
        [time.into_any_element(), tracks.into_any_element()]
    }

    pub(super) fn begin_cue_range(
        &mut self,
        event: &MouseDownEvent,
        axis: Axis,
        pane: RangePane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window);
        self.view_transition = None;
        let origin = event.position.x.clamp(axis.start_x(), axis.end_x());
        let start = self.document.project.snap(axis.time(origin));
        let layer = if pane == RangePane::Timeline {
            self.layer_at(axis, event.position.y)
        } else {
            None
        };
        let jump_to = if pane == RangePane::Timeline {
            self.cue_at(axis, event.position)
                .map(|clip| (clip.id, Instant::now()))
        } else {
            None
        };
        self.cue_range = Some(CueRangeDrag {
            pane,
            layer: layer.or(self.selected_layer).unwrap_or(0),
            axis,
            origin,
            start,
            end: start,
            jump_to,
        });
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn move_cue_range(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if let Some(range) = &mut self.cue_range {
            if event.pressed_button == Some(MouseButton::Left) {
                range.update(event.position.x, &self.document.project, Instant::now());
            } else {
                self.cue_range = None;
            }
            cx.notify();
        }
    }

    pub(super) fn finish_cue_range(
        &mut self,
        x: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut range) = self.cue_range.take() {
            let now = Instant::now();
            range.update(x, &self.document.project, now);
            if range.start != range.end {
                let id = self.add_empty_cue(
                    range.start.min(range.end),
                    range.start.max(range.end),
                    range.layer,
                    window,
                    cx,
                );
                self.select(id, false, window, cx);
                self.note_change(cx);
            } else if let Some((id, pressed)) = range.jump_to
                && now.duration_since(pressed) < CUE_RANGE_HOLD
            {
                self.select(id, true, window, cx);
            }
        }
    }

    pub(super) fn begin_timeline_pan(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window);
        self.view_transition = None;
        self.timeline_drag = Some(TimelineDrag::Pan {
            button: event.button,
            origin: event.position,
            time: self.view.start,
            tracks: self.timeline_y,
        });
        cx.stop_propagation();
    }

    pub(super) fn time_ruler(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let bounds = self.ruler_bounds.clone();
        let view = self.view;
        let time = self.timeline_position(self.playback.time);
        let frames = self.document.project.frames.clone();
        let fps = self.document.project.fps;
        div()
            .relative()
            .h(px(RULER_HEIGHT))
            .flex_none()
            .bg(rgb(p.panel))
            .border_b_1()
            .border_color(rgb(p.line))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::ruler_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::ruler_down))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                this.wheel(
                    event,
                    window,
                    cx,
                    window.line_height(),
                    Self::scroll_time_axis,
                );
            }))
            .child(
                canvas(
                    move |area, _, _| {
                        bounds.set(area);
                        Axis::new(view, area)
                    },
                    move |_, axis, window, cx| {
                        window.with_content_mask(
                            Some(ContentMask {
                                bounds: axis.audio_rect(),
                            }),
                            |window| {
                                ruler(axis, &frames, fps, window, cx);
                                playhead(axis, time, 0.0, window, p);
                            },
                        );
                        pixel_line(
                            window,
                            point(axis.start_x(), axis.bounds.top()),
                            point(axis.start_x(), axis.bounds.bottom()),
                            p.line,
                            1.0,
                        );
                    },
                )
                .size_full(),
            )
            .child(
                gutter_controls()
                    .absolute()
                    .left_0()
                    .top_0()
                    .child(icon_button(
                        "ruler-zoom-out",
                        "zoom-out",
                        IconLabel::None,
                        false,
                        cx.listener(|this, _, window, cx| this.zoom_view(1.5, window, cx)),
                        cx,
                    ))
                    .child(icon_button(
                        "ruler-zoom-in",
                        "zoom-in",
                        IconLabel::None,
                        false,
                        cx.listener(|this, _, window, cx| this.zoom_view(1.0 / 1.5, window, cx)),
                        cx,
                    ))
                    .child(icon_button(
                        "ruler-fit",
                        "arrows-maximize",
                        IconLabel::None,
                        false,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_timeline_fit(window, cx);
                        }),
                        cx,
                    )),
            )
    }

    fn ruler_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let axis = Axis::new(self.view, self.ruler_bounds.get());
        if event.position.x < axis.start_x() {
            return;
        }
        if event.button == MouseButton::Middle || (event.modifiers.shift && event.modifiers.alt) {
            self.begin_timeline_pan(event, window, cx);
            return;
        }
        self.focus.focus(window);
        self.view_transition = None;
        self.key = None;
        self.timeline_drag = Some(TimelineDrag::Scrub(event.button));
        let at = axis.time(event.position.x);
        self.start_scrub(
            if self.has_video_preview() {
                at
            } else {
                self.document.project.snap(at)
            },
            window,
            cx,
        );
        cx.stop_propagation();
    }

    pub(super) fn timeline(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let layers = self.document.project.layer_ids();
        let project = if matches!(self.timeline_drag, Some(TimelineDrag::Group(_))) {
            self.timeline_preview_project()
        } else {
            &self.document.project
        };
        let mut visible = clips(project, &layers, self.timeline_axis().cue_paint_view());
        let cue_lanes = layers.len();
        self.cue_lanes.set(cue_lanes);
        let names: Vec<_> = layers
            .iter()
            .map(|id| {
                self.document
                    .project
                    .layers
                    .get(id)
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        let active_layer = self.selected_layer;
        let (rows, sliding_clip, moving) = self.timeline_motion.frame(cue_lanes, Instant::now());
        let dragging_clip = matches!(self.timeline_drag, Some(TimelineDrag::Clip { edge: 0, .. }));
        let (clip_draft, new_layer) = match self.timeline_drag {
            Some(TimelineDrag::Clip {
                id,
                layer,
                draft: Some(draft),
                ..
            }) => {
                let row = match draft.new_layer {
                    Some(NewLayer::Above) => Some(0),
                    Some(NewLayer::Below) => Some(cue_lanes),
                    None => layers.iter().position(|&layer| layer == draft.layer),
                };
                if let Some(other) = draft.swap_cue
                    && let Some(clip) = visible.iter_mut().find(|clip| clip.id == other)
                    && let Some(source) = layers.iter().position(|&id| id == layer)
                {
                    clip.lane = source;
                }
                let clip = row
                    .zip(self.document.project.cues.iter().find(|cue| cue.id == id))
                    .map(|(row, cue)| {
                        let mut clip = Clip::new(cue, row);
                        clip.start = draft.start;
                        clip.end = draft.end;
                        (clip, draft.allowed)
                    });
                (clip, draft.new_layer)
            }
            _ => (None, None),
        };
        let layer_drop = match self.timeline_drag {
            Some(TimelineDrag::Layer { from, to, .. }) if from != to => {
                layers.iter().position(|&layer| layer == to)
            }
            _ => None,
        };
        let drop_row = layer_drop.map(|row| (row, true)).or_else(|| {
            clip_draft
                .as_ref()
                .map(|(clip, allowed)| (clip.lane, *allowed))
        });
        let layout_rows = cue_lanes + usize::from(new_layer.is_some());
        let outer_slots = (
            dragging_clip && self.document.project.next_outer_layer(true).is_some(),
            dragging_clip && self.document.project.next_outer_layer(false).is_some(),
        );
        let state = self.timeline_bounds.clone();
        let viewport_state = self.timeline_viewport.clone();
        let scroll = self.timeline_y;
        let lane = self.track_lane_height();
        let rename = self.layer_edit.as_ref().and_then(|edit| {
            let index = layers.iter().position(|&layer| layer == edit.layer)?;
            Some((
                index,
                rows[index],
                edit.field(p, px(LAYER_NAME_SIZE), px(LAYER_NAME_LINE)),
            ))
        });
        let editing_row = rename.as_ref().map(|(index, _, _)| *index);
        let view = self.view;
        let time = self.timeline_position(self.playback.time);
        let frames = self.document.project.frames.clone();
        let selected = project
            .cues
            .iter()
            .find(|cue| Some(cue.id) == self.selected)
            .cloned();
        let clip_selection = self.timeline_selection.clips.clone();
        let key_selection = self.timeline_selection.keys.clone();
        let blocked = self.timeline_selection.blocked;
        let trim_clip = (clip_selection.len() < 2)
            .then(|| visible.iter().find(|clip| Some(clip.id) == self.selected))
            .flatten()
            .cloned();
        let trim_id = trim_clip.as_ref().map(|clip| clip.id);
        let has_cue = selected.is_some();
        let key_lanes = selected.as_ref().map_or(0, cue_key_lanes);
        let fps = self.document.project.fps;
        let show_playhead_keys = self.show_playhead_keys();
        let current_frame = show_playhead_keys.then(|| self.document.project.frame(time));
        let property = self.property;
        let key = (key_selection.len() < 2)
            .then(|| self.graph_key(show_playhead_keys))
            .flatten();
        let drag = self.timeline_drag;
        let snap_line = match drag {
            Some(TimelineDrag::Clip {
                draft: Some(draft), ..
            }) => draft.snap,
            _ => self.timeline_selection.snap,
        };
        let editor = cx.entity().downgrade();
        let draft = self
            .cue_range
            .filter(|range| range.pane == RangePane::Timeline);
        let graph_range = self.graph_range;
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .pb(px(SCROLLBAR))
            .overflow_hidden()
            .bg(rgb(p.base))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::timeline_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::timeline_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if !contains(this.timeline_viewport.get(), event.position) {
                        return;
                    }
                    let axis = this.timeline_axis();
                    if event.position.x < axis.start_x() {
                        if let Some(layer) = this.layer_at(axis, event.position.y) {
                            this.open_layer_menu(layer, event.position, window, cx);
                        }
                    } else if let Some(clip) = this.cue_at(axis, event.position) {
                        this.open_cue_menu(clip.id, event.position, window, cx);
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                this.wheel(
                    event,
                    window,
                    cx,
                    window.line_height(),
                    Self::scroll_timeline,
                );
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        if moving {
                            window.request_animation_frame();
                        }
                        let viewport = bounds;
                        let viewport_height = bounds.size.height;
                        let height =
                            timeline_height(viewport_height, has_cue, lane, layout_rows, key_lanes);
                        let scroll = scroll.clamp(px(0.0), height - viewport_height);
                        let bounds = Bounds::new(
                            bounds.origin - point(px(0.0), scroll),
                            size(bounds.size.width, height),
                        );
                        viewport_state.set(viewport);
                        state.set(bounds);
                        let axis = Axis::new(view, bounds).with_lanes(lane, layout_rows, key_lanes);
                        let trim_hitboxes: Vec<_> = trim_clip
                            .iter()
                            .flat_map(|clip| trim_handles(axis, clip, clip_bounds(axis, clip)))
                            .map(|(_, bounds)| bounds.intersect(&viewport))
                            .filter(|bounds| bounds.size.height > px(0.0))
                            .map(|bounds| window.insert_hitbox(bounds, HitboxBehavior::Normal))
                            .collect();
                        let rename = rename.map(|(_, row, mut field)| {
                            let header = Bounds::new(
                                point(bounds.left(), axis.y(row * lane)),
                                size(px(GUTTER), px(lane)),
                            );
                            let name = layer_name_bounds(header);
                            let mask = ContentMask {
                                bounds: header.intersect(&viewport),
                            };
                            window.with_content_mask(Some(mask.clone()), |window| {
                                field.prepaint_as_root(
                                    name.origin,
                                    name.size.map(AvailableSpace::Definite),
                                    window,
                                    cx,
                                );
                            });
                            (field, mask)
                        });
                        (axis, viewport, rename, trim_hitboxes)
                    },
                    move |_, (axis, viewport, rename, trim_hitboxes), window, cx| {
                        for hitbox in trim_hitboxes {
                            window.set_cursor_style(CursorStyle::ResizeLeftRight, &hitbox);
                        }
                        if matches!(drag, Some(TimelineDrag::Clip { edge: -1 | 1, .. })) {
                            window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                        }
                        if matches!(
                            drag,
                            Some(
                                TimelineDrag::Clip { .. }
                                    | TimelineDrag::Layer { .. }
                                    | TimelineDrag::Group(_)
                                    | TimelineDrag::Marquee(_)
                            )
                        ) {
                            // Drop zones can extend over another pane's hitbox.
                            window.on_mouse_event(
                                move |event: &MouseMoveEvent, phase, window, cx| {
                                    if phase == DispatchPhase::Capture {
                                        let _ = editor.update(cx, |editor, cx| {
                                            if matches!(
                                                editor.timeline_drag,
                                                Some(
                                                    TimelineDrag::Clip { .. }
                                                        | TimelineDrag::Layer { .. }
                                                        | TimelineDrag::Group(_)
                                                        | TimelineDrag::Marquee(_)
                                                )
                                            ) {
                                                editor.move_timeline(event, window, cx);
                                                cx.stop_propagation();
                                            }
                                        });
                                    }
                                },
                            );
                        }
                        let graph = selected
                            .as_ref()
                            .map(|cue| Graph::new(cue, property, key, drag, graph_range));
                        let curve_top = axis.y(axis.graph_top());
                        let marquee = match drag {
                            Some(TimelineDrag::Marquee(marquee)) => marquee
                                .bounds(axis, viewport)
                                .map(|bounds| (marquee, bounds)),
                            _ => None,
                        };
                        let box_clips = marquee
                            .filter(|(marquee, _)| marquee.area == Area::Clips)
                            .map(|(_, bounds)| {
                                clip_hits(axis, bounds, &visible).collect::<BTreeSet<_>>()
                            });
                        let mut marked_keys = key_selection;
                        if let Some((marquee, bounds)) = marquee
                            && marquee.area != Area::Clips
                            && let Some(cue) = &selected
                        {
                            if !marquee.additive {
                                marked_keys.clear();
                            }
                            let graph = graph.as_ref().filter(|_| marquee.area == Area::Curve);
                            marked_keys.extend(key_hits(cue, axis, bounds, graph));
                        }
                        window.with_content_mask(
                            Some(ContentMask { bounds: viewport }),
                            |window| {
                                let left = Bounds::new(
                                    axis.bounds.origin,
                                    size(px(GUTTER), axis.bounds.size.height),
                                );
                                fill_rect(window, left, rgb(p.panel));
                                let first_row =
                                    (f32::from(viewport.top() - axis.bounds.top()) / lane).floor()
                                        as usize;
                                let last_row =
                                    ((f32::from(viewport.bottom() - axis.bounds.top()) / lane)
                                        .ceil() as usize)
                                        .min(layout_rows);
                                let row_visible = |row: f32| {
                                    axis.y((row + 1.0) * lane) > viewport.top()
                                        && axis.y(row * lane) < viewport.bottom()
                                };
                                let position_of = |clip: &Clip| {
                                    sliding_clip
                                        .filter(|(id, _)| *id == clip.id)
                                        .map_or(rows[clip.lane], |(_, row)| row)
                                };
                                if let Some((row, allowed)) = drop_row {
                                    let bounds = Bounds::new(
                                        point(axis.bounds.left(), axis.y(row as f32 * lane)),
                                        size(axis.end_x() - axis.bounds.left(), px(lane)),
                                    );
                                    fill_rect(
                                        window,
                                        bounds,
                                        rgb(if allowed { p.selected() } else { p.danger_bg() }),
                                    );
                                }
                                for row in first_row..last_row {
                                    let y = axis.y((row + 1) as f32 * lane);
                                    pixel_line(
                                        window,
                                        point(left.left(), y),
                                        point(left.right(), y),
                                        p.line,
                                        1.0,
                                    );
                                }
                                for (index, &row) in rows
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, row)| row_visible(**row))
                                {
                                    let bounds = Bounds::new(
                                        point(axis.bounds.left(), axis.y(row * lane)),
                                        size(px(GUTTER), px(lane)),
                                    );
                                    paint_layer_header(
                                        window,
                                        cx,
                                        bounds,
                                        if editing_row == Some(index) {
                                            ""
                                        } else {
                                            &names[index]
                                        },
                                        active_layer == Some(layers[index]),
                                        p,
                                    );
                                }
                                if let Some((row, _)) = drop_row.filter(|_| new_layer.is_some()) {
                                    let bounds = Bounds::new(
                                        point(axis.bounds.left(), axis.y(row as f32 * lane)),
                                        size(px(GUTTER), px(lane)),
                                    );
                                    paint_layer_header(window, cx, bounds, "New layer", true, p);
                                }
                                if let Some(cue) = &selected {
                                    let lanes = animated_tracks(cue)
                                        .map(|(property, _)| Some(property))
                                        .chain((!path_keys(cue).is_empty()).then_some(None));
                                    for (row, track) in lanes.enumerate() {
                                        let top = axis.key_lane_top(row);
                                        let active = track == Some(property);
                                        fill_rect(
                                            window,
                                            Bounds::new(
                                                point(axis.bounds.left(), axis.y(top)),
                                                size(
                                                    axis.end_x() - axis.bounds.left(),
                                                    px(KEY_LANE),
                                                ),
                                            ),
                                            rgb(if active {
                                                p.selected()
                                            } else if row % 2 == 0 {
                                                p.panel
                                            } else {
                                                p.field
                                            }),
                                        );
                                        label(
                                            window,
                                            cx,
                                            offset(axis.bounds.origin, 13.0, top + 2.0),
                                            track.map_or("Path", Property::label),
                                            11.0,
                                            if active { p.accent_text() } else { p.muted },
                                            false,
                                        );
                                        pixel_line(
                                            window,
                                            point(axis.bounds.left(), axis.y(top)),
                                            point(axis.end_x(), axis.y(top)),
                                            p.line,
                                            1.0,
                                        );
                                    }
                                }
                                if graph.is_some() {
                                    let bounds = Bounds::from_corners(
                                        point(axis.bounds.left(), curve_top),
                                        axis.bounds.bottom_right(),
                                    );
                                    fill_rect(window, bounds, rgb(p.canvas()));
                                    pixel_line(
                                        window,
                                        bounds.origin,
                                        point(bounds.right(), curve_top),
                                        p.line,
                                        1.0,
                                    );
                                }
                                pixel_line(
                                    window,
                                    point(axis.start_x(), axis.bounds.top()),
                                    point(axis.start_x(), axis.bounds.bottom()),
                                    p.line,
                                    1.0,
                                );
                                window.with_content_mask(
                                    Some(ContentMask {
                                        bounds: axis.audio_rect(),
                                    }),
                                    |window| {
                                        grid(axis, &frames, fps, window, p);
                                        for row in first_row..last_row {
                                            let y = axis.y((row + 1) as f32 * lane);
                                            pixel_line(
                                                window,
                                                point(axis.start_x(), y),
                                                point(axis.end_x(), y),
                                                p.line,
                                                1.0,
                                            );
                                        }
                                        let selected_id = selected.as_ref().map(|cue| cue.id);
                                        let is_selected = |id| {
                                            box_clips.as_ref().map_or_else(
                                                || {
                                                    Some(id) == selected_id
                                                        || clip_selection.contains(&id)
                                                },
                                                |selected| selected.contains(&id),
                                            )
                                        };
                                        let normal = visible
                                            .iter()
                                            .filter(|clip| row_visible(position_of(clip)));
                                        let unselected =
                                            normal.clone().filter(|clip| !is_selected(clip.id));
                                        if axis.shows_cue_overview() {
                                            for (index, &row) in rows
                                                .iter()
                                                .enumerate()
                                                .filter(|(_, row)| row_visible(**row))
                                            {
                                                for vector in [false, true] {
                                                    paint_cue_overview(
                                                        axis,
                                                        unselected
                                                            .clone()
                                                            .filter(|clip| {
                                                                clip.lane == index
                                                                    && clip.vector == vector
                                                            })
                                                            .map(|clip| (clip.start, clip.end)),
                                                        axis.y(6.0 + row * lane),
                                                        px((lane - 9.0).max(3.0)),
                                                        rgb(if vector {
                                                            vector_color(p)
                                                        } else {
                                                            p.cue_outline()
                                                        }),
                                                        window,
                                                    );
                                                }
                                            }
                                        } else {
                                            for clip in unselected {
                                                cue_rect(
                                                    window,
                                                    cx,
                                                    axis,
                                                    clip_bounds_at(axis, clip, position_of(clip)),
                                                    clip,
                                                    ClipStyle::Normal,
                                                );
                                            }
                                        }
                                        for clip in
                                            visible.iter().filter(|clip| is_selected(clip.id))
                                        {
                                            if clip_draft.as_ref().is_some_and(
                                                |(draft, allowed)| *allowed && draft.id == clip.id,
                                            ) {
                                                continue;
                                            }
                                            let row = if clip_draft.is_some() {
                                                rows[clip.lane]
                                            } else {
                                                position_of(clip)
                                            };
                                            if row_visible(row) {
                                                cue_rect(
                                                    window,
                                                    cx,
                                                    axis,
                                                    clip_bounds_at(axis, clip, row),
                                                    clip,
                                                    if blocked {
                                                        ClipStyle::Blocked
                                                    } else if trim_id == Some(clip.id)
                                                        && box_clips.is_none()
                                                    {
                                                        ClipStyle::Trim
                                                    } else {
                                                        ClipStyle::Selected
                                                    },
                                                );
                                            }
                                        }
                                        if let Some((clip, allowed)) = &clip_draft
                                            && clip.end > view.start
                                            && clip.start < view.end()
                                        {
                                            let row = sliding_clip
                                                .filter(|(id, _)| *id == clip.id)
                                                .map_or(clip.lane as f32, |(_, row)| row);
                                            let bounds = clip_bounds_at(axis, clip, row);
                                            if *allowed {
                                                cue_rect(
                                                    window,
                                                    cx,
                                                    axis,
                                                    bounds,
                                                    clip,
                                                    ClipStyle::Trim,
                                                );
                                            } else {
                                                window.paint_quad(quad(
                                                    snap_bounds(window, bounds),
                                                    radii(cx).control / 2.0,
                                                    rgb(p.danger_bg()),
                                                    px(1.0),
                                                    rgb(p.danger),
                                                    BorderStyle::Solid,
                                                ));
                                            }
                                        }
                                        if let Some(range) = draft {
                                            range.paint(
                                                axis,
                                                axis.bounds.top(),
                                                axis.y(axis.key_lane_top(0)),
                                                window,
                                                p,
                                            );
                                        }
                                        if let Some(cue) = &selected {
                                            for (row, (track, animation)) in
                                                animated_tracks(cue).enumerate()
                                            {
                                                let center =
                                                    axis.y(axis.key_lane_top(row) + KEY_LANE / 2.0);
                                                let left = axis.x(cue.start).max(axis.start_x());
                                                let right = axis.x(cue.end).min(axis.end_x());
                                                if right > left {
                                                    pixel_line(
                                                        window,
                                                        point(left, center),
                                                        point(right, center),
                                                        if track == property {
                                                            p.cue_outline()
                                                        } else {
                                                            p.line
                                                        },
                                                        1.0,
                                                    );
                                                }
                                                for (index, k) in animation.keys.iter().enumerate()
                                                {
                                                    let at = cue.start + k.at;
                                                    let x = axis.x(at);
                                                    if at <= cue.end
                                                        && (axis.start_x()..=axis.end_x())
                                                            .contains(&x)
                                                    {
                                                        let at_frame = current_frame
                                                            == Some(frames.frame_at(at, fps));
                                                        let focused = (track == property
                                                            && key == Some(index))
                                                            || marked_keys.contains(&KeyId {
                                                                property: Some(track),
                                                                index,
                                                            });
                                                        diamond(
                                                            window,
                                                            point(x, center),
                                                            if focused { 5.0 } else { 4.0 },
                                                            if focused || at_frame {
                                                                p.playhead
                                                            } else {
                                                                p.accent
                                                            },
                                                        );
                                                    }
                                                }
                                            }
                                            let row = animated_tracks(cue).count();
                                            let y = axis.y(axis.key_lane_top(row) + KEY_LANE / 2.0);
                                            for (index, key) in path_keys(cue).iter().enumerate() {
                                                let at = cue.start + key.at;
                                                let x = axis.x(at);
                                                if at <= cue.end
                                                    && (axis.start_x()..=axis.end_x()).contains(&x)
                                                {
                                                    let selected = marked_keys.contains(&KeyId {
                                                        property: None,
                                                        index,
                                                    });
                                                    let active = selected
                                                        || current_frame
                                                            == Some(frames.frame_at(at, fps));
                                                    diamond(
                                                        window,
                                                        point(x, y),
                                                        if selected { 5.0 } else { 4.0 },
                                                        if active { p.playhead } else { p.accent },
                                                    );
                                                }
                                            }
                                        }
                                        for (enabled, y) in [
                                            (
                                                outer_slots.0 && new_layer != Some(NewLayer::Above),
                                                axis.bounds.top(),
                                            ),
                                            (
                                                outer_slots.1 && new_layer != Some(NewLayer::Below),
                                                axis.y(layout_rows as f32 * lane),
                                            ),
                                        ] {
                                            if enabled {
                                                pixel_line(
                                                    window,
                                                    point(axis.bounds.left(), y),
                                                    point(axis.end_x(), y),
                                                    p.cue_outline(),
                                                    1.0,
                                                );
                                            }
                                        }
                                        if let Some((row, allowed)) = drop_row {
                                            let y = axis.y(row as f32 * lane);
                                            pixel_line(
                                                window,
                                                point(axis.bounds.left(), y),
                                                point(axis.end_x(), y),
                                                if allowed { p.accent } else { p.danger },
                                                2.0,
                                            );
                                        }
                                        if let Some(graph) = &graph {
                                            let bounds = Bounds::new(
                                                point(axis.start_x(), curve_top),
                                                size(
                                                    px(axis.width() as f32),
                                                    axis.bounds.bottom() - curve_top,
                                                ),
                                            );
                                            window.with_content_mask(
                                                Some(ContentMask { bounds }),
                                                |window| {
                                                    graph.paint(axis, time, &marked_keys, window, p)
                                                },
                                            );
                                        }
                                        if let Some(snap) = snap_line
                                            && (view.start..=view.end()).contains(&snap)
                                        {
                                            let x = axis.x(snap);
                                            pixel_line(
                                                window,
                                                point(x, viewport.top()),
                                                point(
                                                    x,
                                                    axis.y(axis.key_lane_top(0))
                                                        .min(viewport.bottom()),
                                                ),
                                                p.accent_text(),
                                                1.0,
                                            );
                                        }
                                        playhead(axis, time, 2.0, window, p);
                                        if let Some((_, bounds)) = marquee {
                                            window.paint_quad(quad(
                                                snap_bounds(window, bounds),
                                                px(0.0),
                                                rgba((p.accent << 8) | 0x28),
                                                px(1.0),
                                                rgb(p.accent),
                                                BorderStyle::Solid,
                                            ));
                                        }
                                    },
                                );
                                if let Some(graph) = &graph {
                                    graph.paint_scale(axis, window, cx);
                                    if graph_range.is_some() {
                                        label(
                                            window,
                                            cx,
                                            point(axis.end_x() - px(42.0), curve_top + px(5.0)),
                                            "Fit Y",
                                            11.0,
                                            p.accent,
                                            false,
                                        );
                                    }
                                }
                            },
                        );
                        if let Some((mut field, mask)) = rename {
                            window.with_content_mask(Some(mask), |window| field.paint(window, cx));
                        }
                    },
                )
                .w_full()
                .flex_1()
                .min_h_0(),
            )
            .children(self.track_scrollbars(cx))
    }

    pub(super) fn timeline_wheel_shortcuts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let listener = cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
            if WheelShortcut::for_modifiers(event.modifiers).is_some() {
                this.wheel(
                    event,
                    window,
                    cx,
                    window.line_height(),
                    Self::apply_wheel_shortcut,
                );
            }
        });
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                    if phase.capture() && hitbox.should_handle_scroll(window) {
                        listener(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    fn apply_wheel_shortcut(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = Axis::new(self.view, self.ruler_bounds.get());
        let wheel = wheel_axis(event.delta.pixel_delta(window.line_height()));
        match WheelShortcut::for_modifiers(event.modifiers) {
            Some(WheelShortcut::Zoom) => {
                self.view_transition = None;
                let anchor = if (axis.start_x()..=axis.end_x()).contains(&event.position.x) {
                    axis.time(event.position.x)
                } else {
                    self.view.start + self.view.span * 0.5
                };
                let factor = (-f64::from(f32::from(wheel)) * 0.007).exp();
                self.view.zoom(factor, anchor);
                if self.playback.clock.is_some() && !self.scrubbing() {
                    self.view.follow_playhead(self.playback.time);
                }
                self.clamp_time_scroll();
            }
            Some(WheelShortcut::Time) => self.pan_time(axis, wheel),
            Some(WheelShortcut::Tracks) if self.tab == Tab::Timeline => {
                self.scroll_track(self.timeline_y - wheel);
            }
            Some(WheelShortcut::Tracks) => {
                let list = &self.cue_list_scroll.0.borrow().base_handle;
                let offset = list.offset();
                let y = (offset.y + wheel).clamp(-list.max_offset().height, px(0.0));
                list.set_offset(point(offset.x, y));
            }
            None => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn scroll_time_axis(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = Axis::new(self.view, self.ruler_bounds.get());
        self.pan_time(axis, event.delta.pixel_delta(window.line_height()).x);
        cx.stop_propagation();
        cx.notify();
    }

    fn scroll_timeline(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.view_transition = None;
        let axis = self.timeline_axis();
        let delta = event.delta.pixel_delta(window.line_height());
        let wheel = wheel_axis(delta);
        let horizontal_modifier = event.modifiers.control || event.modifiers.platform;
        if event.modifiers.shift
            && horizontal_modifier
            && !event.modifiers.alt
            && event.position.y >= axis.y(axis.graph_top())
            && let Some(cue) = self.cue()
        {
            let graph = Graph::new(cue, self.property, self.key, None, self.graph_range);
            let range = graph.range;
            let center = range.value(axis, event.position.y);
            let factor = (-f64::from(f32::from(wheel)) * 0.007).exp();
            self.graph_range = Some(Range {
                min: center + (range.min - center) * factor,
                max: center + (range.max - center) * factor,
            });
        } else if event.modifiers.shift && event.modifiers.alt && !horizontal_modifier {
            let viewport = self.timeline_viewport.get();
            let relative = event.position.y - viewport.top();
            let height = self.track_height(viewport.size.height);
            self.timeline_track_scale =
                (self.timeline_track_scale * (f32::from(wheel) * 0.006).exp()).clamp(0.65, 2.5);
            let new_height = self.track_height(viewport.size.height);
            self.scroll_track((self.timeline_y + relative) * (new_height / height) - relative);
        } else {
            self.pan_time(axis, if horizontal_modifier { wheel } else { delta.x });
            if !horizontal_modifier {
                self.scroll_track(self.timeline_y - delta.y);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn pan_time(&mut self, axis: Axis, offset: Pixels) {
        self.view_transition = None;
        self.view.start -= f64::from(f32::from(offset)) / axis.width() * self.view.span;
        self.clamp_time_scroll();
    }

    fn layer_at(&self, axis: Axis, y: Pixels) -> Option<i32> {
        let row = axis.cue_lane_at(y)?;
        self.document.project.layer_ids().get(row).copied()
    }

    fn clip_target(
        &self,
        axis: Axis,
        y: Pixels,
        layers: &[i32],
        origin: i32,
        previous: Option<NewLayer>,
    ) -> (i32, Option<NewLayer>) {
        let viewport = self.timeline_viewport.get();
        let top = axis.bounds.top();
        let bottom = axis.y(axis.lane * layers.len() as f32);
        let edge = px(axis.lane * 0.22);
        let above = if previous == Some(NewLayer::Above) {
            px(axis.lane) - edge
        } else {
            edge
        };
        if top + edge >= viewport.top()
            && (top - px(16.0)..=top + above).contains(&y)
            && let Some(layer) = self.document.project.next_outer_layer(true)
        {
            return (layer, Some(NewLayer::Above));
        }
        if bottom - edge <= viewport.bottom()
            && (bottom - edge..=bottom + px(22.0)).contains(&y)
            && let Some(layer) = self.document.project.next_outer_layer(false)
        {
            return (layer, Some(NewLayer::Below));
        }
        let y = if previous == Some(NewLayer::Above) {
            y - px(axis.lane)
        } else {
            y
        };
        let row = axis.cue_lane_at(y);
        (
            row.and_then(|row| layers.get(row).copied())
                .unwrap_or(origin),
            None,
        )
    }

    pub(super) fn timeline_preview_project(&self) -> &Project {
        self.timeline_motion
            .scene
            .as_ref()
            .unwrap_or(&self.document.project)
    }

    pub(super) fn cancel_placement_drag(&mut self) {
        let now = Instant::now();
        if let Some(TimelineDrag::Clip { id, layer, .. }) = self.timeline_drag
            && let Some(row) = self
                .document
                .project
                .layer_ids()
                .iter()
                .position(|&id| id == layer)
        {
            self.timeline_motion.preview_clip(id, row, row, now);
        }
        self.timeline_motion.restore_rows(now);
        self.timeline_motion.scene = None;
        self.timeline_selection.blocked = false;
        self.timeline_selection.snap = None;
        self.timeline_drag = None;
    }

    fn cue_at(&self, axis: Axis, at: Point<Pixels>) -> Option<Clip> {
        let row = axis.cue_lane_at(at.y)?;
        let layer = self.document.project.layer_ids().get(row).copied()?;
        self.document
            .project
            .cues
            .iter()
            .filter(|cue| {
                cue.layer == layer && cue.end > axis.view.start && cue.start < axis.view.end()
            })
            .find_map(|cue| {
                let clip = Clip::new(cue, row);
                contains(editable_clip_bounds(axis, &clip)?, at).then_some(clip)
            })
    }

    pub(super) fn finish_timeline_drag(
        &mut self,
        button: MouseButton,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = self.timeline_drag
            && drag.button() == button
        {
            self.timeline_drag = None;
            let scene = self.timeline_motion.scene.take();
            let blocked = std::mem::take(&mut self.timeline_selection.blocked);
            self.timeline_selection.snap = None;
            match drag {
                TimelineDrag::Scrub(_) => self.seek(self.playback.time, window, cx),
                TimelineDrag::Marquee(marquee) => self.finish_marquee(marquee, window, cx),
                TimelineDrag::Group(_) => {
                    if let Some(project) = scene {
                        self.document.project = project;
                        if let Some(cue) = self.cue() {
                            self.selected_layer = Some(cue.layer);
                        }
                        let keys = std::mem::take(&mut self.timeline_selection.keys);
                        self.note_change(cx);
                        self.timeline_selection.keys = keys;
                        self.inspector
                            .sync(self.cue(), self.playback.time, true, window, cx);
                    } else if blocked {
                        self.report(
                            "Selected clips would overlap another clip on the same layer",
                            cx,
                        );
                    }
                }
                TimelineDrag::Layer { from, to, .. } => {
                    let layers = self.document.project.layer_ids();
                    if let (Some(a), Some(b)) = (
                        layers.iter().position(|&layer| layer == from),
                        layers.iter().position(|&layer| layer == to),
                    ) {
                        self.timeline_motion.commit_rows(a, b);
                    }
                    self.reorder_timeline_layer(from, to, window, cx);
                }
                TimelineDrag::Clip {
                    id,
                    layer,
                    draft: Some(draft),
                    ..
                } if self.selected == Some(id) => {
                    self.place_selected_cue(draft.layer, draft.start, draft.end, cx);
                    if draft.allowed {
                        if let Some(new_layer) = draft.new_layer {
                            self.timeline_motion
                                .commit_new_row(new_layer == NewLayer::Above, Instant::now());
                        }
                        self.inspector
                            .sync(self.cue(), self.playback.time, true, window, cx);
                    } else if let Some(row) = self
                        .document
                        .project
                        .layer_ids()
                        .iter()
                        .position(|&id| id == layer)
                    {
                        self.timeline_motion
                            .preview_clip(id, row, row, Instant::now());
                    }
                }
                _ => {}
            }
            cx.notify();
        }
    }

    pub(super) fn release_timeline_drag(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(
            drag @ (TimelineDrag::Clip { .. } | TimelineDrag::Group(_) | TimelineDrag::Marquee(_)),
        ) = self.timeline_drag
            && drag.button() == event.button
        {
            self.update_timeline_drag(drag, event.position, window, cx);
        }
        self.finish_timeline_drag(event.button, window, cx);
    }

    fn timeline_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = self.timeline_axis();
        let at = event.position;
        if !contains(self.timeline_viewport.get(), at) {
            return;
        }
        let toggle = event.modifiers.control || event.modifiers.platform;
        let pan =
            event.button == MouseButton::Middle || (event.modifiers.shift && event.modifiers.alt);
        let clip = (!pan && at.x >= axis.start_x())
            .then(|| self.cue_at(axis, at))
            .flatten();
        if event.button == MouseButton::Left
            && toggle
            && let Some(clip) = &clip
        {
            let id = clip.id;
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            if self.timeline_selection.clips.is_empty()
                && let Some(cue) = self.cue()
                && axis.x(cue.end) - axis.x(cue.start) >= MIN_EDITABLE_CLIP_WIDTH
            {
                self.timeline_selection.clips.insert(cue.id);
            }
            if self.timeline_selection.clips.remove(&id) {
                if self.selected == Some(id) {
                    if let Some(&next) = self.timeline_selection.clips.first() {
                        self.select_timeline_clip(next, window, cx);
                    } else {
                        self.clear_cue_selection(cx);
                    }
                }
            } else {
                self.timeline_selection.clips.insert(id);
                self.select_timeline_clip(id, window, cx);
            }
            self.focus.focus(window);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if event.button == MouseButton::Left
            && !pan
            && at.x >= axis.start_x()
            && ((toggle && at.y < axis.y(axis.key_lane_top(0)))
                || (event.modifiers.shift && clip.is_some()))
        {
            self.begin_cue_range(event, axis, RangePane::Timeline, window, cx);
            return;
        }
        if event.button == MouseButton::Left
            && !pan
            && at.x >= axis.start_x()
            && let Some(row) = axis.key_lane_at(at.y)
        {
            let nearest = self.cue().and_then(|cue| {
                key_points(cue, axis)
                    .filter(|(_, position)| {
                        (position.y - at.y).abs() <= px(KEY_LANE / 2.0)
                            && (position.x - at.x).abs() <= px(7.0)
                    })
                    .min_by_key(|(_, position)| (position.x - at.x).abs())
                    .map(|(key, _)| key)
            });
            self.focus.focus(window);
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            if let Some(key) = nearest {
                self.select_timeline_key(key, toggle, window, cx);
                if !toggle {
                    self.begin_group_drag(DragTarget::Keys(key), axis, at);
                }
            } else if event.click_count > 1 {
                let time = self.document.project.snap(axis.time(at.x));
                let property = self
                    .cue()
                    .and_then(|cue| animated_tracks(cue).nth(row).map(|(p, _)| p));
                if let Some(property) = property {
                    self.choose_property(property, cx);
                    self.toggle_key_at(property, time, cx);
                } else {
                    self.toggle_path_key_at(time, cx);
                }
                self.seek(time, window, cx);
            } else {
                self.timeline_drag = Some(TimelineDrag::Marquee(Marquee {
                    origin: at,
                    end: at,
                    area: Area::Keys,
                    additive: toggle,
                }));
            }
            cx.stop_propagation();
            return;
        }
        if event.button == MouseButton::Left && self.cue().is_some() {
            let top = axis.y(axis.graph_top());
            if (top..top + px(CURVE_LABEL_HEIGHT)).contains(&at.y)
                && at.x >= axis.end_x() - px(56.0)
                && self.graph_range.take().is_some()
            {
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if at.x < axis.start_x() {
            if event.button == MouseButton::Left
                && let Some(layer) = self.layer_at(axis, at.y)
            {
                if event.click_count == 2 {
                    self.rename_layer(layer, window, cx);
                } else {
                    self.select_layer(layer, window, cx);
                    self.timeline_drag = Some(TimelineDrag::Layer {
                        from: layer,
                        to: layer,
                        press: at.y,
                    });
                }
                cx.stop_propagation();
            }
            return;
        }
        self.focus.focus(window);
        self.view_transition = None;
        let unsnapped = axis.time(at.x);
        let time = self.document.project.snap(unsnapped);
        if event.button == MouseButton::Middle || (event.modifiers.shift && event.modifiers.alt) {
            self.begin_timeline_pan(event, window, cx);
            return;
        }
        if at.y >= axis.y(axis.graph_top()) {
            if let Some(cue) = self.cue() {
                let graph = Graph::new(
                    cue,
                    self.property,
                    (self.timeline_selection.keys.len() < 2)
                        .then(|| self.graph_key(self.show_playhead_keys()))
                        .flatten(),
                    self.timeline_drag,
                    self.graph_range,
                );
                let near = |point: Point<Pixels>| {
                    (point.x - at.x).abs() <= px(7.0) && (point.y - at.y).abs() <= px(7.0)
                };
                let handle = graph
                    .handles()
                    .find(|(index, incoming)| near(graph.handle(axis, *index, *incoming)));
                if !toggle && let Some((index, incoming)) = handle {
                    self.timeline_drag = Some(TimelineDrag::Handle {
                        index,
                        incoming,
                        range: graph.range,
                    });
                    return;
                }
                if let Some((index, _)) = graph
                    .keys
                    .iter()
                    .enumerate()
                    .find(|(i, _)| near(graph.point(axis, *i)))
                {
                    let range = graph.range;
                    let key = KeyId {
                        property: Some(self.property),
                        index,
                    };
                    self.select_timeline_key(key, toggle, window, cx);
                    if !toggle {
                        if self.timeline_selection.keys.len() > 1 {
                            self.begin_group_drag(DragTarget::Keys(key), axis, at);
                        } else {
                            self.timeline_drag = Some(TimelineDrag::Key {
                                index,
                                range,
                                press: Some(at),
                            });
                        }
                    }
                    cx.notify();
                    return;
                }
                if event.click_count > 1 {
                    self.toggle_key_at(self.property, time, cx);
                    return;
                }
            }
        } else if let Some(clip) = clip {
            let edge = trim_handles(axis, &clip, clip_bounds(axis, &clip))
                .find_map(|(edge, bounds)| contains(bounds, at).then_some(edge))
                .unwrap_or(0);
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            if self.timeline_selection.clips.len() > 1
                && self.timeline_selection.clips.contains(&clip.id)
            {
                self.select_timeline_clip(clip.id, window, cx);
                if self.document.project.cues.iter().any(|cue| {
                    self.timeline_selection.clips.contains(&cue.id)
                        && axis.x(cue.end) - axis.x(cue.start) < MIN_EDITABLE_CLIP_WIDTH
                }) {
                    self.report("Zoom in to move all selected clips", cx);
                    return;
                }
                self.begin_group_drag(DragTarget::Clips(clip.id), axis, at);
                return;
            }
            self.select(clip.id, false, window, cx);
            self.timeline_drag = Some(TimelineDrag::Clip {
                id: clip.id,
                start: clip.start,
                end: clip.end,
                mouse_at: unsnapped,
                edge,
                layer: self.cue().map_or(0, |cue| cue.layer),
                press_y: at.y,
                draft: None,
            });
            return;
        }
        let area = if at.y < axis.y(axis.cue_lanes as f32 * axis.lane) || self.cue().is_none() {
            Area::Clips
        } else if at.y < axis.y(axis.graph_top()) {
            Area::Keys
        } else {
            Area::Curve
        };
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.timeline_drag = Some(TimelineDrag::Marquee(Marquee {
            origin: at,
            end: at,
            area,
            additive: toggle,
        }));
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn move_timeline(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.timeline_drag else {
            return;
        };
        if event.pressed_button != Some(drag.button()) {
            self.finish_timeline_drag(drag.button(), window, cx);
            self.finish_history();
            return;
        }
        self.update_timeline_drag(drag, event.position, window, cx);
    }

    fn update_timeline_drag(
        &mut self,
        drag: TimelineDrag,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bounds = if matches!(drag, TimelineDrag::Scrub(_)) {
            self.ruler_bounds.get()
        } else {
            self.timeline_bounds.get()
        };
        let axis = Axis::new(self.view, bounds).with_lanes(
            self.track_lane_height(),
            self.cue_lanes.get(),
            self.key_lane_count(),
        );
        let at = axis.time(position.x.clamp(axis.start_x(), axis.end_x()));
        let time = self.document.project.snap(at);
        let property = self.property;
        match drag {
            TimelineDrag::Scrub(_) => {
                self.scrub_to(if self.has_video_preview() { at } else { time }, window, cx)
            }
            TimelineDrag::Pan {
                origin,
                time,
                tracks,
                ..
            } => {
                let delta = position - origin;
                self.view.start =
                    time - f64::from(f32::from(delta.x)) / axis.width() * self.view.span;
                self.clamp_time_scroll();
                self.scroll_track(tracks - delta.y);
                cx.notify();
            }
            TimelineDrag::Layer { from, to, press } => {
                let layers = self.document.project.layer_ids();
                let row = axis.cue_lane_at(position.y);
                if (from != to || (position.y - press).abs() >= px(4.0))
                    && let Some(row) = row
                    && let Some(&target) = layers.get(row)
                    && target != to
                    && let Some(original) = layers.iter().position(|&id| id == from)
                {
                    self.timeline_motion
                        .preview_rows(layers.len(), original, row, Instant::now());
                    self.timeline_motion.scene = if from == target {
                        None
                    } else {
                        let mut scene = self.document.project.clone();
                        scene.move_layer(from, target);
                        Some(scene)
                    };
                    self.timeline_drag = Some(TimelineDrag::Layer {
                        from,
                        to: target,
                        press,
                    });
                    cx.notify();
                }
            }
            TimelineDrag::Clip {
                id,
                start,
                end,
                mouse_at,
                edge,
                layer,
                press_y,
                draft: previous,
            } => {
                let layers = self.document.project.layer_ids();
                let (target, new_layer) = if edge == 0 && (position.y - press_y).abs() >= px(4.0) {
                    self.clip_target(
                        axis,
                        position.y,
                        &layers,
                        layer,
                        previous.and_then(|draft| draft.new_layer),
                    )
                } else {
                    (layer, None)
                };
                let mut placement = ClipPlacement {
                    layer: target,
                    start,
                    end,
                    allowed: false,
                    swap_cue: None,
                    new_layer,
                    snap: None,
                };
                placement.retime(
                    &self.document.project,
                    axis,
                    id,
                    edge,
                    at - mouse_at,
                    !window.modifiers().alt,
                );
                let draft = ((layer, start, end) != (target, placement.start, placement.end))
                    .then_some(placement);
                if draft != previous {
                    let now = Instant::now();
                    if let Some(new_layer) = new_layer {
                        self.timeline_motion.open_row(
                            layers.len(),
                            new_layer == NewLayer::Above,
                            now,
                        );
                    } else if previous.is_some_and(|draft| draft.new_layer.is_some()) {
                        self.timeline_motion.restore_rows(now);
                    }
                    if let Some(from) = layers.iter().position(|&id| id == layer) {
                        let to = match new_layer {
                            Some(NewLayer::Above) => 0,
                            Some(NewLayer::Below) => layers.len(),
                            None => layers.iter().position(|&id| id == target).unwrap_or(from),
                        };
                        self.timeline_motion.preview_clip(id, from, to, now);
                    }
                    self.timeline_motion.scene = draft
                        .filter(|draft| draft.allowed && edge == 0)
                        .and_then(|draft| {
                            let mut scene = self.document.project.clone();
                            scene
                                .place_cue(id, draft.layer, draft.start, draft.end)
                                .ok()?;
                            Some(scene)
                        });
                    self.timeline_drag = Some(TimelineDrag::Clip {
                        id,
                        start,
                        end,
                        mouse_at,
                        edge,
                        layer,
                        press_y,
                        draft,
                    });
                    cx.notify();
                }
            }
            TimelineDrag::Group(drag) => {
                self.update_group_drag(drag, axis, position, window);
                cx.notify();
            }
            TimelineDrag::Marquee(mut marquee) => {
                marquee.end = position;
                self.timeline_drag = Some(TimelineDrag::Marquee(marquee));
                cx.notify();
            }
            TimelineDrag::Key {
                index,
                range,
                press,
            } => {
                if let Some(press) = press {
                    if (position - press).magnitude() < 4.0 {
                        return;
                    }
                    self.timeline_drag = Some(TimelineDrag::Key {
                        index,
                        range,
                        press: None,
                    });
                }
                let Some(cue) = self.cue() else {
                    return;
                };
                let Some(track) = cue.tracks.get(&property) else {
                    return;
                };
                let previous = index.checked_sub(1).map(|i| track.keys[i].at);
                let next = track.keys.get(index + 1).map(|key| key.at);
                let Some(to) = retime_key(&self.document.project, cue, at, previous, next, 0.00002)
                else {
                    return;
                };
                let to = to - cue.start;
                let track = self.cue_mut().unwrap().track_mut(property);
                track.keys[index].at = to;
                if !property.is_color() {
                    track.set_key_value(index, Value::Scalar(range.value(axis, position.y)));
                }
                self.note_change(cx);
            }
            TimelineDrag::Handle {
                index,
                incoming,
                range,
            } => {
                let Some(cue) = self.cue_mut() else {
                    return;
                };
                let start = cue.start;
                let track = cue.track_mut(property);
                let a = &track.keys[index];
                let b = &track.keys[index + 1];
                let x = (at - start - a.at) / (b.at - a.at);
                let value = range.value(axis, position.y);
                if property.is_color() {
                    let y = if index % 2 == 0 { value } else { 1.0 - value };
                    track.keys[index].curve.set_handle(incoming, [x, y]);
                } else {
                    let (a, b) = (a.value.scalar(), b.value.scalar());
                    let curve = &mut track.keys[index].curve;
                    curve.anchor_handles(a, b);
                    let index = usize::from(incoming);
                    curve.tangents.as_mut().unwrap()[index] = value - [a, b][index];
                    let y = if incoming {
                        curve.incoming[1]
                    } else {
                        curve.out[1]
                    };
                    curve.set_handle(incoming, [x, y]);
                }
                self.note_change(cx);
                self.inspector
                    .sync(self.cue(), self.playback.time, false, window, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Axis, ClipPlacement, FrameGrid, GUTTER, Project, TickScale, View, clip_hits, clips,
        cue_columns, editable_clip_bounds, visible_frame_ticks,
    };
    use gpui::{Bounds, point, px, size};

    #[test]
    fn clip_edges_snap_across_lanes_and_keep_move_duration() {
        let mut project = Project::default();
        let id = project.add(1.0, 2.0, "Drag");
        project.add(3.25, 4.25, "Target");
        project.cues[1].layer = 1;
        let axis = Axis::new(
            View::default(),
            Bounds::new(point(px(0.0), px(0.0)), size(px(1126.0), px(200.0))),
        );
        let draft = |start, end| ClipPlacement {
            start,
            end,
            layer: 0,
            allowed: true,
            swap_cue: None,
            new_layer: None,
            snap: None,
        };
        let mut trim = draft(1.0, 3.2);
        trim.snap_to_edges(&project, axis, id, 1, [1.0, 3.2]);
        assert_eq!((trim.start, trim.end, trim.snap), (1.0, 3.25, Some(3.25)));
        let mut moved = draft(2.2, 3.2);
        moved.snap_to_edges(&project, axis, id, 0, [2.2, 3.2]);
        assert_eq!(
            (moved.start, moved.end, moved.snap),
            (2.25, 3.25, Some(3.25))
        );
        project.add(3.24, 3.30, "Blocked on the destination lane");
        let mut blocked = draft(1.0, 3.2);
        blocked.snap_to_edges(&project, axis, id, 1, [1.0, 3.2]);
        assert_eq!((blocked.end, blocked.snap), (3.24, Some(3.24)));
    }

    #[test]
    fn clip_snaps_beside_a_cue_before_considering_a_layer_swap() {
        let mut project = Project::default();
        let id = project.add(1.0, 2.0, "Drag");
        project.add_layer_cue(3.0, 4.0, "Destination", 1);
        let axis = Axis::new(
            View::default(),
            Bounds::new(point(px(0.0), px(0.0)), size(px(1126.0), px(200.0))),
        );
        let original = ClipPlacement {
            start: 1.0,
            end: 2.0,
            layer: 1,
            allowed: true,
            swap_cue: None,
            new_layer: None,
            snap: None,
        };
        let mut moved = original;
        moved.retime(&project, axis, id, 0, 1.04, true);
        assert_eq!((moved.start, moved.end, moved.snap), (2.0, 3.0, Some(3.0)));
        assert_eq!(moved.swap_cue, None);

        let mut free = original;
        free.retime(&project, axis, id, 0, 1.04, false);
        assert_eq!(free.snap, None);
        assert!(free.swap_cue.is_some());
    }

    #[test]
    fn trim_snaps_to_an_imported_edge_before_the_frame_delta_changes() {
        let mut project = Project::default();
        project.fps = 293.0 / 12.0;
        let start = 1225.8839590443686;
        let end = 1226.3276450511944;
        let id = project.add(start, end, "Shape");
        project.add(1225.88, 1226.33, "Imported subtitle");
        project.cues[1].layer = 1;
        let axis = Axis::new(
            View {
                start: 1226.2,
                span: 0.19,
            },
            Bounds::new(point(px(0.0), px(0.0)), size(px(1126.0), px(200.0))),
        );
        let original = ClipPlacement {
            start,
            end,
            layer: 0,
            allowed: true,
            swap_cue: None,
            new_layer: None,
            snap: None,
        };
        let mut clicked = original;
        clicked.retime(&project, axis, id, 1, 0.0, true);
        assert!(clicked == original);
        let mut dragged = original;
        dragged.retime(&project, axis, id, 1, 0.0005, true);
        assert_eq!(dragged.end, 1226.33);
        assert_eq!(dragged.snap, Some(1226.33));
        let mut free = original;
        free.retime(&project, axis, id, 1, 0.0005, false);
        assert!(free == original);
    }

    #[test]
    fn zoom_keeps_the_pointer_time_when_playhead_has_room() {
        let mut view = View {
            start: 10.0,
            span: 10.0,
        };
        let pointer_time = 13.0;
        view.zoom(0.5, pointer_time);
        view.follow_playhead(12.0);
        assert_eq!((pointer_time - view.start) / view.span, 0.3);
    }

    #[test]
    fn clip_overview_changes_with_zoom_and_stays_stable_during_follow() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1126.0), px(200.0)));
        let mut view = View {
            start: 1080.0,
            span: 300.0,
        };
        assert!(Axis::new(view, bounds).shows_cue_overview());
        view.follow_playhead(1430.0);
        assert!(view.start > 1080.0);
        assert!(Axis::new(view, bounds).shows_cue_overview());
        view.zoom(0.25, 1430.0);
        assert!(!Axis::new(view, bounds).shows_cue_overview());
    }

    #[test]
    fn compact_clips_and_overview_marks_cannot_be_picked_or_box_selected() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1126.0), px(200.0)));
        let mut project = Project::default();
        project.add(1.0, 1.2, "Narrow clip");
        let wide = project.add(2.0, 6.0, "Wide clip");
        project.add(9.9, 14.0, "Only a small piece is visible");

        let detail = Axis::new(
            View {
                start: 0.0,
                span: 10.0,
            },
            bounds,
        );
        let marks = clips(&project, &[0], detail.view);
        assert!(editable_clip_bounds(detail, &marks[0]).is_none());
        assert!(editable_clip_bounds(detail, &marks[1]).is_some());
        assert!(editable_clip_bounds(detail, &marks[2]).is_none());
        assert_eq!(
            clip_hits(detail, bounds, &marks).collect::<Vec<_>>(),
            [wide]
        );

        let overview = Axis::new(
            View {
                start: 0.0,
                span: 110.0,
            },
            bounds,
        );
        assert!(overview.shows_cue_overview());
        assert!(clip_hits(overview, bounds, &marks).next().is_none());
    }

    #[test]
    fn playback_follows_the_margin_without_jumping_ahead() {
        let mut view = View {
            start: 8.0,
            span: 2.0,
        };
        for time in [9.71, 9.72, 9.73] {
            let previous = view.start;
            view.follow_playhead(time);
            assert!(view.start >= previous && view.start - previous < 0.011);
            assert!((time - view.start - 1.7).abs() < 1e-10);
        }

        view.zoom(0.25, view.start);
        view.follow_playhead(9.73);
        assert!(view.start <= 9.73 && view.end() > 9.73);

        view.follow_playhead(0.0);
        assert_eq!(view.start, 0.0);
    }

    #[test]
    fn ruler_keeps_one_tick_grid_when_panned() {
        let view = View {
            start: 9.6,
            span: 20.0,
        };
        let axis = Axis::new(
            view,
            Bounds::new(point(px(0.0), px(0.0)), size(px(900.0), px(30.0))),
        );
        let scale = TickScale::new(axis);
        assert_eq!(scale.seconds, 2.0);
        let ticks: Vec<_> = scale.ticks(view).collect();
        assert_eq!(ticks[0], (10.0, true));
        assert_eq!(ticks[1], (10.5, false));
        assert_eq!(ticks.last(), Some(&(29.5, false)));
        assert_eq!(
            scale
                .ticks(View {
                    start: 10.25,
                    ..view
                })
                .next(),
            Some((10.5, false)),
        );
        assert_eq!(scale.label(60.0).as_ref(), "01:00");
        let fractional = TickScale {
            seconds: 0.025,
            divisions: 5,
        };
        assert_eq!(fractional.label(0.025).as_ref(), "0.025s");
        assert_eq!(fractional.label(60.025).as_ref(), "01:00.025");
    }

    #[test]
    fn fine_ruler_draws_actual_variable_frame_starts() {
        let frames = FrameGrid::new(vec![0.0, 0.032, 0.087, 0.135], 0.205, 24.0);
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(900.0), px(30.0)));
        let fine = Axis::new(
            View {
                start: 0.04,
                span: 0.13,
            },
            bounds,
        );
        assert_eq!(
            visible_frame_ticks(fine, &frames, 24.0),
            Some(&[0.087, 0.135][..])
        );
        let coarse = Axis::new(
            View {
                start: 0.0,
                span: 25.0,
            },
            bounds,
        );
        assert_eq!(visible_frame_ticks(coarse, &frames, 24.0), None);
    }

    #[test]
    fn clip_moves_keep_their_frame_count_with_variable_intervals() {
        let mut project = Project {
            frames: FrameGrid::new(vec![0.0, 0.020, 0.070, 0.100, 0.180], 0.220, 24.0),
            ..Project::default()
        };
        let id = project.add(0.0, 0.070, "Two frames");
        let axis = Axis::new(
            View {
                start: 0.0,
                span: 0.25,
            },
            Bounds::new(point(px(0.0), px(0.0)), size(px(900.0), px(200.0))),
        );
        let mut moved = ClipPlacement {
            start: 0.0,
            end: 0.070,
            layer: 0,
            allowed: true,
            swap_cue: None,
            new_layer: None,
            snap: None,
        };
        moved.retime(&project, axis, id, 0, 0.064, false);
        assert_eq!((moved.start, moved.end), (0.070, 0.180));
        moved.retime(&project, axis, id, 1, -0.10, false);
        assert_eq!((moved.start, moved.end), (0.070, 0.100));
    }

    #[test]
    fn cue_overview_merges_intervals_into_screen_columns() {
        let axis = Axis::new(
            View {
                start: 0.0,
                span: 1000.0,
            },
            Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(GUTTER + super::SCROLLBAR + 100.0), px(90.0)),
            ),
        );
        let intervals = (0..500).map(|i| (f64::from(i) * 2.0, f64::from(i) * 2.0 + 1.0));
        assert_eq!(
            cue_columns(axis, intervals),
            vec![(axis.start_x(), axis.end_x())],
        );
        let start = axis.start_x();
        assert_eq!(
            cue_columns(
                axis,
                [(-5.0, 30.0), (200.0, 210.0), (990.0, 1020.0)].into_iter()
            ),
            vec![
                (start, start + px(4.0)),
                (start + px(20.0), start + px(24.0)),
                (start + px(96.0), axis.end_x())
            ],
        );
    }

    #[test]
    fn cue_overview_groups_stay_at_the_same_times_while_panning() {
        let bounds = Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(GUTTER + super::SCROLLBAR + 100.0), px(90.0)),
        );
        let cues = [(240.0, 250.0), (287.0, 295.0), (371.0, 376.0)];
        for start in [190.0, 205.0, 249.0, 253.0] {
            let axis = Axis::new(
                View {
                    start,
                    span: 1000.0,
                },
                bounds,
            );
            let paint = axis.cue_paint_view();
            assert_eq!(
                cue_columns(
                    axis,
                    cues.into_iter()
                        .filter(|&(a, b)| b > paint.start && a < paint.end()),
                ),
                vec![
                    (axis.x(240.0_f64.max(start)), axis.x(320.0)),
                    (axis.x(360.0), axis.x(400.0)),
                ],
            );
        }
    }
}
