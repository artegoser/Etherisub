//! ASS accepts a single vector clip. Resolve the editable operands at the
//! requested time, keeping all curve flattening and opacity bands local to ASS.
use crate::model::{
    Cue, Property,
    vector::{Command, Geometry, MaskOperation},
};
use geo::{BooleanOps, Buffer, LineString, MultiPolygon, Polygon};

type Point = [f64; 2];

fn cubic(out: &mut Vec<Point>, [a, b, c, d]: [Point; 4]) {
    // Limit linear interpolation error using the maximum second derivative.
    let curvature = (0..2)
        .map(|i| {
            (a[i] - 2. * b[i] + c[i])
                .abs()
                .max((b[i] - 2. * c[i] + d[i]).abs())
        })
        .fold(0., f64::max);
    let steps = (curvature * 6.).sqrt().ceil().clamp(1., 256.) as u32;
    for i in 1..=steps {
        let t = f64::from(i) / f64::from(steps);
        let s = 1. - t;
        out.push(std::array::from_fn(|j| {
            s * s * s * a[j] + 3. * s * s * t * b[j] + 3. * s * t * t * c[j] + t * t * t * d[j]
        }));
    }
}

fn polygons(path: &Geometry) -> MultiPolygon {
    let mut result = MultiPolygon(vec![]);
    let mut points = Vec::new();
    let mut close = |points: &mut Vec<Point>| {
        if points.len() >= 3 {
            let contour = Polygon::new(LineString::from(std::mem::take(points)), vec![]);
            result = result.xor(&contour);
        }
        points.clear();
    };
    let mut segments = path.0.iter().peekable();
    while let Some(segment) = segments.next() {
        match segment.command {
            Command::Move | Command::MoveOpen => {
                close(&mut points);
                points.extend_from_slice(&segment.points);
            }
            Command::Line => points.extend_from_slice(&segment.points),
            Command::Bezier => {
                for abc in segment.points.as_chunks::<3>().0 {
                    if let Some(&start) = points.last() {
                        cubic(&mut points, [start, abc[0], abc[1], abc[2]]);
                    }
                }
            }
            Command::Spline => {
                let Some(start) = points.pop() else { continue };
                let mut knots = vec![start];
                knots.extend_from_slice(&segment.points);
                while let Some(next) = segments.next_if(|s| s.command == Command::Extend) {
                    knots.extend_from_slice(&next.points);
                }
                if segments.next_if(|s| s.command == Command::Close).is_some() {
                    knots.extend_from_within(..3);
                }
                for k in knots.windows(4) {
                    let mix = |i: usize, j: usize, l: usize| {
                        std::array::from_fn(|axis| (k[i][axis] + 4. * k[j][axis] + k[l][axis]) / 6.)
                    };
                    let a = mix(0, 1, 2);
                    if points.last() != Some(&a) {
                        points.push(a);
                    }
                    cubic(&mut points, [a, mix(2, 1, 2), mix(1, 2, 1), mix(1, 2, 3)]);
                }
            }
            Command::Close | Command::Extend => {}
        }
    }
    close(&mut points);
    result
}

pub(super) fn compound(cue: &Cue) -> bool {
    let mut masks = cue.masks();
    masks
        .next()
        .is_some_and(|_| cue.feathered() || masks.next().is_some())
}

pub(super) struct Layer {
    clip: String,
    opacity: f64,
}

impl Layer {
    pub(super) fn apply(&self, header: &str, content: &str) -> String {
        let mut masked = String::with_capacity(header.len() + self.clip.len() + content.len() + 2);
        masked.push_str(header);
        if !self.clip.is_empty() {
            masked.push('{');
            masked.push_str(&self.clip);
            masked.push('}');
        }
        if self.opacity < 1. {
            masked.push_str(&attenuate(content, self.opacity));
        } else {
            masked.push_str(content);
        }
        masked
    }
}

fn layer(area: &MultiPolygon, inverse: bool, opacity: f64) -> Option<Layer> {
    let mut geometry = Geometry(Vec::new());
    for polygon in &area.0 {
        for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors()) {
            let mut points: Vec<_> = ring.0.iter().map(|p| [p.x, p.y]).collect();
            if points.first() == points.last() {
                points.pop();
            }
            if points.len() >= 3 {
                geometry.0.extend(Geometry::polygon(&points).0);
            }
        }
    }
    let clip = if geometry.0.is_empty() {
        if !inverse {
            return None;
        }
        String::new()
    } else {
        super::drawing::clip_code(&geometry, inverse)
    };
    Some(Layer { clip, opacity })
}

pub(super) fn layers(cue: &Cue, local: f64) -> Vec<Layer> {
    let mut masks = cue.masks();
    let Some(base) = masks.next() else {
        return Vec::new();
    };
    let mut area = polygons(&base.path_at(local));
    // Keep complements symbolic so off-canvas paths and holes survive inversion.
    let mut complement = base.inverse;
    for mask in masks {
        let rhs = polygons(&mask.path_at(local));
        let mut inverted = mask.inverse;
        use MaskOperation::*;
        let operation = if mask.operation == Subtract {
            inverted = !inverted;
            Intersect
        } else {
            mask.operation
        };
        (area, complement) = match (operation, complement, inverted) {
            (Exclude, a, b) => (area.xor(&rhs), a != b),
            (Add, false, false) | (Intersect, true, true) => (area.union(&rhs), complement),
            (Intersect, false, false) | (Add, true, true) => (area.intersection(&rhs), complement),
            (Add, true, false) | (Intersect, false, true) => (area.difference(&rhs), complement),
            (Add, false, true) | (Intersect, true, false) => (rhs.difference(&area), inverted),
            (Subtract, _, _) => unreachable!(),
        };
    }
    let inverse = cue.layout.inverse_clip != complement;
    let feather = cue.sample(Property::Feather, cue.start + local);
    let mut layers = Vec::new();
    if feather > 0. && !area.0.is_empty() {
        // Disjoint bands preserve the cue's own opacity and fades. Feather
        // towards the visible side of the edge, including around holes.
        let steps = feather.ceil().clamp(2., 16.) as u32;
        let original = area.clone();
        let radius = if inverse { feather } else { -feather };
        for i in 1..=steps {
            let next = original.buffer(radius * f64::from(i) / f64::from(steps));
            let band = if inverse {
                next.difference(&area)
            } else {
                area.difference(&next)
            };
            layers.extend(layer(&band, false, (f64::from(i) - 0.5) / f64::from(steps)));
            area = next;
            if area.0.is_empty() {
                break;
            }
        }
    }
    layers.extend(layer(&area, inverse, 1.));
    layers
}

