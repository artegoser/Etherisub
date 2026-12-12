//! Compile native tracks into a single ASS event only when its interpolation
//! and the cue's formatting can be represented together.
use std::{collections::BTreeMap, fmt::Write as _};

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

// A straight line is independent of the timing handles. Quadratic and
// cubic powers are exact when the Bezier time coordinate is linear.
fn power(a: &Keyframe, b: &Keyframe) -> Option<u8> {
    let curve = a.curve;
    if curve.hold {
        return None;
    }
    let [x1, x2] = [curve.out[0], curve.incoming[0]];
    let [y1, y2] = match (a.value, b.value) {
        (Value::Scalar(start), Value::Scalar(end)) => {
            let [u, v] = curve.control_values(start, end);
            if start == end {
                return (close(u, start) && close(v, end)).then_some(1);
            }
            [(u - start) / (end - start), (v - start) / (end - start)]
        }
        _ => [curve.out[1], curve.incoming[1]],
    };
    if close(x1, y1) && close(x2, y2) {
        return Some(1);
    }
    if close(x1, 1.0 / 3.0) && close(x2, 2.0 / 3.0) && close(y1, 0.0) {
        if close(y2, 1.0 / 3.0) {
            return Some(2);
        }
        if close(y2, 0.0) {
            return Some(3);
        }
    }
    None
}

// ASS evaluates a later transform against the earlier transform at the
// same instant. Two linear ramps compose to a quadratic, including when
// the two endpoints happen to have the same value.
pub(super) fn compose_transform(
    original: Track,
    property: Property,
    start: f64,
    end: f64,
    exponent: f64,
    target: Value,
) -> Track {
    let mut result = crate::model::cue_tools::split_track(&original, start, property)
        .map(|pair| pair.0)
        .unwrap_or_else(|_| original.clone());
    result.keys.retain(|k| k.at <= start);
    let sample = |at: f64| {
        let f = ((at - start) / (end - start)).clamp(0., 1.);
        original
            .sample(at)
            .interpolate(target, f.powf(if exponent > 0. { exponent } else { 1. }))
    };
    result.set_key(start, sample(start));
    let linear = exponent == 1.
        && !property.is_color()
        && original
            .keys
            .windows(2)
            .all(|keys| power(&keys[0], &keys[1]) == Some(1));
    let mut a = start;
    for b in original
        .keys
        .iter()
        .map(|k| k.at)
        .filter(|&t| t > start && t < end)
        .chain([end])
    {
        if linear {
            let left = sample(a).scalar();
            let right = sample(b).scalar();
            let mid = sample((a + b) * 0.5).scalar();
            let bend = 4. * (mid - (left + right) * 0.5);
            let slope = right - left;
            let index = result.set_key(a, Value::Scalar(left));
            result.keys[index].curve = crate::model::Bezier {
                tangents: Some([(slope + bend) / 3., (bend - slope) / 3.]),
                ..Default::default()
            };
        } else {
            let count = ((b - a) * 100.).ceil().clamp(1., 1024.) as usize;
            for step in 1..count {
                let time = a + (b - a) * step as f64 / count as f64;
                result.set_key(time, sample(time));
            }
        }
        result.set_key(b, sample(b));
        a = b;
    }
    result
}

// For a quadratic with endpoints A, B and control C, blending A→P
// towards B with the same clock is exact when P = 2C - B.
fn quadratic_target(property: Property, a: &Keyframe, b: &Keyframe) -> Option<Value> {
    if !matches!(
        property,
        Property::Size
            | Property::Spacing
            | Property::ScaleX
            | Property::ScaleY
            | Property::RotationX
            | Property::RotationY
            | Property::RotationZ
            | Property::Blur
    ) || a.curve.hold
        || !close(a.curve.out[0], 1. / 3.)
        || !close(a.curve.incoming[0], 2. / 3.)
    {
        return None;
    }
    let (left, right) = (a.value.scalar(), b.value.scalar());
    let [u, v] = a.curve.control_values(left, right);
    let target = 3. * u - left - right;
    (close(3. * u - left, 3. * v - right) && property.clamp(target) == target)
        .then_some(Value::Scalar(target))
}

