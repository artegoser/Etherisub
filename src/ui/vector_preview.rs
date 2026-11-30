use gpui::*;

use super::drawing::{fill_rect, line, offset};
use super::{Editor, Property};
use crate::formats::ass_drawing::{Command, Drawing, clip_drawings, drawings, point_bounds};
use crate::model::{AssOverride, Cue, horizontal_anchor};

const NODE_TARGET: f64 = 8.0;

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
        let hor = horizontal_anchor(cue.layout.alignment);
        let ver = f64::from(2 - (cue.layout.alignment.clamp(1, 9) - 1) / 3) * 0.5;
        let descent = drawing.baseline * scale[1];
        let ascent = (max[1] - min[1]) * scale[1] - descent;
        let vertical_base = -ascent + (ascent + descent) * ver;
        let anchor = [(max[0] - min[0]) * scale[0] * hor, ascent + vertical_base];
        let shift = |p, org, axis: usize| (sample(p) - sample(org)) * script[axis];
        let origin = [
            sample(Property::OriginX) * script[0],
            sample(Property::OriginY) * script[1],
        ];
        let (sin_x, cos_x) = (-sample(Property::RotationX).to_radians()).sin_cos();
        let (sin_y, cos_y) = sample(Property::RotationY).to_radians().sin_cos();
        let (sin_z, cos_z) = (-sample(Property::RotationZ).to_radians()).sin_cos();
        let shear_x = sample(Property::ShearX) * scale[0];
        let shear_y = sample(Property::ShearY) * scale[1];
        let transform = |x: f64, y: f64, c: f64| {
            let x0 = scale[0] * x
                + shear_x * y
                + c * (shift(Property::X, Property::OriginX, 0) - anchor[0]);
            let y0 = shear_y * x
                + scale[1] * y
                + c * (shift(Property::Y, Property::OriginY, 1) - anchor[1]);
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
    Vertex(usize),
    Side { axis: usize, upper: bool },
}

pub(super) struct Shape {
    pub id: u64,
    pub layer: i32,
    drawing: Drawing,
    projection: Projection,
}

