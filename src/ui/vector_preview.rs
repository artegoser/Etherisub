use gpui::*;

use super::drawing::{fill_rect, line, offset};
use super::theme::mix;
use super::{Editor, Property};
use crate::formats::ass::drawing::{
    Drawing, clip_drawings_at, clip_inverse, drawings_at, point_bounds,
};
use crate::model::vector::{
    Command, Geometry, Kind, Mask, MaskOperation, PolygonEdit, Shape as VectorShape,
};
use crate::model::{Cue, horizontal_anchor};

const NODE_TARGET: f64 = 8.0;

fn is_near(a: Point<Pixels>, b: Point<Pixels>, radius: f32) -> bool {
    let d = a - b;
    f32::from(d.x).hypot(f32::from(d.y)) <= radius
}

fn paint_node(window: &mut Window, at: Point<Pixels>, radius: f32, round: bool, color: u32) {
    window.paint_quad(quad(
        Bounds::new(
            offset(at, -radius, -radius),
            size(px(radius * 2.0), px(radius * 2.0)),
        ),
        px(if round { radius } else { 1.0 }),
        rgb(mix(color, 0xffffff, 78)),
        px(1.0),
        rgb(color),
        BorderStyle::Solid,
    ));
}

#[derive(Clone, Copy)]
struct Projection {
    frame: Bounds<Pixels>,
    script: [f64; 2],
    origin: [f64; 2],
    // Homogeneous coefficients of the drawing plane after ASS rotation.
    plane: [[f64; 3]; 3],
}

impl Projection {
    fn new(
        cue: &Cue,
        drawing: &Drawing,
        frame: Bounds<Pixels>,
        script: [f64; 2],
        time: f64,
    ) -> Self {
        let sample = |p| cue.sample(p, time);
        let unit = 2.0_f64.powi(1 - i32::from(drawing.scale));
        let scale = [
            sample(Property::ScaleX) * unit,
            sample(Property::ScaleY) * unit,
        ];
        let [min, max] = drawing.path.bounds();
        let alignment = cue.canvas_alignment();
        let hor = horizontal_anchor(alignment);
        let ver = f64::from(2 - (alignment.clamp(1, 9) - 1) / 3) * 0.5;
        let descent = drawing.baseline * scale[1];
        let ascent = (max[1] - min[1]) * scale[1] - descent;
        let vertical_base = -ascent + (ascent + descent) * ver;
        let anchor = [(max[0] - min[0]) * scale[0] * hor, ascent + vertical_base];
        let position = cue.canvas_position(time, script);
        let origin = cue.canvas_origin(time, script);
        let (sin_x, cos_x) = (-sample(Property::RotationX).to_radians()).sin_cos();
        let (sin_y, cos_y) = sample(Property::RotationY).to_radians().sin_cos();
        let (sin_z, cos_z) = (-sample(Property::RotationZ).to_radians()).sin_cos();
        let shear_x = sample(Property::ShearX) * scale[0];
        let shear_y = sample(Property::ShearY) * scale[1];
        let transform = |x: f64, y: f64, c: f64| {
            let x0 = scale[0] * x + shear_x * y + c * (position[0] - origin[0] - anchor[0]);
            let y0 = shear_y * x + scale[1] * y + c * (position[1] - origin[1] - anchor[1]);
            let x1 = x0 * cos_z - y0 * sin_z;
            let y1 = x0 * sin_z + y0 * cos_z;
            let z = y1 * sin_x;
            let camera = 312.5;
            [
                x1 * cos_y - z * sin_y,
                y1 * cos_x,
                c + (x1 * sin_y + z * cos_y) / camera,
            ]
        };
        Self {
            frame,
            script,
            origin,
            plane: [
                transform(1.0, 0.0, 0.0),
                transform(0.0, 1.0, 0.0),
                transform(0.0, 0.0, 1.0),
            ],
        }
    }

    fn project(self, at: [f64; 2]) -> Point<Pixels> {
        let [a, b, c] = self.plane;
        let w = (a[2] * at[0] + b[2] * at[1] + c[2]).max(0.01);
        let coord = |axis| self.origin[axis] + (a[axis] * at[0] + b[axis] * at[1] + c[axis]) / w;
        self.frame.origin
            + point(
                self.frame.size.width * (coord(0) / self.script[0]) as f32,
                self.frame.size.height * (coord(1) / self.script[1]) as f32,
            )
    }

    fn clip(frame: Bounds<Pixels>, script: [f64; 2], scale: u8) -> Self {
        let unit = 2.0_f64.powi(1 - i32::from(scale));
        Self {
            frame,
            script,
            origin: [0.0; 2],
            plane: [[unit, 0.0, 0.0], [0.0, unit, 0.0], [0.0, 0.0, 1.0]],
        }
    }