fn start_transform(out: &mut String, [a, b]: [u64; 2], power: u8) {
    let _ = write!(out, r"\t({a},{b},");
    if power != 1 {
        let _ = write!(out, "{power},");
    }
}

fn interval(a: &Keyframe, b: &Keyframe) -> Option<[u64; 2]> {
    let times = [a.at, b.at].map(millis);
    (times[0] < times[1]).then_some(times)
}

fn fade(track: &Track, duration: f64) -> Option<String> {
    let keys = track.keys.as_slice();
    let opacity = |key: &Keyframe| key.value.scalar();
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
        return Some(format!(
            r"\fad({},{})",
            millis(b.at - a.at),
            millis(d.at - c.at)
        ));
    }
    let [a1, a2, a3] = values.map(super::alpha_byte);
    let [t1, t2, t3, t4] = [a, b, c, d].map(|key| millis(key.at));
    Some(format!(r"\fade({a1},{a2},{a3},{t1},{t2},{t3},{t4})"))
}

fn millis(time: f64) -> u64 {
    (time * 1000.0).round() as u64
}

pub(super) fn inline_supported(track: &Track) -> bool {
    inline_problem(track).is_none()
}

pub(super) fn write_inline(property: Property, track: &Track, out: &mut String) {
    let write_value =
        |v, out: &mut String| markup::write(&Change::Property { property, value: v }, out);
    write_value(track.sample(0.0), out);
    for pair in track.keys.windows(2) {
        if let Some(times) = interval(&pair[0], &pair[1]) {
            start_transform(out, times, power(&pair[0], &pair[1]).unwrap_or(1));
            write_value(pair[1].value, out);
            out.push(')');
        }
    }
}

/// Omit interior samples of a straight ramp without changing the editable keys.
/// A new linear segment needs fresh handles when the source had anchored tangents.
fn redundant(a: &Keyframe, b: &Keyframe, c: &Keyframe) -> bool {
    if power(a, b) != Some(1) || power(b, c) != Some(1) {
        return false;
    }
    match (
        a.value.interpolate(c.value, (b.at - a.at) / (c.at - a.at)),
        b.value,
    ) {
        (Value::Scalar(x), Value::Scalar(y)) => close(x, y),
        (Value::Rgb(x), Value::Rgb(y)) => x.into_iter().zip(y).all(|(x, y)| close(x, y)),
        _ => false,
    }
}

fn simplify(track: &mut Track) {
    if track.has_channels() {
        // Linear channel ramps share the union of their authored times.
        // Complex per-channel easing still needs frame sampling.
        if !track.keys.iter().all(|k| {
            k.curve.is_linear_default() && k.channels.iter().all(|c| c.curve.is_linear_default())
        }) {
            return;
        }
        track.synchronize_channels(track.keys[0].at);
        if track.has_channels() {
            return;
        }
    }
    let mut keys: Vec<Keyframe> = Vec::with_capacity(track.keys.len());
    for key in track.keys.drain(..) {
        while let [.., a, b] = keys.as_slice()
            && redundant(a, b, &key)
        {
            keys.pop();
            keys.last_mut().unwrap().curve = Default::default();
        }
        keys.push(key);
    }
    track.keys = keys;
}

