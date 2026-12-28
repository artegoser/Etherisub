mod graph;
mod inline;
mod interaction;
mod motion;
mod ruler;
mod selection;
mod snapping;
mod view;

use std::time::{Duration, Instant};

use gpui::{prelude::*, *};

use crate::model::vector::PathKeyframe;
use crate::model::{Cue, Project, Property, Track};

use super::drawing::{fill_rect, pixel_line, snap_pixel};
use super::scrolling::THUMB_TARGET;
use super::theme::Palette;
use super::{Editor, Tab};

use graph::Graph;
pub(super) use graph::{Channel, Range};
pub(super) use motion::DragMotion;
pub(super) use selection::Selection;
use selection::{GroupDrag, Marquee};

pub(super) const GUTTER: f32 = 126.0;
pub(super) const RULER_HEIGHT: f32 = 30.0;
const SCROLLBAR: f32 = THUMB_TARGET;
const MIN_GRAPH_HEIGHT: f32 = 250.0;
const CURVE_GAP: f32 = 8.0;
const CURVE_LABEL_HEIGHT: f32 = 24.0;
const LANE: f32 = 21.0;
const KEY_LANE: f32 = 18.0;
const CUE_RANGE_HOLD: Duration = Duration::from_millis(200);
const CLIP_SNAP_DISTANCE: f64 = 14.0;
const DETAIL_PIXELS_PER_SECOND: f64 = 10.0;
const MIN_CLIP_WIDTH: Pixels = px(2.0);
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
    inline::first_row(cue) + inline::lanes(cue).count()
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WheelAction {
    Pan,
    PanTime,
    ZoomTime,
    ZoomTracks,
    ZoomGraph,
}

impl WheelAction {
    fn for_modifiers(modifiers: Modifiers) -> Self {
        match (
            modifiers.control || modifiers.platform,
            modifiers.shift,
            modifiers.alt,
        ) {
            (true, true, false) => Self::ZoomGraph,
            (true, false, false) => Self::PanTime,
            (false, true, false) => Self::ZoomTracks,
            (false, false, true) => Self::ZoomTime,
            _ => Self::Pan,
        }
    }
}