    fn unproject(self, at: Point<Pixels>) -> Option<[f64; 2]> {
        let at = at - self.frame.origin;
        let x = f64::from(at.x / self.frame.size.width) * self.script[0] - self.origin[0];
        let y = f64::from(at.y / self.frame.size.height) * self.script[1] - self.origin[1];
        let [a, b, c] = self.plane;
        let (ax, ay) = (a[0] - x * a[2], a[1] - y * a[2]);
        let (bx, by) = (b[0] - x * b[2], b[1] - y * b[2]);
        let (cx, cy) = (x * c[2] - c[0], y * c[2] - c[1]);
        let det = ax * by - ay * bx;
        (det.abs() > 1e-10).then(|| [(cx * by - cy * bx) / det, (ax * cy - ay * cx) / det])
    }
}

#[derive(Clone, Copy)]
enum Handle {
    Body,
    Vertex(usize),
    Resize([Option<bool>; 2]),
}

fn resize_vertices(
    points: &mut [[f64; 2]],
    [min, max]: [[f64; 2]; 2],
    sides: [Option<bool>; 2],
    delta: [f64; 2],
    modifiers: Modifiers,
) {
    let mut pivots = [0.0; 2];
    let mut factors = [1.0; 2];
    for (axis, side) in sides.into_iter().enumerate() {
        let Some(upper) = side else { continue };
        let (edge, opposite) = if upper {
            (max[axis], min[axis])
        } else {
            (min[axis], max[axis])
        };
        let pivot = if modifiers.alt {
            (edge + opposite) / 2.0
        } else {
            opposite
        };
        let distance = edge - pivot;
        if distance.abs() > 1e-8 {
            pivots[axis] = pivot;
            factors[axis] = (1.0 + delta[axis] / distance).clamp(0.001, 10_000.0);
        }
    }
    if modifiers.shift && sides.iter().all(Option::is_some) {
        let [x, y] = factors;
        factors.fill(if (x - 1.0).abs() >= (y - 1.0).abs() {
            x
        } else {
            y
        });
    }
    for point in points {
        for axis in 0..2 {
            let pivot = pivots[axis];
            point[axis] = pivot + (point[axis] - pivot) * factors[axis];
        }
    }
}

pub(super) struct Shape {
    pub id: u64,
    pub layer: i32,
    drawing: Drawing,
    projection: Projection,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ShapeControls {
    Transform,
    Path,
    Mask,
}

impl Shape {
    pub fn all(cue: &Cue, frame: Bounds<Pixels>, script: [f64; 2], time: f64) -> Vec<Self> {
        let mut advance = 0.0;
        drawings_at(cue, time)
            .map(|drawing| {
                let [min, max] = drawing.path.bounds();
                let mut projection = Projection::new(cue, &drawing, frame, script, time);
                projection.origin[0] += advance;
                advance += (max[0] - min[0])
                    * cue.sample(Property::ScaleX, time)
                    * 2.0_f64.powi(1 - i32::from(drawing.scale));
                Self {
                    id: cue.id,
                    layer: cue.render_layer(),
                    projection,
                    drawing,
                }
            })
            .collect()
    }

    fn corners(&self) -> [[f64; 2]; 4] {
        let [[left, top], [right, bottom]] = self.drawing.path.bounds();
        [[left, top], [right, top], [right, bottom], [left, bottom]]
    }

    pub fn transform_corners(&self) -> [Point<Pixels>; 4] {
        self.corners().map(|point| self.projection.project(point))
    }

    fn sides(&self) -> [(Handle, [f64; 2]); 4] {
        let [[left, top], [right, bottom]] = self.drawing.path.bounds();
        let mid_x = (left + right) * 0.5;
        let mid_y = (top + bottom) * 0.5;
        [
            (Handle::Resize([Some(false), None]), [left, mid_y]),
            (Handle::Resize([Some(true), None]), [right, mid_y]),
            (Handle::Resize([None, Some(false)]), [mid_x, top]),
            (Handle::Resize([None, Some(true)]), [mid_x, bottom]),
        ]
    }

    fn resize_corners(&self) -> impl Iterator<Item = (Handle, [f64; 2])> {
        self.corners()
            .into_iter()
            .zip([[false, false], [true, false], [true, true], [false, true]])
            .map(|(point, sides)| (Handle::Resize(sides.map(Some)), point))
    }

    pub fn contains(&self, position: Point<Pixels>) -> bool {
        self.projection.unproject(position).is_some_and(|point| {
            let [min, max] = self.drawing.path.bounds();
            (0..2).all(|axis| (min[axis]..=max[axis]).contains(&point[axis]))
        })
    }

    pub fn clips(
        cue: &Cue,
        frame: Bounds<Pixels>,
        script: [f64; 2],
        time: f64,
    ) -> impl Iterator<Item = Self> + '_ {
        clip_drawings_at(cue, time).map(move |drawing| Self {
            id: cue.id,
            layer: cue.render_layer(),
            projection: Projection::clip(frame, script, drawing.scale),
            drawing,
        })
    }