pub(super) fn simplified(cue: &Cue) -> Option<Cue> {
    let reducible = |track: &Track| {
        track.has_channels()
            || track
                .keys
                .windows(3)
                .any(|k| redundant(&k[0], &k[1], &k[2]))
    };
    if cue.ass_event.is_some()
        || !(cue.tracks.values().any(reducible)
            || cue
                .layout
                .formatting
                .iter()
                .flat_map(|b| &b.changes)
                .any(|c| matches!(c,Change::Animated{track,..} if reducible(track))))
    {
        return None;
    }
    let mut result = cue.clone();
    for track in result
        .tracks
        .values_mut()
        .filter(|t| t.keys.len() > 2 || t.has_channels())
    {
        simplify(track);
    }
    for change in result
        .layout
        .formatting
        .iter_mut()
        .flat_map(|b| &mut b.changes)
    {
        if let Change::Animated { track, .. } = change {
            simplify(track);
        }
    }
    Some(result)
}

fn inline_problem(track: &Track) -> Option<&'static str> {
    if track.has_channels() {
        return Some("independent channel timing");
    }
    for pair in track.keys.windows(2) {
        if interval(&pair[0], &pair[1]).is_none() {
            return Some("keys coincide at millisecond precision");
        }
        if power(&pair[0], &pair[1]).is_none() {
            return Some(if pair[0].curve.hold {
                "hold interpolation"
            } else {
                "custom interpolation"
            });
        }
    }
    None
}

