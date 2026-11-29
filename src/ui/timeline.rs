use gpui::{prelude::*, *};
use gpui_component::menu::ContextMenuExt;
use gpui_component::scroll::{Scrollbar, ScrollbarShow};

use super::drawing::{contains, diamond, fill_rect, label, line, offset, text_run};
use super::{
    ACCENT, ACCENT_BG, BASE, Editor, FIELD, LINE, MONO, MUTED, PANEL, PLAYHEAD, TEXT, icon_button,
};
use crate::model::cue_tools::{READING_LIMIT, READING_TARGET, character_count};
use crate::model::{Cue, Keyframe, Property, Track, Value, timecode};

pub(super) const GUTTER: f32 = 126.0;
pub(super) const RULER_HEIGHT: f32 = 30.0;
const RULER_LABEL_HEIGHT: f32 = 16.0;
const SCROLLBAR: f32 = 12.0;
const MIN_GRAPH_HEIGHT: f32 = 250.0;
const CURVE_HEADER: f32 = 23.0;
const LANE: f32 = 21.0;
const KEY_LANE: f32 = 18.0;
const CUE_LANES: usize = 3;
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
        CURVE_HEADER + MIN_GRAPH_HEIGHT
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

const CUE_ROW_HEIGHT: f32 = 31.0;

#[derive(Clone, Copy)]
pub(super) struct CueListMotion {
    started: std::time::Instant,
    from: Pixels,
    to: Pixels,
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

    fn curve_header_top(self) -> f32 {
        self.key_lane_top(self.key_lanes)
    }

    fn graph_top(self) -> f32 {
        self.curve_header_top() + CURVE_HEADER
    }

    fn key_lane_top(self, index: usize) -> f32 {
        key_lanes_top(self.lane, self.cue_lanes) + KEY_LANE * index as f32
    }