// Multiply the generated channel alphas, including inline changes and
// transform targets. Never rewrite characters outside an override block.
fn attenuate(text: &str, opacity: f64) -> String {
    use std::sync::LazyLock;
    static ALPHA: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(\\(?:[1-4]a|alpha)&H)([0-9A-F]{2})&").unwrap());
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, tail)) = rest.split_once('{')
        && let Some((tags, after)) = tail.split_once('}')
    {
        result.push_str(before);
        result.push('{');
        result.push_str(&ALPHA.replace_all(tags, |caps: &regex::Captures<'_>| {
            let alpha = u8::from_str_radix(&caps[2], 16).unwrap();
            let scaled = 255 - (f64::from(255 - alpha) * opacity).round() as u8;
            format!("{}{:02X}&", &caps[1], scaled)
        }));
        result.push('}');
        rest = after;
    }
    result.push_str(rest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        Project,
        formatting::{Change, FormatChange},
        vector::Mask,
    };

    fn rectangle(x: f64) -> Mask {
        Mask::new(
            Geometry::polygon(&[[x, 0.], [x + 40., 0.], [x + 40., 30.], [x, 30.]]).into(),
            false,
        )
    }

    #[test]
    fn native_paths_stay_independent_and_export_as_one_clip_per_interval() -> anyhow::Result<()> {
        let mut project = Project {
            fps: 4.,
            ..Default::default()
        };
        project.add(0., 2., "A");
        let mut operand = rectangle(10.);
        operand.operation = MaskOperation::Subtract;
        operand.add_key(0.);
        operand.edit_path(1., rectangle(30.).path.clone());
        std::sync::Arc::make_mut(&mut operand.keys)[0].curve.hold = true;
        project.cues[0].layout.formatting.push(FormatChange {
            character: 0,
            changes: vec![Change::Mask(rectangle(0.)), Change::Mask(operand)],
        });
        let saved = serde_json::to_string(&project)?;
        let project: Project = serde_json::from_str(&saved)?;
        project.validate()?;
        let cue = &project.cues[0];
        let mut masks = cue.masks();
        assert!(masks.next().unwrap().keys.is_empty());
        assert_eq!(masks.next().unwrap().keys.len(), 2);
        let mut data = Vec::new();
        super::super::encode(&project, &mut data, false)?;
        let events: Vec<_> = std::str::from_utf8(&data)?
            .lines()
            .filter(|l| l.starts_with("Dialogue:"))
            .collect();
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|l| l.matches(r"\clip(").count() == 1));
        assert!(events[0].contains("00:00:00.00,00:00:01.00"));
        assert!(events[1].contains("00:00:01.00,00:00:02.00"));
        Ok(())
    }

    #[test]
    fn animated_feather_and_inversion_belong_to_the_whole_stack() -> anyhow::Result<()> {
        let mut project = Project {
            fps: 4.,
            ..Default::default()
        };
        project.add(0., 2., "A");
        let cue = &mut project.cues[0];
        let mut second = rectangle(20.);
        second.operation = MaskOperation::Subtract;
        cue.layout.formatting.push(FormatChange {
            character: 0,
            changes: vec![Change::Mask(rectangle(0.)), Change::Mask(second)],
        });
        cue.layout.inverse_clip = true;
        let t = cue.track_mut(Property::Feather);
        t.set_key(0., crate::model::Value::Scalar(0.));
        t.set_key(1., crate::model::Value::Scalar(6.));
        assert!(cue.swap_masks(0));
        assert_eq!(
            cue.masks().next().unwrap().path.points().next(),
            Some([20., 0.])
        );
        assert_eq!(
            cue.masks().nth(1).unwrap().operation,
            MaskOperation::Subtract
        );
        assert!(cue.layout.inverse_clip);
        assert_eq!(layers(cue, 0.).len(), 1);
        assert!(layers(cue, 1.).len() > 1);
        let mut bytes = Vec::new();
        crate::formats::encode(&project, crate::formats::Format::Eths, &mut bytes)?;
        let mut restored = crate::formats::eths::read(&bytes)?;
        let text = crate::formats::ass_source(&restored)?.text;
        assert!(text.contains(r"\iclip("));
        assert!(text.matches("Dialogue:").count() > 6);
        restored.cues[0].clear_clip();
        assert!(!restored.cues[0].tracks.contains_key(&Property::Feather));
        Ok(())
    }

    #[test]
    fn feather_scales_inline_alpha_and_transform_targets_without_touching_text() {
        let text = r"{\1a&H00&\t(0,200,\alpha&H7F&)}\1a&H00&";
        assert_eq!(
            attenuate(text, 0.5),
            r"{\1a&H7F&\t(0,200,\alpha&HBF&)}\1a&H00&"
        );
    }
}
