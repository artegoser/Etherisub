//! The preview edits the same position keys and tangents as the graph.
use gpui::{Bounds, Context, Pixels, Point, Window, point, px, rgb};

use super::Drag;
use crate::model::{Cue, Property};
use crate::ui::{
    Editor,
    drawing::{diamond, line},
    vector_preview::Tool,
};

const AXES: [Property; 2] = [Property::X, Property::Y];

#[derive(Clone, Copy)]
enum Target {
    Key(f64),
    Handle { segment: [usize; 2], incoming: bool },
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct MotionDrag {
    id: u64,
    target: Target,
    frame: Bounds<Pixels>,
    start: Point<Pixels>,
    value: [f64; 2],
}

impl MotionDrag {
    pub(super) fn update(self, cue: &mut Cue, at: Point<Pixels>, mirror: bool) -> bool {
        if self.id != cue.id {
            return false;
        }
        let delta = at - self.start;
        let delta = [
            delta.x / self.frame.size.width,
            delta.y / self.frame.size.height,
        ];
        let mut changed = false;
        for (i, p) in AXES.into_iter().enumerate() {
            let value = self.value[i] + f64::from(delta[i]);
            match self.target {
                Target::Key(local) => {
                    let value = p.clamp(value);
                    if (cue.sample(p, cue.start + local) - value).abs() < 1e-8 {
                        continue;
                    }
                    cue.set_value(p, cue.start + local, value);
                }
                Target::Handle { segment, incoming } => {
                    let Some(track) = cue.tracks.get_mut(&p) else {
                        continue;
                    };
                    let j = segment[i];
                    let Some(b) = track.keys.get(j + 1).map(|key| key.value.scalar()) else {
                        continue;
                    };
                    let a = track.keys[j].value.scalar();
                    let curve = &mut track.keys[j].curve;
                    let side = usize::from(incoming);
                    if (curve.control_values(a, b)[side] - value).abs() < 1e-8 {
                        continue;
                    }
                    curve.anchor_handles(a, b);
                    let delta = value - [a, b][side];
                    curve.tangents.as_mut().unwrap()[side] = delta;
                    if mirror
                        && let Some(other) = if incoming {
                            Some(j + 1)
                        } else {
                            j.checked_sub(1)
                        }
                        && let Some(next) = track.keys.get(other + 1).map(|k| k.value.scalar())
                    {
                        let key = &mut track.keys[other];
                        key.curve.anchor_handles(key.value.scalar(), next);
                        key.curve.tangents.as_mut().unwrap()[1 - side] = -delta;
                    }
                }
            }
            changed = true;
        }
        changed
    }
}

pub(super) struct MotionPath {
    points: Vec<(f64, [f64; 2])>,
    anchors: Vec<(Target, [f64; 2])>,
    handles: Vec<(Target, [f64; 2], [f64; 2])>,
}

fn screen(frame: Bounds<Pixels>, [x, y]: [f64; 2]) -> Point<Pixels> {
    frame.origin + point(frame.size.width * x as f32, frame.size.height * y as f32)
}

impl MotionPath {
    fn new(cue: &Cue, time: f64) -> Option<Self> {
        let mut times: Vec<_> = AXES
            .iter()
            .filter_map(|p| cue.tracks.get(p))
            .flat_map(|t| t.keys.iter().map(|k| k.at))
            .filter(|&t| t <= cue.end - cue.start)
            .collect();
        if times.is_empty() {
            return None;
        }
        times.sort_by(f64::total_cmp);
        times.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
        let sample = |t: f64| cue.canvas_position(cue.start + t, [1., 1.]);
        let mut anchors: Vec<_> = times.iter().map(|&t| (Target::Key(t), sample(t))).collect();
        let local = cue.local(time);
        let distance = |target| match target {
            Target::Key(t) => (t - local).abs(),
            _ => f64::INFINITY,
        };
        anchors.sort_by(|a, b| distance(a.0).total_cmp(&distance(b.0)));
        let mut points = vec![(times[0], sample(times[0]))];
        for pair in times.windows(2) {
            for i in 1..=24 {
                let at = pair[0] + (pair[1] - pair[0]) * f64::from(i) / 24.;
                points.push((at, sample(at)));
            }
        }
        // Spatial handles correspond to a cubic only when both axes use the same clock.
        let mut handles = Vec::new();
        if times.len() > 1 {
            let index = times
                .partition_point(|&t| t <= cue.local(time))
                .saturating_sub(1)
                .min(times.len() - 2);
            let start = times[index];
            let end = times[index + 1];
            let segment = |p| {
                let t = cue.tracks.get(&p)?;
                let i = t.key_at(start)?;
                let a = &t.keys[i];
                let b = t.keys.get(i + 1)?;
                if (b.at - end).abs() > 1e-5 || a.curve.hold {
                    return None;
                }
                let controls = a.curve.control_values(a.value.scalar(), b.value.scalar());
                Some((i, [a.curve.out[0], a.curve.incoming[0]], controls))
            };
            if let [Some((x, tx, u)), Some((y, ty, v))] = AXES.map(segment)
                && tx == ty
            {
                for i in 0..2 {
                    handles.push((
                        Target::Handle {
                            segment: [x, y],
                            incoming: i == 1,
                        },
                        [u[i], v[i]],
                        sample([start, end][i]),
                    ));
                }
            }
        }
        Some(Self {
            points,
            anchors,
            handles,
        })
    }

