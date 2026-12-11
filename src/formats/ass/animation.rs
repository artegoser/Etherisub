//! Compile native tracks into a single ASS event only when its interpolation
//! and the cue's formatting can be represented together.
use std::collections::BTreeMap;

use super::{automatic_placement, markup};
use crate::model::{Cue, Keyframe, Project, Property, Track, Value, formatting::Change};

#[derive(Default)]
pub(super) struct Animation {
    pub position: Option<String>,
    pub tags: String,
    pub fade: bool,
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-8
}

fn linear(a: &Keyframe, b: &Keyframe) -> bool {
    let curve = a.curve;
    let [x1, x2] = [curve.out[0], curve.incoming[0]];
    match (a.value, b.value) {
        (Value::Scalar(start), Value::Scalar(end)) => {
            let [y1, y2] = curve.control_values(start, end);
            close(y1, start + x1 * (end - start)) && close(y2, start + x2 * (end - start))
        }
        _ => close(x1, curve.out[1]) && close(x2, curve.incoming[1]),
    }
}

fn interval(a: &Keyframe, b: &Keyframe) -> Option<[u64; 2]> {
    let times = [a.at, b.at].map(|time| (time * 1000.0).round() as u64);
    (times[0] < times[1]).then_some(times)
}

fn value(track: &Track, key: &Keyframe) -> Value {
    track.translate(key.value, false)
}

fn fade(track: &Track, duration: f64) -> Option<Change> {
    let keys = track.keys.as_slice();
    let opacity = |key| value(track, key).scalar();
    let (a, b, c, d) = match keys {
        [a, b] if opacity(a) > opacity(b) => (a, a, a, b),
        [a, b] => (a, b, b, b),
        [a, b, c] => (a, b, b, c),
        [a, b, c, d] if close(opacity(b), opacity(c)) => (a, b, c, d),
        _ => return None,
    };
    let values = [a, b, d].map(opacity);
    if close(values[1], 1.0)
        && (a == b || (close(a.at, 0.0) && close(values[0], 0.0)))
        && (c == d || (close(d.at, duration) && close(values[2], 0.0)))
    {
        return Some(Change::Fade {
            enter: b.at - a.at,
            exit: d.at - c.at,
        });
    }
    Some(Change::OpacityEnvelope {
        values,
        times: [a.at, b.at, c.at, d.at],
    })
}

