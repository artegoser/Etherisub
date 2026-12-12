use crate::model::{Cue, Property};
use crate::ui::{
    Editor,
    drawing::{diamond, line},
    inspector::InspectorTab,
    vector_preview::Tool,
};
use gpui::{Bounds, Pixels, Point, Window, point, px};

#[derive(Clone, Copy)]
pub(super) enum Handles {
    Origin([f64; 2]),
    Clip([f64; 4]),
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct LayoutDrag {
    handles: Handles,
    index: usize,
    frame: Bounds<Pixels>,
    start: Point<Pixels>,
}

impl Editor {
    pub(super) fn layout_handles(&self) -> Option<Handles> {
        if self.inspector.tab != InspectorTab::Layout
            || self.preview_tool != Tool::Select
            || self.playback.clock.is_some()
            || self.inline_edit.is_some()
        {
            return None;
        }
        let cue = self.cue().filter(|c| c.contains(self.playback.time))?;
        let read = |p| cue.sample(p, self.playback.time);
        if matches!(self.property, Property::OriginX | Property::OriginY) {
            Some(Handles::Origin([
                read(Property::OriginX),
                read(Property::OriginY),
            ]))
        } else if Property::CLIP.contains(&self.property)
            && crate::formats::ass::drawing::clip_inverse(cue).is_none()
        {
            Some(Handles::Clip([
                read(Property::ClipLeft),
                read(Property::ClipTop),
                read(Property::ClipRight),
                read(Property::ClipBottom),
            ]))
        } else {
            None
        }
    }
}

impl Handles {
    fn points(self, frame: Bounds<Pixels>) -> Vec<Point<Pixels>> {
        let map = |x: f64, y: f64| {
            point(
                frame.left() + frame.size.width * x as f32,
                frame.top() + frame.size.height * y as f32,
            )
        };
        match self {
            Self::Origin([x, y]) => vec![map(x, y)],
            Self::Clip([l, t, r, b]) => {
                let (x, y) = ((l + r) * 0.5, (t + b) * 0.5);
                vec![
                    map(l, t),
                    map(x, t),
                    map(r, t),
                    map(r, y),
                    map(r, b),
                    map(x, b),
                    map(l, b),
                    map(l, y),
                    map(x, y),
                ]
            }
        }
    }

    pub(super) fn hit(self, frame: Bounds<Pixels>, at: Point<Pixels>) -> Option<LayoutDrag> {
        let (index, distance) = self
            .points(frame)
            .into_iter()
            .enumerate()
            .map(|(i, p)| (i, (p - at).magnitude()))
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        (distance <= 10.).then_some(LayoutDrag {
            handles: self,
            index,
            frame,
            start: at,
        })
    }

    pub(super) fn paint(self, frame: Bounds<Pixels>, color: u32, base: u32, window: &mut Window) {
        let points = self.points(frame);
        if matches!(self, Self::Clip(_)) {
            for i in [0, 2, 4, 6] {
                line(window, points[i], points[(i + 2) % 8], color, 1.5);
            }
        }
        for &p in &points {
            diamond(window, p, 7., base);
            diamond(window, p, 5., color);
        }
        let center = *points.last().unwrap();
        for d in [point(px(12.), px(0.)), point(px(0.), px(12.))] {
            line(window, center - d, center + d, color, 1.);
        }
    }
}

impl LayoutDrag {
    pub(super) fn update(self, cue: &mut Cue, at: Point<Pixels>, time: f64) -> bool {
        let delta = at - self.start;
        let x = f64::from(delta.x / self.frame.size.width);
        let y = f64::from(delta.y / self.frame.size.height);
        let mut changed = false;
        let mut set = |p, v: f64| {
            if (cue.sample(p, time) - v).abs() > 1e-8 {
                cue.set_value(p, time, v);
                changed = true;
            }
        };
        match self.handles {
            Handles::Origin([u, v]) => {
                set(Property::OriginX, u + x);
                set(Property::OriginY, v + y);
            }
            Handles::Clip([l, t, r, b]) => {
                let i = self.index;
                if matches!(i, 0 | 6 | 7 | 8) {
                    set(
                        Property::ClipLeft,
                        if i == 8 { l + x } else { (l + x).min(r) },
                    );
                }
                if matches!(i, 0 | 1 | 2 | 8) {
                    set(
                        Property::ClipTop,
                        if i == 8 { t + y } else { (t + y).min(b) },
                    );
                }
                if matches!(i, 2 | 3 | 4 | 8) {
                    set(
                        Property::ClipRight,
                        if i == 8 { r + x } else { (r + x).max(l) },
                    );
                }
                if matches!(i, 4 | 5 | 6 | 8) {
                    set(
                        Property::ClipBottom,
                        if i == 8 { b + y } else { (b + y).max(t) },
                    );
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corner_drag_keys_only_the_previously_animated_edge() {
        let mut cue = Cue::new(1, 0., 2., "Clip");
        let frame = crate::ui::drawing::rect(50., 50., 500., 200.);
        let handles = Handles::Clip([0., 0., 1., 1.]);
        let drag = handles.hit(frame, frame.origin).unwrap();
        cue.key_property(Property::ClipTop, 0.);
        assert!(drag.update(&mut cue, point(px(175.), px(150.)), 1.));
        assert!(cue.tracks[&Property::ClipLeft].keys.is_empty());
        assert_eq!(cue.tracks[&Property::ClipTop].keys.len(), 2);
        assert_eq!(cue.sample(Property::ClipLeft, 1.), 0.25);
        assert_eq!(cue.sample(Property::ClipTop, 1.), 0.5);
        assert_eq!(cue.sample(Property::ClipTop, 0.), 0.);
        assert!(!cue.tracks.contains_key(&Property::ClipRight));
    }
}
