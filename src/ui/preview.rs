use std::sync::Arc;

use gpui::{prelude::*, *};
use gpui_component::Sizable;

use super::ass_render::{Sync, TextGeometry};
use super::drawing::{contains, cue_font, fill_rect, line, offset, rect, text_run};
use super::inline_text::TextLayout;
use super::scrolling::ScrollThumb;
use super::theme::{mix, palette, radii};
use super::vector_preview::{Shape as VectorShape, ShapeControls, Tool};
use super::{Editor, IconLabel, MONO, Open, Property, icon_button, rgb};
use crate::formats::ass::drawing as ass_drawing;
use crate::model::vector::Kind;
use crate::model::{Cue, Project, Track, horizontal_anchor};

const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 6.0;
const ZOOM_STEP: f32 = 1.10;
const WHEEL_LINES_PER_DOUBLE: f32 = 12.0; // Four standard three-line notches.
const TRACKPAD_PIXELS_PER_DOUBLE: f32 = 150.0;
const ROTATION_HIT_SIZE: Pixels = px(24.0);
const ROTATION_STEM: Pixels = px(19.0);

#[derive(Default)]
pub(super) struct PendingPreview(Option<(Arc<RenderImage>, f64)>);

impl PendingPreview {
    fn target(
        &mut self,
        decoded: Option<(&Arc<RenderImage>, f64)>,
    ) -> Option<(Arc<RenderImage>, f64)> {
        if self.0.is_none() {
            self.0 = decoded.map(|(image, time)| (image.clone(), time));
        }
        self.0.clone()
    }

    fn finish(&mut self) -> Option<Arc<RenderImage>> {
        self.0.take().map(|(image, _)| image)
    }
}

fn rotation_grip(
    selection: Bounds<Pixels>,
    visible: Bounds<Pixels>,
) -> Option<(Point<Pixels>, Point<Pixels>)> {
    let radius = ROTATION_HIT_SIZE / 2.0;
    if selection.intersect(&visible).is_empty() || visible.size.width < ROTATION_HIT_SIZE {
        return None;
    }
    let x = selection
        .center()
        .x
        .clamp(visible.left() + radius, visible.right() - radius);
    if !(selection.left()..=selection.right()).contains(&x) {
        return None;
    }
    let (edge, center) = if selection.top() - ROTATION_STEM - radius >= visible.top() {
        (selection.top(), selection.top() - ROTATION_STEM)
    } else if selection.bottom() + ROTATION_STEM + radius <= visible.bottom() {
        (selection.bottom(), selection.bottom() + ROTATION_STEM)
    } else {
        return None;
    };
    Some((point(x, edge), point(x, center)))
}

fn shape_rotation_grip(
    corners: [Point<Pixels>; 4],
    visible: Bounds<Pixels>,
) -> Option<(Point<Pixels>, Point<Pixels>)> {
    let pivot = (corners[0] + corners[1] + corners[2] + corners[3]) / 4.0;
    let radius = point(ROTATION_HIT_SIZE, ROTATION_HIT_SIZE) / 2.0;
    [0, 2, 1, 3].into_iter().find_map(|index| {
        let edge = (corners[index] + corners[(index + 1) % 4]) / 2.0;
        let outward = edge - pivot;
        let length = outward.magnitude();
        if length < 1e-3 || !visible.contains(&edge) {
            return None;
        }
        let center = edge + outward * f32::from(ROTATION_STEM) / length as f32;
        (visible.contains(&(center - radius)) && visible.contains(&(center + radius)))
            .then_some((edge, center))
    })
}

fn wheel_zoom(delta: ScrollDelta) -> f32 {
    match delta {
        ScrollDelta::Lines(lines) => lines.y / WHEEL_LINES_PER_DOUBLE,
        ScrollDelta::Pixels(pixels) => f32::from(pixels.y) / TRACKPAD_PIXELS_PER_DOUBLE,
    }
    .exp2()
}

#[derive(Clone, Copy)]
pub(super) struct Camera {
    zoom: f32,
    center: Point<f32>,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            center: point(0.5, 0.5),
        }
    }
}

impl Camera {
    fn frame(self, fit: Bounds<Pixels>) -> Bounds<Pixels> {
        let size = size(fit.size.width * self.zoom, fit.size.height * self.zoom);
        Bounds::new(
            fit.center() - point(size.width * self.center.x, size.height * self.center.y),
            size,
        )
    }

    fn set_center(&mut self, center: Point<f32>) {
        self.center = point(center.x.clamp(0.0, 1.0), center.y.clamp(0.0, 1.0));
    }

    fn zoom_at(&mut self, factor: f32, anchor: Point<Pixels>, raster: Bounds<Pixels>) {
        let frame = self.frame(raster);
        let zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let scale = zoom / self.zoom;
        let from_frame = anchor - frame.origin;
        let from_stage = anchor - raster.center();
        self.set_center(point(
            from_frame.x / frame.size.width - from_stage.x / (frame.size.width * scale),
            from_frame.y / frame.size.height - from_stage.y / (frame.size.height * scale),
        ));
        self.zoom = zoom;
    }
}

#[derive(Clone, Copy)]
pub(super) struct Pan {
    button: MouseButton,
    origin: Point<Pixels>,
    center: Point<f32>,
    frame: Size<Pixels>,
}

#[derive(PartialEq)]
pub(super) struct CaptionInk {
    id: u64,
    text: SharedString,
    bounds: Bounds<Pixels>,
    bands: Vec<Bounds<Pixels>>,
}

impl CaptionInk {
    fn measure(
        renderer: &super::ass_render::Renderer,
        cue: Option<&(u64, SharedString)>,
        frame: Bounds<Pixels>,
        sync: Sync,
    ) -> Option<Self> {
        let (id, text) = cue?;
        let bands = renderer.ink_bands(frame, *id, sync);
        let bounds = bands.iter().copied().reduce(|a, b| a.union(&b))?;
        Some(Self {
            id: *id,
            text: text.clone(),
            bounds,
            bands,
        })
    }

    fn controls(&self, bounds: Bounds<Pixels>, line_height: Pixels) -> Bounds<Pixels> {
        let height = (self.bounds.size.height + line_height * 0.28).max(line_height);
        Bounds::new(
            point(bounds.left(), self.bounds.center().y - height * 0.5),
            size(bounds.size.width, height),
        )
    }
}

pub(super) struct InlineEdit {
    pub id: u64,
    initial: String,
    overrides: Vec<crate::model::AssOverride>,
    formatting: Vec<crate::model::formatting::FormatChange>,
    soft_breaks: std::collections::BTreeSet<usize>,
    created: bool,
}

pub(super) enum Drag {
    Move(MoveDrag),
    Rotate(RotateDrag),
}

impl Drag {
    pub(super) fn is_translation(&self) -> bool {
        matches!(self, Self::Move(drag) if drag.edge == 0)
    }
}

#[derive(Clone, Copy)]
enum MoveAxis {
    Horizontal,
    Vertical,
}

pub(super) struct MoveDrag {
    start: Point<Pixels>,
    frame: Bounds<Pixels>,
    last_delta: Point<Pixels>,
    axis: Option<MoveAxis>,
    snap_grid: Option<SnapGrid>,
    x: f64,
    y: f64,
    position_tracks: [Option<Track>; 2],
    width: f64,
    edge: i32,
    wrap_center: f64,
    clipped_shape: Option<Cue>,
    position_effect: Option<(usize, usize, crate::model::formatting::Change)>,
}

struct SnapGrid {
    center: Point<Pixels>,
    inset: f32,
    guides: [Option<Pixels>; 2],
}

impl SnapGrid {
    fn snap(
        &mut self,
        frame: Bounds<Pixels>,
        delta: Point<Pixels>,
        axis: Option<MoveAxis>,
    ) -> Point<Pixels> {
        self.guides = [None; 2];
        if delta == Point::default() {
            return delta;
        }
        let guide = |at: Pixels, start: Pixels, length: Pixels| {
            [self.inset, 0.5, 1.0 - self.inset]
                .map(|fraction| start + length * fraction)
                .into_iter()
                .min_by(|a, b| f32::from((*a - at).abs()).total_cmp(&f32::from((*b - at).abs())))
                .filter(|&line| (line - at).abs() <= px(6.0))
        };
        if !matches!(axis, Some(MoveAxis::Vertical)) {
            self.guides[0] = guide(self.center.x + delta.x, frame.left(), frame.size.width);
        }
        if !matches!(axis, Some(MoveAxis::Horizontal)) {
            self.guides[1] = guide(self.center.y + delta.y, frame.top(), frame.size.height);
        }
        point(
            self.guides[0].map_or(delta.x, |line| line - self.center.x),
            self.guides[1].map_or(delta.y, |line| line - self.center.y),
        )
    }
}