pub(super) fn compile(project: &Project, cue: &Cue) -> Result<Animation, String> {
    use Property::*;
    if cue.ass_event.is_some() || !cue.layout.ass_overrides.is_empty() {
        return Err("source overrides".into());
    }
    if cue
        .shape
        .as_ref()
        .is_some_and(|s| s.geometry.keys.len() > 1)
    {
        return Err("animated drawing geometry".into());
    }
    for block in &cue.layout.formatting {
        for change in &block.changes {
            let problem = match change {
                Change::Animated { property, track } => {
                    inline_problem(track).map(|why| format!("{} ({why})", property.label()))
                }
                Change::ResetStyle(_) => Some("style reset".into()),
                Change::Graphic(shape) if shape.geometry.keys.len() > 1 => {
                    Some("animated drawing geometry".into())
                }
                Change::Mask(mask) if mask.geometry.keys.len() > 1 => {
                    Some("animated mask geometry".into())
                }
                _ => None,
            };
            if let Some(problem) = problem {
                return Err(format!("inline {problem} at offset {}", block.character));
            }
        }
    }
    let duration = cue.end - cue.start;
    let mut result = Animation::default();
    let mut movement = None;
    let mut clip = None;
    let mut targets = BTreeMap::<([u64; 2], u8, u8), Vec<Change>>::new();
    for (&property, track) in &cue.tracks {
        let reject = |why: &str| format!("{} ({why})", property.label());
        if track.has_channels() {
            return Err(reject("independent channel timing"));
        }
        if track.keys.len() < 2 {
            continue;
        }
        if property == Feather {
            return Err(reject("animated feather"));
        }
        if track.keys.iter().any(|key| {
            (key.at > duration + 1e-8
                && matches!(
                    property,
                    X | Y | ClipLeft | ClipTop | ClipRight | ClipBottom
                ))
                || matches!(key.value, Value::Scalar(v) if property.clamp(v) != v)
        }) {
            return Err(reject("key outside the cue or property range"));
        }
        for pair in track.keys.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            let times =
                || interval(a, b).ok_or_else(|| reject("keys coincide at millisecond precision"));
            let Some(exponent) = power(a, b) else {
                let first = quadratic_target(property, a, b).ok_or_else(|| {
                    reject(if a.curve.hold {
                        "hold interpolation"
                    } else {
                        "custom interpolation"
                    })
                })?;
                let times = times()?;
                for (order, value) in [(0, first), (1, b.value)] {
                    targets
                        .entry((times, 1, order))
                        .or_default()
                        .push(Change::Property { property, value });
                }
                continue;
            };
            if exponent != 1 && matches!(property, X | Y | Opacity) {
                return Err(reject("nonlinear interpolation"));
            }
            if a.value == b.value {
                continue;
            }
            let times = times()?;
            match property {
                X | Y => {
                    if automatic_placement(cue) {
                        return Err(reject("automatic placement"));
                    }
                    if let Some((prior, other)) = movement
                        && prior != times
                    {
                        return Err(reject(&format!(
                            "motion interval conflicts with {}",
                            Property::label(other)
                        )));
                    }
                    movement = Some((times, property));
                }
                Opacity => {}
                Width | OriginX | OriginY => return Err(reject("cannot be transformed in ASS")),
                ClipLeft | ClipTop | ClipRight | ClipBottom => {
                    if super::drawing::clip_inverse(cue).is_some() {
                        return Err(reject("vector mask overrides the rectangle"));
                    }
                    if let Some((prior, other)) = clip
                        && prior != (times, exponent)
                    {
                        return Err(reject(&format!(
                            "clip timing conflicts with {}",
                            Property::label(other)
                        )));
                    }
                    clip = Some(((times, exponent), property));
                }
                Outline
                    if cue.tracks.contains_key(&OutlineX) || cue.tracks.contains_key(&OutlineY) =>
                {
                    return Err(reject("conflicts with separate outline axes"));
                }
                _ => {
                    let mut target = b.value;
                    if matches!(
                        property,
                        FillOpacity | SecondaryOpacity | StrokeOpacity | ShadowOpacity
                    ) {
                        if cue
                            .tracks
                            .get(&Opacity)
                            .is_some_and(|track| track.keys.len() > 1)
                        {
                            return Err(reject("combined with animated opacity"));
                        }
                        target = Value::Scalar(target.scalar() * cue.sample(Opacity, cue.start));
                    }
                    targets
                        .entry((times, exponent, 0))
                        .or_default()
                        .push(Change::Property {
                            property,
                            value: target,
                        });
                }
            }
        }
        if property == Opacity {
            result.tags.push_str(
                &fade(track, duration).ok_or_else(|| reject("unsupported fade sequence"))?,
            );
            result.fade = true;
        }
    }
    if let Some(([a, b], _)) = movement {
        let canvas = project.canvas_size().map(f64::from);
        let [x, y] = cue.canvas_position(cue.start, canvas);
        let [u, v] = cue.canvas_position(cue.end, canvas);
        let code = if a == 0 && b == millis(duration) {
            format!(r"\move({x},{y},{u},{v})")
        } else {
            format!(r"\move({x},{y},{u},{v},{a},{b})")
        };
        result.position = Some(code);
    }
    if let Some((times, _)) = clip {
        let [width, height] = project.canvas_size().map(f64::from);
        let edge = |property, length: f64| (cue.sample(property, cue.end) * length).round();
        targets
            .entry((times.0, times.1, 0))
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
    for ((times, power, _), target) in targets {
        start_transform(&mut result.tags, times, power);
        for change in target {
            markup::write(&change, &mut result.tags);
        }
        result.tags.push(')');
    }
    Ok(result)
}

