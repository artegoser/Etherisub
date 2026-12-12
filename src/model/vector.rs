use std::{borrow::Cow, sync::Arc};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    Move,
    MoveOpen,
    Line,
    Bezier,
    Spline,
    Extend,
    Close,
}

impl Command {
    pub fn accepts(self, points: usize) -> bool {
        match self {
            Self::Move | Self::MoveOpen => points == 1,
            Self::Line | Self::Extend => points >= 1,
            Self::Bezier => points >= 3 && points.is_multiple_of(3),
            Self::Spline => points >= 3,
            Self::Close => points == 0,
        }
    }

    pub fn is_control(self, index: usize) -> bool {
        match self {
            Self::Bezier => index % 3 != 2,
            Self::Spline | Self::Extend => true,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub command: Command,
    pub points: Vec<[f64; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Geometry(pub Vec<Segment>);

impl Geometry {
    pub fn polygon(points: &[[f64; 2]]) -> Self {
        Self(vec![
            Segment {
                command: Command::Move,
                points: points[..1].to_vec(),
            },
            Segment {
                command: Command::Line,
                points: points[1..].to_vec(),
            },
        ])
    }

    pub fn points(&self) -> impl Iterator<Item = [f64; 2]> + '_ {
        self.0
            .iter()
            .flat_map(|segment| segment.points.iter().copied())
    }

    pub fn map_points(&mut self, mut map: impl FnMut([f64; 2]) -> [f64; 2]) {
        for point in self.0.iter_mut().flat_map(|segment| &mut segment.points) {
            *point = map(*point);
        }
    }

    pub(crate) fn matches_topology(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .zip(&other.0)
                .all(|(a, b)| a.command == b.command && a.points.len() == b.points.len())
    }

    pub fn bounds(&self) -> [[f64; 2]; 2] {
        point_bounds(self.points())
    }

    pub fn valid(&self) -> bool {
        self.0
            .first()
            .is_some_and(|segment| matches!(segment.command, Command::Move | Command::MoveOpen))
            && self.points().count() >= 2
            && self
                .points()
                .flatten()
                .all(|coordinate| coordinate.is_finite())
            && self
                .0
                .iter()
                .all(|segment| segment.command.accepts(segment.points.len()))
    }

    pub fn kind(&self) -> Kind {
        let [first, edges] = self.0.as_slice() else {
            return Kind::Path;
        };
        if first.command != Command::Move || edges.command != Command::Line {
            return Kind::Path;
        }
        let [[a], [b, c, d]] = [first.points.as_slice(), edges.points.as_slice()] else {
            return Kind::Path;
        };
        if a != c
            && (a[1] == b[1] && b[0] == c[0] && c[1] == d[1] && d[0] == a[0]
                || a[0] == b[0] && b[1] == c[1] && c[0] == d[0] && d[1] == a[1])
        {
            Kind::Rectangle
        } else {
            Kind::Path
        }
    }
}

pub fn point_bounds(points: impl Iterator<Item = [f64; 2]>) -> [[f64; 2]; 2] {
    points.fold(
        [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]],
        |[mut min, mut max], position| {
            for axis in 0..2 {
                min[axis] = min[axis].min(position[axis]);
                max[axis] = max[axis].max(position[axis]);
            }
            [min, max]
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Rectangle,
    Ellipse,
    Triangle,
    Polygon,
    Path,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rectangle => "Rectangle",
            Self::Ellipse => "Ellipse",
            Self::Triangle => "Triangle",
            Self::Polygon => "Polygon",
            Self::Path => "Vector path",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shape {
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub baseline: f64,
    #[serde(flatten)]
    pub geometry: AnimatedPath,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "StoredPath", into = "StoredPath")]
pub struct AnimatedPath {
    pub path: Geometry,
    pub keys: Arc<Vec<PathKeyframe>>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum StoredPath {
    Static { path: Geometry },
    Animated { keys: Arc<Vec<PathKeyframe>> },
}

impl From<AnimatedPath> for StoredPath {
    fn from(value: AnimatedPath) -> Self {
        if value.keys.is_empty() {
            Self::Static { path: value.path }
        } else {
            Self::Animated { keys: value.keys }
        }
    }
}

impl TryFrom<StoredPath> for AnimatedPath {
    type Error = &'static str;
    fn try_from(value: StoredPath) -> Result<Self, Self::Error> {
        match value {
            StoredPath::Static { path } => Ok(path.into()),
            StoredPath::Animated { keys } => {
                let path = keys.first().ok_or("Missing path keys")?.path.clone();
                Ok(Self { path, keys })
            }
        }
    }
}

impl From<Geometry> for AnimatedPath {
    fn from(path: Geometry) -> Self {
        Self {
            path,
            keys: Default::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PathKeyframe {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<super::channels::Component>,
    pub at: f64,
    pub path: Geometry,
    #[serde(default, skip_serializing_if = "super::Bezier::is_linear_default")]
    pub curve: super::Bezier,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskOperation {
    #[default]
    Add,
    Subtract,
    Intersect,
    Exclude,
}

impl MaskOperation {
    fn is_add(&self) -> bool {
        *self == Self::Add
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    #[serde(flatten)]
    pub geometry: AnimatedPath,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inverse: bool,
    /// Subsequent paths combine with the result of all preceding paths.
    #[serde(default, skip_serializing_if = "MaskOperation::is_add")]
    pub operation: MaskOperation,
}

impl Mask {
    pub fn new(geometry: AnimatedPath, inverse: bool) -> Self {
        Self {
            geometry,
            inverse,
            operation: MaskOperation::Add,
        }
    }

    pub fn valid(&self) -> bool {
        self.geometry.valid()
    }
}

macro_rules! path_access {
    ($owner:ty) => {
        impl std::ops::Deref for $owner {
            type Target = AnimatedPath;
            fn deref(&self) -> &Self::Target {
                &self.geometry
            }
        }
        impl std::ops::DerefMut for $owner {
            fn deref_mut(&mut self) -> &mut Self::Target {
                &mut self.geometry
            }
        }
    };
}
path_access!(Shape);
path_access!(Mask);

fn is_zero(number: &f64) -> bool {
    *number == 0.0
}

impl Shape {
    pub fn new(kind: Kind, path: Geometry) -> Self {
        Self {
            kind,
            geometry: path.into(),
            baseline: 0.0,
        }
    }

    pub fn valid(&self) -> bool {
        self.baseline.is_finite() && self.geometry.valid()
    }

    pub fn primitive(kind: Kind, width: f64, height: f64) -> Self {
        let path = match kind {
            Kind::Rectangle => {
                Geometry::polygon(&[[0.0, 0.0], [width, 0.0], [width, height], [0.0, height]])
            }
            Kind::Triangle => {
                Geometry::polygon(&[[width / 2.0, 0.0], [width, height], [0.0, height]])
            }
            Kind::Ellipse => {
                let (x, y) = (width / 2.0, height / 2.0);
                let (dx, dy) = (x * 0.5522847498307936, y * 0.5522847498307936);
                Geometry(vec![
                    Segment {
                        command: Command::Move,
                        points: vec![[width, y]],
                    },
                    Segment {
                        command: Command::Bezier,
                        points: vec![
                            [width, y + dy],
                            [x + dx, height],
                            [x, height],
                            [x - dx, height],
                            [0.0, y + dy],
                            [0.0, y],
                            [0.0, y - dy],
                            [x - dx, 0.0],
                            [x, 0.0],
                            [x + dx, 0.0],
                            [width, y - dy],
                            [width, y],
                        ],
                    },
                ])
            }
            Kind::Polygon | Kind::Path => unreachable!("a path requires explicit points"),
        };
        Self::new(kind, path)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PolygonEdit {
    Insert { edge: usize, fraction: f64 },
    Remove(usize),
    Curves,
}

impl AnimatedPath {
    pub(crate) fn edit_polygon(&mut self, edit: PolygonEdit) -> bool {
        let [first, edges] = self.path.0.as_slice() else {
            return false;
        };
        if first.command != Command::Move || edges.command != Command::Line {
            return false;
        }
        let count = 1 + edges.points.len();
        match edit {
            PolygonEdit::Remove(i) if i >= count || count <= 3 => return false,
            PolygonEdit::Insert { edge, fraction }
                if edge >= count || !(0.0..1.0).contains(&fraction) || fraction == 0. =>
            {
                return false;
            }
            _ => {}
        }
        for key in Arc::make_mut(&mut self.keys) {
            key.channels.retain_mut(|c| {
                let point = c.index / 2;
                match edit {
                    PolygonEdit::Remove(i) if point == i => return false,
                    PolygonEdit::Remove(i) if point > i => c.index -= 2,
                    PolygonEdit::Insert { edge, .. } if point > edge => c.index += 2,
                    PolygonEdit::Curves => c.index = point * 6 + c.index % 2,
                    _ => {}
                }
                true
            });
        }
        for path in std::iter::once(&mut self.path).chain(
            Arc::make_mut(&mut self.keys)
                .iter_mut()
                .map(|k| &mut k.path),
        ) {
            let mut points = path.points().collect::<Vec<_>>();
            let between = |edge: usize, t: f64| {
                let a = points[edge];
                let b = points[(edge + 1) % count];
                std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
            };
            match edit {
                PolygonEdit::Remove(index) => {
                    points.remove(index);
                }
                PolygonEdit::Insert { edge, fraction } => {
                    points.insert(edge + 1, between(edge, fraction))
                }
                PolygonEdit::Curves => {
                    let mut controls = Vec::with_capacity(count * 3);
                    for i in 0..count {
                        controls.extend([
                            between(i, 1. / 3.),
                            between(i, 2. / 3.),
                            points[(i + 1) % count],
                        ]);
                    }
                    path.0[1] = Segment {
                        command: Command::Bezier,
                        points: controls,
                    };
                    continue;
                }
            }
            *path = Geometry::polygon(&points);
        }
        true
    }

    pub fn valid(&self) -> bool {
        self.path.valid()
            && super::channels::valid(&self.keys, self.path.points().count() * 2)
            && self.keys.windows(2).all(|keys| keys[0].at < keys[1].at)
            && self.keys.iter().all(|key| {
                key.at.is_finite()
                    && key.at >= 0.0
                    && key.curve.valid()
                    && key.curve.tangents.is_none()
                    && key.path.valid()
                    && self.path.matches_topology(&key.path)
            })
    }

    pub fn path_at(&self, time: f64) -> Cow<'_, Geometry> {
        if self.keys.iter().any(|k| !k.channels.is_empty()) {
            let mut path = self.path.clone();
            let mut index = 0;
            for (segment, s) in path.0.iter_mut().enumerate() {
                for (vertex, p) in s.points.iter_mut().enumerate() {
                    for (axis, value) in p.iter_mut().enumerate() {
                        *value = super::channels::sample(&self.keys, index, time, |k| {
                            k.path.0[segment].points[vertex][axis]
                        });
                        index += 1;
                    }
                }
            }
            return Cow::Owned(path);
        }
        let next = self.keys.partition_point(|key| key.at <= time);
        match (
            next.checked_sub(1).map(|i| &self.keys[i]),
            self.keys.get(next),
        ) {
            (Some(left), Some(right)) if time > left.at => {
                let fraction = left.curve.sample((time - left.at) / (right.at - left.at));
                let mut path = left.path.clone();
                let mut points = right.path.points();
                path.map_points(|[x, y]| {
                    let [right_x, right_y] = points.next().expect("matching path topology");
                    [x + (right_x - x) * fraction, y + (right_y - y) * fraction]
                });
                Cow::Owned(path)
            }
            (Some(key), _) | (_, Some(key)) => Cow::Borrowed(&key.path),
            _ => Cow::Borrowed(&self.path),
        }
    }

    pub fn key_at(&self, time: f64) -> Option<usize> {
        self.keys
            .iter()
            .position(|key| (key.at - time).abs() < 1e-5)
    }

    pub fn add_key(&mut self, time: f64) {
        if self.key_at(time).is_none() {
            if self.keys.iter().any(|k| !k.channels.is_empty()) {
                self.keys = Arc::new(super::channels::common_keys(
                    &self.keys,
                    time,
                    |at, curve| PathKeyframe {
                        at,
                        curve,
                        path: self.path_at(at).into_owned(),
                        channels: vec![],
                    },
                ));
                return;
            }
            let path = self.path_at(time).into_owned();
            let index = self.keys.partition_point(|k| k.at < time);
            let curves = index.checked_sub(1).and_then(|i| {
                let left = &self.keys[i];
                let right = self.keys.get(index)?;
                Some(super::cue_tools::split_easing(
                    left.curve,
                    (time - left.at) / (right.at - left.at),
                ))
            });
            self.insert_key(time, path);
            if let Some((before, after)) = curves {
                let keys = Arc::make_mut(&mut self.keys);
                keys[index - 1].curve = before;
                keys[index].curve = after;
            }
        }
    }

    pub(super) fn trim_at(&mut self, time: f64, right: bool) {
        if self.keys.is_empty() {
            return;
        }
        self.add_key(time);
        let index = self.key_at(time).unwrap();
        let keys = Arc::make_mut(&mut self.keys);
        if right {
            keys.drain(..index);
            for key in keys.iter_mut() {
                for c in &mut key.channels {
                    c.at = (c.at - time).max(0.);
                }
                key.at = (key.at - time).max(0.);
            }
            keys[0].at = 0.;
        } else {
            keys.truncate(index + 1);
            keys[index].at = time;
        }
        self.path = keys[0].path.clone();
        if keys.len() == 1 {
            keys.clear();
        }
    }

    fn insert_key(&mut self, time: f64, path: Geometry) {
        let index = self.keys.partition_point(|key| key.at < time);
        Arc::make_mut(&mut self.keys).insert(
            index,
            PathKeyframe {
                channels: vec![],
                at: time,
                path,
                curve: Default::default(),
            },
        );
    }

    pub fn remove_key(&mut self, index: usize) {
        let removed = Arc::make_mut(&mut self.keys).remove(index);
        if self.keys.is_empty() {
            self.path = removed.path;
        }
    }

    pub fn retime_key(&mut self, index: usize, time: f64) {
        let key = &mut Arc::make_mut(&mut self.keys)[index];
        super::channels::Composite::shift_components(key, time - key.at);
        key.at = time;
    }

    pub fn edit_path(&mut self, time: f64, path: Geometry) {
        if self.keys.is_empty() {
            self.path = path;
        } else {
            self.add_key(time);
            if let Some(index) = self.key_at(time) {
                Arc::make_mut(&mut self.keys)[index].path = path;
            }
        }
    }

    pub fn dimension(&self, axis: usize, time: f64) -> f64 {
        let [min, max] = self.path_at(time).bounds();
        max[axis] - min[axis]
    }

    pub fn resize(&mut self, axis: usize, length: f64, time: f64) -> bool {
        let mut path = self.path_at(time).into_owned();
        let [min, max] = path.bounds();
        let size = max[axis] - min[axis];
        if size <= 1e-8 || (size - length).abs() <= 1e-8 {
            return false;
        }
        path.map_points(|mut point| {
            point[axis] = min[axis] + (point[axis] - min[axis]) * (length / size);
            point
        });
        self.edit_path(time, path);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn polygon_edits_keep_matching_topology_at_every_key() {
        let mut path = Shape::primitive(Kind::Rectangle, 20., 10.).geometry;
        path.add_key(0.);
        path.resize(0, 100., 2.);
        assert!(path.edit_polygon(PolygonEdit::Insert {
            edge: 0,
            fraction: 0.25
        }));
        assert_eq!(path.path_at(1.).points().nth(1), Some([15., 0.]));
        assert!(path.edit_polygon(PolygonEdit::Remove(1)));
        assert!(path.edit_polygon(PolygonEdit::Remove(0)));
        assert!(!path.edit_polygon(PolygonEdit::Remove(0)));
        assert!(path.edit_polygon(PolygonEdit::Curves));
        assert_eq!(path.keys[1].path.0[1].points.len(), 9);
        assert!(path.valid());
    }

    #[test]
    fn cutting_an_eased_path_preserves_both_halves() {
        let mut path = Shape::primitive(Kind::Rectangle, 20., 10.).geometry;
        path.add_key(0.);
        path.resize(0, 100., 2.);
        Arc::make_mut(&mut path.keys)[0].curve.out[1] = 0.;
        let mut left = path.clone();
        let mut right = path.clone();
        left.trim_at(0.8, false);
        right.trim_at(0.8, true);
        for i in 0..=20 {
            let time = f64::from(i) / 10.;
            let expected = path.dimension(0, time);
            let actual = if time < 0.8 {
                left.dimension(0, time)
            } else {
                right.dimension(0, time - 0.8)
            };
            assert!((actual - expected).abs() < 0.0001);
        }
    }
}
