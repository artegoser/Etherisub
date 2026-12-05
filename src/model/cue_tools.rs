use anyhow::{Context, Result, ensure};
use unicode_segmentation::UnicodeSegmentation;

use super::{Bezier, Cue, Keyframe, Project, Property, Track, Value};

pub const READING_TARGET: f64 = 17.0;
pub const READING_LIMIT: f64 = 20.0;

pub fn character_count(text: &str) -> usize {
    text.graphemes(true)
        .filter(|cell| {
            cell.chars()
                .any(|ch| !ch.is_whitespace() && !ch.is_control())
        })
        .count()
}

fn phrase_break(text: &str, total: usize) -> Option<usize> {
    let mut seen = 0;
    let mut previous = None;
    let mut best = None;
    for (index, part) in text.split_word_bound_indices() {
        if seen > 0
            && seen < total
            && part.starts_with(char::is_alphanumeric)
            && let Some(last) = previous
        {
            let balance = (seen as f64 / total as f64 - 0.5).abs();
            let preference = match last {
                '.' | '!' | '?' | '…' | '。' | '！' | '？' => 0.20,
                ',' | ';' | ':' | '—' | '，' | '、' => 0.12,
                _ => 0.0,
            };
            let score = balance - preference;
            if best.is_none_or(|(best, _)| score < best) {
                best = Some((score, index));
            }
        }
        seen += character_count(part);
        if let Some(tail) = part.trim_end().chars().next_back() {
            previous = Some(tail);
        }
    }
    best.map(|(_, at)| at)
}

impl Project {
    pub fn split_point<'a>(&self, cue: &'a Cue, at: usize) -> Result<(f64, &'a str, &'a str)> {
        ensure!(
            cue.shape.is_none() && crate::formats::ass::drawing::spans(cue).next().is_none(),
            "Choose a text cue to split"
        );
        ensure!(
            cue.text
                .grapheme_indices(true)
                .any(|(index, _)| index == at),
            "Invalid split position"
        );
        let first = cue.text[..at].trim_end();
        let rest = cue.text[at..].trim_start();
        let first_count = character_count(first);
        let rest_count = character_count(rest);
        ensure!(
            first_count > 0 && rest_count > 0,
            "Place the split between visible text"
        );
        let fraction = first_count as f64 / (first_count + rest_count) as f64;
        let desired = cue.start + (cue.end - cue.start) * fraction;
        let time = if self.frames.starts().is_empty() {
            let frame = 1.0 / self.fps;
            let earliest = ((cue.start + frame) * self.fps - 1e-7).ceil() / self.fps;
            let latest = ((cue.end - frame) * self.fps + 1e-7).floor() / self.fps;
            ensure!(
                earliest <= latest,
                "The cue needs at least one frame on each side of the split"
            );
            self.snap(desired).clamp(earliest, latest)
        } else {
            self.snap_between(
                desired,
                self.frame(cue.start).saturating_add(1),
                self.frame(cue.end).saturating_sub(1),
            )
            .context("The cue needs at least one frame on each side of the split")?
        };
        Ok((time, first, rest))
    }

    pub fn split_cue(&mut self, id: u64, caret: Option<usize>) -> Result<u64> {
        let index = self
            .cues
            .iter()
            .position(|cue| cue.id == id)
            .context("Cue disappeared")?;
        let cue = &self.cues[index];
        let at = caret
            .or_else(|| phrase_break(&cue.text, character_count(&cue.text)))
            .context("This cue has no word boundary to split at")?;
        let (time, first, rest) = self.split_point(cue, at)?;

        let mut left = cue.clone();
        let mut right = cue.clone();
        right.id = self.cues.iter().map(|cue| cue.id).max().unwrap_or(0) + 1;
        ensure!(right.id < u64::MAX, "No free cue ID");
        left.end = time;
        right.start = time;
        left.text = first.to_owned();
        right.text = rest.to_owned();
        let left_end = first.chars().count();
        let right_start = cue.text[..cue.text.len() - rest.len()].chars().count();
        left.layout
            .ass_overrides
            .retain(|tag| tag.character <= left_end);
        for tag in &mut right.layout.ass_overrides {
            tag.character = tag.character.saturating_sub(right_start);
        }
        left.layout
            .formatting
            .retain(|block| block.character <= left_end);
        for block in &mut right.layout.formatting {
            block.character = block.character.saturating_sub(right_start);
        }
        left.layout.soft_breaks.retain(|&at| at < left_end);
        right.layout.soft_breaks = right
            .layout
            .soft_breaks
            .into_iter()
            .filter_map(|at| at.checked_sub(right_start))
            .collect();
        for (&property, track) in &cue.tracks {
            let (a, b) = split_track(track, time - cue.start, property)?;
            left.tracks.insert(property, a);
            right.tracks.insert(property, b);
        }
        if let Some(placement) = &cue.original_placement {
            for (&property, track) in &placement.tracks {
                let (a, b) = split_track(track, time - cue.start, property)?;
                left.original_placement
                    .as_mut()
                    .unwrap()
                    .tracks
                    .insert(property, a);
                right
                    .original_placement
                    .as_mut()
                    .unwrap()
                    .tracks
                    .insert(property, b);
            }
        }
        let new_id = right.id;
        self.cues[index] = left;
        self.cues.push(right);
        Ok(new_id)
    }
}