impl MoveDrag {
    fn delta(&mut self, position: Point<Pixels>, shift: bool) -> Point<Pixels> {
        let delta = position - self.start;
        if self.edge != 0 || !shift {
            self.axis = None;
            return delta;
        }
        if delta == Point::default() {
            return delta;
        }
        // Choose the direction in screen space before scaling to the video frame.
        match self.axis.get_or_insert_with(|| {
            if delta.x.abs() >= delta.y.abs() {
                MoveAxis::Horizontal
            } else {
                MoveAxis::Vertical
            }
        }) {
            MoveAxis::Horizontal => point(delta.x, px(0.0)),
            MoveAxis::Vertical => point(px(0.0), delta.y),
        }
    }
}

pub(super) struct RotateDrag {
    cue: u64,
    origin: Point<Pixels>,
    aspect: f64,
    pointer_angle: Option<f64>,
    angle: f64,
    initial_track: Option<Track>,
}

impl RotateDrag {
    fn pointer_angle(&self, position: Point<Pixels>) -> Option<f64> {
        let delta = position - self.origin;
        (delta.magnitude() >= 4.0).then(|| {
            (f64::from(f32::from(delta.y)) * self.aspect)
                .atan2(f64::from(f32::from(delta.x)))
                .to_degrees()
        })
    }

    fn update(&mut self, position: Point<Pixels>, snap: bool) -> Option<f64> {
        let pointer_angle = self.pointer_angle(position)?;
        let previous = self.pointer_angle.replace(pointer_angle)?;
        // ASS angles turn counterclockwise in a frame with Y increasing downward.
        self.angle += (previous - pointer_angle + 180.0).rem_euclid(360.0) - 180.0;
        Some(if snap {
            (self.angle / 15.0).round() * 15.0
        } else {
            self.angle
        })
    }
}

#[derive(Clone)]
struct Caption {
    id: u64,
    text: SharedString,
    font: Font,
    x: f64,
    y: f64,
    width: f64,
    size: f64,
    stroke: f64,
    fill: Hsla,
    border: Hsla,
    underline: bool,
    strike: bool,
    alignment: u8,
    wrap: u8,
}

struct SplitTarget {
    cue: u64,
    byte: usize,
    caret: Point<Pixels>,
    height: Pixels,
}

impl Caption {
    fn new(cue: &Cue, time: f64, project: &crate::model::Project) -> Self {
        let canvas = [f64::from(project.width), f64::from(project.height)];
        let [x, y] = cue.canvas_position(time, canvas);
        let opacity = cue.sample(Property::Opacity, time) as f32;
        let color = |property, alpha| {
            let [r, g, b] = cue.color(property, time);
            Hsla::from(Rgba {
                r: f32::from(r) / 255.0,
                g: f32::from(g) / 255.0,
                b: f32::from(b) / 255.0,
                a: opacity * cue.sample(alpha, time) as f32,
            })
        };
        Self {
            id: cue.id,
            text: cue.text.clone().into(),
            font: cue_font(cue),
            x: x / canvas[0],
            y: y / canvas[1],
            width: cue.sample(Property::Width, time),
            size: cue.sample(Property::Size, time),
            stroke: cue.sample(Property::Outline, time),
            fill: color(Property::FillColor, Property::FillOpacity),
            border: color(Property::StrokeColor, Property::StrokeOpacity),
            underline: cue.underline,
            strike: cue.strike,
            alignment: cue.canvas_alignment(),
            wrap: cue.wrapping(project.rendering.wrapping),
        }
    }
}

struct Shaped {
    fill: Vec<WrappedLine>,
    border: Vec<WrappedLine>,
    bounds: Bounds<Pixels>,
    height: Pixels,
    stroke: f32,
    id: u64,
    align: TextAlign,
}

fn shape(caption: Caption, frame: Bounds<Pixels>, canvas_height: u32, window: &Window) -> Shaped {
    let scale = f32::from(frame.size.height) / canvas_height as f32;
    let size = (caption.size as f32 * scale).max(1.0);
    let height = px(size * 1.22);
    let width = frame.size.width * caption.width as f32;
    let anchor = frame.origin
        + point(
            frame.size.width * caption.x as f32,
            frame.size.height * caption.y as f32,
        );
    let shape = |color| {
        let mut run = text_run(caption.text.len(), caption.font.clone(), color);
        let thickness = px((size / 18.0).max(1.0));
        run.underline = caption.underline.then_some(UnderlineStyle {
            thickness,
            color: Some(color),
            wavy: false,
        });
        run.strikethrough = caption.strike.then_some(StrikethroughStyle {
            thickness,
            color: Some(color),
        });
        window
            .text_system()
            .shape_text(
                caption.text.clone(),
                px(size),
                &[run],
                (caption.wrap != 2).then_some(width),
                None,
            )
            .map(|lines| lines.into_vec())
            .unwrap_or_default()
    };
    let filled = shape(caption.fill);
    let stroke = (caption.stroke as f32 * scale).min(28.0);
    let border = if stroke >= 0.25 {
        shape(caption.border)
    } else {
        Vec::new()
    };
    let rows = filled
        .iter()
        .map(|line| line.wrap_boundaries().len() + 1)
        .sum::<usize>()
        .max(1);
    let box_height = height * rows as f32;
    let anchor_x = horizontal_anchor(caption.alignment);
    let anchor_y = match caption.alignment {
        1..=3 => 1.0,
        4..=6 => 0.5,
        _ => 0.0,
    };
    let align = match caption.alignment % 3 {
        1 => TextAlign::Left,
        0 => TextAlign::Right,
        _ => TextAlign::Center,
    };
    let bounds = Bounds::new(
        anchor - point(width * anchor_x as f32, box_height * anchor_y),
        gpui::size(width, box_height),
    );
    Shaped {
        fill: filled,
        border,
        bounds,
        height,
        stroke,
        id: caption.id,
        align,
    }
}

impl Shaped {
    fn paint(&self, window: &mut Window, cx: &mut App) {
        let paint_lines =
            |lines: &[WrappedLine], shift: Point<Pixels>, window: &mut Window, cx: &mut App| {
                let mut at = self.bounds.origin + shift;
                for line in lines {
                    let _ = line.paint(at, self.height, self.align, Some(self.bounds), window, cx);
                    at.y += self.height * (line.wrap_boundaries().len() + 1) as f32;
                }
            };
        if !self.border.is_empty() {
            let rings = (self.stroke / 2.0).ceil().clamp(1.0, 6.0) as usize;
            for ring in 1..=rings {
                let radius = self.stroke * ring as f32 / rings as f32;
                let steps = (radius * 2.5).ceil().clamp(8.0, 24.0) as usize;
                for step in 0..steps {
                    let angle = step as f32 * std::f32::consts::TAU / steps as f32;
                    paint_lines(
                        &self.border,
                        point(px(radius * angle.cos()), px(radius * angle.sin())),
                        window,
                        cx,
                    );
                }
            }
        }
        paint_lines(&self.fill, point(px(0.0), px(0.0)), window, cx);
    }

    fn controls(bounds: Bounds<Pixels>, editing: bool, color: u32, window: &mut Window) {
        let x: f32 = bounds.origin.x.into();
        let y: f32 = bounds.origin.y.into();
        let w: f32 = bounds.size.width.into();
        let h: f32 = bounds.size.height.into();
        for bounds in [
            rect(x, y, w, 1.0),
            rect(x, y + h, w, 1.0),
            rect(x, y, 1.0, h),
            rect(x + w, y, 1.0, h),
        ] {
            fill_rect(window, bounds, rgb(color));
        }
        if editing {
            return;
        }
        for x in [x, x + w] {
            fill_rect(
                window,
                rect(x - 3.0, y + h * 0.5 - 6.0, 7.0, 12.0),
                rgb(color),
            );
        }
        line(
            window,
            offset(bounds.center(), -4.0, 0.0),
            offset(bounds.center(), 4.0, 0.0),
            color,
            1.0,
        );
        line(
            window,
            offset(bounds.center(), 0.0, -4.0),
            offset(bounds.center(), 0.0, 4.0),
            color,
            1.0,
        );
    }
}

fn fit(bounds: Bounds<Pixels>, ratio: f32) -> Bounds<Pixels> {
    let w = (f32::from(bounds.size.width) - 12.0).max(1.0);
    let h = (f32::from(bounds.size.height) - 12.0).max(1.0);
    let w = w.min(h * ratio);
    let h = w / ratio;
    Bounds::new(
        bounds.center() - point(px(w * 0.5), px(h * 0.5)),
        size(px(w), px(h)),
    )
}