    fn key_lane_at(self, y: Pixels) -> Option<usize> {
        let offset = f32::from(y - self.y(self.key_lane_top(0)));
        (offset >= 0.0 && y < self.y(self.curve_header_top()))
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

    pub(super) fn dense_cues(self, count: usize) -> bool {
        count as f64 * 12.0 > self.width()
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
    let mut columns: Vec<(Pixels, Pixels)> = Vec::new();
    let start = axis.start_x();
    let limit = axis.end_x();
    // Snap sorted intervals to screen columns, then merge overlapping rectangles.
    let column = px(4.0);
    for (a, b) in intervals {
        let left = start + column * ((axis.x(a) - start) / column).floor();
        let right = start + column * ((axis.x(b) - start) / column).ceil();
        let left = left.max(start);
        let right = right.max(left + column).min(limit);
        if left >= right {
            continue;
        }
        if let Some(previous) = columns.last_mut()
            && left <= previous.1
        {
            previous.1 = previous.1.max(right);
        } else {
            columns.push((left, right));
        }
    }
    columns
}

#[derive(Clone)]
struct Clip {
    id: u64,
    start: f64,
    end: f64,
    text: String,
    lane: usize,
}

fn clips(cues: Vec<&Cue>, view: View) -> (Vec<Clip>, usize) {
    let mut last = [f64::NEG_INFINITY; CUE_LANES];
    let mut lanes = 1;
    let mut visible = Vec::new();
    for cue in cues {
        let lane = last
            .iter()
            .position(|end| *end <= cue.start)
            .unwrap_or(CUE_LANES - 1);
        last[lane] = last[lane].max(cue.end);
        lanes = lanes.max(lane + 1);
        if cue.end >= view.start && cue.start <= view.end() {
            visible.push(Clip {
                id: cue.id,
                start: cue.start,
                end: cue.end,
                text: cue.text.lines().next().unwrap_or_default().to_owned(),
                lane,
            });
        }
    }
    (visible, lanes)
}

fn clip_bounds(axis: Axis, clip: &Clip) -> Bounds<Pixels> {
    let x = axis.x(clip.start).max(axis.start_x());
    let end = axis.x(clip.end).min(axis.end_x());
    let y = axis.y(3.0 + clip.lane as f32 * axis.lane);
    Bounds::new(
        point(x, y),
        size((end - x).max(px(2.0)), px(axis.lane - 3.0)),
    )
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
        let top = axis.y(axis.graph_top() + 7.0);
        let height = (axis.bounds.bottom() - px(12.0) - top).max(px(1.0));
        top + height * ((self.max - value) / (self.max - self.min)) as f32
    }

    fn value(self, axis: Axis, y: Pixels) -> f64 {
        let a = self.y(axis, self.min);
        let b = self.y(axis, self.max);
        self.max - f64::from(f32::from(y - b) / f32::from(a - b)) * (self.max - self.min)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ScrollDirection {
    Time,
    Tracks,
}

impl ScrollDirection {
    fn coordinate(self, point: Point<Pixels>) -> Pixels {
        match self {
            Self::Time => point.x,
            Self::Tracks => point.y,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ScrollGeometry {
    start: Pixels,
    travel: Pixels,
    thumb: Pixels,
    before: Pixels,
    limit: f64,
}

impl ScrollGeometry {
    fn new(start: Pixels, length: Pixels, view: f64, extent: f64, offset: f64) -> Self {
        let limit = (extent - view).max(0.0);
        let thumb = (length * (view / extent.max(view).max(1.0)) as f32)
            .max(px(26.0))
            .min(length);
        let travel = length - thumb;
        let before = if limit > 0.0 {
            travel * (offset.clamp(0.0, limit) / limit) as f32
        } else {
            px(0.0)
        };
        Self {
            start,
            travel,
            thumb,
            before,
            limit,
        }
    }

    fn offset(self, cursor: Pixels, grip: Pixels) -> f64 {
        if self.travel > px(0.0) {
            self.limit * f64::from(((cursor - self.start - grip) / self.travel).clamp(0.0, 1.0))
        } else {
            0.0
        }
    }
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
    Scrollbar {
        direction: ScrollDirection,
        geometry: ScrollGeometry,
        grip: Pixels,
    },
    Clip {
        id: u64,
        start: f64,
        end: f64,
        mouse_at: f64,
        edge: i8,
    },
    Key {
        index: usize,
        range: Range,
        press: Option<Point<Pixels>>,
        time_only: bool,
    },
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

    fn paint(&self, axis: Axis, time: f64, window: &mut Window) {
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
                rgb(0x1c2b39),
            );
        }
        for fraction in [0.0, 0.5, 1.0] {
            let y = self.range.y(
                axis,
                self.range.min + fraction * (self.range.max - self.range.min),
            );
            line(
                window,
                point(axis.start_x(), y),
                point(axis.end_x(), y),
                LINE,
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
                line(window, point(from, y), point(to, y), ACCENT, 1.0);
            }
            return;
        }
        let first = self.point(axis, 0);
        let last = self.point(axis, self.keys.len() - 1);
        if first.x > from {
            line(window, point(from, first.y), first, ACCENT, 1.6);
        }
        if last.x < to {
            line(window, last, point(to, last.y), ACCENT, 1.6);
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
                window.paint_path(path, rgb(ACCENT));
            }
        }
        for (index, incoming) in self.handles() {
            let at = self.handle(axis, index, incoming);
            line(
                window,
                self.point(axis, index + usize::from(incoming)),
                at,
                0x6596bd,
                1.0,
            );
            fill_rect(
                window,
                Bounds::new(offset(at, -3.5, -3.5), size(px(7.0), px(7.0))),
                rgb(ACCENT),
            );
        }
        for (index, key) in self.keys.iter().enumerate() {
            let at = self.point(axis, index);
            if at.x >= axis.start_x() && at.x <= axis.end_x() {
                diamond(
                    window,
                    at,
                    6.0,
                    if self.selected == Some(index) {
                        PLAYHEAD
                    } else {
                        ACCENT
                    },
                );
                if self.property.is_color() {
                    let [r, g, b] = key.value.rgb();
                    diamond(window, at, 3.5, u32::from_be_bytes([0, r, g, b]));
                }
            }
        }
    }
}

fn cue_rect(
    window: &mut Window,
    cx: &mut App,
    bounds: Bounds<Pixels>,
    clip: &Clip,
    selected: bool,
    compact: bool,
) {
    let fill_color = if selected { 0x2f5879 } else { 0x263d4d };
    let border = if selected { ACCENT } else { 0x496171 };
    window.paint_quad(quad(
        bounds,
        px(3.0),
        rgb(fill_color),
        px(1.0),
        rgb(border),
        BorderStyle::Solid,
    ));
    if bounds.size.width > px(26.0) {
        let label = if clip.text.is_empty() {
            format!("Cue {}", clip.id)
        } else {
            clip.text.clone()
        };
        let (size, y) = if compact { (9.0, 0.0) } else { (10.5, 1.5) };
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            super::drawing::label(
                window,
                cx,
                offset(bounds.origin, 6.0, y),
                label,
                size,
                TEXT,
                false,
            );
        });
    }
}

fn ruler(axis: Axis, window: &mut Window, cx: &mut App) {
    let scale = TickScale::new(axis);
    for (time, major) in scale.ticks(axis.view) {
        let x = axis.x(time);
        let y = axis.y(if major {
            RULER_HEIGHT - 10.0
        } else {
            RULER_HEIGHT - 6.0
        });
        line(
            window,
            point(x, y),
            point(x, axis.y(RULER_HEIGHT)),
            MUTED,
            if major { 0.9 } else { 0.5 },
        );
        if major {
            let text = scale.label(time);
            let run = text_run(text.len(), font(MONO), rgb(MUTED).into());
            let shape = window
                .text_system()
                .shape_line(text, px(10.5), &[run], None);
            let left = axis.start_x() + px(3.0);
            let right = axis.end_x() - shape.width - px(3.0);
            if right >= left {
                let at = point((x - shape.width / 2.0).clamp(left, right), axis.y(1.0));
                let _ = shape.paint(at, px(RULER_LABEL_HEIGHT), window, cx);
            }
        }
    }
}

fn grid(axis: Axis, window: &mut Window) {
    for (time, _) in TickScale::new(axis)
        .ticks(axis.view)
        .filter(|(_, major)| *major)
    {
        let x = axis.x(time);
        line(
            window,
            point(x, axis.bounds.top()),
            point(x, axis.bounds.bottom()),
            LINE,
            0.7,
        );
    }
}

fn playhead(axis: Axis, time: f64, top: f32, window: &mut Window) {
    if time < axis.view.start || time > axis.view.end() {
        return;
    }
    let x = axis.x(time);
    let ruler = top == 0.0;
    let y = axis.y(if ruler { RULER_LABEL_HEIGHT } else { top });
    line(
        window,
        point(x, y),
        point(x, axis.bounds.bottom()),
        PLAYHEAD,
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
            window.paint_path(path, rgb(PLAYHEAD));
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
        self.cue().map_or(0, |cue| animated_tracks(cue).count())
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

    fn track_scrollbar(&self, direction: ScrollDirection, cx: &mut Context<Self>) -> Stateful<Div> {
        let view = self.view;
        let extent = self.time_extent();
        let offset_y = self.timeline_y;
        let selected = self.selected.is_some();
        let key_lanes = self.key_lane_count();
        let cue_lanes = self.cue_lanes.get();
        let lane = self.track_lane_height();
        let active = matches!(self.timeline_drag, Some(TimelineDrag::Scrollbar { direction: active, .. }) if active == direction);
        div()
            .id(match direction {
                ScrollDirection::Time => "timeline-scroll-x",
                ScrollDirection::Tracks => "timeline-scroll-y",
            })
            .absolute()
            .right_0()
            .bg(rgb(PANEL))
            .cursor_pointer()
            .map(|bar| match direction {
                ScrollDirection::Time => bar
                    .left(px(GUTTER))
                    .right(px(SCROLLBAR))
                    .bottom_0()
                    .h(px(SCROLLBAR)),
                ScrollDirection::Tracks => bar.top_0().bottom(px(SCROLLBAR)).w(px(SCROLLBAR)),
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, window, cx| {
                    this.scrollbar_down(direction, event, window, cx);
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| match direction {
                        ScrollDirection::Time => ScrollGeometry::new(
                            bounds.left(),
                            bounds.size.width,
                            view.span,
                            extent,
                            view.start,
                        ),
                        ScrollDirection::Tracks => ScrollGeometry::new(
                            bounds.top(),
                            bounds.size.height,
                            f64::from(f32::from(bounds.size.height)),
                            f64::from(f32::from(timeline_height(
                                bounds.size.height,
                                selected,
                                lane,
                                cue_lanes,
                                key_lanes,
                            ))),
                            f64::from(f32::from(offset_y)),
                        ),
                    },
                    move |bounds, metric, window, _| {
                        let along = metric.start + metric.before;
                        let thumb = match direction {
                            ScrollDirection::Time => Bounds::new(
                                point(along, bounds.top() + px(3.0)),
                                size(metric.thumb, px(6.0)),
                            ),
                            ScrollDirection::Tracks => Bounds::new(
                                point(bounds.left() + px(3.0), along),
                                size(px(6.0), metric.thumb),
                            ),
                        };
                        if thumb.size.width > px(0.0) && thumb.size.height > px(0.0) {
                            window.paint_quad(quad(
                                thumb,
                                px(3.0),
                                rgb(if active {
                                    ACCENT
                                } else if metric.limit > 0.0 {
                                    0x697887
                                } else {
                                    LINE
                                }),
                                px(0.0),
                                rgb(LINE),
                                BorderStyle::Solid,
                            ));
                        }
                    },
                )
                .size_full(),
            )
    }

    fn scrollbar_down(
        &mut self,
        direction: ScrollDirection,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window);
        self.view_transition = None;
        let viewport = self.timeline_viewport.get();
        let axis = Axis::new(self.view, viewport);
        let geometry = match direction {
            ScrollDirection::Time => ScrollGeometry::new(
                axis.start_x(),
                px(axis.width() as f32),
                self.view.span,
                self.time_extent(),
                self.view.start,
            ),
            ScrollDirection::Tracks => ScrollGeometry::new(
                viewport.top(),
                viewport.size.height,
                f64::from(f32::from(viewport.size.height)),
                f64::from(f32::from(self.track_height(viewport.size.height))),
                f64::from(f32::from(self.timeline_y)),
            ),
        };
        if geometry.limit > 0.0 {
            let cursor = direction.coordinate(event.position);
            let grip = cursor - geometry.start - geometry.before;
            let grip = if px(0.0) <= grip && grip <= geometry.thumb {
                grip
            } else {
                geometry.thumb * 0.5
            };
            self.timeline_drag = Some(TimelineDrag::Scrollbar {
                direction,
                geometry,
                grip,
            });
            self.set_scrollbar(direction, geometry.offset(cursor, grip));
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn set_scrollbar(&mut self, direction: ScrollDirection, offset: f64) {
        match direction {
            ScrollDirection::Time => {
                self.view.start = offset;
                self.clamp_time_scroll();
            }
            ScrollDirection::Tracks => self.scroll_track(px(offset as f32)),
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
        let bounds = self.ruler_bounds.clone();
        let view = self.view;
        let time = self.time;
        div()
            .relative()
            .h(px(RULER_HEIGHT))
            .flex_none()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::ruler_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::ruler_down))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let axis = Axis::new(this.view, this.ruler_bounds.get());
                this.pan_zoom_timeline(axis, event);
                cx.stop_propagation();
                cx.notify();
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
                                ruler(axis, window, cx);
                                playhead(axis, time, 0.0, window);
                            },
                        );
                        line(
                            window,
                            point(axis.start_x(), axis.bounds.top()),
                            point(axis.start_x(), axis.bounds.bottom()),
                            LINE,
                            1.0,
                        );
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(8.0))
                    .top(px(1.0))
                    .flex()
                    .gap(px(3.0))
                    .child(icon_button(
                        "ruler-zoom-out",
                        "zoom-out",
                        "Zoom out",
                        false,
                        true,
                        cx.listener(|this, _, window, cx| this.zoom_view(1.5, window, cx)),
                    ))
                    .child(icon_button(
                        "ruler-zoom-in",
                        "zoom-in",
                        "Zoom in",
                        false,
                        true,
                        cx.listener(|this, _, window, cx| this.zoom_view(1.0 / 1.5, window, cx)),
                    ))
                    .child(icon_button(
                        "ruler-fit",
                        "arrows-maximize",
                        "Fit timeline",
                        false,
                        true,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_timeline_fit(window, cx);
                        }),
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
        self.start_scrub(self.project.snap(axis.time(event.position.x)), window, cx);
        cx.stop_propagation();
    }