fn wheel_axis(delta: Point<Pixels>) -> Pixels {
    // X11 exposes Shift + vertical wheel as a horizontal delta.
    if delta.y == px(0.0) { delta.x } else { delta.y }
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
        f64::from(f32::from(self.bounds.size.width - px(GUTTER))).max(1.0)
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

    fn clip_edges(self, start: f64, end: f64) -> (Pixels, Pixels) {
        (
            self.x(start).max(self.start_x()),
            self.x(end).min(self.end_x()),
        )
    }

    pub(super) fn cue_is_editable(self, start: f64, end: f64) -> bool {
        let (left, right) = self.clip_edges(start, end);
        !self.shows_cue_overview() && right - left >= MIN_EDITABLE_CLIP_WIDTH
    }

    fn overview_gap(self) -> f64 {
        // Close gaps up to four pixels at a distance, tapering to zero at detail zoom.
        4.0 * (self.view.span / self.width() - 1.0 / DETAIL_PIXELS_PER_SECOND).max(0.)
    }

    fn minimum_clip_duration(self) -> f64 {
        f64::from(f32::from(MIN_CLIP_WIDTH)) * self.view.span / self.width()
    }

    pub(super) fn cue_paint_view(self) -> View {
        if !self.shows_cue_overview() {
            return self.view;
        }
        // Include neighbors on both sides so a group crossing an edge survives panning.
        let padding = self.overview_gap() * 2.0 + self.minimum_clip_duration();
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
    for (left, right) in overview_spans(axis, intervals) {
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

fn overview_spans(
    axis: Axis,
    intervals: impl Iterator<Item = (f64, f64)>,
) -> Vec<(Pixels, Pixels)> {
    let mut spans: Vec<(f64, f64)> = Vec::new();
    let merge = axis.overview_gap();
    let minimum = axis.minimum_clip_duration();
    for (start, end) in intervals {
        let end = end.max(start + minimum);
        if let Some(previous) = spans.last_mut() {
            let gap = start - previous.1;
            if gap <= merge {
                previous.1 = previous.1.max(end);
                continue;
            }
            // Reveal the gap continuously instead of popping it open at full width.
            previous.1 += (2.0 * merge - gap).max(0.);
        }
        spans.push((start, end));
    }
    spans
        .into_iter()
        .filter_map(|(start, end)| {
            let (left, right) = axis.clip_edges(start, end);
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
            text: cue
                .display_text()
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned(),
            vector: cue.is_drawing(),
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
    axis.cue_is_editable(clip.start, clip.end)
        .then(|| clip_bounds(axis, clip))
}

fn clip_bounds_at(axis: Axis, clip: &Clip, row: f32) -> Bounds<Pixels> {
    let (x, end) = axis.clip_edges(clip.start, clip.end);
    let y = axis.y(3.0 + row * axis.lane);
    Bounds::new(
        point(x, y),
        size((end - x).max(MIN_CLIP_WIDTH), px(axis.lane - 3.0)),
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
    create_on_click: bool,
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
        magnets: Option<f64>,
    ) {
        let (start, end) = (self.start, self.end);
        (self.start, self.end) = if raw_delta.abs() < 1e-8 {
            (start, end)
        } else if project.frames.starts().is_empty() {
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
            let first = project.effective_frame(start);
            let last = project.effective_frame(end).max(first.saturating_add(1));
            let from = project.frame(project.snap(start + raw_delta));
            let to = project.frame(project.snap(end + raw_delta));
            match edge {
                -1 => (project.frame_time(from.min(last - 1)), end),
                1 => (start, project.frame_time(to.max(first.saturating_add(1)))),
                _ => (
                    project.frame_time(from),
                    project.frame_time(from.saturating_add(last - first)),
                ),
            }
        };
        // Compare unsnapped pointer positions so nearby edges remain reachable.
        if let Some(playhead) = magnets
            && raw_delta.abs() > 1e-8
        {
            self.snap_to_edges(
                project,
                axis,
                id,
                edge,
                [start + raw_delta, end + raw_delta],
                playhead,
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

    fn snap_to_edges(
        &mut self,
        project: &Project,
        axis: Axis,
        id: u64,
        edge: i8,
        raw: [f64; 2],
        playhead: f64,
    ) {
        let length = self.end - self.start;
        let frame_length = project
            .effective_frame(self.end)
            .saturating_sub(project.effective_frame(self.start))
            .max(1);
        let indexed = !project.frames.starts().is_empty();
        let sources = raw
            .into_iter()
            .enumerate()
            .filter(|(index, _)| edge == 0 || (*index == 0) == (edge < 0))
            .map(|(_, t)| t)
            .collect::<Vec<_>>();
        for (position, time) in
            snapping::targets(project, axis, playhead, &sources, |other| other == id, None)
        {
            let left = sources[position] == raw[0];
            let (start, end) = match edge {
                -1 => (time, self.end),
                1 => (self.start, time),
                _ if indexed => {
                    let frame = project.effective_frame(time);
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
            if start >= 0.0 && end > start && project.can_place_cue(id, self.layer, start, end) {
                self.snap = Some(time);
                (self.start, self.end) = (start, end);
                break;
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
        || project.effective_frame(cue.start),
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
        playhead: f64,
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
            self.selected.is_some() && self.track_sync.is_none(),
            self.track_lane_height(),
            self.cue_lanes.get(),
            self.key_lane_count(),
        )
    }

    fn key_lane_count(&self) -> usize {
        self.cue()
            .filter(|_| self.track_sync.is_none())
            .map_or(0, cue_key_lanes)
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
        let graph = Graph::new(
            cue,
            &graph::Target::Cue(self.property),
            self.key,
            None,
            self.graph_range,
            self.graph_channel,
        );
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
        let selected = self.selected.is_some() && self.track_sync.is_none();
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
                        editor.playback.detached_view = true;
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
            create_on_click: pane == RangePane::Audio && event.modifiers.shift,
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
            if range.create_on_click && range.start == range.end {
                range.end = range.start + 2.0;
            }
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
        self.playback.detached_view = true;
        self.timeline_drag = Some(TimelineDrag::Pan {
            button: event.button,
            origin: event.position,
            time: self.view.start,
            tracks: self.timeline_y,
        });
        cx.stop_propagation();
    }

    pub(super) fn timeline_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.wheel(
            event,
            window,
            cx,
            window.line_height(),
            Self::scroll_timeline,
        );
    }

    fn scroll_timeline(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = Axis::new(self.view, self.ruler_bounds.get());
        let delta = event.delta.pixel_delta(window.line_height());
        let wheel = wheel_axis(delta);
        let tracks = self.tab == Tab::Timeline || self.track_sync.is_some();
        match WheelAction::for_modifiers(event.modifiers) {
            WheelAction::ZoomTime => {
                self.view_transition = None;
                self.playback.detached_view = true;
                let anchor = axis.time(event.position.x.clamp(axis.start_x(), axis.end_x()));
                let factor = (-f64::from(f32::from(wheel)) * 0.0026).exp();
                self.view.zoom(factor, anchor);
                self.clamp_time_scroll();
            }
            WheelAction::PanTime => self.pan_time(axis, wheel),
            WheelAction::Pan => {
                if delta.x != px(0.) {
                    self.pan_time(axis, delta.x);
                }
                if tracks {
                    self.scroll_track(self.timeline_y - delta.y);
                } else {
                    let list = &self.cue_list_scroll.0.borrow().base_handle;
                    let offset = list.offset();
                    let y = (offset.y + delta.y).clamp(-list.max_offset().height, px(0.));
                    list.set_offset(point(offset.x, y));
                }
            }
            WheelAction::ZoomTracks if tracks => {
                let viewport = self.timeline_viewport.get();
                let y = (event.position.y - viewport.top()).clamp(px(0.), viewport.size.height);
                let old_lane = self.track_lane_height();
                self.timeline_track_scale =
                    (self.timeline_track_scale * (f32::from(wheel) * 0.002).exp()).clamp(0.65, 2.5);
                // Only cue lanes scale. Keep the pointed row or the graph below it in place.
                let anchor = (self.timeline_y + y).min(px(old_lane * self.cue_lanes.get() as f32));
                self.scroll_track(
                    self.timeline_y + anchor * (self.track_lane_height() / old_lane - 1.),
                );
            }
            WheelAction::ZoomGraph if self.track_sync.is_none() && tracks => {
                let axis = self.timeline_axis();
                if event.position.y >= axis.y(axis.graph_top())
                    && self.timeline_viewport.get().contains(&event.position)
                    && let Some(cue) = self.cue()
                {
                    let graph = Graph::new(
                        cue,
                        &self.graph_target(),
                        self.selected_graph_key(false),
                        None,
                        self.graph_range,
                        self.graph_channel,
                    );
                    let range = graph.range;
                    let center = range.value(axis, event.position.y);
                    let factor = (-f64::from(f32::from(wheel)) * 0.007).exp();
                    self.graph_range = Some(Range {
                        min: center + (range.min - center) * factor,
                        max: center + (range.max - center) * factor,
                    });
                }
            }
            _ => {}
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn pan_time(&mut self, axis: Axis, offset: Pixels) {
        self.view_transition = None;
        self.playback.detached_view = true;
        self.view.start -= f64::from(f32::from(offset)) / axis.width() * self.view.span;
        self.clamp_time_scroll();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Axis, ClipPlacement, GUTTER, Project, View, clips, editable_clip_bounds, overview_spans,
        ruler::{TickScale, visible_frame_ticks},
        selection::clip_hits,
    };
    use crate::model::FrameGrid;
    use gpui::{Bounds, Modifiers, point, px, size};

    #[test]
    fn wheel_gestures_distinguish_time_tracks_and_graph() {
        use super::{WheelAction::*, wheel_axis};
        for (control, shift, alt, expected) in [
            (false, false, false, Pan),
            (true, false, false, PanTime),
            (false, false, true, ZoomTime),
            (false, true, false, ZoomTracks),
            (true, true, false, ZoomGraph),
        ] {
            assert_eq!(
                super::WheelAction::for_modifiers(Modifiers {
                    control,
                    shift,
                    alt,
                    ..Default::default()
                }),
                expected
            );
        }
        assert_eq!(wheel_axis(point(px(19.), px(0.))), px(19.));
    }

    #[test]
    fn shared_time_axis_reaches_the_right_edge_under_the_scroll_overlay() {
        let bounds = Bounds::new(point(px(50.), px(20.)), size(px(1000.), px(90.)));
        let axis = Axis::new(
            View {
                start: 5.,
                span: 12.,
            },
            bounds,
        );
        assert_eq!(axis.audio_rect().right(), bounds.right());
        assert_eq!(axis.x(axis.view.end()), bounds.right());
        assert_eq!(axis.time(bounds.right()), axis.view.end());
    }

    #[test]
    fn horizontal_zoom_preserves_time_beneath_pointer() {
        let bounds = Bounds::new(point(px(50.), px(0.)), size(px(1000.), px(200.)));
        let mut view = View {
            start: 5.,
            span: 12.,
        };
        let cursor = px(753.);
        let at = Axis::new(view, bounds).time(cursor);
        for factor in [0.8, 0.5, 1.5, 1.2] {
            view.zoom(factor, at);
            assert!((Axis::new(view, bounds).time(cursor) - at).abs() < 1e-8);
        }
    }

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
        trim.snap_to_edges(&project, axis, id, 1, [1.0, 3.2], 0.);
        assert_eq!((trim.start, trim.end, trim.snap), (1.0, 3.25, Some(3.25)));
        let mut moved = draft(2.2, 3.2);
        moved.snap_to_edges(&project, axis, id, 0, [2.2, 3.2], 0.);
        assert_eq!(
            (moved.start, moved.end, moved.snap),
            (2.25, 3.25, Some(3.25))
        );
        project.add(3.24, 3.30, "Blocked on the destination lane");
        let mut blocked = draft(1.0, 3.2);
        blocked.snap_to_edges(&project, axis, id, 1, [1.0, 3.2], 0.);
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
        moved.retime(&project, axis, id, 0, 1.04, Some(0.));
        assert_eq!((moved.start, moved.end, moved.snap), (2.0, 3.0, Some(3.0)));
        assert_eq!(moved.swap_cue, None);

        let mut free = original;
        free.retime(&project, axis, id, 0, 1.04, None);
        assert_eq!(free.snap, None);
        assert!(free.swap_cue.is_some());
    }

    #[test]
    fn trim_snaps_to_an_imported_edge_before_the_frame_delta_changes() {
        let mut project = Project {
            fps: 293.0 / 12.0,
            ..Default::default()
        };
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
        clicked.retime(&project, axis, id, 1, 0.0, Some(0.));
        assert!(clicked == original);
        let mut dragged = original;
        dragged.retime(&project, axis, id, 1, 0.0005, Some(0.));
        assert_eq!(dragged.end, 1226.33);
        assert_eq!(dragged.snap, Some(1226.33));
        let mut free = original;
        free.retime(&project, axis, id, 1, 0.0005, None);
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
    fn selected_clip_tracks_waveform_edges_at_subpixel_scroll_offsets() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(GUTTER + 900.), px(200.)));
        let mut project = Project::default();
        project.add(15., 18., "Selected");
        for span in [150., 10.] {
            let mut view = View { start: 12., span };
            let clip = clips(&project, &[0], view).remove(0);
            let origin = super::clip_bounds(Axis::new(view, bounds), &clip);
            for step in 1..=8 {
                view.start = 12. + f64::from(step) / 8. * span / 900.;
                let axis = Axis::new(view, bounds);
                let rect = super::clip_bounds(axis, &clip);
                assert!((rect.left() - axis.x(15.)).abs() < px(0.001));
                assert!((rect.right() - axis.x(18.)).abs() < px(0.001));
                assert!((origin.left() - rect.left() - px(step as f32 / 8.)).abs() < px(0.001));
            }
        }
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
        moved.retime(&project, axis, id, 0, 0.064, None);
        assert_eq!((moved.start, moved.end), (0.070, 0.180));
        moved.retime(&project, axis, id, 1, -0.10, None);
        assert_eq!((moved.start, moved.end), (0.070, 0.100));
    }

    #[test]
    fn drag_excludes_moving_keys_and_prefers_the_original_playhead() {
        use super::{Property, snapping};
        let mut p = Project::default();
        p.add(0., 2., "x");
        let cue = &mut p.cues[0];
        let id = cue.id;
        let t = cue.track_mut(Property::X);
        for at in [0.5, 0.51] {
            t.set_key(at, crate::model::Value::Scalar(0.));
        }
        p.markers.push(0.501);
        let axis = Axis::new(
            View {
                start: 0.,
                span: 2.,
            },
            Bounds::new(point(px(0.), px(0.)), size(px(1126.), px(200.))),
        );
        let targets = snapping::targets(&p, axis, 0.52, &[0.5], |c| c == id, Some(&[0.5]))
            .map(|(_, t)| t)
            .collect::<Vec<_>>();
        assert_eq!(targets, vec![0.52, 0.51, 0.501]);
    }

    #[test]
    fn vfr_trim_keeps_the_other_boundary_and_respects_exact_magnets() {
        let mut project = Project::default();
        project.apply_frame_grid(crate::model::FrameGrid::new(
            vec![0., 0.04, 0.12, 0.19, 0.25, 0.3],
            0.4,
            24.,
        ));
        let id = project.add(0.013, 0.16, "First");
        project.add(0.213, 0.31, "Neighbor");
        let axis = Axis::new(
            View {
                start: 0.,
                span: 0.4,
            },
            Bounds::new(point(px(0.), px(0.)), size(px(1126.), px(200.))),
        );
        let mut clip = ClipPlacement {
            start: 0.013,
            end: 0.16,
            layer: 0,
            allowed: true,
            swap_cue: None,
            new_layer: None,
            snap: None,
        };
        clip.retime(&project, axis, id, 1, 0., None);
        assert_eq!((clip.start, clip.end), (0.013, 0.16));
        clip.retime(&project, axis, id, 1, 0.052, Some(0.212));
        assert_eq!((clip.start, clip.end), (0.013, 0.213));
        clip.retime(&project, axis, id, 1, -0.002, None);
        assert_eq!((clip.start, clip.end), (0.013, 0.19));
    }

    #[test]
    fn cue_overview_merges_overlaps_and_clips_at_both_edges() {
        let axis = Axis::new(
            View {
                start: 0.0,
                span: 1000.0,
            },
            Bounds::new(point(px(0.0), px(0.0)), size(px(GUTTER + 100.0), px(90.0))),
        );
        let intervals = (0..500).map(|i| (f64::from(i) * 2.0, f64::from(i) * 2.0 + 1.0));
        assert_eq!(
            overview_spans(axis, intervals),
            vec![(axis.start_x(), axis.end_x())],
        );
        let start = axis.start_x();
        assert_eq!(
            overview_spans(
                axis,
                [(-5.0, 30.0), (200.0, 210.0), (990.0, 1020.0)].into_iter()
            ),
            vec![
                (start, start + px(3.0)),
                (start + px(20.0), start + px(22.0)),
                (start + px(99.0), axis.end_x())
            ],
        );
    }

    #[test]
    fn cue_overview_groups_stay_at_the_same_times_while_panning() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(GUTTER + 100.0), px(90.0)));
        let cues = [(240.0, 250.0), (287.0, 295.0), (401.0, 406.0)];
        for start in [190.0, 205.0, 249.0, 253.0, 259.9, 281.0] {
            let axis = Axis::new(
                View {
                    start,
                    span: 1000.0,
                },
                bounds,
            );
            let paint = axis.cue_paint_view();
            assert_eq!(
                overview_spans(
                    axis,
                    cues.into_iter()
                        .filter(|&(a, b)| b > paint.start && a < paint.end()),
                ),
                vec![
                    (axis.x(240.0_f64.max(start)), axis.x(307.0)),
                    (axis.x(401.0), axis.x(421.0)),
                ],
            );
        }
    }

    #[test]
    fn overview_zoom_keeps_the_anchored_edge_and_reveals_gaps_monotonically() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(GUTTER + 1000.), px(90.)));
        let anchor = 3652.125;
        let mut view = View {
            start: anchor - 95.,
            span: 200.,
        };
        let x = Axis::new(view, bounds).x(anchor);
        let mut previous_gap = px(0.);
        for _ in 0..300 {
            let axis = Axis::new(view, bounds);
            assert!(axis.shows_cue_overview());
            let spans = overview_spans(
                axis,
                [(anchor, anchor + 1.), (anchor + 1.25, anchor + 2.)].into_iter(),
            );
            assert_eq!(spans[0].0, x);
            assert_eq!(spans.last().unwrap().1, axis.x(anchor + 2.));
            let gap = spans.get(1).map_or(px(0.), |next| next.0 - spans[0].1);
            assert!(gap >= previous_gap && gap - previous_gap < px(0.05));
            previous_gap = gap;
            view.zoom(0.998, anchor);
        }
        assert!(previous_gap > px(2.));
    }
}