fn video_raster(frame: Bounds<Pixels>, scale: f32) -> (Bounds<Pixels>, (u32, u32)) {
    let width = (f32::from(frame.size.width) * scale).ceil().max(1.0) as u32;
    let height = (f32::from(frame.size.height) * scale).ceil().max(1.0) as u32;
    // At very high zoom, let each raster pixel cover an integer number of display pixels.
    let step = width.max(height).div_ceil(4096);
    let width = width.div_ceil(step);
    let height = height.div_ceil(step);
    let frame = Bounds::new(
        frame
            .origin
            .map(|coordinate| px((f32::from(coordinate) * scale).floor() / scale)),
        size(
            px((width * step) as f32 / scale),
            px((height * step) as f32 / scale),
        ),
    );
    (frame, (width, height))
}

impl Editor {
    pub(super) fn preview_dimensions(&self) -> (u32, u32) {
        self.playback
            .info
            .as_ref()
            .filter(|info| info.video)
            .map_or(
                (self.document.project.width, self.document.project.height),
                |info| (info.width, info.height),
            )
    }

    fn preview_ratio(&self) -> f32 {
        let (width, height) = self.preview_dimensions();
        width as f32 / height as f32
    }

    pub(super) fn has_video_preview(&self) -> bool {
        self.playback.info.as_ref().is_some_and(|info| info.video)
    }

    pub(super) fn preview_sync(&self) -> Sync {
        if !self.has_video_preview() {
            Sync::Canvas
        } else if self.playback.clock.is_some() || self.scrubbing() {
            Sync::Video
        } else {
            Sync::PausedVideo
        }
    }

    fn picture_at_playhead(&self) -> Option<&crate::media::PreviewFrame> {
        self.playback
            .picture
            .iter()
            .chain(&self.playback.upcoming_pictures)
            .find(|frame| frame.timing.contains(self.playback.time))
    }