fn split_track(track: &Track, at: f64, property: Property) -> Result<(Track, Track)> {
    let index = track.keys.partition_point(|key| key.at < at);
    let mut left = track.clone();
    let mut right = track.clone();
    left.keys.truncate(index);
    right.keys.drain(..index);
    match (left.keys.last_mut(), right.keys.first()) {
        (Some(_), Some(b)) if b.at == at => left.keys.push(b.clone()),
        (Some(a), Some(b)) => {
            let x = (at - a.at) / (b.at - a.at);
            let (before, value, after) = split_curve(a, b, x);
            ensure!(
                property.valid(value),
                "The split falls inside an out-of-range color animation"
            );
            a.curve = before;
            left.keys.push(Keyframe {
                at,
                value,
                curve: Bezier::default(),
            });
            right.keys.insert(
                0,
                Keyframe {
                    at,
                    value,
                    curve: after,
                },
            );
        }
        (None, Some(b)) => left.value = b.value,
        (Some(a), None) => right.value = a.value,
        (None, None) => {}
    }
    for key in &mut right.keys {
        key.at -= at;
    }
    Ok((left, right))
}

fn split_curve(a: &Keyframe, b: &Keyframe, x: f64) -> (Bezier, Value, Bezier) {
    let scalar = matches!(a.value, Value::Scalar(_));
    let (start, end, controls) = if scalar {
        let (start, end) = (a.value.scalar(), b.value.scalar());
        (start, end, a.curve.control_values(start, end))
    } else {
        (0.0, 1.0, [a.curve.out[1], a.curve.incoming[1]])
    };
    let t = a.curve.parameter(x);
    let mix = |p: [f64; 2], q: [f64; 2]| std::array::from_fn(|i| p[i] + (q[i] - p[i]) * t);
    let p0 = [0.0, start];
    let p1 = [a.curve.out[0], controls[0]];
    let p2 = [a.curve.incoming[0], controls[1]];
    let p3 = [1.0, end];
    let q0 = mix(p0, p1);
    let q1 = mix(p1, p2);
    let q2 = mix(p2, p3);
    let r0 = mix(q0, q1);
    let r1 = mix(q1, q2);
    let cut = mix(r0, r1);
    let curve = |start: [f64; 2], end: [f64; 2], out: [f64; 2], incoming: [f64; 2]| {
        let width = end[0] - start[0];
        let mut curve = Bezier::default();
        curve.set_handle(true, [1.0, curve.incoming[1]]);
        let y = |point: [f64; 2], fallback| {
            let height = end[1] - start[1];
            if !scalar && height.abs() > 1e-10 {
                (point[1] - start[1]) / height
            } else {
                fallback
            }
        };
        curve.set_handle(false, [(out[0] - start[0]) / width, y(out, curve.out[1])]);
        curve.set_handle(
            true,
            [(incoming[0] - start[0]) / width, y(incoming, 2.0 / 3.0)],
        );
        if scalar {
            curve.tangents = Some([out[1] - start[1], incoming[1] - end[1]]);
        }
        curve
    };
    let value = if scalar {
        Value::Scalar(cut[1])
    } else {
        a.value.interpolate(b.value, cut[1])
    };
    (curve(p0, cut, q0, r0), value, curve(cut, p3, r1, q2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_at_a_phrase_and_preserves_absolute_animation_time() -> Result<()> {
        assert_eq!(character_count("А\u{301} б 👩‍💻\n!"), 4);
        let mut project = Project::default();
        let id = project.add(2.0, 6.0, "First phrase. A much longer sentence follows.");
        let cue = &mut project.cues[0];
        let track = cue.track_mut(Property::Opacity);
        track.set_key(0.0, Value::Scalar(0.2));
        track.set_key(4.0, Value::Scalar(0.8));
        track.keys[0].curve.out = [0.1, 0.85];
        let original = cue.clone();
        let second = project.split_cue(id, None)?;
        project.validate()?;
        let [left, right] = project.cues.as_slice() else {
            panic!("expected two cues")
        };
        assert_eq!(left.text, "First phrase.");
        assert_eq!(right.text, "A much longer sentence follows.");
        assert_eq!(
            (left.start, left.end, right.start, right.end),
            (2.0, left.end, left.end, 6.0)
        );
        assert_eq!(right.id, second);
        for frame in 48..144 {
            let at = f64::from(frame) / 24.0;
            let split = if left.contains(at) { left } else { right };
            assert!(
                (split.sample(Property::Opacity, at) - original.sample(Property::Opacity, at))
                    .abs()
                    < 1e-6
            );
        }
        Ok(())
    }

    #[test]
    fn impossible_split_leaves_the_cue_intact() {
        let mut project = Project::default();
        let id = project.add(1.0, 1.02, "Too short");
        let before = project.cues.clone();
        assert!(project.split_cue(id, None).is_err());
        assert_eq!(project.cues, before);
    }

    #[test]
    fn precise_split_uses_graphemes_and_equalizes_reading_speed() -> Result<()> {
        let mut project = Project::default();
        let id = project.add(1.0, 7.0, "а👩‍💻бвгд");
        assert!(project.split_cue(id, Some("а👩".len())).is_err());
        project.split_cue(id, Some("а👩‍💻".len()))?;
        assert_eq!(project.cues[0].text, "а👩‍💻");
        assert_eq!(project.cues[1].text, "бвгд");
        assert_eq!(project.cues[0].end, 3.0);
        assert_eq!(project.cues[1].start, 3.0);
        Ok(())
    }
}