/// Cut only at changes of motion or rectangular clipping. Other linear
/// tracks keep their own interior keys, rebased to the new event clock.
pub(super) fn linear_segments(cue: &Cue) -> Option<Vec<f64>> {
    if cue.tracks.values().any(Track::has_channels)
        || cue.ass_event.is_some()
        || !cue.layout.ass_overrides.is_empty()
        || cue
            .tracks
            .get(&Property::Feather)
            .is_some_and(|t| t.keys.len() > 1)
        || cue.paths().any(|path| path.keys.len() > 1)
        || cue
            .layout
            .formatting
            .iter()
            .flat_map(|b| &b.changes)
            .any(|c| match c {
                Change::Animated { track, .. } => {
                    track.has_channels()
                        || track
                            .keys
                            .windows(2)
                            .any(|p| power(&p[0], &p[1]) != Some(1))
                }
                Change::Highlight { .. } | Change::ResetStyle(_) => true,
                _ => false,
            })
    {
        return None;
    }
    let mut cuts = vec![cue.start, cue.end];
    for (&property, track) in &cue.tracks {
        if track.keys.len() < 2 {
            continue;
        }
        if track
            .keys
            .windows(2)
            .any(|p| power(&p[0], &p[1]) != Some(1))
        {
            return None;
        }
        if matches!(property, Property::X | Property::Y) {
            if automatic_placement(cue) {
                return None;
            }
        } else if !Property::CLIP.contains(&property) {
            continue;
        }
        for key in &track.keys {
            let time = cue.start + key.at;
            if time > cue.start && time < cue.end {
                let rounded = (time * 100.).round() / 100.;
                if close(key.at * 100., (key.at * 100.).round()) {
                    cuts.push(time);
                } else if close(time, rounded) {
                    cuts.push(rounded);
                } else {
                    // Only the single centisecond containing the turn needs a chord.
                    cuts.extend([(time * 100.).floor() / 100., (time * 100.).ceil() / 100.]);
                }
            }
        }
    }
    // Round only at the ASS boundary. Keep the true endpoints for track
    // sampling, and never emit two segments in the same centisecond.
    let stamp = |t: f64| (t * 100.).round();
    cuts.retain(|&t| {
        t == cue.start || t == cue.end || (stamp(t) > stamp(cue.start) && stamp(t) < stamp(cue.end))
    });
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| stamp(*a) == stamp(*b));
    (cuts.len() > 2).then_some(cuts)
}

pub(super) fn rebase_segment(segment: &mut Cue, cue: &Cue, start: f64, end: f64) {
    segment.start = start;
    segment.end = end;
    let (a, b) = (start - cue.start, end - cue.start);
    for (property, track) in &mut segment.tracks {
        rebase_track(*property, track, &cue.tracks[property], a, b);
    }
    let changes = segment
        .layout
        .formatting
        .iter_mut()
        .flat_map(|b| &mut b.changes);
    let source = cue.layout.formatting.iter().flat_map(|b| &b.changes);
    for (change, original) in changes.zip(source) {
        if let (Change::Animated { property, track }, Change::Animated { track: source, .. }) =
            (change, original)
        {
            rebase_track(*property, track, source, a, b);
        }
    }
}