    pub(super) fn request_ass_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scrubbing = self.scrubbing();
        let timed = self.has_video_preview() && (scrubbing || self.playback.clock.is_some());
        let latest = if timed {
            let picture = if scrubbing {
                self.playback.picture.as_ref()
            } else {
                self.picture_at_playhead().or_else(|| {
                    self.playback
                        .picture
                        .as_ref()
                        .filter(|frame| frame.timing.start <= self.playback.time)
                })
            };
            picture
                .filter(|_| !self.playback.waiting_picture)
                .map(|frame| (frame.image.clone(), frame.timing.start))
        } else {
            None
        };
        let (picture, time) = if timed {
            // Let the sampled frame finish even if the pointer or playback
            // clock advances while the subtitle worker is rendering it.
            self.playback
                .pending_preview
                .target(latest.as_ref().map(|(image, time)| (image, *time)))
                .map_or((None, self.playback.time), |(image, time)| {
                    (Some(image), time)
                })
        } else {
            self.playback.pending_preview = Default::default();
            let picture = self.picture_at_playhead();
            let time = picture.map_or(self.playback.time, |frame| frame.timing.start);
            (picture.map(|frame| frame.image.clone()), time)
        };
        if timed && picture.is_none() {
            return;
        }
        let snapshot = super::ass_render::snapshot(self.timeline_preview_project(), time);
        let area = self.preview_area.get();
        let dimensions = if area.size.width > px(0.0) && area.size.height > px(0.0) {
            video_raster(
                self.camera.frame(fit(area, self.preview_ratio())),
                window.scale_factor(),
            )
            .1
        } else {
            self.preview_dimensions()
        };
        let upcoming = if scrubbing {
            Vec::new()
        } else {
            self.upcoming_ass_scenes(time)
        };
        let sync = self.preview_sync();
        let (busy, dropped, completed_preview) = {
            let mut renderer = self.ass_preview.borrow_mut();
            let pick = self.playback.clock.is_none()
                && !scrubbing
                && self.preview_drag.is_none()
                && self.vector_gesture.is_none();
            let geometry = if pick && self.preview_tool == Tool::Split {
                TextGeometry::All
            } else if pick && self.preview_tool == Tool::Select {
                self.inline_edit
                    .as_ref()
                    .map(|edit| edit.id)
                    .filter(|id| {
                        snapshot
                            .cues
                            .iter()
                            .any(|cue| cue.id == *id && !cue.text.is_empty())
                    })
                    .map_or(TextGeometry::None, TextGeometry::Cue)
            } else {
                TextGeometry::None
            };
            renderer.request(
                snapshot,
                time,
                dimensions,
                pick,
                geometry,
                self.inline_edit.is_some(),
            );
            renderer.prefetch(upcoming, dimensions);
            let completed_preview = timed && renderer.video_ready(sync);
            let dropped =
                picture.and_then(|image| renderer.present_video(image, time, sync, window));
            (renderer.busy(), dropped, completed_preview)
        };
        if completed_preview
            && let Some(finished) = self.playback.pending_preview.finish()
            && latest.is_some_and(|(image, _)| image.id != finished.id)
        {
            window.request_animation_frame();
        }
        if let Some(image) = dropped
            && !self.has_cached_picture(&image)
        {
            let _ = window.drop_image(image);
        }
        if busy {
            self.ensure_task(window, cx);
        }
    }

    fn upcoming_ass_scenes(&self, time: f64) -> Vec<(Project, f64)> {
        if self.playback.clock.is_none() || !self.has_video_preview() {
            return Vec::new();
        }
        let project = self.timeline_preview_project();
        let limit = time + 0.4;
        let mut boundaries: Vec<_> = project
            .cues
            .iter()
            .flat_map(|cue| [cue.start, cue.end])
            .filter(|&boundary| time < boundary && boundary <= limit)
            .collect();
        boundaries.sort_unstable_by(f64::total_cmp);

        let mut previous = time;
        let mut scenes = Vec::new();
        for start in self
            .playback
            .upcoming_pictures
            .iter()
            .map(|frame| frame.timing.start)
        {
            if start <= self.playback.time {
                continue;
            }
            if boundaries
                .iter()
                .any(|&boundary| previous < boundary && boundary <= start)
                || project
                    .cues
                    .iter()
                    .any(|cue| cue.contains(start) && super::ass_render::changes_over_time(cue))
            {
                scenes.push((super::ass_render::snapshot(project, start), start));
            }
            previous = start;
        }
        // A static overlay can be ready before decoding reaches its cue boundary.
        // Animation is sampled only at actual video timestamps.
        if let Some(&next) = boundaries.iter().find(|&&boundary| boundary > previous)
            && !project
                .cues
                .iter()
                .any(|cue| cue.contains(next) && super::ass_render::changes_over_time(cue))
        {
            scenes.push((super::ass_render::snapshot(project, next), next));
        }
        scenes
    }

    pub(super) fn preview(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let gutter = px(8.0);
        let tools_width = px(42.0);
        let controls_left = gutter * 2.0 + tools_width;
        div()
            .size_full()
            .relative()
            .flex()
            .child(self.preview_stage(controls_left, window, cx))
            .child(
                div()
                    .absolute()
                    .left(gutter)
                    .top(gutter)
                    .bottom(gutter)
                    .w(tools_width)
                    .flex()
                    .items_start()
                    .child(self.preview_toolbar(window, cx)),
            )
            .child(
                div()
                    .absolute()
                    .left(controls_left)
                    .right(controls_left)
                    .top(gutter)
                    .flex()
                    .items_start()
                    .justify_center()
                    .child(self.text_toolbar(cx)),
            )
    }

    fn preview_stage(
        &self,
        controls_left: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let sync = self.preview_sync();
        let presentation = self.ass_preview.borrow();
        let video = presentation.presented_video();
        let picture = video.map(|video| video.image.clone());
        let ready = sync == Sync::Canvas || picture.is_some();
        let time = video.map_or(self.playback.time, |video| video.time);
        let project =
            video.map_or_else(|| self.timeline_preview_project(), |video| video.project());
        let mut captions: Vec<_> = project
            .cues
            .iter()
            .filter(|cue| cue.contains(time))
            .collect();
        let ink_cue = match captions.as_slice() {
            [cue] => Some((cue.id, SharedString::from(cue.text.clone()))),
            _ => None,
        };
        captions.sort_by_key(|cue| (cue.render_layer(), cue.id));
        let captions: Vec<_> = captions
            .into_iter()
            .filter(|cue| !ass_drawing::is_drawing(cue))
            .map(|cue| Caption::new(cue, time, &self.document.project))
            .collect();
        let edit_id = self.inline_edit.as_ref().map(|edit| edit.id);
        let area = self.preview_area.clone();
        let renderer = self.ass_preview.clone();
        let ink = self.inline_ink.clone();
        let p = palette(cx);
        let corners = radii(cx);
        let height = self.document.project.height;
        let ratio = self.preview_ratio();
        let displayed_at_playhead = sync == Sync::Canvas
            || self
                .picture_at_playhead()
                .zip(video)
                .is_some_and(|(frame, shown)| frame.timing.contains(shown.time));
        let selected =
            if self.playback.clock.is_none() && !self.scrubbing() && displayed_at_playhead {
                self.selected
            } else {
                None
            };
        let frame_bounds = self.preview_bounds.clone();
        let empty = self.playback.media.is_none()
            && self.document.project.cues.is_empty()
            && self.preview_tool.hint().is_none();
        let loading = self.playback.loading;
        let camera = self.camera;
        let vector = project
            .cues
            .iter()
            .find(|cue| Some(cue.id) == selected)
            .filter(|cue| Some(cue.id) == selected && cue.contains(time))
            .cloned();
        let script = [f64::from(self.document.project.width), f64::from(height)];
        let draft = self.vector_draft();
        let editing_mask = self.preview_tool == Tool::EditMask;
        let shape_controls = if self.preview_tool == Tool::EditPath {
            ShapeControls::Path
        } else {
            ShapeControls::Transform
        };
        if edit_id.is_some() {
            let raster = fit(area.get(), ratio);
            let frame = video_raster(camera.frame(raster), window.scale_factor()).0;
            *ink.borrow_mut() =
                CaptionInk::measure(&renderer.borrow(), ink_cue.as_ref(), frame, sync);
            frame_bounds.set(frame);
        }
        let sampling_color = self.color_sample.is_some();
        let guides = match &self.preview_drag {
            Some(Drag::Move(drag)) => drag.snap_grid.as_ref().map(|grid| grid.guides),
            _ => None,
        };
        let inline = self
            .inline_edit
            .as_ref()
            .filter(|_| !sampling_color)
            .and_then(|edit| {
                let cue = self
                    .document
                    .project
                    .cues
                    .iter()
                    .find(|cue| cue.id == edit.id)?;
                Some(self.inline_editor(cue, window, cx))
            });
        let selection = if inline.is_some() {
            self.inline_input.read(cx).selection_rects()
        } else {
            Vec::new()
        };
        let show_selection = !selection.is_empty();
        let split = if sampling_color {
            None
        } else {
            self.split_target(window.mouse_position(), window)
        };
        let rotate_handle = if ready
            && selected.is_some()
            && self.track_sync.is_none()
            && !self.inspector.font.confirming()
        {
            self.rotate_handle(cx)
        } else {
            None
        };

        div()
            .h_full()
            .flex_1()
            .min_w_0()
            .relative()
            .overflow_hidden()
            .bg(rgb(p.base))
            .when(self.preview_tool == Tool::Text, |element| {
                element.cursor_text()
            })
            .when(
                self.preview_tool.draws() || self.preview_tool == Tool::Split,
                |element| element.cursor(CursorStyle::Crosshair),
            )
            .when(
                self.preview_tool == Tool::Pan || self.preview_pan.is_some(),
                |element| {
                    element.cursor(if self.preview_pan.is_some() {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                },
            )
            .when(
                matches!(self.preview_drag, Some(Drag::Rotate(_))),
                |element| element.cursor(CursorStyle::ClosedHand),
            )
            .when(sampling_color, |element| {
                element.cursor(CursorStyle::Crosshair)
            })
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::begin_preview_pan))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::preview_down))
            .on_scroll_wheel(cx.listener(move |this, event: &ScrollWheelEvent, _, cx| {
                if !empty && !loading {
                    this.scroll_preview(event.delta, event.position, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let raster = fit(bounds, ratio);
                        let frame = video_raster(camera.frame(raster), window.scale_factor()).0;
                        area.set(bounds);
                        let frame_changed = frame_bounds.replace(frame) != frame;
                        let text: Vec<_> = captions
                            .into_iter()
                            .map(|caption| shape(caption, frame, height, window))
                            .collect();
                        let renderer = renderer.borrow();
                        let overlay = renderer.overlay(frame, sync);
                        let inverted = show_selection
                            .then(|| renderer.inverted_image(sync))
                            .flatten();
                        let measurement =
                            CaptionInk::measure(&renderer, ink_cue.as_ref(), frame, sync);
                        let controls = text
                            .iter()
                            .find(|caption| Some(caption.id) == selected)
                            .map(|caption| {
                                measurement
                                    .as_ref()
                                    .filter(|ink| ink.id == caption.id)
                                    .map_or(caption.bounds, |ink| {
                                        ink.controls(caption.bounds, caption.height)
                                    })
                            });
                        let shapes = vector.as_ref().map_or_else(Vec::new, |cue| {
                            if editing_mask {
                                VectorShape::clips(cue, frame, script).collect()
                            } else {
                                VectorShape::all(cue, frame, script, time)
                            }
                        });
                        let rotation = (|| {
                            let mut handle = rotate_handle?.into_any_element();
                            let (edge, center) = controls
                                .and_then(|selection| rotation_grip(selection, bounds))
                                .or_else(|| {
                                    shapes.iter().find_map(|shape| {
                                        shape_rotation_grip(shape.transform_corners(), bounds)
                                    })
                                })?;
                            let available = AvailableSpace::Definite(ROTATION_HIT_SIZE);
                            handle.layout_as_root(size(available, available), window, cx);
                            window.defer_draw(
                                handle,
                                center - point(ROTATION_HIT_SIZE, ROTATION_HIT_SIZE) / 2.0,
                                0,
                            );
                            Some((edge, center))
                        })();
                        let mut ink = ink.borrow_mut();
                        let ink_changed = *ink != measurement;
                        *ink = measurement;
                        if frame_changed || (edit_id.is_some() && ink_changed) {
                            window.request_animation_frame();
                        }
                        (frame, text, overlay, inverted, controls, rotation, shapes)
                    },
                    move |stage,
                          (frame, text, overlay, inverted, controls, rotation, shapes),
                          window,
                          cx| {
                        let visible = frame.intersect(&stage);
                        if (!ready || picture.is_none()) && !empty && !loading {
                            fill_rect(window, visible, rgb(p.canvas()));
                        }
                        if !ready {
                            return;
                        }
                        window.with_content_mask(Some(ContentMask { bounds: visible }), |window| {
                            if let Some(picture) = picture {
                                let _ = window.paint_image(
                                    super::ass_render::image_on_pixels(
                                        frame,
                                        window.scale_factor(),
                                    ),
                                    Corners::default(),
                                    picture,
                                    0,
                                    false,
                                );
                            }
                            let highlight = mix(p.accent, 0xffffff, 75);
                            if let Some(overlay) = overlay {
                                if let Some(overlay) = overlay {
                                    overlay.paint(&overlay.image, window);
                                    if let Some(inverted) = inverted {
                                        for selection in &selection {
                                            let selection = selection.intersect(&visible);
                                            fill_rect(window, selection, rgb(highlight));
                                            window.with_content_mask(
                                                Some(ContentMask { bounds: selection }),
                                                |window| overlay.paint(&inverted, window),
                                            );
                                        }
                                    }
                                }
                            } else {
                                for selection in &selection {
                                    fill_rect(
                                        window,
                                        selection.intersect(&visible),
                                        rgb(highlight),
                                    );
                                }
                                for caption in &text {
                                    caption.paint(window, cx);
                                }
                            }
                            if let Some(draft) = draft.as_ref() {
                                draft.paint(frame, p.accent_text(), window);
                            }
                            if let Some([vertical, horizontal]) = guides {
                                let color = p.accent_text();
                                if let Some(x) = vertical {
                                    line(
                                        window,
                                        point(x, frame.top()),
                                        point(x, frame.bottom()),
                                        color,
                                        1.0,
                                    );
                                }
                                if let Some(y) = horizontal {
                                    line(
                                        window,
                                        point(frame.left(), y),
                                        point(frame.right(), y),
                                        color,
                                        1.0,
                                    );
                                }
                            }
                            if let Some(split) = &split {
                                let bottom = split.caret + point(px(0.0), split.height);
                                line(window, split.caret, bottom, p.base, 4.0);
                                line(window, split.caret, bottom, p.playhead, 2.0);
                            }
                        });
                        if !editing_mask && let Some(controls) = controls {
                            Shaped::controls(
                                controls,
                                selected == edit_id,
                                p.accent_text(),
                                window,
                            );
                        }
                        if let Some((edge, center)) = rotation {
                            line(window, edge, center, p.accent_text(), 1.0);
                        }
                        for shape in &shapes {
                            if editing_mask {
                                shape.paint(window, p.playhead, ShapeControls::Mask);
                            } else {
                                shape.paint(window, p.accent_text(), shape_controls);
                            }
                        }
                    },
                )
                .size_full(),
            )
            .when_some(inline, |preview, editor| preview.child(editor))
            .when(!empty && !loading, |preview| {
                let hint = if sampling_color {
                    Some("Click the video to sample a color · Esc to cancel")
                } else {
                    self.preview_tool.hint().or_else(|| {
                        self.playback
                            .info
                            .as_ref()
                            .filter(|info| !info.video)
                            .map(|_| "Audio preview")
                    })
                };
                preview.child(
                    div()
                        .absolute()
                        .bottom(px(8.0))
                        .left(controls_left)
                        .right(px(8.0))
                        .flex()
                        .items_end()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_start()
                                .children(hint.map(|hint| {
                                    div()
                                        .bg(rgb(p.panel))
                                        .border_1()
                                        .border_color(rgb(p.line))
                                        .rounded(corners.compact)
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .text_size(px(11.0))
                                        .text_color(rgb(p.text))
                                        .child(hint)
                                })),
                        )
                        .child(self.preview_controls(cx)),
                )
            })
            .when(empty || loading, |preview| {
                preview.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(rgb(p.canvas()))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .px(px(16.0))
                        .gap(px(8.0))
                        .text_center()
                        .child(
                            div()
                                .text_size(px(20.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text))
                                .child(if loading {
                                    "Opening media…"
                                } else {
                                    "Start editing"
                                }),
                        )
                        .when(empty && !loading, |element| {
                            element.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .justify_center()
                                    .gap(px(8.0))
                                    .child(self.open_button("project-preview", Open::Project, cx))
                                    .child(self.open_button("media-preview", Open::Media, cx))
                                    .child(self.open_button(
                                        "subtitles-preview",
                                        Open::Subtitles,
                                        cx,
                                    )),
                            )
                        }),
                )
            })
    }

    fn rotate_handle(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if self.playback.clock.is_some()
            || self.playback.loading
            || self.render_settings_open
            || self.video_render.is_some()
            || self.preview_tool != Tool::Select
            || self.inline_edit.is_some()
            || self.preview_drag.is_some()
            || self.vector_gesture.is_some()
            || self.scrubbing()
            || self.color_sample.is_some()
        {
            return None;
        }
        self.cue().filter(|cue| {
            cue.contains(self.playback.time) && (cue.shape.is_some() || !cue.text.is_empty())
        })?;
        let p = palette(cx);
        const GROUP: &str = "rotation-grip";
        Some(
            div()
                .id("rotate-subtitle")
                .size(ROTATION_HIT_SIZE)
                .flex()
                .items_center()
                .justify_center()
                .group(GROUP)
                .occlude()
                .cursor(CursorStyle::OpenHand)
                .child(
                    div()
                        .id("rotation-grip-dot")
                        .size(px(10.0))
                        .rounded_full()
                        .bg(rgb(p.canvas()))
                        .border_1()
                        .border_color(rgb(p.accent_text()))
                        .group_hover(GROUP, move |style| style.bg(rgb(p.accent_text()))),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| {
                        gpui_component::tooltip::Tooltip::new(
                            "Drag to rotate · Hold Shift for 15° steps",
                        )
                    })
                    .into()
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, event: &MouseDownEvent, window, cx| {
                        editor.begin_rotation(
                            editor.preview_bounds.get(),
                            event.position,
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    }),
                ),
        )
    }

    fn begin_rotation(
        &mut self,
        frame: Bounds<Pixels>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cue) = self.cue() else { return };
        let property = Property::RotationZ;
        let time = self.property_edit_time(property);
        let canvas = [
            f64::from(self.document.project.width),
            f64::from(self.document.project.height),
        ];
        let [x, y] = cue.canvas_origin(self.playback.time, canvas);
        let mut drag = RotateDrag {
            cue: cue.id,
            origin: frame.origin
                + point(
                    frame.size.width * (x / canvas[0]) as f32,
                    frame.size.height * (y / canvas[1]) as f32,
                ),
            aspect: f64::from(frame.size.width / frame.size.height)
                * f64::from(self.document.project.height)
                / f64::from(self.document.project.width),
            pointer_angle: None,
            angle: cue.sample(property, time),
            initial_track: cue.tracks.get(&property).cloned(),
        };
        drag.pointer_angle = drag.pointer_angle(position);
        self.focus.focus(window);
        self.choose_property(property, cx);
        self.preview_drag = Some(Drag::Rotate(drag));
    }

    pub(super) fn cancel_rotation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !matches!(self.preview_drag, Some(Drag::Rotate(_))) {
            return false;
        }
        let Some(Drag::Rotate(drag)) = self.preview_drag.take() else {
            unreachable!()
        };
        if let Some(cue) = self
            .document
            .project
            .cues
            .iter_mut()
            .find(|cue| cue.id == drag.cue)
        {
            if let Some(track) = drag.initial_track {
                cue.tracks.insert(Property::RotationZ, track);
            } else {
                cue.tracks.remove(&Property::RotationZ);
            }
        }
        self.note_change(cx);
        self.inspector
            .sync(self.cue(), self.playback.time, true, window, cx);
        true
    }

    fn preview_toolbar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let padding = px(6.0);
        let scroll = window.use_state(cx, |_, _| (ScrollHandle::default(), ScrollThumb::default()));
        let button = |tool, id, icon, label, cx: &mut Context<Self>| {
            icon_button(
                id,
                icon,
                label,
                self.preview_tool == tool,
                cx.listener(move |editor, _, window, cx| {
                    editor.choose_preview_tool(tool, window, cx)
                }),
                cx,
            )
            .with_size(px(28.0))
        };
        let tools = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.0))
            .py(px(6.0))
            .px(padding)
            .child(button(
                Tool::Select,
                "preview-select",
                "pointer",
                IconLabel::Hint("Select and edit (V)"),
                cx,
            ))
            .child(button(
                Tool::Pan,
                "preview-pan",
                "arrows-move",
                IconLabel::Hint("Pan (H or middle-drag)"),
                cx,
            ))
            .child(button(
                Tool::Text,
                "preview-text",
                "typography",
                IconLabel::Hint("Place text (T)"),
                cx,
            ))
            .child(button(
                Tool::Split,
                "preview-split",
                "scissors",
                IconLabel::Hint("Split subtitle (X)"),
                cx,
            ))
            .child(div().h(px(1.0)).w(px(22.0)).flex_none().bg(rgb(p.line)))
            .child(button(
                Tool::Draw(Kind::Rectangle),
                "preview-rectangle",
                "square",
                IconLabel::None,
                cx,
            ))
            .child(button(
                Tool::Draw(Kind::Ellipse),
                "preview-ellipse",
                "ellipse",
                IconLabel::None,
                cx,
            ))
            .child(button(
                Tool::Draw(Kind::Triangle),
                "preview-triangle",
                "triangle",
                IconLabel::None,
                cx,
            ))
            .child(button(
                Tool::Draw(Kind::Polygon),
                "preview-polygon",
                "polygon",
                IconLabel::None,
                cx,
            ));

        let (scroll, thumb) = scroll.read(cx);
        div()
            .id("preview-tools")
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .max_h_full()
            .occlude()
            .bg(rgb(p.panel))
            .rounded(radii(cx).control)
            .border_1()
            .border_color(rgb(p.line))
            .child(
                div()
                    .id("preview-tool-list")
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .child(tools),
            )
            .child(
                thumb
                    .vertical(scroll.clone(), cx.entity_id(), |_| {})
                    .w(padding),
            )
    }

    fn preview_controls(&self, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let padding = px(3.0);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(3.0))
            .p(padding)
            .border_1()
            .border_color(rgb(p.line))
            .rounded(radii(cx).containing(padding + px(1.0)))
            .bg(rgb(p.panel))
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .when(self.can_edit_mask(), |bar| {
                bar.child(self.mask_edit_button("preview-edit-mask", cx))
                    .child(div().h(px(16.0)).w(px(1.0)).flex_none().bg(rgb(p.line)))
            })
            .child(icon_button(
                "preview-zoom-out",
                "zoom-out",
                IconLabel::None,
                false,
                cx.listener(|this, _, _, cx| {
                    this.zoom_preview(ZOOM_STEP.recip(), this.preview_area.get().center(), cx);
                }),
                cx,
            ))
            .child(
                div()
                    .w(px(42.0))
                    .text_center()
                    .font_family(MONO)
                    .text_color(rgb(p.muted))
                    .text_size(px(11.0))
                    .child(format!("{:.0}%", self.camera.zoom * 100.0)),
            )
            .child(icon_button(
                "preview-zoom-in",
                "zoom-in",
                IconLabel::None,
                false,
                cx.listener(|this, _, _, cx| {
                    this.zoom_preview(ZOOM_STEP, this.preview_area.get().center(), cx);
                }),
                cx,
            ))
            .child(icon_button(
                "preview-fit",
                "arrows-maximize",
                IconLabel::Text("Fit"),
                false,
                cx.listener(|this, _, _, cx| {
                    this.camera = Camera::default();
                    cx.notify();
                }),
                cx,
            ))
    }

    pub(super) fn mask_edit_button(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui_component::button::Button {
        let active = self.preview_tool == Tool::EditMask;
        icon_button(
            id,
            if active { "check" } else { "focus-2" },
            IconLabel::Text(if active { "Done" } else { "Edit mask" }),
            active,
            cx.listener(|editor, _, window, cx| editor.toggle_mask_edit(window, cx)),
            cx,
        )
        .w(px(100.0))
    }

    pub(super) fn scroll_preview(
        &mut self,
        delta: ScrollDelta,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.zoom_preview(wheel_zoom(delta), at, cx);
    }

    fn zoom_preview(&mut self, factor: f32, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        let area = self.preview_area.get();
        if factor != 1.0 && area.size.width > px(0.0) && area.size.height > px(0.0) {
            self.camera
                .zoom_at(factor, anchor, fit(area, self.preview_ratio()));
            cx.notify();
        }
    }

    fn begin_preview_pan(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let frame = self.preview_bounds.get();
        if frame.size.width <= px(0.0) || frame.size.height <= px(0.0) {
            return;
        }
        self.finish_inline(false, window, cx);
        self.focus.focus(window);
        self.preview_pan = Some(Pan {
            button: event.button,
            origin: event.position,
            center: self.camera.center,
            frame: frame.size,
        });
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn finish_preview_pan(&mut self, button: MouseButton, cx: &mut Context<Self>) {
        if self.preview_pan.is_some_and(|pan| pan.button == button) {
            self.preview_pan = None;
            cx.notify();
        }
    }

    fn inline_layout(&self, cue: &Cue, window: &Window) -> (TextLayout, Bounds<Pixels>) {
        let ink = self.inline_ink.borrow();
        let ink = ink
            .as_ref()
            .filter(|ink| ink.id == cue.id && ink.text.as_ref() == cue.text);
        let (mut layout, bounds) = self.caption_layout(cue, ink, window);
        let renderer = self.ass_preview.borrow();
        if let Some(lines) =
            renderer.text_lines(cue, self.preview_bounds.get(), self.preview_sync())
        {
            layout.align_to_rendered(lines);
        }
        (layout, bounds)
    }

    fn caption_layout(
        &self,
        cue: &Cue,
        ink: Option<&CaptionInk>,
        window: &Window,
    ) -> (TextLayout, Bounds<Pixels>) {
        let frame = self.preview_bounds.get();
        let mut caption = Caption::new(cue, self.playback.time, &self.document.project);
        let wrap = ink
            .filter(|_| caption.wrap != 2)
            .map(|_| frame.size.width * caption.width as f32);
        if ink.is_some() {
            caption.wrap = 2;
        }
        let shaped = shape(caption, frame, self.document.project.height, window);
        let controls = ink.map_or(shaped.bounds, |ink| {
            ink.controls(shaped.bounds, shaped.height)
        });
        let layout = TextLayout::new(
            &shaped.fill,
            controls,
            shaped.height,
            shaped.align,
            ink.map_or(&[], |ink| ink.bands.as_slice()),
            wrap,
        );
        let bounds = ink
            .map_or(controls, |ink| controls.union(&ink.bounds))
            .dilate(px(5.0))
            .intersect(&frame.intersect(&self.preview_area.get()));
        (layout, bounds)
    }

    fn split_target(&self, position: Point<Pixels>, window: &Window) -> Option<SplitTarget> {
        if self.preview_tool != Tool::Split
            || self.playback.clock.is_some()
            || self.playback.loading
        {
            return None;
        }
        let frame = self.preview_bounds.get();
        if !frame
            .intersect(&self.preview_area.get())
            .contains(&position)
        {
            return None;
        }

        let renderer = self.ass_preview.borrow();
        let picked = renderer.pick(frame, position, self.preview_sync());
        let cue = self
            .document
            .project
            .cues
            .iter()
            .filter(|cue| {
                cue.contains(self.playback.time)
                    && cue.shape.is_none()
                    && ass_drawing::spans(cue).next().is_none()
            })
            .max_by_key(|cue| {
                (
                    picked == Some(cue.id),
                    self.selected == Some(cue.id),
                    cue.render_layer(),
                    cue.id,
                )
            })?;
        let sync = self.preview_sync();
        let (byte, caret, height) = if renderer.has_rendered_text(sync) {
            renderer.split_hit(cue, frame, position, sync)?
        } else {
            let (layout, _) = self.caption_layout(cue, None, window);
            layout.split_hit(position)?
        };
        self.document.project.split_point(cue, byte).ok()?;
        Some(SplitTarget {
            cue: cue.id,
            byte,
            caret,
            height,
        })
    }

    fn inline_editor(&self, cue: &Cue, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (layout, bounds) = self.inline_layout(cue, window);
        let area = self.preview_area.get();
        self.inline_bounds.set(bounds);
        self.inline_input.update(cx, |input, _| {
            input.place(layout, self.preview_bounds.get().intersect(&area))
        });
        div()
            .absolute()
            .left(bounds.left() - area.left())
            .top(bounds.top() - area.top())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .child(self.inline_input.clone())
            .into_any_element()
    }

    fn begin_inline(
        &mut self,
        id: u64,
        created: bool,
        position: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.deselect_subtitle_text(window, cx);
        let Some(cue) = self.document.project.cues.iter().find(|cue| cue.id == id) else {
            return;
        };
        let initial = cue.text.clone();
        let (layout, _) = self.inline_layout(cue, window);
        self.inline_edit = Some(InlineEdit {
            id,
            initial: initial.clone(),
            overrides: cue.layout.ass_overrides.clone(),
            formatting: cue.layout.formatting.clone(),
            soft_breaks: cue.layout.soft_breaks.clone(),
            created,
        });
        self.inline_input.update(cx, |input, cx| {
            input.focus_text(initial, position, layout, window, cx);
        });
        cx.notify();
    }

    pub(super) fn finish_inline(
        &mut self,
        cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.inline_edit.take() else {
            return;
        };
        self.inspector.clear_selection();
        if self.inline_input.read(cx).is_focused(window) {
            self.focus.focus(window);
        }
        if cancel || edit.created {
            self.cue_list_rows.invalidate();
        }
        if edit.created
            && (cancel
                || self
                    .document
                    .project
                    .cues
                    .iter()
                    .find(|cue| cue.id == edit.id)
                    .is_some_and(|cue| cue.text.trim().is_empty()))
        {
            self.document.project.cues.retain(|cue| cue.id != edit.id);
            if self.selected == Some(edit.id) {
                self.selected = None;
            }
        } else if cancel
            && let Some(cue) = self
                .document
                .project
                .cues
                .iter_mut()
                .find(|cue| cue.id == edit.id)
        {
            cue.text = edit.initial;
            cue.layout.ass_overrides = edit.overrides;
            cue.layout.formatting = edit.formatting;
            cue.layout.soft_breaks = edit.soft_breaks;
        }
        self.finish_history();
        self.inspector
            .sync(self.cue(), self.playback.time, true, window, cx);
        cx.notify();
    }

    fn place_text(
        &mut self,
        frame: Bounds<Pixels>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.preview_tool = Tool::Select;
        let start = self.document.project.snap(self.playback.time);
        let id = self.add_empty_cue(
            start,
            start + 2.0,
            self.selected_layer.unwrap_or(0),
            window,
            cx,
        );
        let cue = self.document.project.cues.last_mut().unwrap();
        let x = f64::from((at.x - frame.left()) / frame.size.width);
        let y = f64::from((at.y - frame.top()) / frame.size.height);
        cue.layout.alignment = 4;
        cue.set_value(Property::X, start, x, false);
        cue.set_value(Property::Y, start, y, false);
        cue.set_value(Property::Width, start, 0.55, false);
        self.select(id, true, window, cx);
        self.begin_inline(id, true, None, window, cx);
        self.note_change(cx);
    }

    fn preview_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.color_sample.is_some() {
            if let Some(color) = self.video_color_at(event.position) {
                let [_, r, g, b] = color.to_be_bytes();
                let [r, g, b] = crate::libass::color::convert(
                    [r, g, b],
                    self.playback
                        .info
                        .as_ref()
                        .and_then(|info| info.color_matrix),
                    self.document.project.rendering.color_matrix,
                );
                let color = u32::from_be_bytes([0, r, g, b]);
                match self.color_sample.take().unwrap() {
                    super::formatting::ColorSample::Property(property) => {
                        self.inspector.use_color_sample(property, color, window, cx)
                    }
                    super::formatting::ColorSample::Effect(address) => {
                        address.set_color(color, self, cx)
                    }
                }
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if self.preview_tool == Tool::Pan || (event.modifiers.shift && event.modifiers.alt) {
            self.begin_preview_pan(event, window, cx);
            return;
        }
        let frame = self.preview_bounds.get();
        let on_frame = contains(frame, event.position);
        let can_use_controls = self.selected.is_some()
            && !self.playback.loading
            && !self.playback.waiting_picture
            && self.playback.clock.is_none()
            && !self.scrubbing()
            && matches!(
                self.preview_tool,
                Tool::Select | Tool::EditPath | Tool::EditMask
            );
        if !on_frame && !can_use_controls {
            if self.preview_tool == Tool::Select {
                self.finish_inline(false, window, cx);
                self.focus.focus(window);
                self.deselect(cx);
            }
            return;
        }
        if self.inline_edit.is_some() {
            if self.inline_bounds.get().contains(&event.position) {
                return;
            }
            self.finish_inline(false, window, cx);
            self.focus.focus(window);
        }
        if self.preview_tool == Tool::Text {
            self.place_text(frame, event.position, window, cx);
            cx.stop_propagation();
            return;
        }
        if self.preview_tool == Tool::Split {
            if event.click_count == 1
                && let Some(split) = self.split_target(event.position, window)
            {
                self.split_cue(split.cue, Some(split.byte), window, cx);
            }
            cx.stop_propagation();
            return;
        }
        let picked = if on_frame && self.preview_tool == Tool::Select {
            self.ass_preview
                .borrow()
                .pick(frame, event.position, self.preview_sync())
        } else {
            None
        };
        if self.begin_vector(frame, event, picked, window, cx) {
            cx.stop_propagation();
            return;
        }
        let hit = self
            .document
            .project
            .cues
            .iter()
            .filter(|cue| {
                cue.contains(self.playback.time) && (on_frame || Some(cue.id) == self.selected)
            })
            .filter(|cue| !ass_drawing::is_drawing(cue))
            .filter_map(|cue| {
                let caption = Caption::new(cue, self.playback.time, &self.document.project);
                let shape = shape(caption.clone(), frame, self.document.project.height, window);
                let ink = self.inline_ink.borrow();
                let ink = ink
                    .as_ref()
                    .filter(|ink| ink.id == cue.id && ink.text.as_ref() == cue.text);
                let bounds =
                    ink.map_or(shape.bounds, |ink| ink.controls(shape.bounds, shape.height));
                let position = event.position;
                let on_text = on_frame
                    && (picked == Some(cue.id)
                        || (picked.is_none()
                            && ink.is_some_and(|ink| {
                                ink.bands
                                    .iter()
                                    .any(|band| band.dilate(px(4.0)).contains(&position))
                            })));
                let edge = if !on_text && (position.y - bounds.center().y).abs() <= px(12.0) {
                    if (position.x - bounds.left()).abs() <= px(9.0) {
                        -1
                    } else if (position.x - bounds.right()).abs() <= px(9.0) {
                        1
                    } else {
                        0
                    }
                } else {
                    0
                };
                (edge != 0 || on_text || contains(bounds, position)).then_some((
                    on_text,
                    cue.render_layer(),
                    caption,
                    edge,
                ))
            })
            .max_by_key(|(on_text, layer, caption, _)| {
                (
                    *on_text,
                    Some(caption.id) == self.selected,
                    *layer,
                    caption.id,
                )
            });
        if let Some((_, _, caption, edge)) = hit {
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            self.select(caption.id, false, window, cx);
            if on_frame && event.click_count > 1 && edge == 0 {
                self.begin_inline(caption.id, false, Some(event.position), window, cx);
                cx.stop_propagation();
                return;
            }
            self.focus.focus(window);
            let center = (edge == 0).then(|| {
                self.ass_preview
                    .borrow()
                    .ink_bands(frame, caption.id, self.preview_sync())
                    .into_iter()
                    .reduce(|a, b| a.union(&b))
                    .unwrap_or_else(|| {
                        shape(caption, frame, self.document.project.height, window).bounds
                    })
                    .center()
            });
            self.begin_caption_move(event.position, frame, edge, center, cx);
            cx.stop_propagation();
        } else {
            self.focus.focus(window);
            self.deselect(cx);
        }
    }

    fn video_color_at(&self, position: Point<Pixels>) -> Option<u32> {
        let presentation = self.ass_preview.borrow();
        let picture = &presentation.presented_video()?.image;
        let frame = self.preview_bounds.get();
        if !frame.contains(&position) {
            return None;
        }
        let size = picture.size(0);
        let pixel = |offset: Pixels, length: Pixels, count: DevicePixels| {
            ((offset / length * count.0 as f32).floor() as usize).min(count.0 as usize - 1)
        };
        let x = pixel(position.x - frame.left(), frame.size.width, size.width);
        let y = pixel(position.y - frame.top(), frame.size.height, size.height);
        let [b, g, r, _] = *picture
            .as_bytes(0)?
            .get((y * size.width.0 as usize + x) * 4..)?
            .first_chunk::<4>()?;
        Some(u32::from_be_bytes([0, r, g, b]))
    }

    pub(super) fn begin_caption_move(
        &mut self,
        start: Point<Pixels>,
        frame: Bounds<Pixels>,
        edge: i32,
        center: Option<Point<Pixels>>,
        cx: &App,
    ) {
        let Some(cue) = self.cue() else { return };
        let position_effect = if edge == 0 {
            cue.layout
                .formatting
                .iter()
                .enumerate()
                .find_map(|(block, markup)| {
                    markup
                        .changes
                        .iter()
                        .enumerate()
                        .find_map(|(index, change)| {
                            matches!(
                                change,
                                crate::model::formatting::Change::Position(_)
                                    | crate::model::formatting::Change::Motion { .. }
                            )
                            .then(|| (block, index, change.clone()))
                        })
                })
        } else {
            None
        };
        let clipped_shape = (edge == 0
            && ass_drawing::is_drawing(cue)
            && (ass_drawing::clip_inverse(cue).is_some()
                || cue.layout.inverse_clip
                || Property::CLIP
                    .iter()
                    .any(|property| cue.tracks.contains_key(property))))
        .then(|| cue.clone());
        self.preview_drag = Some(Drag::Move(MoveDrag {
            start,
            frame,
            last_delta: Point::default(),
            axis: None,
            snap_grid: center.and_then(|center| {
                let inset = cx.global::<super::settings::Settings>().snap_grid_inset()?;
                Some(SnapGrid {
                    center,
                    inset,
                    guides: [None; 2],
                })
            }),
            x: cue.sample(Property::X, self.property_edit_time(Property::X)),
            y: cue.sample(Property::Y, self.property_edit_time(Property::Y)),
            position_tracks: [Property::X, Property::Y].map(|property| {
                (edge == 0 && position_effect.is_none())
                    .then(|| cue.tracks.get(&property).cloned())
                    .flatten()
            }),
            width: cue.sample(Property::Width, self.property_edit_time(Property::Width)),
            edge,
            wrap_center: cue.wrap_center(self.property_edit_time(Property::Width)),
            clipped_shape,
            position_effect,
        }));
    }

    pub(super) fn move_preview(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pan) = self.preview_pan {
            let delta = point - pan.origin;
            self.camera.set_center(gpui::point(
                pan.center.x - delta.x / pan.frame.width,
                pan.center.y - delta.y / pan.frame.height,
            ));
            cx.notify();
            return;
        }
        if self.move_vector(point, window.modifiers(), cx) {
            return;
        }
        if self.preview_tool == Tool::Split && self.playback.clock.is_none() {
            cx.notify();
            return;
        }
        let property = Property::RotationZ;
        let rotation_time = self.property_edit_time(property);
        if let Some(Drag::Rotate(drag)) = &mut self.preview_drag {
            if let Some(angle) = drag.update(point, window.modifiers().shift)
                && let Some(cue) = self
                    .document
                    .project
                    .cues
                    .iter_mut()
                    .find(|cue| cue.id == drag.cue)
                && (cue.sample(property, rotation_time) - property.clamp(angle)).abs() > 1e-6
            {
                cue.set_value(property, rotation_time, angle, self.auto_key);
                self.note_change(cx);
                self.inspector
                    .sync(self.cue(), self.playback.time, false, window, cx);
            }
            return;
        }
        if !matches!(self.preview_drag, Some(Drag::Move(_))) {
            return;
        }
        let time = self.playback.time;
        let x_time = self.property_edit_time(Property::X);
        let y_time = self.property_edit_time(Property::Y);
        let width_time = self.property_edit_time(Property::Width);
        let auto_key = self.auto_key;
        let Some(Drag::Move(drag)) = &mut self.preview_drag else {
            unreachable!();
        };
        let mut delta = drag.delta(point, window.modifiers().shift);
        if let Some(grid) = &mut drag.snap_grid {
            let previous_guides = grid.guides;
            delta = grid.snap(drag.frame, delta, drag.axis);
            if grid.guides != previous_guides {
                cx.notify();
            }
        }
        let previous = std::mem::replace(&mut drag.last_delta, delta);
        if delta == previous || (drag.edge != 0 && delta.x == previous.x) {
            return;
        }
        let dx = f64::from(f32::from(delta.x)) / f64::from(f32::from(drag.frame.size.width));
        let dy = f64::from(f32::from(delta.y)) / f64::from(f32::from(drag.frame.size.height));
        let Some(cue) = self
            .document
            .project
            .cues
            .iter_mut()
            .find(|cue| Some(cue.id) == self.selected)
        else {
            return;
        };
        if drag.edge == 0 {
            if crate::formats::automatic_placement(cue) {
                cue.layout.automatic_placement = Some(false);
            }
            let canvas = [
                f64::from(self.document.project.width),
                f64::from(self.document.project.height),
            ];
            if drag.position_effect.is_none() {
                let movement = [
                    (Property::X, x_time, drag.x, dx, delta.x != previous.x),
                    (Property::Y, y_time, drag.y, dy, delta.y != previous.y),
                ];
                for ((property, at, origin, offset, changed), initial) in
                    movement.into_iter().zip(&drag.position_tracks)
                {
                    if !changed {
                        continue;
                    }
                    if offset != 0.0 {
                        cue.move_property(property, at, origin + offset, auto_key);
                    } else if let Some(track) = initial {
                        cue.tracks.insert(property, track.clone());
                    } else {
                        cue.tracks.remove(&property);
                    }
                }
            }
            if let Some(initial) = &drag.clipped_shape {
                let shift = if drag.position_effect.is_some() {
                    [dx, dy]
                } else {
                    [
                        cue.sample(Property::X, x_time) - drag.x,
                        cue.sample(Property::Y, y_time) - drag.y,
                    ]
                };
                super::vector_preview::translate_clipping(
                    cue,
                    initial,
                    shift,
                    [
                        f64::from(self.document.project.width),
                        f64::from(self.document.project.height),
                    ],
                    time,
                    auto_key,
                );
            }
            if let Some((block, index, initial)) = &drag.position_effect
                && let Some(change) = cue
                    .layout
                    .formatting
                    .get_mut(*block)
                    .and_then(|block| block.changes.get_mut(*index))
            {
                *change = initial.clone();
                change.translate_position([dx * canvas[0], dy * canvas[1]]);
            }
        } else {
            cue.resize_wrap(
                width_time,
                drag.width + 2.0 * dx * f64::from(drag.edge),
                drag.wrap_center,
                auto_key,
                self.document.project.rendering.wrapping,
            );
        }
        self.note_change(cx);
        self.inspector
            .sync(self.cue(), self.playback.time, false, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        Camera, MoveAxis, MoveDrag, PendingPreview, RotateDrag, SnapGrid, rotation_grip,
        shape_rotation_grip, wheel_zoom,
    };
    use gpui::{Bounds, RenderImage, ScrollDelta, point, px, size};

    #[test]
    fn scrub_preview_finishes_a_pair_before_taking_the_newest_frame() {
        let image = || {
            Arc::new(RenderImage::new(vec![image::Frame::new(
                image::RgbaImage::new(1, 1),
            )]))
        };
        let first = image();
        let second = image();
        let newest = image();
        let mut scrub = PendingPreview::default();

        assert_eq!(scrub.target(Some((&first, 1.0))).unwrap().0.id, first.id);
        assert_eq!(scrub.target(Some((&second, 2.0))).unwrap().1, 1.0);
        assert_eq!(scrub.target(Some((&newest, 3.0))).unwrap().0.id, first.id);
        assert_eq!(scrub.finish().unwrap().id, first.id);
        let (image, time) = scrub.target(Some((&newest, 3.0))).unwrap();
        assert_eq!(image.id, newest.id);
        assert_eq!(time, 3.0);
    }

    #[test]
    fn rotation_grips_attach_to_visible_transform_edges() {
        let visible = Bounds::new(point(px(0.0), px(0.0)), size(px(300.0), px(300.0)));
        let at = |x, y| point(px(x), px(y));
        let caption = Bounds::new(at(10.0, 5.0), size(px(120.0), px(30.0)));
        assert_eq!(
            rotation_grip(caption, visible),
            Some((at(70.0, 35.0), at(70.0, 54.0)))
        );
        let rotated = [
            at(180.0, 70.0),
            at(180.0, 170.0),
            at(120.0, 170.0),
            at(120.0, 70.0),
        ];
        assert_eq!(
            shape_rotation_grip(rotated, visible),
            Some((at(180.0, 120.0), at(199.0, 120.0)))
        );
    }

    #[test]
    fn rotation_crosses_the_angle_seam_and_snaps_to_steps() {
        let mut drag = RotateDrag {
            cue: 1,
            origin: point(px(0.0), px(0.0)),
            aspect: 1.0,
            pointer_angle: Some(175.0),
            angle: 30.0,
            initial_track: None,
        };
        let angle = drag.update(point(px(-100.0), px(-8.749)), false).unwrap();
        assert!((angle - 20.0).abs() < 0.01);
        assert_eq!(drag.update(point(px(-100.0), px(-8.749)), true), Some(15.0));
    }

    #[test]
    fn translation_locks_one_screen_axis_per_shift_hold() {
        let at = |x, y| point(px(x), px(y));
        let mut drag = MoveDrag {
            start: at(10.0, 20.0),
            frame: Bounds::new(at(0.0, 0.0), size(px(800.0), px(450.0))),
            last_delta: at(0.0, 0.0),
            axis: None,
            snap_grid: None,
            x: 0.5,
            y: 0.5,
            position_tracks: [None, None],
            width: 0.8,
            edge: 0,
            wrap_center: 0.5,
            clipped_shape: None,
            position_effect: None,
        };
        assert_eq!(drag.delta(drag.start, true), at(0.0, 0.0));
        assert_eq!(drag.delta(at(60.0, 60.0), true), at(50.0, 0.0));
        assert_eq!(drag.delta(at(60.0, 100.0), true), at(50.0, 0.0));
        assert_eq!(drag.delta(at(60.0, 100.0), false), at(50.0, 80.0));
        assert_eq!(drag.delta(at(60.0, 100.0), true), at(0.0, 80.0));
        drag.edge = 1;
        assert_eq!(drag.delta(at(60.0, 100.0), true), at(50.0, 80.0));
    }

    #[test]
    fn translation_snaps_the_cue_center_to_canvas_guides() {
        let at = |x, y| point(px(x), px(y));
        let frame = Bounds::new(at(100.0, 50.0), size(px(800.0), px(400.0)));
        let mut grid = SnapGrid {
            center: at(400.0, 200.0),
            inset: 0.1,
            guides: [None; 2],
        };

        assert_eq!(grid.snap(frame, at(97.0, 54.0), None), at(100.0, 50.0));
        assert_eq!(grid.guides, [Some(px(500.0)), Some(px(250.0))]);
        assert_eq!(grid.snap(frame, at(-215.0, 208.0), None), at(-220.0, 210.0));
        assert_eq!(grid.guides, [Some(px(180.0)), Some(px(410.0))]);
        assert_eq!(grid.snap(frame, at(-213.0, 202.0), None), at(-213.0, 202.0));
        assert_eq!(grid.guides, [None; 2]);

        grid.center = at(400.0, 246.0);
        assert_eq!(
            grid.snap(frame, at(97.0, 0.0), Some(MoveAxis::Horizontal)),
            at(100.0, 0.0)
        );
        assert_eq!(grid.guides, [Some(px(500.0)), None]);
        assert_eq!(grid.snap(frame, at(0.0, 0.0), None), at(0.0, 0.0));
        assert_eq!(grid.guides, [None; 2]);
    }

    #[test]
    fn zoom_keeps_the_image_point_under_the_pointer() {
        let fitted = Bounds::new(point(px(100.0), px(50.0)), size(px(800.0), px(450.0)));
        let cursor = point(px(320.0), px(260.0));
        let mut camera = Camera::default();
        let notch = wheel_zoom(ScrollDelta::Lines(point(0.0, 3.0)));
        for _ in 0..4 {
            camera.zoom_at(notch, cursor, fitted);
        }
        let zoomed = camera.frame(fitted);
        assert!((zoomed.size.width - px(1600.0)).abs() < px(0.01));
        let x_before = (cursor.x - fitted.left()) / fitted.size.width;
        let x_after = (cursor.x - zoomed.left()) / zoomed.size.width;
        let y_before = (cursor.y - fitted.top()) / fitted.size.height;
        let y_after = (cursor.y - zoomed.top()) / zoomed.size.height;
        assert!((x_before - x_after).abs() < 1e-6);
        assert!((y_before - y_after).abs() < 1e-6);
    }

    #[test]
    fn wheel_zoom_is_proportional_and_reversible() {
        let up = wheel_zoom(ScrollDelta::Lines(point(0.0, 3.0)));
        let down = wheel_zoom(ScrollDelta::Lines(point(0.0, -3.0)));
        assert!((up * down - 1.0).abs() < 1e-6);
        let trackpad = wheel_zoom(ScrollDelta::Pixels(point(px(0.0), px(150.0))));
        let trackpad_half = wheel_zoom(ScrollDelta::Pixels(point(px(0.0), px(75.0))));
        assert_eq!(trackpad, 2.0);
        assert!((trackpad_half.powi(2) - trackpad).abs() < 1e-6);
    }
}