    fn time_at(&self, frame: Bounds<Pixels>, position: Point<Pixels>) -> Option<f64> {
        self.points
            .windows(2)
            .filter_map(|pair| {
                let [(a, p), (b, q)] = [pair[0], pair[1]];
                let (distance, t) =
                    crate::ui::drawing::edge_hit(screen(frame, p), screen(frame, q), position)?;
                Some((distance, a + (b - a) * t))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, time)| time)
    }

    pub(super) fn paint(&self, frame: Bounds<Pixels>, accent: u32, base: u32, window: &mut Window) {
        let mut path = gpui::PathBuilder::stroke(px(1.6));
        path.move_to(screen(frame, self.points[0].1));
        for &(_, v) in &self.points[1..] {
            path.line_to(screen(frame, v));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, rgb(accent));
        }
        for &(_, v, anchor) in &self.handles {
            let at = screen(frame, v);
            line(window, screen(frame, anchor), at, accent, 1.);
            diamond(window, at, 5., accent);
            diamond(window, at, 3., base);
        }
        for &(_, v) in &self.anchors {
            let at = screen(frame, v);
            diamond(window, at, 7., base);
            diamond(window, at, 5.5, accent);
        }
    }
}

impl Editor {
    pub(super) fn motion_path(&self) -> Option<MotionPath> {
        if (self.inspector.tab != crate::ui::inspector::InspectorTab::Layout && self.key.is_none())
            || self.preview_tool != Tool::Select
            || !AXES.contains(&self.property)
            || self.inline_edit.is_some()
            || self.playback.clock.is_some()
        {
            return None;
        }
        let cue = self.cue()?;
        if !cue.contains(self.playback.time) || crate::formats::automatic_placement(cue) {
            return None;
        }
        MotionPath::new(cue, self.playback.time)
    }