fn rebase_track(property: Property, track: &mut Track, source: &Track, a: f64, b: f64) {
    if source.keys.len() < 2 {
        return;
    }
    let first = source.sample(a);
    let last = source.sample(b);
    track.keys.clear();
    track.value = first;
    let mut push = |time, value| {
        track.set_key(time, value);
    };
    push(0., first);
    if !matches!(property, Property::X | Property::Y) && !Property::CLIP.contains(&property) {
        for key in source
            .keys
            .iter()
            .filter(|k| k.at > a + 1e-6 && k.at < b - 1e-6)
        {
            push(key.at - a, key.value);
        }
    }
    push(b - a, last);
    if property == Property::Opacity {
        if track.keys.len() > 2 && track.keys[1].value == first {
            track.keys.remove(0);
        }
        if track.keys.len() > 2 && track.keys[track.keys.len() - 2].value == last {
            track.keys.pop();
        }
    }
    if track.keys.iter().all(|key| key.value == first) {
        track.keys.clear();
    }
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
    fn a_turn_in_the_motion_path_uses_two_moves_instead_of_sampling_frames() -> anyhow::Result<()> {
        let mut p = Project::default();
        p.add(0., 2., "Turn");
        let cue = &mut p.cues[0];
        let x = cue.track_mut(Property::X);
        for (t, v) in [(0., 0.25), (1., 0.75), (2., 0.25)] {
            x.set_key(t, Value::Scalar(v));
        }
        let mut bytes = vec![];
        assert!(encode(&p, &mut bytes, false)?.is_empty());
        let ass = std::str::from_utf8(&bytes)?;
        assert_eq!(ass.matches("Dialogue:").count(), 2);
        assert_eq!(ass.matches(r"\move(").count(), 2);
        for start in [0.001, 1. / 24., 0.04] {
            p.cues[0].start = start;
            p.cues[0].end = start + 2.;
            bytes.clear();
            assert!(encode(&p, &mut bytes, false)?.is_empty());
            let text = std::str::from_utf8(&bytes)?;
            assert_eq!(text.matches(r"\move(").count(), 2);
            assert_eq!(text.matches("Dialogue:").count(), 2);
        }
        Ok(())
    }

    #[test]
    fn straight_ramps_and_turns_keep_compact_inline_animation() -> anyhow::Result<()> {
        let mut p = Project::default();
        p.add(0., 2., "ab");
        let cue = &mut p.cues[0];
        let x = cue.track_mut(Property::X);
        for (t, v) in [(0., 0.1), (1., 0.5), (2., 0.9)] {
            x.set_key(t, Value::Scalar(v));
        }
        let mut size = x.clone();
        for (i, key) in size.keys.iter_mut().enumerate() {
            key.value = Value::Scalar(10. + 10. * i as f64);
        }
        size.value = size.keys[0].value;
        cue.layout
            .formatting
            .push(crate::model::formatting::FormatChange {
                character: 1,
                changes: vec![Change::Animated {
                    property: Property::Size,
                    track: size,
                }],
            });
        for (end, count) in [(0.9, 1), (0.1, 2)] {
            p.cues[0].track_mut(Property::X).keys[2].value = Value::Scalar(end);
            let mut out = vec![];
            assert!(encode(&p, &mut out, false)?.is_empty());
            let text = String::from_utf8(out)?;
            for tag in [r"\move(", r"\t(", "Dialogue:"] {
                assert_eq!(text.matches(tag).count(), count, "{text}");
            }
            if count == 2 {
                assert!(text.contains(r"\fs20\t(0,1000,\fs30)"));
            }
            assert_eq!(p.cues[0].tracks[&Property::X].keys.len(), 3);
        }
        Ok(())
    }

    #[test]
    fn segments_rebase_fades_and_rectangles_with_position() -> anyhow::Result<()> {
        let mut p = Project::default();
        p.add(0., 2., "Curve");
        for (t, value) in [(0., 0.1), (1., 0.4), (2., 0.2)] {
            for property in [Property::X, Property::ClipLeft] {
                p.cues[0]
                    .track_mut(property)
                    .set_key(t, Value::Scalar(value));
            }
        }
        for (t, value) in [(0., 0.), (0.5, 1.), (1.5, 1.), (2., 0.)] {
            p.cues[0]
                .track_mut(Property::Opacity)
                .set_key(t, Value::Scalar(value));
        }
        let mut bytes = vec![];
        assert!(encode(&p, &mut bytes, false)?.is_empty());
        let ass = std::str::from_utf8(&bytes)?;
        assert_eq!(ass.matches("Dialogue:").count(), 2);
        assert!(ass.contains(r"\fad(500,0)") && ass.contains(r"\fad(0,500)"));
        assert_eq!(ass.matches(r"\t(0,1000,\clip(").count(), 2);
        Ok(())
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
    fn ass_import_keeps_cue_and_inline_keys_separate_through_native_storage() -> anyhow::Result<()>
    {
        let source = r"[Script Info]
PlayResX: 640
PlayResY: 360
[Events]
Dialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,{\move(70,80,170,180)\fs30\t(0,2010,2,\fs60)\fad(200,300)}é{\fs20\t(0,2000,\fs40)}BC
";
        let (raw, warnings) = decode(source)?;
        let (project, warnings) = crate::formats::for_editing(raw, warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        let cue = &project.cues[0];
        assert_eq!(cue.tracks[&Property::Size].keys.len(), 2);
        assert_eq!(cue.tracks[&Property::Opacity].keys.len(), 4);
        assert!((cue.sample(Property::Size, 2.005) - 37.5).abs() < 0.001);
        assert!((cue.sample(Property::Opacity, 1.1) - 0.5).abs() < 0.001);
        assert!((cue.canvas_position(2.0, [640.0, 360.0])[0] - 120.0).abs() < 0.001);
        assert_eq!(cue.layout.formatting[0].character, 1);
        let size = crate::model::inline::Run::at(cue, "é".len(), &project.styles)
            .value(Property::Size, 2.0);
        assert!((size.scalar() - 30.0).abs() < 0.001);
        let snapshot = crate::libass::snapshot(&project, 2.0);
        assert!(matches!(snapshot.cues[0].layout.formatting[0].changes[0],
            Change::Property{property:Property::Size,value:Value::Scalar(size)} if (size-30.0).abs()<0.001));
        let path = tempfile::Builder::new()
            .suffix(".ether")
            .tempfile()?
            .into_temp_path();
        crate::formats::write(&project, &path)?;
        let (reopened, _) = crate::formats::read(&path)?;
        let mut output = Vec::new();
        assert!(encode(&reopened, &mut output, false)?.is_empty());
        let text = std::str::from_utf8(&output)?;
        assert_eq!(text.matches("Dialogue:").count(), 1);
        assert!(text.contains(r"\t(0,2010,2,\fs60)"), "{text}");
        assert!(text.contains(r"é{\fs20\t(0,2000,\fs40)}BC"), "{text}");
        assert!(text.contains(r"\fad(200,300)"));
        Ok(())
    }

    #[test]
    fn opacity_envelope_and_clip_compile_and_import_as_tracks() -> anyhow::Result<()> {
        let mut project = Project {
            width: 640,
            height: 360,
            ..Project::default()
        };
        project.add(0.0, 2.0, "Clip");
        let cue = &mut project.cues[0];
        for (t, v) in [(0.2, 0.2), (0.5, 0.8), (1.5, 0.8), (1.9, 0.4)] {
            cue.track_mut(Property::Opacity)
                .set_key(t, Value::Scalar(v));
        }
        cue.key_property(Property::ClipRight, 0.);
        cue.set_value(Property::ClipRight, 0.0, 0.25);
        cue.set_value(Property::ClipRight, 2.0, 0.75);
        let mut output = Vec::new();
        assert!(encode(&project, &mut output, false)?.is_empty());
        let text = std::str::from_utf8(&output)?;
        assert!(text.contains(r"\fade(204,51,153,200,500,1500,1900)"));
        assert!(text.contains(r"\t(0,2000,\clip(0,0,480,360))"));
        let (raw, warnings) = decode(text)?;
        let (restored, warnings) = crate::formats::for_editing(raw, warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        for property in [Property::Opacity, Property::ClipRight] {
            for at in [0.0, 0.35, 1.0, 1.7, 2.0] {
                assert!(
                    (restored.cues[0].sample(property, at) - project.cues[0].sample(property, at))
                        .abs()
                        < 0.00001
                );
            }
        }
        Ok(())
    }

    #[test]
    fn custom_curves_and_independent_position_intervals_keep_frame_sampling() {
        let mut project = animated();
        project.cues[0].track_mut(Property::Y).keys[0].at = 0.5;
        assert!(compile(&project, &project.cues[0]).is_err());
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
    fn transition_segments_include_size_and_color_targets() {
        let mut project = Project::default();
        project.add(0.0, 2.0, "Color");
        let cue = &mut project.cues[0];
        let size = cue.track_mut(Property::Size);
        for (at, v) in [(0.0, 25.0), (1.0, 35.0), (2.0, 25.0)] {
            size.set_key(at, Value::Scalar(v));
        }
        cue.key_property(Property::FillColor, cue.start);
        cue.set(Property::FillColor, 1.0, Value::Rgb([255.0, 0.0, 0.0]));
        let animation = compile(&project, &project.cues[0]).unwrap();
        assert_eq!(
            animation.tags,
            r"\t(0,1000,\fs35\1c&H0000FF&)\t(1000,2000,\fs25)"
        );
    }

    fn native(body: &str) -> anyhow::Result<Project> {
        let (raw, warnings) = decode(&format!(
            "[Script Info]\nPlayResX: 640\nPlayResY: 360\n[Events]\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,{body}"
        ))?;
        let (project, warnings) = crate::formats::for_editing(raw, warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        project.validate()?;
        Ok(project)
    }

    #[test]
    fn later_transform_blends_the_moving_source() -> anyhow::Result<()> {
        let p = native(r"{\fs30\t(0,2000,\fs70)\t(1000,2000,\fs20)}X")?;
        let cue = &p.cues[0];
        let tags = compile(&p, cue).unwrap().tags;
        assert_eq!(
            tags,
            r"\t(0,1000,\fs50)\t(1000,2000,\fs70)\t(1000,2000,\fs20)"
        );
        for (t, expected) in [(0., 30.), (0.5, 40.), (1., 50.), (1.5, 40.), (2., 20.)] {
            assert!((cue.sample(Property::Size, t) - expected).abs() < 1e-5);
        }
        Ok(())
    }

    #[test]
    fn channel_alpha_replaces_global_alpha_before_fading() -> anyhow::Result<()> {
        let p = native(r"{\b400\fad(200,200)\alpha&H80&\1a&H00&}X")?;
        let cue = &p.cues[0];
        assert!(!cue.bold);
        assert!(close(cue.sample(Property::Opacity, 1.), 1.));
        assert!(close(cue.sample(Property::FillOpacity, 1.), 1.));
        assert!(close(cue.sample(Property::StrokeOpacity, 1.), 127. / 255.));
        Ok(())
    }

    #[test]
    fn inline_clip_is_compiled_as_a_single_rectangle() -> anyhow::Result<()> {
        let project = native(r"A{\t(0,1000,\clip(10,20,600,300))}B")?;
        let ass = crate::formats::ass_source(&project)?.text;
        assert!(ass.contains(r"\t(0,1000,\clip(10,20,600,300))"), "{ass}");
        assert!(!ass.contains(",)"));
        Ok(())
    }

    #[test]
    fn fade_multiplies_alpha_in_either_order() -> anyhow::Result<()> {
        let a = native(r"{\fad(200,200)\alpha&H80&}Text")?;
        let b = native(r"{\alpha&H80&\fad(200,200)}Text")?;
        assert_eq!(a, b);
        assert_eq!(a.cues[0].sample(Property::Opacity, 0.0), 0.0);
        assert!(close(
            a.cues[0].sample(Property::Opacity, 1.0),
            127.0 / 255.0
        ));
        Ok(())
    }

    #[test]
    fn sampled_frames_share_static_spans_and_keep_word_time() -> anyhow::Result<()> {
        let mut project = native(r"{\pos(10,20)}AB")?;
        project.fps = 10.0;
        let x = project.cues[0].track_mut(Property::X);
        x.set_key(0.5, Value::Scalar(0.2));
        x.set_key(0.7, Value::Scalar(0.7));
        x.keys[0].curve.tangents = Some([0.0, 0.0]);
        let text = crate::formats::ass_source(&project)?.text;
        assert_eq!(text.matches("Dialogue:").count(), 3);
        assert!(text.contains("00:00:00.70,00:00:02.00"));
        project.cues[0].layout.formatting = native(r"{\kf100}A{\kf100}B")?
            .cues
            .remove(0)
            .layout
            .formatting;
        let text = crate::formats::ass_source(&project)?.text;
        assert!(text.contains(r"{\kt-50\kf100}A{\kf100}B"));
        Ok(())
    }
}