    fn polygon_edit(&self, event: &MouseDownEvent) -> Option<PolygonEdit> {
        let vertices = &self.drawing.path.vertices;
        if !matches!(
            self.drawing.path.commands.as_slice(),
            [(Command::Move, _), (Command::Line, _)]
        ) {
            return None;
        }
        if event.modifiers.alt {
            return vertices
                .iter()
                .position(|v| {
                    is_near(
                        self.projection.project(v.position),
                        event.position,
                        NODE_TARGET as f32,
                    )
                })
                .map(PolygonEdit::Remove);
        }
        let (edge, (_, fraction)) = vertices
            .iter()
            .zip(vertices.iter().cycle().skip(1))
            .enumerate()
            .filter_map(|(i, (a, b))| {
                let hit = super::drawing::edge_hit(
                    self.projection.project(a.position),
                    self.projection.project(b.position),
                    event.position,
                )?;
                Some((i, hit))
            })
            .min_by(|a, b| a.1.0.total_cmp(&b.1.0))?;
        if event.modifiers.control {
            Some(PolygonEdit::Curves)
        } else if (0.001..0.999).contains(&fraction) {
            Some(PolygonEdit::Insert { edge, fraction })
        } else {
            None
        }
    }

    fn handle_at(&self, at: Point<Pixels>, controls: ShapeControls) -> Option<Handle> {
        let vertices = self
            .drawing
            .path
            .vertices
            .iter()
            .enumerate()
            .filter(|_| controls != ShapeControls::Transform)
            .map(|(index, vertex)| (Handle::Vertex(index), vertex.position));
        vertices
            .chain(
                self.sides()
                    .into_iter()
                    .filter(|_| controls != ShapeControls::Path),
            )
            .chain(
                self.resize_corners()
                    .filter(|_| controls == ShapeControls::Transform),
            )
            .filter_map(|(handle, point)| {
                let d = (self.projection.project(point) - at).magnitude();
                (d <= NODE_TARGET).then_some((handle, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(handle, _)| handle)
    }

    pub fn paint(&self, window: &mut Window, color: u32, controls: ShapeControls) {
        let project = |at| self.projection.project(at);
        if controls != ShapeControls::Path {
            let frame = self.transform_corners();
            for (start, end) in frame.into_iter().zip(frame.into_iter().cycle().skip(1)) {
                line(window, start, end, color, 1.0);
            }
            for (_, at) in self.sides() {
                let at = project(at);
                fill_rect(
                    window,
                    Bounds::new(offset(at, -2.5, -2.5), size(px(5.0), px(5.0))),
                    rgb(color),
                );
            }
        }
        if controls == ShapeControls::Transform {
            for (_, at) in self.resize_corners() {
                paint_node(window, project(at), 3.5, false, color);
            }
            return;
        }
        let vertices = &self.drawing.path.vertices;
        let mut previous = None;
        for (command, range) in &self.drawing.path.commands {
            if *command == Command::Bezier {
                for curve in vertices[range.clone()].as_chunks::<3>().0 {
                    if let Some(start) = previous {
                        line(
                            window,
                            project(start),
                            project(curve[0].position),
                            color,
                            1.0,
                        );
                    }
                    line(
                        window,
                        project(curve[1].position),
                        project(curve[2].position),
                        color,
                        1.0,
                    );
                    previous = Some(curve[2].position);
                }
            } else if let Some(last) = vertices[range.clone()].last() {
                previous = Some(last.position);
            }
        }
        for vertex in vertices {
            paint_node(window, project(vertex.position), 3.5, vertex.control, color);
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tool {
    #[default]
    Select,
    Pan,
    Text,
    Split,
    Draw(Kind),
    Mask(Option<MaskOperation>),
    EditMask,
    EditPath,
}

impl Tool {
    pub fn draws(self) -> bool {
        matches!(self, Self::Draw(_) | Self::Mask(_))
    }

    pub fn hint(self) -> Option<&'static str> {
        match self {
            Self::Select | Self::Pan => None,
            Self::EditMask | Self::EditPath => Some(
                "Double-click an edge to add · Alt-click a point to remove · Ctrl-double-click for curves",
            ),
            Self::Text => Some("Click to place text"),
            Self::Split => Some("Click between characters to split the cue"),
            Self::Draw(Kind::Polygon) | Self::Mask(_) => {
                Some("Add points · Double-click, click first point, or press Enter to close")
            }
            Self::Draw(_) => Some("Drag to draw · Hold Shift to constrain proportions"),
        }
    }
}

pub(super) enum Gesture {
    Edit(Box<Edit>),
    Draw(Draft),
}

#[derive(Clone)]
pub(super) struct Draft {
    kind: Kind,
    mask_cue: Option<u64>,
    points: Vec<[f64; 2]>,
    pointer: [f64; 2],
}

impl Draft {
    fn relative(frame: Bounds<Pixels>, at: Point<Pixels>) -> [f64; 2] {
        let delta = at - frame.origin;
        [
            f64::from(delta.x / frame.size.width),
            f64::from(delta.y / frame.size.height),
        ]
    }

    fn screen(frame: Bounds<Pixels>, at: [f64; 2]) -> Point<Pixels> {
        frame.origin
            + point(
                frame.size.width * at[0] as f32,
                frame.size.height * at[1] as f32,
            )
    }

    fn endpoint(&self, frame: Bounds<Pixels>, constrain: bool) -> [f64; 2] {
        if !constrain || self.kind == Kind::Polygon {
            return self.pointer;
        }
        let origin = Self::screen(frame, self.points[0]);
        let delta = Self::screen(frame, self.pointer) - origin;
        let x = f32::from(delta.x);
        let y = f32::from(delta.y);
        let aspect = if self.kind == Kind::Triangle {
            3.0_f32.sqrt() / 2.0
        } else {
            1.0
        };
        let width = x.abs().max(y.abs() / aspect);
        Self::relative(
            frame,
            origin + point(px(width.copysign(x)), px((width * aspect).copysign(y))),
        )
    }

    pub fn paint(&self, frame: Bounds<Pixels>, color: u32, window: &mut Window) {
        let project = |at| Self::screen(frame, at);
        let mut points = self.points.clone();
        points.push(self.endpoint(frame, window.modifiers().shift));
        if self.kind != Kind::Polygon {
            let [[left, top], [right, bottom]] = point_bounds(points.iter().copied());
            points = match self.kind {
                Kind::Ellipse => (0..32)
                    .map(|i| {
                        let (y, x) = (f64::from(i) * std::f64::consts::TAU / 32.0).sin_cos();
                        [
                            left + (right - left) * (x + 1.0) / 2.0,
                            top + (bottom - top) * (y + 1.0) / 2.0,
                        ]
                    })
                    .collect(),
                Kind::Triangle => {
                    vec![[(left + right) / 2.0, top], [right, bottom], [left, bottom]]
                }
                _ => vec![[left, top], [right, top], [right, bottom], [left, bottom]],
            };
            points.push(points[0]);
        }
        for edge in points.windows(2) {
            line(window, project(edge[0]), project(edge[1]), color, 1.0);
        }
        if self.kind == Kind::Polygon {
            for (index, &at) in self.points.iter().enumerate() {
                let radius = if index == 0 { 4.0 } else { 2.5 };
                paint_node(window, project(at), radius, true, color);
            }
        }
    }
}

pub(super) struct Edit {
    cue: Cue,
    drawing: Drawing,
    projection: Projection,
    handle: Handle,
    initial_pointer: [f64; 2],
    time: f64,
}

impl Editor {
    pub(super) fn can_edit_mask(&self) -> bool {
        self.cue().is_some_and(|cue| clip_inverse(cue).is_some())
    }

    pub(super) fn leave_mask_edit(&mut self) {
        if self.preview_tool == Tool::EditMask {
            self.preview_tool = Tool::Select;
        }
    }

    pub(super) fn leave_vector_edit(&mut self) {
        if matches!(self.preview_tool, Tool::EditMask | Tool::EditPath) {
            self.preview_tool = Tool::Select;
        }
    }

    pub(super) fn toggle_path_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview_tool == Tool::EditPath {
            self.choose_preview_tool(Tool::Select, window, cx);
        } else if let Some(start) = self
            .cue()
            .filter(|cue| crate::formats::ass::drawing::is_drawing(cue))
            .map(|cue| cue.start)
        {
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            if self
                .cue()
                .is_some_and(|cue| !cue.contains(self.playback.time))
            {
                self.seek(start, window, cx);
                self.reveal_time();
            }
            self.choose_preview_tool(Tool::EditPath, window, cx);
        }
    }

    pub(super) fn toggle_mask_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview_tool == Tool::EditMask {
            self.choose_preview_tool(Tool::Select, window, cx);
        } else if self.can_edit_mask() {
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            if let Some(start) = self
                .cue()
                .filter(|cue| !cue.contains(self.playback.time))
                .map(|cue| cue.start)
            {
                self.seek(start, window, cx);
                self.reveal_time();
            }
            self.choose_preview_tool(Tool::EditMask, window, cx);
        }
    }

    pub(super) fn choose_preview_tool(
        &mut self,
        tool: Tool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preview_tool == tool {
            return;
        }
        self.color_sample = None;
        self.finish_inline(false, window, cx);
        self.finish_vector(true, window, cx);
        if tool == Tool::Split && self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.focus.focus(window);
        self.preview_tool = tool;
        cx.notify();
    }

    pub(super) fn begin_vector(
        &mut self,
        frame: Bounds<Pixels>,
        event: &MouseDownEvent,
        picked: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let at = event.position;
        if self.preview_tool.draws() {
            let (kind, mask_cue) = match self.preview_tool {
                Tool::Draw(kind) => (kind, None),
                Tool::Mask(_) if self.selected.is_some() => (Kind::Polygon, self.selected),
                _ => return false,
            };
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            self.focus.focus(window);
            let here = Draft::relative(frame, at);
            if let Some(Gesture::Draw(draft)) = &mut self.vector_gesture
                && kind == Kind::Polygon
                && draft.mask_cue == mask_cue
            {
                let first = Draft::screen(frame, draft.points[0]);
                if draft.points.len() >= 3
                    && (event.click_count == 2 || is_near(first, at, NODE_TARGET as f32))
                {
                    self.close_polygon(window, cx);
                } else if !is_near(Draft::screen(frame, *draft.points.last().unwrap()), at, 2.0) {
                    draft.points.push(here);
                    draft.pointer = here;
                }
            } else {
                self.vector_gesture = Some(Gesture::Draw(Draft {
                    kind,
                    mask_cue,
                    points: vec![here],
                    pointer: here,
                }));
            }
            cx.notify();
            return true;
        }
        let script = [
            f64::from(self.document.project.width),
            f64::from(self.document.project.height),
        ];
        let editing_mask = self.preview_tool == Tool::EditMask;
        let editing_path = self.preview_tool == Tool::EditPath;
        let on_frame = frame.contains(&at);
        if (editing_mask || editing_path)
            && (event.click_count == 2 || event.modifiers.alt)
            && let Some(cue) = self.cue().filter(|cue| cue.contains(self.playback.time))
        {
            let find = |shape: Shape| shape.polygon_edit(event).map(|edit| (shape.drawing, edit));
            let hit = if editing_mask {
                Shape::clips(cue, frame, script, self.playback.time)
                    .nth(self.formatting_editor.mask_index(cue))
                    .and_then(find)
            } else {
                Shape::all(cue, frame, script, self.playback.time)
                    .into_iter()
                    .find_map(find)
            };
            if let Some((drawing, edit)) = hit {
                self.vector_gesture = None;
                if self
                    .cue_mut()
                    .is_some_and(|cue| drawing.edit_polygon(cue, edit))
                {
                    self.note_change(cx);
                    self.finish_history();
                } else {
                    self.status("A polygon needs at least three points", cx);
                }
                self.focus.focus(window);
                return true;
            }
        }
        let hit = if editing_mask {
            self.cue()
                .filter(|cue| cue.contains(self.playback.time))
                .and_then(|cue| {
                    Shape::clips(cue, frame, script, self.playback.time)
                        .nth(self.formatting_editor.mask_index(cue))
                })
                .and_then(|shape| {
                    let handle = shape
                        .handle_at(at, ShapeControls::Mask)
                        .or_else(|| shape.contains(at).then_some(Handle::Body))?;
                    Some((shape, Some(handle)))
                })
        } else if editing_path {
            self.cue()
                .filter(|cue| cue.contains(self.playback.time))
                .into_iter()
                .flat_map(|cue| Shape::all(cue, frame, script, self.playback.time))
                .find_map(|shape| {
                    let handle = shape.handle_at(at, ShapeControls::Path)?;
                    Some((shape, Some(handle)))
                })
        } else {
            self.document
                .project
                .cues
                .iter()
                .filter(|cue| {
                    cue.contains(self.playback.time) && (on_frame || Some(cue.id) == self.selected)
                })
                .flat_map(|cue| Shape::all(cue, frame, script, self.playback.time))
                .filter_map(|shape| {
                    let handle = (Some(shape.id) == self.selected)
                        .then(|| shape.handle_at(at, ShapeControls::Transform))
                        .flatten();
                    let hits_body = picked.map_or_else(|| shape.contains(at), |id| id == shape.id);
                    (handle.is_some() || hits_body).then_some((shape, handle))
                })
                .max_by_key(|(shape, handle)| (handle.is_some(), shape.layer, shape.id))
        };
        let Some((shape, handle)) = hit else {
            return editing_mask || editing_path;
        };
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.select(shape.id, false, window, cx);
        self.focus.focus(window);
        if self.preview_tool == Tool::Select && event.click_count == 2 {
            self.toggle_path_edit(window, cx);
            return true;
        }
        let cue = self.cue().expect("selected vector cue");
        if let Some(handle) = handle
            && let Some(initial_pointer) = shape.projection.unproject(at)
        {
            let time = if shape.drawing.clip.is_none() {
                self.path_edit_time()
            } else {
                self.playback.time
            };
            self.vector_gesture = Some(Gesture::Edit(Box::new(Edit {
                cue: cue.clone(),
                projection: shape.projection,
                drawing: shape.drawing,
                handle,
                initial_pointer,
                time,
            })));
        } else {
            let corners = shape.transform_corners();
            let center = corners
                .into_iter()
                .fold(Point::default(), |sum, corner| sum + corner)
                / 4.0;
            self.begin_caption_move(at, frame, 0, Some(center), cx);
        }
        true
    }

    pub(super) fn move_vector(
        &mut self,
        at: Point<Pixels>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let frame = self.preview_bounds.get();
        match self.vector_gesture.as_mut() {
            None => false,
            Some(Gesture::Draw(draft)) => {
                draft.pointer = Draft::relative(frame, at);
                cx.notify();
                true
            }
            Some(Gesture::Edit(edit)) => {
                let Some(pointer) = edit.projection.unproject(at) else {
                    return true;
                };
                let delta = [
                    pointer[0] - edit.initial_pointer[0],
                    pointer[1] - edit.initial_pointer[1],
                ];
                let mut points: Vec<_> = edit
                    .drawing
                    .path
                    .vertices
                    .iter()
                    .map(|vertex| vertex.position)
                    .collect();
                match edit.handle {
                    Handle::Body => {
                        for point in &mut points {
                            point[0] += delta[0];
                            point[1] += delta[1];
                        }
                    }
                    Handle::Vertex(index) => {
                        for i in 0..2 {
                            points[index][i] += delta[i];
                        }
                    }
                    Handle::Resize(sides) => resize_vertices(
                        &mut points,
                        edit.drawing.path.bounds(),
                        sides,
                        delta,
                        modifiers,
                    ),
                }
                let mut next = edit.cue.clone();
                edit.drawing.edit(&mut next, &points, edit.time);
                if matches!(edit.handle, Handle::Vertex(_))
                    && let Some(shape) = &mut next.shape
                    && edit.drawing.clip.is_none()
                    && points
                        .iter()
                        .zip(&edit.drawing.path.vertices)
                        .any(|(point, vertex)| *point != vertex.position)
                    && shape.kind != Kind::Polygon
                {
                    shape.kind = shape.path.kind();
                }
                let old_bounds = edit.drawing.path.bounds();
                let new_bounds = point_bounds(points.iter().copied());
                let next_shape = (edit.drawing.clip.is_none() && new_bounds != old_bounds)
                    .then(|| {
                        drawings_at(&next, edit.time)
                            .find(|drawing| drawing.bytes.start == edit.drawing.bytes.start)
                    })
                    .flatten();
                if let Some(next_shape) = next_shape {
                    let script = edit.projection.script;
                    let current = Projection::new(
                        &next,
                        &next_shape,
                        edit.projection.frame,
                        script,
                        edit.time,
                    );
                    let origin = edit.projection.project([0.0, 0.0]);
                    if next
                        .shape
                        .as_ref()
                        .is_some_and(|shape| shape.key_at(next.local(edit.time)).is_some())
                    {
                        // Keep size-dependent alignment compensation in this path key.
                        // Applying it to position would also shift the other paths.
                        if let Some(shift) = current.unproject(origin) {
                            for point in &mut points {
                                point[0] += shift[0];
                                point[1] += shift[1];
                            }
                            edit.drawing.edit(&mut next, &points, edit.time);
                        }
                    } else {
                        let offset = origin - current.project([0.0, 0.0]);
                        for (shift, dimension, property) in [
                            (offset.x, edit.projection.frame.size.width, Property::X),
                            (offset.y, edit.projection.frame.size.height, Property::Y),
                        ] {
                            if shift.abs() > px(0.01) {
                                next.set_value(
                                    property,
                                    edit.time,
                                    next.sample(property, edit.time) + f64::from(shift / dimension),
                                );
                            }
                        }
                    }
                }
                if let Some(cue) = self
                    .document
                    .project
                    .cues
                    .iter_mut()
                    .find(|cue| cue.id == next.id)
                    && *cue != next
                {
                    *cue = next;
                    self.note_change(cx);
                }
                true
            }
        }
    }

    pub(super) fn finish_vector(
        &mut self,
        cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !cancel
            && matches!(&self.vector_gesture, Some(Gesture::Draw(draft)) if draft.kind == Kind::Polygon)
        {
            return;
        }
        let Some(gesture) = self.vector_gesture.take() else {
            return;
        };
        match gesture {
            Gesture::Edit(edit) => {
                if cancel
                    && let Some(cue) = self
                        .document
                        .project
                        .cues
                        .iter_mut()
                        .find(|cue| cue.id == edit.cue.id)
                {
                    *cue = edit.cue;
                }
                self.sync_inspector(self.playback.time, true, window, cx);
                self.finish_history();
                cx.notify();
            }
            Gesture::Draw(mut draft) if !cancel => {
                draft
                    .points
                    .push(draft.endpoint(self.preview_bounds.get(), window.modifiers().shift));
                self.add_vector(draft, window, cx);
            }
            Gesture::Draw(_) => cx.notify(),
        }
    }

    pub(super) fn close_polygon(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(Gesture::Draw(draft)) = &self.vector_gesture else {
            return false;
        };
        if draft.kind != Kind::Polygon {
            return false;
        }
        if draft.points.len() >= 3 {
            self.add_vector(draft.clone(), window, cx);
        }
        true
    }

    pub(super) fn remove_polygon_point(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(Gesture::Draw(draft)) = &mut self.vector_gesture else {
            return false;
        };
        if draft.kind != Kind::Polygon {
            return false;
        }
        draft.points.pop();
        if draft.points.is_empty() {
            self.vector_gesture = None;
        }
        cx.notify();
        true
    }

    fn add_vector(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        let frame = self.preview_bounds.get();
        let [min, max] = point_bounds(draft.points.iter().copied());
        if frame.size.width * ((max[0] - min[0]) as f32) < px(4.0)
            || frame.size.height * ((max[1] - min[1]) as f32) < px(4.0)
        {
            cx.notify();
            return;
        }
        if let Some(id) = draft.mask_cue {
            let Some(cue) = self
                .document
                .project
                .cues
                .iter_mut()
                .find(|cue| cue.id == id)
            else {
                self.choose_preview_tool(Tool::Select, window, cx);
                return;
            };
            let points: Vec<_> = draft
                .points
                .iter()
                .map(|&[x, y]| {
                    [
                        x * f64::from(self.document.project.width),
                        y * f64::from(self.document.project.height),
                    ]
                })
                .collect();
            let path = Geometry::polygon(&points);
            let at = (self.playback.time - cue.start).max(0.);
            if let Tool::Mask(Some(operation)) = self.preview_tool {
                let Some(block) = cue.layout.formatting.iter().rposition(|block| {
                    block
                        .changes
                        .iter()
                        .any(|change| matches!(change, crate::model::formatting::Change::Mask(_)))
                }) else {
                    self.choose_preview_tool(Tool::Select, window, cx);
                    return;
                };
                let mut mask = Mask::new(path.into(), false);
                mask.operation = operation;
                let changes = &mut cue.layout.formatting[block].changes;
                let operation = changes.len();
                changes.push(crate::model::formatting::Change::Mask(mask));
                self.formatting_editor.selected =
                    Some(super::formatting::Address::root(cue, block, operation));
            } else if !cue.set_mask(self.formatting_editor.mask_index(cue), path, at) {
                self.vector_gesture = None;
                self.preview_tool = Tool::EditMask;
                self.status("Use the same vertex count to redraw an animated mask", cx);
                return;
            }
            self.vector_gesture = None;
            self.preview_tool = Tool::Select;
            self.sync_inspector(self.playback.time, true, window, cx);
            self.note_change(cx);
            self.finish_history();
            return;
        }
        let dimensions = [
            f64::from(self.document.project.width),
            f64::from(self.document.project.height),
        ];
        let local = |p: [f64; 2]| {
            [
                (p[0] - min[0]) * dimensions[0],
                (p[1] - min[1]) * dimensions[1],
            ]
        };
        let [width, height] = local(max);
        let shape = if draft.kind == Kind::Polygon {
            let points: Vec<_> = draft.points.into_iter().map(local).collect();
            VectorShape::new(Kind::Polygon, Geometry::polygon(&points))
        } else {
            VectorShape::primitive(draft.kind, width, height)
        };
        let start = self.document.project.snap(self.playback.time);
        let layer = self
            .document
            .project
            .cues
            .iter()
            .filter(|cue| cue.contains(start))
            .map(|cue| cue.layer)
            .max()
            .map_or(0, |layer| layer.saturating_add(1));
        let id = self.add_empty_cue(
            start,
            start + 2.0,
            self.selected_layer.unwrap_or(layer),
            window,
            cx,
        );
        let cue = self
            .document
            .project
            .cues
            .last_mut()
            .expect("new vector cue");
        cue.shape = Some(shape);
        cue.layout.alignment = 7;
        cue.set_value(Property::X, start, min[0]);
        cue.set_value(Property::Y, start, min[1]);
        cue.set_value(Property::Outline, start, 0.0);
        cue.remember_placement();
        self.vector_gesture = None;
        self.preview_tool = Tool::Select;
        self.select(id, true, window, cx);
        self.inspector.show_shape(window, cx);
        self.note_change(cx);
    }

    pub(super) fn vector_draft(&self) -> Option<Draft> {
        if let Some(Gesture::Draw(draft)) = &self.vector_gesture {
            Some(draft.clone())
        } else {
            None
        }
    }
}

pub(super) fn translate_clipping(
    cue: &mut Cue,
    initial: &Cue,
    delta: [f64; 2],
    script: [f64; 2],
    time: f64,
) {
    let masks: Vec<_> = clip_drawings_at(initial, time).collect();
    if masks.is_empty() {
        for (&property, shift) in Property::CLIP
            .iter()
            .zip([delta[0], delta[1], delta[0], delta[1]])
        {
            if let Some(track) = initial.tracks.get(&property) {
                cue.tracks.insert(property, track.clone());
            } else {
                cue.tracks.remove(&property);
            }
            if shift != 0.0 {
                cue.set_value(property, time, initial.sample(property, time) + shift);
            }
        }
    } else {
        // ASS masks use script coordinates, independently of the shape's position.
        cue.layout
            .ass_overrides
            .clone_from(&initial.layout.ass_overrides);
        cue.layout.formatting.clone_from(&initial.layout.formatting);
        if delta != [0.0, 0.0] {
            for mask in masks.into_iter().rev() {
                let scale = 2.0_f64.powi(i32::from(mask.scale) - 1);
                let points: Vec<_> = mask
                    .path
                    .vertices
                    .iter()
                    .map(|vertex| {
                        std::array::from_fn(|axis| {
                            vertex.position[axis] + delta[axis] * script[axis] * scale
                        })
                    })
                    .collect();
                mask.edit(cue, &points, time);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Property, Shape, point_bounds, resize_vertices, translate_clipping};
    use gpui::{Bounds, Modifiers, point, px, size};

    #[test]
    fn moving_imported_shape_keeps_its_script_space_mask_attached() -> anyhow::Result<()> {
        let Ok(mut renderer) = crate::libass::Renderer::new(&[]) else {
            return Ok(());
        };
        let fixture = tempfile::Builder::new().suffix(".ass").tempfile()?;
        std::fs::write(
            fixture.path(),
            concat!(
                "[Script Info]\nPlayResX: 640\nPlayResY: 360\n[Events]\n",
                "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
                "Dialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,",
                "{\\p1\\bord0\\shad0\\an5\\pos(78,186)\\clip(m 48 119 l 102 116 104 253 54 255)}",
                "m 0 0 l 50 0 l 50 140 l 0 140\n",
            ),
        )?;
        let (mut project, _) = crate::formats::read(fixture.path())?;
        renderer.render(&project, 0.0, (640, 360))?;
        let original = renderer.overlay().unwrap().ink_bands.clone();
        let cue = &mut project.cues[0];
        let initial = cue.clone();
        let delta = [160.0 / 640.0, 18.0 / 360.0];
        for (property, shift) in [Property::X, Property::Y].into_iter().zip(delta) {
            cue.set_value(property, 0.0, initial.sample(property, 0.0) + shift);
        }
        translate_clipping(cue, &initial, delta, [640.0, 360.0], 0.0);
        renderer.render(&project, 0.0, (640, 360))?;
        let expected: Vec<_> = original
            .into_iter()
            .map(|[left, top, right, bottom]| [left + 160, top + 18, right + 160, bottom + 18])
            .collect();
        assert_eq!(renderer.overlay().unwrap().ink_bands, expected);
        Ok(())
    }

    #[test]
    fn projected_vertices_match_libass_drawing_ink() {
        let Ok(mut renderer) = crate::libass::Renderer::new(&[]) else {
            return;
        };
        let frame = Bounds::new(point(px(0.0), px(0.0)), size(px(640.0), px(360.0)));
        for (alignment, rotation) in [(7, ""), (5, "\\frz22"), (3, "\\frx15\\fry20")] {
            let source = format!(
                concat!(
                    "[Script Info]\nPlayResX: 640\nPlayResY: 360\n[Events]\n",
                    "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
                    "Dialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,",
                    "{{\\pos(280,160)\\an{}\\p2\\pbo7\\bord0\\shad0{}}}m 30 -20 l 190 -20 190 120 30 120\n"
                ),
                alignment, rotation
            );
            let fixture = tempfile::Builder::new().suffix(".ass").tempfile().unwrap();
            std::fs::write(fixture.path(), source).unwrap();
            let project = crate::formats::read(fixture.path()).unwrap().0;
            let shapes = Shape::all(&project.cues[0], frame, [640.0, 360.0], 0.0);
            let shape = &shapes[0];
            let expected = point_bounds(shape.corners().into_iter().map(|corner| {
                let p = shape.projection.project(corner);
                [f64::from(f32::from(p.x)), f64::from(f32::from(p.y))]
            }));
            renderer.render(&project, 0.0, (640, 360)).unwrap();
            let bands = &renderer.overlay().unwrap().ink_bands;
            let actual = point_bounds(bands.iter().flat_map(|&[l, t, r, b]| {
                [[f64::from(l), f64::from(t)], [f64::from(r), f64::from(b)]]
            }));
            for (expected, actual) in expected
                .into_iter()
                .flatten()
                .zip(actual.into_iter().flatten())
            {
                assert!(
                    (expected - actual).abs() <= 2.5,
                    "alignment {alignment}, rotation {rotation}, expected {expected}, actual {actual}"
                );
            }
        }
    }

    #[test]
    fn corner_scaling_can_keep_the_opposite_corner_or_center_fixed() {
        let bounds = [[0.0, 0.0], [100.0, 50.0]];
        let mut vertices = bounds;
        resize_vertices(
            &mut vertices,
            bounds,
            [Some(true), Some(true)],
            [20.0, 10.0],
            Modifiers::default(),
        );
        assert_eq!(vertices, [[0.0, 0.0], [120.0, 60.0]]);
        let mut vertices = bounds;
        resize_vertices(
            &mut vertices,
            bounds,
            [Some(true), Some(true)],
            [20.0, 0.0],
            Modifiers {
                alt: true,
                shift: true,
                ..Default::default()
            },
        );
        for (actual, expected) in vertices.iter().flatten().zip([-20.0, -10.0, 120.0, 60.0]) {
            assert!((actual - expected).abs() < 1e-8);
        }
    }
}