    pub(super) fn timeline(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (visible, cue_lanes) = clips(self.project.sorted(), self.view);
        self.cue_lanes.set(cue_lanes);
        let state = self.timeline_bounds.clone();
        let viewport_state = self.timeline_viewport.clone();
        let scroll = self.timeline_y;
        let lane = self.track_lane_height();
        let view = self.view;
        let time = self.time;
        let selected = self.cue().cloned();
        let has_cue = selected.is_some();
        let key_lanes = selected
            .as_ref()
            .map_or(0, |cue| animated_tracks(cue).count());
        let fps = self.project.fps;
        let current_frame = self.project.frame(time);
        let property = self.property;
        let key = self.graph_key();
        let drag = self.timeline_drag;
        let graph_range = self.graph_range;
        let target = cx.entity().downgrade();
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .bg(rgb(BASE))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::timeline_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::timeline_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, _| {
                    let axis = this.timeline_axis();
                    this.context_cue = this.cue_at(axis, event.position).map(|clip| clip.id);
                }),
            )
            .on_scroll_wheel(cx.listener(Self::scroll_timeline))
            .child(
                canvas(
                    move |bounds, _, _| {
                        let viewport_height = (bounds.size.height - px(SCROLLBAR)).max(px(0.0));
                        let viewport =
                            Bounds::new(bounds.origin, size(bounds.size.width, viewport_height));
                        let height =
                            timeline_height(viewport_height, has_cue, lane, cue_lanes, key_lanes);
                        let scroll = scroll.clamp(px(0.0), height - viewport_height);
                        let bounds = Bounds::new(
                            bounds.origin - point(px(0.0), scroll),
                            size(bounds.size.width, height),
                        );
                        viewport_state.set(viewport);
                        state.set(bounds);
                        (
                            Axis::new(view, bounds).with_lanes(lane, cue_lanes, key_lanes),
                            viewport,
                        )
                    },
                    move |_, (axis, viewport), window, cx| {
                        window.with_content_mask(
                            Some(ContentMask { bounds: viewport }),
                            |window| {
                                let left = Bounds::new(
                                    axis.bounds.origin,
                                    size(px(GUTTER), axis.bounds.size.height),
                                );
                                fill_rect(window, left, rgb(PANEL));
                                label(
                                    window,
                                    cx,
                                    offset(axis.bounds.origin, 13.0, 8.0),
                                    "Subtitles",
                                    12.0,
                                    TEXT,
                                    false,
                                );
                                if let Some(cue) = &selected {
                                    for (row, (track, _)) in animated_tracks(cue).enumerate() {
                                        let top = axis.key_lane_top(row);
                                        fill_rect(
                                            window,
                                            Bounds::new(
                                                point(axis.bounds.left(), axis.y(top)),
                                                size(
                                                    axis.end_x() - axis.bounds.left(),
                                                    px(KEY_LANE),
                                                ),
                                            ),
                                            rgb(if track == property {
                                                0x23384a
                                            } else if row % 2 == 0 {
                                                0x1d232a
                                            } else {
                                                0x20262d
                                            }),
                                        );
                                        label(
                                            window,
                                            cx,
                                            offset(axis.bounds.origin, 13.0, top + 2.0),
                                            track.label(),
                                            11.0,
                                            if track == property { ACCENT } else { MUTED },
                                            false,
                                        );
                                        line(
                                            window,
                                            point(axis.bounds.left(), axis.y(top)),
                                            point(axis.end_x(), axis.y(top)),
                                            LINE,
                                            1.0,
                                        );
                                    }
                                }
                                line(
                                    window,
                                    point(axis.start_x(), axis.bounds.top()),
                                    point(axis.start_x(), axis.bounds.bottom()),
                                    LINE,
                                    1.0,
                                );
                                window.with_content_mask(
                                    Some(ContentMask {
                                        bounds: axis.audio_rect(),
                                    }),
                                    |window| {
                                        grid(axis, window);
                                        let selected_id = selected.as_ref().map(|cue| cue.id);
                                        let unselected = visible
                                            .iter()
                                            .filter(|clip| Some(clip.id) != selected_id);
                                        if axis.dense_cues(visible.len()) {
                                            for lane in 0..CUE_LANES {
                                                paint_cue_overview(
                                                    axis,
                                                    unselected
                                                        .clone()
                                                        .filter(|clip| clip.lane == lane)
                                                        .map(|clip| (clip.start, clip.end)),
                                                    axis.y(6.0 + lane as f32 * axis.lane),
                                                    px((axis.lane - 9.0).max(3.0)),
                                                    rgb(0x496171),
                                                    window,
                                                );
                                            }
                                        } else {
                                            for clip in unselected {
                                                cue_rect(
                                                    window,
                                                    cx,
                                                    clip_bounds(axis, clip),
                                                    clip,
                                                    false,
                                                    false,
                                                );
                                            }
                                        }
                                        if let Some(clip) =
                                            visible.iter().find(|clip| Some(clip.id) == selected_id)
                                        {
                                            cue_rect(
                                                window,
                                                cx,
                                                clip_bounds(axis, clip),
                                                clip,
                                                true,
                                                false,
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
                                                    line(
                                                        window,
                                                        point(left, center),
                                                        point(right, center),
                                                        if track == property {
                                                            0x4b7698
                                                        } else {
                                                            LINE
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
                                                        let at_frame = (at * fps + 1e-7).floor()
                                                            as u64
                                                            == current_frame;
                                                        let focused =
                                                            track == property && key == Some(index);
                                                        diamond(
                                                            window,
                                                            point(x, center),
                                                            if focused { 5.0 } else { 4.0 },
                                                            if focused || at_frame {
                                                                PLAYHEAD
                                                            } else {
                                                                ACCENT
                                                            },
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(cue) = &selected {
                                            let bounds = Bounds::new(
                                                point(axis.start_x(), axis.y(axis.graph_top())),
                                                size(
                                                    px(axis.width() as f32),
                                                    axis.bounds.bottom() - axis.y(axis.graph_top()),
                                                ),
                                            );
                                            window.with_content_mask(
                                                Some(ContentMask { bounds }),
                                                |window| {
                                                    Graph::new(
                                                        cue,
                                                        property,
                                                        key,
                                                        drag,
                                                        graph_range,
                                                    )
                                                    .paint(axis, time, window);
                                                },
                                            );
                                        }
                                        playhead(axis, time, 2.0, window);
                                    },
                                );
                                if selected.is_some() {
                                    let top = axis.y(axis.curve_header_top());
                                    let bounds = Bounds::new(
                                        point(axis.bounds.left(), top),
                                        size(axis.end_x() - axis.bounds.left(), px(CURVE_HEADER)),
                                    );
                                    fill_rect(window, bounds, rgb(FIELD));
                                    line(
                                        window,
                                        bounds.origin,
                                        point(bounds.right(), top),
                                        0x596673,
                                        1.0,
                                    );
                                    line(
                                        window,
                                        point(bounds.left(), bounds.bottom()),
                                        point(bounds.right(), bounds.bottom()),
                                        LINE,
                                        1.0,
                                    );
                                    label(
                                        window,
                                        cx,
                                        offset(bounds.origin, 13.0, 5.0),
                                        "Curve editor",
                                        11.0,
                                        TEXT,
                                        false,
                                    );
                                    label(
                                        window,
                                        cx,
                                        point(axis.start_x() + px(9.0), top + px(5.0)),
                                        property.label(),
                                        11.0,
                                        MUTED,
                                        false,
                                    );
                                    if graph_range.is_some() {
                                        label(
                                            window,
                                            cx,
                                            point(bounds.right() - px(42.0), top + px(5.0)),
                                            "Fit Y",
                                            11.0,
                                            ACCENT,
                                            false,
                                        );
                                    }
                                }
                            },
                        );
                    },
                )
                .size_full(),
            )
            .child(self.track_scrollbar(ScrollDirection::Time, cx))
            .child(self.track_scrollbar(ScrollDirection::Tracks, cx))
            .context_menu(move |menu, _, cx| Self::context_menu(menu, &target, cx))
    }

    fn scroll_timeline(
        &mut self,
        event: &ScrollWheelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.view_transition = None;
        let axis = self.timeline_axis();
        let delta = event.delta.pixel_delta(px(26.0));
        // X11 can put a shifted vertical wheel event into the horizontal delta.
        let wheel = if delta.y == px(0.0) { delta.x } else { delta.y };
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
        } else {
            if event.modifiers.shift && !event.modifiers.alt && !horizontal_modifier {
                let viewport = self.timeline_viewport.get();
                let relative = event.position.y - viewport.top();
                let height = self.track_height(viewport.size.height);
                self.timeline_track_scale =
                    (self.timeline_track_scale * (f32::from(wheel) * 0.006).exp()).clamp(0.65, 2.5);
                let new_height = self.track_height(viewport.size.height);
                self.scroll_track((self.timeline_y + relative) * (new_height / height) - relative);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            self.pan_zoom_timeline(axis, event);
            if !event.modifiers.alt && !event.modifiers.control && !event.modifiers.platform {
                self.scroll_track(self.timeline_y - delta.y);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn pan_zoom_timeline(&mut self, axis: Axis, event: &ScrollWheelEvent) {
        self.view_transition = None;
        let delta = event.delta.pixel_delta(px(26.0));
        if event.modifiers.alt {
            let factor = (-f64::from(f32::from(delta.y)) * 0.007).exp();
            self.view.zoom(factor, axis.time(event.position.x));
        } else {
            let offset = if event.modifiers.control || event.modifiers.platform {
                if delta.x != px(0.0) { delta.x } else { delta.y }
            } else {
                delta.x
            };
            self.view.start -= f64::from(f32::from(offset)) / axis.width() * self.view.span;
        }
        self.clamp_time_scroll();
    }

    fn cue_at(&self, axis: Axis, at: Point<Pixels>) -> Option<Clip> {
        clips(self.project.sorted(), axis.view)
            .0
            .into_iter()
            .rev()
            .filter(|clip| contains(clip_bounds(axis, clip), at))
            .max_by_key(|clip| Some(clip.id) == self.selected)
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
            if matches!(drag, TimelineDrag::Scrub(_)) {
                self.seek(self.time, window, cx);
            }
            cx.notify();
        }
    }

    fn timeline_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = self.timeline_axis();
        let at = event.position;
        let hit_lane = axis.key_lane_at(at.y).and_then(|row| {
            let cue = self.cue()?;
            let (property, track) = animated_tracks(cue).nth(row)?;
            let index = track
                .keys
                .iter()
                .enumerate()
                .filter(|(_, key)| cue.start + key.at <= cue.end)
                .min_by_key(|(_, key)| (axis.x(cue.start + key.at) - at.x).abs())
                .filter(|(_, key)| {
                    at.x >= axis.start_x() && (axis.x(cue.start + key.at) - at.x).abs() <= px(7.0)
                })
                .map(|(index, _)| index);
            Some((property, index))
        });
        if event.button == MouseButton::Left
            && !(event.modifiers.shift && event.modifiers.alt)
            && let Some((property, index)) = hit_lane
        {
            self.focus.focus(window);
            self.choose_property(property, cx);
            if let Some(index) = index {
                self.key = Some(index);
                self.timeline_drag = Some(TimelineDrag::Key {
                    index,
                    range: Graph::new(
                        self.cue().unwrap(),
                        property,
                        self.key,
                        None,
                        self.graph_range,
                    )
                    .range,
                    press: Some(at),
                    time_only: true,
                });
            }
            cx.stop_propagation();
            return;
        }
        if event.button == MouseButton::Left
            && self.cue().is_some()
            && at.y >= axis.y(axis.curve_header_top())
            && at.y < axis.y(axis.graph_top())
        {
            if at.x >= axis.end_x() - px(56.0) && self.graph_range.take().is_some() {
                cx.notify();
            }
            return;
        }
        if at.x < axis.start_x() {
            if event.button == MouseButton::Left && at.y < axis.y(axis.key_lane_top(0)) {
                self.clear_cue_selection(cx);
            }
            return;
        }
        self.focus.focus(window);
        self.view_transition = None;
        let unsnapped = axis.time(at.x);
        let time = self.project.snap(unsnapped);
        if event.button == MouseButton::Middle || (event.modifiers.shift && event.modifiers.alt) {
            self.begin_timeline_pan(event, window, cx);
            return;
        }
        if at.y >= axis.y(axis.graph_top()) {
            if let Some(cue) = self.cue() {
                let graph = Graph::new(
                    cue,
                    self.property,
                    self.graph_key(),
                    self.timeline_drag,
                    self.graph_range,
                );
                let near = |point: Point<Pixels>| {
                    (point.x - at.x).abs() <= px(7.0) && (point.y - at.y).abs() <= px(7.0)
                };
                let handle = graph
                    .handles()
                    .find(|(index, incoming)| near(graph.handle(axis, *index, *incoming)));
                if let Some((index, incoming)) = handle {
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
                    self.timeline_drag = Some(TimelineDrag::Key {
                        index,
                        range: graph.range,
                        press: Some(at),
                        time_only: false,
                    });
                    self.key = Some(index);
                    cx.notify();
                    return;
                }
                if event.click_count > 1 {
                    self.toggle_key_at(self.property, time, cx);
                    return;
                }
            }
        } else if let Some(clip) = self.cue_at(axis, at) {
            let from = axis.x(clip.start);
            let to = axis.x(clip.end);
            let edge = if (at.x - from).abs() < px(6.0) {
                -1
            } else if (at.x - to).abs() < px(6.0) {
                1
            } else {
                0
            };
            self.select(clip.id, true, window, cx);
            self.timeline_drag = Some(TimelineDrag::Clip {
                id: clip.id,
                start: clip.start,
                end: clip.end,
                mouse_at: unsnapped,
                edge,
            });
            return;
        }
        if at.y < axis.y(axis.key_lane_top(0)) {
            self.clear_cue_selection(cx);
        } else {
            self.key = None;
            cx.notify();
        }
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
        let position = event.position;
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
        let time = self.project.snap(at);
        let property = self.property;
        let interval = 1.0 / self.project.fps;
        match drag {
            TimelineDrag::Scrub(_) => self.scrub_to(time, window, cx),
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
            TimelineDrag::Scrollbar {
                direction,
                geometry,
                grip,
            } => {
                self.set_scrollbar(
                    direction,
                    geometry.offset(direction.coordinate(position), grip),
                );
                cx.notify();
            }
            TimelineDrag::Clip {
                id,
                start,
                end,
                mouse_at,
                edge,
            } => {
                let delta = ((at - mouse_at) / interval).round() * interval;
                let (start, end) = match edge {
                    -1 => ((start + delta).clamp(0.0, (end - interval).max(0.0)), end),
                    1 => (start, (end + delta).max(start + interval)),
                    _ => (
                        (start + delta).max(0.0),
                        (start + delta).max(0.0) + (end - start),
                    ),
                };
                if let Some(cue) = self.project.cues.iter_mut().find(|cue| cue.id == id)
                    && (cue.start != start || cue.end != end)
                {
                    cue.start = start;
                    cue.end = end;
                    self.note_change(cx);
                    self.seek(start, window, cx);
                }
            }
            TimelineDrag::Key {
                index,
                range,
                press,
                time_only,
            } => {
                if let Some(press) = press {
                    if (position - press).magnitude() < 4.0 {
                        return;
                    }
                    self.timeline_drag = Some(TimelineDrag::Key {
                        index,
                        range,
                        press: None,
                        time_only,
                    });
                }
                let Some(cue) = self.cue_mut() else {
                    return;
                };
                let start = cue.start;
                let local = time - start;
                let duration = cue.end - start;
                let track = cue.track_mut(property);
                let left = index
                    .checked_sub(1)
                    .map_or(0.0, |i| track.keys[i].at + 0.00002);
                let right = track
                    .keys
                    .get(index + 1)
                    .map_or(duration, |key| duration.min(key.at - 0.00002));
                if left > right {
                    return;
                }
                let to = local.clamp(left, right);
                track.keys[index].at = to;
                if !time_only && !property.is_color() {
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
                    .sync(self.cue(), self.time, false, window, cx);
            }
        }
    }

    pub(super) fn cue_list(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cues = self.project.sorted();
        let selected = self.selected;
        let scroll = self.cue_list_scroll.0.borrow().base_handle.clone();
        let selected_row = selected.and_then(|id| {
            cues.iter()
                .position(|cue| cue.id == id)
                .map(|index| (id, index))
        });
        if self.cue_list_revealed.replace(selected_row) != selected_row
            && let Some((_, index)) = selected_row
        {
            let height = scroll.bounds().size.height;
            if height > px(0.0) {
                let top = px(CUE_ROW_HEIGHT) * index;
                let origin = -scroll.offset().y;
                if top < origin || top + px(CUE_ROW_HEIGHT) > origin + height {
                    self.move_cue_list_scroll(
                        &scroll,
                        height / 2.0 - top - px(CUE_ROW_HEIGHT / 2.0),
                    );
                    let editor = cx.entity().downgrade();
                    window.defer(cx, move |window, cx| {
                        let _ = editor.update(cx, |this, cx| this.ensure_task(window, cx));
                    });
                }
            } else {
                self.cue_list_scroll
                    .scroll_to_item(index, ScrollStrategy::Center);
            }
        }
        let columns = |labels: [&str; 5]| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(28.0))
                .px(px(12.0))
                .gap(px(8.0))
                .bg(rgb(PANEL))
                .border_b_1()
                .border_color(rgb(LINE))
                .text_color(rgb(MUTED))
                .text_size(px(11.0))
                .child(div().w(px(42.0)).child(labels[0].to_owned()))
                .child(div().w(px(128.0)).child(labels[1].to_owned()))
                .child(div().w(px(128.0)).child(labels[2].to_owned()))
                .child(div().w(px(47.0)).text_center().child(labels[3].to_owned()))
                .child(div().flex_1().child(labels[4].to_owned()))
        };
        let fps = self.project.fps;
        let rows: Vec<_> = cues
            .into_iter()
            .map(|cue| (cue.id, cue.start, cue.end, cue.text.clone()))
            .collect();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(BASE))
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.cue_list_motion.set(None)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus.focus(window);
                    this.clear_cue_selection(cx);
                }),
            )
            .child(columns([
                "Cue",
                "Start / frame",
                "End / frame",
                "CPS",
                "Subtitle",
            ]))
            .when(rows.is_empty(), |element| {
                element.child(
                    div()
                        .p(px(13.0))
                        .text_color(rgb(MUTED))
                        .child("No subtitle cues"),
                )
            })
            .when(!rows.is_empty(), |element| {
                let editor = cx.entity().downgrade();
                let list = uniform_list("cues", rows.len(), move |range, _, _| {
                    range
                        .map(|i| {
                            let (id, start, end, text) = &rows[i];
                            let id = *id;
                            let color = if Some(id) == selected {
                                ACCENT_BG
                            } else if i % 2 == 0 {
                                BASE
                            } else {
                                PANEL
                            };
                            let label = |time: f64| {
                                format!(
                                    "{} / {}",
                                    timecode(time, '.', 3),
                                    (time * fps + 1e-7).floor() as u64
                                )
                            };
                            let editor = editor.clone();
                            let menu_editor = editor.clone();
                            let row = div()
                                .id(("cue", id))
                                .w_full()
                                .h(px(CUE_ROW_HEIGHT))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(12.0))
                                .border_b_1()
                                .border_color(rgb(LINE))
                                .bg(rgb(color))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(FIELD)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, window, cx| {
                                    let _ = editor.update(cx, |editor, cx| {
                                        editor.focus.focus(window);
                                        editor.select(id, true, window, cx);
                                    });
                                })
                                .child(
                                    div()
                                        .w(px(42.0))
                                        .font_family(MONO)
                                        .text_color(rgb(MUTED))
                                        .child(id.to_string()),
                                )
                                .child(
                                    div()
                                        .w(px(128.0))
                                        .font_family(MONO)
                                        .text_size(px(11.0))
                                        .child(label(*start)),
                                )
                                .child(
                                    div()
                                        .w(px(128.0))
                                        .font_family(MONO)
                                        .text_size(px(11.0))
                                        .child(label(*end)),
                                )
                                .child(reading_speed_cell(id, text, end - start))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(text.replace('\n', " ")),
                                );
                            div().id(("cue-item", id)).w_full().child(row.context_menu(
                                move |menu, _, cx| {
                                    Self::cue_menu(menu, menu_editor.clone(), id, cx)
                                },
                            ))
                        })
                        .collect()
                })
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::FitList)
                .track_scroll(self.cue_list_scroll.clone())
                .w_full()
                .flex_1()
                .min_h_0();
                element.child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .pr(px(16.0))
                        .child(
                            canvas(|bounds, _, _| bounds, {
                                let editor = cx.entity().downgrade();
                                move |_, bounds: Bounds<Pixels>, window: &mut Window, _| {
                                    window.on_mouse_event(
                                        move |event: &ScrollWheelEvent, phase, window, cx| {
                                            if phase != DispatchPhase::Capture
                                                || !bounds.contains(&event.position)
                                            {
                                                return;
                                            }
                                            let _ = editor.update(cx, |this, cx| {
                                                this.scroll_cue_list(event.delta, &scroll);
                                                if this.cue_list_motion.get().is_some() {
                                                    this.ensure_task(window, cx);
                                                }
                                                cx.notify();
                                            });
                                            cx.stop_propagation();
                                        },
                                    );
                                }
                            })
                            .absolute()
                            .size_full(),
                        )
                        .child(list)
                        .child(
                            Scrollbar::vertical(&self.cue_list_scroll)
                                .scrollbar_show(ScrollbarShow::Always),
                        ),
                )
            })
    }

    fn move_cue_list_scroll(&self, scroll: &ScrollHandle, to: Pixels) {
        let from = scroll.offset().y;
        let to = to.clamp(-scroll.max_offset().height, px(0.0));
        self.cue_list_motion
            .set((from != to).then(|| CueListMotion {
                started: std::time::Instant::now(),
                from,
                to,
            }));
    }

    fn scroll_cue_list(&self, delta: ScrollDelta, scroll: &ScrollHandle) {
        let amount = delta.pixel_delta(px(CUE_ROW_HEIGHT)).y;
        let offset = scroll.offset().y;
        if delta.precise() {
            self.cue_list_motion.set(None);
            scroll.set_offset(point(
                px(0.0),
                (offset + amount).clamp(-scroll.max_offset().height, px(0.0)),
            ));
        } else {
            let target = self
                .cue_list_motion
                .get()
                .map_or(offset, |motion| motion.to);
            self.move_cue_list_scroll(scroll, target + amount);
        }
    }

    pub(super) fn tick_cue_list_motion(&self, cx: &mut Context<Self>) {
        let Some(motion) = self.cue_list_motion.get() else {
            return;
        };
        let progress = (motion.started.elapsed().as_secs_f32() / 0.16).min(1.0);
        let ease = 1.0 - (1.0 - progress).powi(3);
        self.cue_list_scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(
                px(0.0),
                motion.from + (motion.to - motion.from) * ease,
            ));
        if progress == 1.0 {
            self.cue_list_motion.set(None);
        }
        cx.notify();
    }
}