impl Shape {
    pub fn all(cue: &Cue, frame: Bounds<Pixels>, script: [f64; 2], time: f64) -> Vec<Self> {
        if cue.layout.ass_overrides.is_empty() {
            return Vec::new();
        }
        let mut advance = 0.0;
        drawings(cue)
            .map(|drawing| {
                let [min, max] = drawing.path.bounds();
                let mut projection = Projection::new(cue, &drawing, frame, script, time);
                projection.origin[0] += advance;
                advance += (max[0] - min[0])
                    * cue.sample(Property::ScaleX, time)
                    * 2.0_f64.powi(1 - i32::from(drawing.scale));
                Self {
                    id: cue.id,
                    layer: cue.layer,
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

    fn sides(&self) -> [(Handle, [f64; 2]); 4] {
        let [[left, top], [right, bottom]] = self.drawing.path.bounds();
        let mid_x = (left + right) * 0.5;
        let mid_y = (top + bottom) * 0.5;
        [
            (
                Handle::Side {
                    axis: 0,
                    upper: false,
                },
                [left, mid_y],
            ),
            (
                Handle::Side {
                    axis: 0,
                    upper: true,
                },
                [right, mid_y],
            ),
            (
                Handle::Side {
                    axis: 1,
                    upper: false,
                },
                [mid_x, top],
            ),
            (
                Handle::Side {
                    axis: 1,
                    upper: true,
                },
                [mid_x, bottom],
            ),
        ]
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
    ) -> impl Iterator<Item = Self> + '_ {
        clip_drawings(cue).map(move |drawing| Self {
            id: cue.id,
            layer: cue.layer,
            projection: Projection::clip(frame, script, drawing.scale),
            drawing,
        })
    }

    fn handle_at(&self, at: Point<Pixels>) -> Option<Handle> {
        self.drawing
            .path
            .vertices
            .iter()
            .enumerate()
            .map(|(index, vertex)| (Handle::Vertex(index), vertex.position))
            .chain(self.sides())
            .filter_map(|(handle, point)| {
                let d = (self.projection.project(point) - at).magnitude();
                (d <= NODE_TARGET).then_some((handle, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(handle, _)| handle)
    }

    pub fn paint(&self, window: &mut Window, color: u32, panel: u32) {
        let project = |at| self.projection.project(at);
        let frame = self.corners().map(project);
        for (start, end) in frame.into_iter().zip(frame.into_iter().cycle().skip(1)) {
            line(window, start, end, color, 1.0);
        }
        let vertices = &self.drawing.path.vertices;
        let mut previous = None;
        for (command, range) in &self.drawing.path.commands {
            if *command == Command::Bezier {
                for curve in vertices[range.clone()].chunks_exact(3) {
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
        for (_, at) in self.sides() {
            let at = project(at);
            fill_rect(
                window,
                Bounds::new(offset(at, -2.5, -2.5), size(px(5.0), px(5.0))),
                rgb(color),
            );
        }
        for vertex in vertices {
            let at = project(vertex.position);
            window.paint_quad(quad(
                Bounds::new(offset(at, -3.5, -3.5), size(px(7.0), px(7.0))),
                px(if vertex.control { 3.5 } else { 1.0 }),
                rgb(panel),
                px(1.0),
                rgb(color),
                BorderStyle::Solid,
            ));
        }
    }
}

pub(super) enum Gesture {
    Edit(Box<Edit>),
    Rectangle {
        from: Point<Pixels>,
        to: Point<Pixels>,
    },
}

pub(super) struct Edit {
    cue: Cue,
    drawing: Drawing,
    projection: Projection,
    handle: Handle,
    initial_pointer: [f64; 2],
}

impl Editor {
    pub(super) fn toggle_vector_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        self.focus.focus(window);
        self.vector_tool = !self.vector_tool;
        if self.vector_tool {
            self.text_tool = false;
            self.pan_tool = false;
        }
        cx.notify();
    }

    pub(super) fn begin_vector(
        &mut self,
        frame: Bounds<Pixels>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.vector_tool {
            if self.clock.is_some() {
                self.toggle_play(window, cx);
            }
            self.focus.focus(window);
            self.vector_gesture = Some(Gesture::Rectangle { from: at, to: at });
            cx.notify();
            return true;
        }
        let script = [
            f64::from(self.project.width),
            f64::from(self.project.height),
        ];
        let clip_handles = self
            .cue()
            .into_iter()
            .filter(|cue| self.inspector.vector_clip_open() && cue.contains(self.time))
            .flat_map(|cue| Shape::clips(cue, frame, script))
            .find_map(|shape| shape.handle_at(at).map(|handle| (shape, Some(handle))));
        let best = self
            .project
            .cues
            .iter()
            .filter(|cue| cue.contains(self.time))
            .flat_map(|cue| Shape::all(cue, frame, script, self.time))
            .filter_map(|shape| {
                let handle = (Some(shape.id) == self.selected)
                    .then(|| shape.handle_at(at))
                    .flatten();
                (handle.is_some() || shape.contains(at)).then_some((shape, handle))
            })
            .max_by_key(|(shape, handle)| (handle.is_some(), shape.layer, shape.id));
        let Some((shape, handle)) = clip_handles.or(best) else {
            return false;
        };
        if self.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.select(shape.id, false, window, cx);
        self.focus.focus(window);
        let cue = self.cue().expect("selected vector cue");
        if let Some(handle) = handle
            && let Some(initial_pointer) = shape.projection.unproject(at)
        {
            self.vector_gesture = Some(Gesture::Edit(Box::new(Edit {
                cue: cue.clone(),
                projection: shape.projection,
                drawing: shape.drawing,
                handle,
                initial_pointer,
            })));
        } else {
            self.begin_caption_move(at, frame, 0);
        }
        true
    }

    pub(super) fn move_vector(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        match self.vector_gesture.as_mut() {
            None => false,
            Some(Gesture::Rectangle { to, .. }) => {
                *to = at;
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
                    Handle::Vertex(index) => {
                        for i in 0..2 {
                            points[index][i] += delta[i];
                        }
                    }
                    Handle::Side { axis, upper } => {
                        let [min, max] = edit.drawing.path.bounds();
                        let size = max[axis] - min[axis];
                        if size.abs() < 1e-8 {
                            return true;
                        }
                        let sign = if upper { 1.0 } else { -1.0 };
                        let fixed = if upper { min[axis] } else { max[axis] };
                        let factor = (1.0 + sign * delta[axis] / size).clamp(0.001, 10_000.0);
                        for point in &mut points {
                            point[axis] = fixed + (point[axis] - fixed) * factor;
                        }
                    }
                }
                let mut next = edit.cue.clone();
                edit.drawing.edit(&mut next, &points);
                let old_bounds = edit.drawing.path.bounds();
                let new_bounds = point_bounds(points.iter().copied());
                let next_shape = (edit.drawing.clip.is_none() && new_bounds != old_bounds)
                    .then(|| {
                        drawings(&next)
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
                        self.time,
                    );
                    let original = Projection::new(
                        &edit.cue,
                        &edit.drawing,
                        edit.projection.frame,
                        script,
                        self.time,
                    );
                    let offset = original.project([0.0, 0.0]) - current.project([0.0, 0.0]);
                    for (shift, dimension, property) in [
                        (offset.x, edit.projection.frame.size.width, Property::X),
                        (offset.y, edit.projection.frame.size.height, Property::Y),
                    ] {
                        if shift.abs() > px(0.01) {
                            next.move_property(
                                property,
                                self.time,
                                next.sample(property, self.time) + f64::from(shift / dimension),
                                self.auto_key,
                            );
                        }
                    }
                }
                if let Some(cue) = self.project.cues.iter_mut().find(|cue| cue.id == next.id)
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
        let Some(gesture) = self.vector_gesture.take() else {
            return;
        };
        match gesture {
            Gesture::Edit(edit) => {
                if cancel
                    && let Some(cue) = self
                        .project
                        .cues
                        .iter_mut()
                        .find(|cue| cue.id == edit.cue.id)
                {
                    *cue = edit.cue;
                }
                self.inspector.sync(self.cue(), self.time, true, window, cx);
                self.finish_history();
                cx.notify();
            }
            Gesture::Rectangle { from, to } if !cancel => {
                let (left, top) = (from.x.min(to.x), from.y.min(to.y));
                let (w, h) = ((to.x - from.x).abs(), (to.y - from.y).abs());
                let frame = self.preview_bounds.get();
                if w < px(4.0) || h < px(4.0) {
                    cx.notify();
                    return;
                }
                let width = f64::from(w / frame.size.width) * f64::from(self.project.width);
                let height = f64::from(h / frame.size.height) * f64::from(self.project.height);
                let start = self.project.snap(self.time);
                let id = self.project.add(
                    start,
                    start + 2.0,
                    format!("m 0 0 l {width:.3} 0 {width:.3} {height:.3} 0 {height:.3}"),
                );
                let layer = self.project.cues[..self.project.cues.len() - 1]
                    .iter()
                    .filter(|cue| cue.contains(start))
                    .map(|cue| cue.layer)
                    .max()
                    .map_or(0, |layer| layer.saturating_add(1));
                let cue = self.project.cues.last_mut().expect("new rectangle");
                cue.layout.ass_overrides.push(AssOverride {
                    character: 0,
                    code: "\\p1".into(),
                });
                cue.layout.alignment = 7;
                cue.layer = layer;
                cue.set_value(
                    Property::X,
                    start,
                    f64::from((left - frame.left()) / frame.size.width),
                    false,
                );
                cue.set_value(
                    Property::Y,
                    start,
                    f64::from((top - frame.top()) / frame.size.height),
                    false,
                );
                cue.set_value(Property::Outline, start, 0.0, false);
                cue.remember_placement();
                self.vector_tool = false;
                self.select(id, true, window, cx);
                self.note_change(cx);
            }
            Gesture::Rectangle { .. } => cx.notify(),
        }
    }

    pub(super) fn vector_draft(&self) -> Option<Bounds<Pixels>> {
        let Some(Gesture::Rectangle { from, to }) = self.vector_gesture else {
            return None;
        };
        Some(Bounds::from_corners(
            point(from.x.min(to.x), from.y.min(to.y)),
            point(from.x.max(to.x), from.y.max(to.y)),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{Shape, point_bounds};
    use gpui::{Bounds, point, px, size};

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
}