pub(super) fn compile(project: &Project, cue: &Cue) -> Option<Animation> {
    use Property::*;
    if cue.ass_event.is_some()
        || !cue.layout.ass_overrides.is_empty()
        || cue.layout.motion.is_some()
        || cue.paths().any(|shape| shape.keys.len() > 1)
        || cue
            .layout
            .formatting
            .iter()
            .flat_map(|block| &block.changes)
            .any(|change| {
                !matches!(
                    change,
                    Change::Encoding(_)
                        | Change::Highlight { .. }
                        | Change::Mask(_)
                        | Change::Graphic(_)
                )
            })
    {
        return None;
    }
    let duration = cue.end - cue.start;
    let mut result = Animation::default();
    let mut movement = None;
    let mut clip = None;
    let mut targets = BTreeMap::<[u64; 2], Vec<Change>>::new();
    for (&property, track) in &cue.tracks {
        if track.keys.len() < 2 {
            continue;
        }
        if track.keys.iter().any(|key| {
            key.at > duration + 1e-8
                || matches!(value(track,key), Value::Scalar(v) if property.clamp(v) != v)
        }) {
            return None;
        }
        for pair in track.keys.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if !linear(a, b) {
                return None;
            }
            if a.value == b.value {
                continue;
            }
            let times = interval(a, b)?;
            match property {
                X | Y => {
                    if automatic_placement(cue) || movement.is_some_and(|prior| prior != times) {
                        return None;
                    }
                    movement = Some(times);
                }
                Opacity => {}
                Width | OriginX | OriginY => return None,
                ClipLeft | ClipTop | ClipRight | ClipBottom => {
                    if super::drawing::clip_inverse(cue).is_some()
                        || clip.is_some_and(|prior| prior != times)
                    {
                        return None;
                    }
                    clip = Some(times);
                }
                Outline
                    if cue.tracks.contains_key(&OutlineX) || cue.tracks.contains_key(&OutlineY) =>
                {
                    return None;
                }
                _ => {
                    let mut target = value(track, b);
                    if matches!(
                        property,
                        FillOpacity | SecondaryOpacity | StrokeOpacity | ShadowOpacity
                    ) {
                        if cue
                            .tracks
                            .get(&Opacity)
                            .is_some_and(|track| track.keys.len() > 1)
                        {
                            return None;
                        }
                        target = Value::Scalar(target.scalar() * cue.sample(Opacity, cue.start));
                    }
                    targets.entry(times).or_default().push(Change::Property {
                        property,
                        value: target,
                    });
                }
            }
        }
        if property == Opacity {
            markup::write(&fade(track, duration)?, &mut result.tags);
            result.fade = true;
        }
    }
    if let Some([a, b]) = movement {
        let canvas = project.canvas_size().map(f64::from);
        let mut code = String::new();
        markup::write(
            &Change::Motion {
                start: cue.canvas_position(cue.start, canvas),
                end: cue.canvas_position(cue.end, canvas),
                interval: (a != 0 || b != (duration * 1000.0).round() as u64)
                    .then_some([a as f64 / 1000.0, b as f64 / 1000.0]),
            },
            &mut code,
        );
        result.position = Some(code);
    }
    if let Some(times) = clip {
        let [width, height] = project.canvas_size().map(f64::from);
        let edge = |property, length: f64| (cue.sample(property, cue.end) * length).round();
        targets
            .entry(times)
            .or_default()
            .push(Change::RectangleClip {
                bounds: [
                    edge(ClipLeft, width),
                    edge(ClipTop, height),
                    edge(ClipRight, width),
                    edge(ClipBottom, height),
                ],
                inverse: cue.layout.inverse_clip,
            });
    }
    for (times, target) in targets {
        markup::write(
            &Change::Transition {
                interval: Some(times.map(|t| t as f64 / 1000.0)),
                exponent: 1.0,
                target,
            },
            &mut result.tags,
        );
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::ass::{decode, encode};

    fn animated() -> Project {
        let mut project = Project {
            width: 640,
            height: 360,
            fps: 10.0,
            ..Project::default()
        };
        project.add(1.0, 3.0, "Test");
        let cue = &mut project.cues[0];
        for (property, from, to) in [
            (Property::X, 0.25, 0.75),
            (Property::Y, 0.75, 0.25),
            (Property::Size, 30.0, 60.0),
            (Property::ScaleX, 1.0, 1.5),
        ] {
            let track = cue.track_mut(property);
            track.set_key(0.25, Value::Scalar(from));
            track.set_key(1.75, Value::Scalar(to));
        }
        let opacity = cue.track_mut(Property::Opacity);
        for (at, value) in [(0.0, 0.0), (0.5, 1.0), (1.5, 1.0), (2.0, 0.0)] {
            opacity.set_key(at, Value::Scalar(value));
        }
        project
    }

    #[test]
    fn compatible_tracks_share_a_single_dialogue() -> anyhow::Result<()> {
        let project = animated();
        let mut output = Vec::new();
        assert!(encode(&project, &mut output, false)?.is_empty());
        let text = std::str::from_utf8(&output)?;
        assert_eq!(text.matches("Dialogue:").count(), 1);
        assert!(text.contains(r"\move(160,270,480,90,250,1750)"));
        assert!(!text.contains(r"\pos("));
        assert!(text.contains(r"\fad(500,500)"));
        assert!(text.contains(r"\t(250,1750,\fs60\fscx150)"));
        let (imported, _) = decode(text)?;
        for time in [1.0, 1.25, 2.0, 2.75, 3.0] {
            for property in project.cues[0].tracks.keys() {
                let actual = imported.cues[0].sample(*property, time);
                let expected = project.cues[0].sample(*property, time);
                assert!(
                    close(actual, expected),
                    "{property:?} at {time}: {actual} vs {expected}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn custom_curves_and_independent_position_intervals_keep_frame_sampling() {
        let mut project = animated();
        project.cues[0].track_mut(Property::Y).keys[0].at = 0.5;
        assert!(compile(&project, &project.cues[0]).is_none());
        let track = project.cues[0].track_mut(Property::Y);
        track.keys[0].at = 0.25;
        track.keys[0].curve.tangents = Some([0.1, -0.2]);
        let mut output = Vec::new();
        assert!(!encode(&project, &mut output, false).unwrap().is_empty());
        assert_eq!(
            String::from_utf8(output)
                .unwrap()
                .matches("Dialogue:")
                .count(),
            20
        );
    }

    #[test]
    fn transition_segments_include_track_offsets_and_color_targets() {
        let mut project = Project::default();
        project.add(0.0, 2.0, "Color");
        let cue = &mut project.cues[0];
        let size = cue.track_mut(Property::Size);
        size.offset = 5.0;
        for (at, v) in [(0.0, 20.0), (1.0, 30.0), (2.0, 20.0)] {
            size.set_key(at, Value::Scalar(v));
        }
        cue.set(
            Property::FillColor,
            1.0,
            Value::Rgb([255.0, 0.0, 0.0]),
            true,
        );
        let animation = compile(&project, &project.cues[0]).unwrap();
        assert_eq!(
            animation.tags,
            r"\t(0,1000,\fs35\1c&H0000FF&)\t(1000,2000,\fs25)"
        );
    }
}