fn reading_speed_cell(id: u64, text: &str, duration: f64) -> Stateful<Div> {
    let count = character_count(text);
    let cps = count as f64 / duration;
    let (foreground, background) = if cps > READING_LIMIT {
        (0xffb2b6, 0x4a252d)
    } else if cps > READING_TARGET {
        (0xffd48b, 0x453623)
    } else {
        (MUTED, 0)
    };
    div().id(("reading-speed", id))
        .w(px(47.0)).flex_none().text_center()
        .font_family(MONO).text_size(px(11.0)).text_color(rgb(foreground))
        .when(background != 0, |cell| cell.bg(rgb(background)).rounded(px(4.0)))
        .child(if count == 0 { "—".into() } else { format!("{cps:.1}") })
        .tooltip(move |_, cx| {
            let timing = count as f64 / READING_TARGET;
            cx.new(|_| gpui_component::tooltip::Tooltip::new(if cps > READING_TARGET {
                format!("{count} characters in {duration:.2}s. Allow {timing:.2}s at {READING_TARGET:.0} CPS, or shorten the text.")
            } else {
                format!("{count} characters in {duration:.2}s. Reading speed excludes whitespace.")
            })).into()
        })
}

#[cfg(test)]
mod tests {
    use super::{Axis, GUTTER, TickScale, View, cue_columns};
    use gpui::{Bounds, point, px, size};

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
}
