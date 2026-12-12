//! Hit testing and editing operate on the same sampled geometry as the preview.
use crate::model::{
    Cue,
    formatting::Change,
    vector::{Command, Geometry, Kind, PolygonEdit, point_bounds},
};
use crate::ui::formatting::Address;
use std::ops::Range;

#[derive(Clone, Debug)]
pub(super) struct Vertex {
    pub position: [f64; 2],
    pub control: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Handles {
    pub vertices: Vec<Vertex>,
    pub commands: Vec<(Command, Range<usize>)>,
}

impl Handles {
    fn new(path: &Geometry) -> Self {
        let mut vertices = Vec::new();
        let commands = path
            .0
            .iter()
            .map(|s| {
                let first = vertices.len();
                vertices.extend(s.points.iter().enumerate().map(|(i, &position)| Vertex {
                    position,
                    control: s.command.is_control(i),
                }));
                (s.command, first..vertices.len())
            })
            .collect();
        Self { vertices, commands }
    }
    pub fn bounds(&self) -> [[f64; 2]; 2] {
        point_bounds(self.vertices.iter().map(|v| v.position))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Shape,
    Graphic(Address),
    Mask(Address),
}

#[derive(Clone, Debug)]
pub(super) struct Drawing {
    pub target: Target,
    pub baseline: f64,
    pub path: Handles,
}

impl Drawing {
    pub fn is_shape(&self) -> bool {
        !matches!(self.target, Target::Mask(_))
    }
    pub fn edit_polygon(&self, cue: &mut Cue, edit: PolygonEdit) -> bool {
        let shape = match &self.target {
            Target::Shape => cue.shape.as_mut(),
            Target::Graphic(a) | Target::Mask(a) => {
                match a.list(cue).and_then(|(ops, j)| ops.get_mut(j)) {
                    Some(Change::Mask(mask)) => return mask.edit_polygon(edit),
                    Some(Change::Graphic(shape)) => Some(shape),
                    _ => None,
                }
            }
        };
        let Some(shape) = shape else { return false };
        if !shape.geometry.edit_polygon(edit) {
            return false;
        }
        shape.kind = if matches!(edit, PolygonEdit::Curves) {
            Kind::Path
        } else {
            Kind::Polygon
        };
        true
    }

    pub fn edit(&self, cue: &mut Cue, points: &[[f64; 2]], time: f64) {
        let local = cue.local(time);
        let path = match &self.target {
            Target::Shape => cue.shape.as_mut().map(|shape| &mut shape.geometry),
            Target::Graphic(a) | Target::Mask(a) => a
                .list(cue)
                .and_then(|(ops, j)| ops.get_mut(j))
                .and_then(Change::path_mut),
        };
        if let Some(path) = path {
            let current = path.path_at(local);
            if current.points().eq(points.iter().copied()) {
                return;
            }
            let mut geometry = current.into_owned();
            let mut points = points.iter().copied();
            geometry.map_points(|original| points.next().unwrap_or(original));
            path.edit_path(local, geometry);
        }
    }
}

fn inline(cue: &Cue, time: f64, mask: bool) -> impl Iterator<Item = Drawing> + '_ {
    let local = cue.local(time);
    cue.layout
        .formatting
        .iter()
        .enumerate()
        .flat_map(move |(block, b)| {
            b.changes.iter().enumerate().filter_map(move |(i, change)| {
                let address = || Address::root(cue, block, i);
                let (target, baseline, path) = match change {
                    Change::Graphic(s) if !mask => {
                        (Target::Graphic(address()), s.baseline, s.path_at(local))
                    }
                    Change::Mask(m) if mask => (Target::Mask(address()), 0., m.path_at(local)),
                    _ => return None,
                };
                Some(Drawing {
                    target,
                    baseline,
                    path: Handles::new(&path),
                })
            })
        })
}

pub(super) fn drawings_at(cue: &Cue, time: f64) -> impl Iterator<Item = Drawing> + '_ {
    cue.shape
        .iter()
        .map(move |s| Drawing {
            target: Target::Shape,
            baseline: s.baseline,
            path: Handles::new(&s.path_at(cue.local(time))),
        })
        .chain(inline(cue, time, false))
}

pub(super) fn clip_drawings_at(cue: &Cue, time: f64) -> impl Iterator<Item = Drawing> + '_ {
    inline(cue, time, true)
}