    pub(super) fn begin_motion_drag(
        &mut self,
        frame: Bounds<Pixels>,
        event: &gpui::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(path) = self.motion_path() else {
            return false;
        };
        let at = event.position;
        if event.click_count == 2
            && let Some(local) = path.time_at(frame, at)
            && let Some(cue) = self.cue()
        {
            let time = self
                .document
                .project
                .snap(cue.start + local)
                .clamp(cue.start, cue.end);
            let property = self.property;
            self.clear_key_selection();
            if let Some(cue) = self.cue_mut() {
                let t = cue.local(time);
                for axis in AXES {
                    if let Some(track) = cue.tracks.get_mut(&axis).filter(|t| !t.keys.is_empty()) {
                        track.insert_sample(t);
                    }
                }
                self.key = cue.tracks.get(&property).and_then(|track| track.key_at(t));
                self.note_change(cx);
                self.seek(time, window, cx);
                self.focus.focus(window);
            }
            return true;
        }
        let hit = |v| {
            let d = screen(frame, v) - at;
            d.x.abs() <= px(7.) && d.y.abs() <= px(7.)
        };
        let Some((target, value)) = path
            .anchors
            .iter()
            .copied()
            .chain(path.handles.iter().map(|&(t, v, _)| (t, v)))
            .find(|&(_, v)| hit(v))
        else {
            return false;
        };
        let Some(cue) = self.cue() else {
            return false;
        };
        let id = cue.id;
        if let Target::Key(local) = target {
            let time = cue.start + local;
            let property = AXES
                .into_iter()
                .find(|p| cue.tracks.get(p).is_some_and(|t| t.key_at(local).is_some()))
                .unwrap_or(self.property);
            let index = cue.tracks.get(&property).and_then(|t| t.key_at(local));
            let preview_time = time.min((cue.end - 1. / self.document.project.fps).max(cue.start));
            self.clear_key_selection();
            self.choose_property(property, cx);
            self.key = index;
            self.seek(preview_time, window, cx);
        }
        self.preview_drag = Some(Drag::Motion(MotionDrag {
            id,
            target,
            frame,
            start: at,
            value,
        }));
        self.focus.focus(window);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Value;
    use crate::ui::drawing::rect;

    #[test]
    fn dragging_an_x_key_moves_unkeyed_y_as_a_constant() {
        let mut cue = Cue::new(1, 3., 5., "Path");
        cue.set_value(Property::Y, 3., 0.4);
        cue.track_mut(Property::X).set_key(1., Value::Scalar(0.3));
        let frame = rect(0., 0., 100., 100.);
        let value = cue.canvas_position(4., [1., 1.]);
        let start = screen(frame, value);
        let drag = MotionDrag {
            id: cue.id,
            target: Target::Key(1.),
            frame,
            start,
            value,
        };
        assert!(drag.update(&mut cue, start + point(px(10.), px(10.)), false));
        assert!(cue.tracks[&Property::Y].keys.is_empty());
        assert_eq!(cue.tracks[&Property::X].keys.len(), 1);
        assert!((cue.sample(Property::Y, 3.) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn inserting_a_key_on_a_curved_path_preserves_the_path() {
        let mut cue = Cue::new(1, 0., 2., "Path");
        for p in AXES {
            let track = cue.track_mut(p);
            track.set_key(0., Value::Scalar(0.1));
            track.set_key(2., Value::Scalar(0.9));
        }
        cue.track_mut(Property::X).keys[0].curve.tangents = Some([0.6, -0.05]);
        let original = cue.clone();
        let frame = rect(0., 0., 500., 500.);
        let at = screen(frame, cue.canvas_position(1., [1., 1.]));
        let time = MotionPath::new(&cue, 1.)
            .unwrap()
            .time_at(frame, at)
            .unwrap();
        assert!((time - 1.).abs() < 1e-5);
        for p in AXES {
            cue.track_mut(p).insert_sample(time);
            for t in [0.25, 0.75, 1.25, 1.75] {
                assert!((cue.sample(p, t) - original.sample(p, t)).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn dragging_a_spatial_handle_bends_the_track_without_moving_the_keys() {
        let mut cue = Cue::new(1, 0., 2., "Path");
        for p in AXES {
            let t = cue.track_mut(p);
            t.set_key(0., Value::Scalar(0.2));
            t.set_key(2., Value::Scalar(0.8));
        }
        let path = MotionPath::new(&cue, 1.).unwrap();
        let (target, value, _) = path.handles[0];
        let frame = rect(0., 0., 100., 100.);
        let start = screen(frame, value);
        let drag = MotionDrag {
            id: cue.id,
            target,
            frame,
            start,
            value,
        };
        assert!(drag.update(&mut cue, start + point(px(0.), px(20.)), false));
        assert_eq!(cue.canvas_position(0., [1., 1.]), [0.2; 2]);
        assert_eq!(cue.canvas_position(2., [1., 1.]), [0.8; 2]);
        assert!((cue.sample(Property::Y, 1.) - 0.575).abs() < 1e-6);
        assert!((cue.sample(Property::X, 1.) - 0.5).abs() < 1e-6);
    }
}
