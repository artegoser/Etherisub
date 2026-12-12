use super::channels::Composite;
use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};
use unicode_segmentation::UnicodeSegmentation;

use super::formatting::{Change, FormatChange};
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
    pub fn merge_cues(&mut self, ids: &BTreeSet<u64>) -> Result<u64> {
        let mut cues: Vec<_> = self
            .cues
            .iter()
            .filter(|cue| ids.contains(&cue.id))
            .collect();
        ensure!(cues.len() >= 2, "Select at least two cues to merge");
        ensure!(
            cues.iter()
                .all(|cue| !crate::formats::ass::drawing::is_drawing(cue)),
            "Choose text cues to merge"
        );
        cues.sort_unstable_by(|a, b| a.start.total_cmp(&b.start).then(a.id.cmp(&b.id)));
        let first = cues[0];
        let mut merged = first.clone();
        merged.end = cues.iter().map(|cue| cue.end).fold(first.end, f64::max);
        ensure!(
            self.cues.iter().all(|cue| {
                ids.contains(&cue.id)
                    || cue.layer != first.layer
                    || cue.end <= merged.start
                    || cue.start >= merged.end
            }),
            "The merged cue would overlap an unselected clip on {}",
            self.layer_label(first.layer)
        );
        for cue in cues.into_iter().skip(1) {
            append_styled_text(&mut merged, cue);
        }
        merged.ass_event = None;
        self.validate_cue(&merged)
            .context("Cannot merge these cues")?;
        let id = merged.id;
        self.cues
            .retain(|cue| cue.id == id || !ids.contains(&cue.id));
        *self.cues.iter_mut().find(|cue| cue.id == id).unwrap() = merged;
        Ok(id)
    }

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
        right.layout.formatting.retain_mut(|block| {
            if block.character < right_start {
                block
                    .changes
                    .retain(|c| !matches!(c, Change::Highlight { .. } | Change::Graphic(_)));
            }
            !block.changes.is_empty()
        });
        for block in &mut right.layout.formatting {
            block.character = block.character.saturating_sub(right_start);
        }
        for (part, right_side) in [(&mut left, false), (&mut right, true)] {
            for change in part
                .layout
                .formatting
                .iter_mut()
                .flat_map(|block| &mut block.changes)
            {
                if let Change::Highlight { start, end, .. } = change
                    && right_side
                {
                    *start = (*start - (time - cue.start)).max(0.0);
                    *end = (*end - (time - cue.start)).max(*start);
                }
                if let Some(path) = change.path_mut() {
                    path.trim_at(time - cue.start, right_side);
                }
                if let Change::Animated { property, track } = change {
                    let (a, b) = split_track(track, time - cue.start, *property)?;
                    *track = if right_side { b } else { a };
                }
            }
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
        left.clean_word_boundaries();
        right.clean_word_boundaries();
        self.validate_cue(&left)?;
        self.validate_cue(&right)?;
        let new_id = right.id;
        self.cues[index] = left;
        self.cues.push(right);
        Ok(new_id)
    }
}

fn append_styled_text(merged: &mut Cue, cue: &Cue) {
    let start = merged.text.chars().count() + 1;
    let offset = cue.start - merged.start;
    merged.text.push('\n');
    merged.text.push_str(&cue.text);
    merged
        .layout
        .soft_breaks
        .extend(cue.layout.soft_breaks.iter().map(|at| start + at));

    let appearance = line_appearance(cue, offset);
    let mut leading = vec![Change::ResetStyle(None)];
    leading.extend(appearance.iter().cloned());
    merged.layout.formatting.push(FormatChange {
        character: start,
        changes: leading,
    });
    for block in &cue.layout.formatting {
        let changes: Vec<_> = block
            .changes
            .iter()
            .flat_map(|change| merge_text_change(change, &appearance, offset))
            .collect();
        if !changes.is_empty() {
            merged.layout.formatting.push(FormatChange {
                character: start + block.character,
                changes,
            });
        }
    }
}

pub(super) fn line_appearance(cue: &Cue, offset: f64) -> Vec<Change> {
    use Property::*;

    let mut changes = vec![
        Change::Font(if cue.font.is_empty() {
            "sans-serif".into()
        } else {
            cue.font.clone()
        }),
        Change::FontWeight(if cue.bold { 700 } else { 400 }),
        Change::Italic(cue.italic),
        Change::Underline(cue.underline),
        Change::Strikethrough(cue.strike),
    ];
    // The alpha tags are per channel. Compose the cue-wide multiplier into
    // each channel before writing the merged line's base style.
    let animated_opacity = cue
        .tracks
        .get(&Opacity)
        .filter(|track| !track.keys.is_empty());
    let opacity = if animated_opacity.is_some() {
        1.0
    } else {
        cue.sample(Opacity, cue.start)
    };
    changes.extend(
        [
            Size,
            ScaleX,
            ScaleY,
            Spacing,
            RotationX,
            RotationY,
            RotationZ,
            ShearX,
            ShearY,
            Outline,
            OutlineX,
            OutlineY,
            ShadowX,
            ShadowY,
            Blur,
            EdgeBlur,
            FillColor,
            SecondaryColor,
            StrokeColor,
            ShadowColor,
            FillOpacity,
            SecondaryOpacity,
            StrokeOpacity,
            ShadowOpacity,
        ]
        .into_iter()
        .map(|property| {
            if let Some(track) = cue
                .tracks
                .get(&property)
                .filter(|track| !track.keys.is_empty())
            {
                let mut track = track.clone();
                for key in &mut track.keys {
                    key.shift_components(offset);
                    key.at += offset;
                }
                if matches!(
                    property,
                    FillOpacity | SecondaryOpacity | StrokeOpacity | ShadowOpacity
                ) {
                    track.scale(opacity);
                }
                return Change::Animated { property, track };
            }
            let value = if property.is_color() {
                cue.value(property, cue.start)
            } else {
                let sample = cue.sample(property, cue.start);
                Value::Scalar(match property {
                    FillOpacity | SecondaryOpacity | StrokeOpacity | ShadowOpacity => {
                        sample * opacity
                    }
                    _ => sample,
                })
            };
            Change::Property { property, value }
        }),
    );
    if let Some(track) = animated_opacity {
        for change in &mut changes {
            if let Change::Property { property, value } = change
                && matches!(
                    *property,
                    FillOpacity | SecondaryOpacity | StrokeOpacity | ShadowOpacity
                )
            {
                let mut track = track.clone();
                track.scale(value.scalar());
                for key in &mut track.keys {
                    key.shift_components(offset);
                    key.at += offset;
                }
                *change = Change::Animated {
                    property: *property,
                    track,
                };
            }
        }
    }
    changes
}

fn merge_text_change(change: &Change, appearance: &[Change], offset: f64) -> Vec<Change> {
    use Change::*;

    let is_line_property = |property| {
        property == super::Property::Opacity || appearance.iter().any(|change| {
            matches!(change, Property { property: style_property, .. } | Animated { property: style_property, .. } if *style_property == property)
        })
    };
    match change {
        ResetStyle(None) => std::iter::once(change.clone())
            .chain(appearance.iter().cloned())
            .collect(),
        ResetProperty(property) => appearance
            .iter()
            .filter(|change| {
                matches!(change, Property { property: base, .. } | Animated { property: base, .. } if base == property
                || (*property == super::Property::Opacity && matches!(base,
                    super::Property::FillOpacity | super::Property::SecondaryOpacity
                        | super::Property::StrokeOpacity | super::Property::ShadowOpacity)))
            })
            .cloned()
            .collect(),
        Font(font) if font.is_empty() => appearance.iter().take(1).cloned().collect(),
        Animated { property, track } if is_line_property(*property) => {
            let mut track = track.clone();
            for key in &mut track.keys {
                key.shift_components(offset); key.at += offset;
            }
            vec![Animated {
                property: *property,
                track,
            }]
        }
        Graphic(shape) => {
            let mut shape = shape.clone();
            for key in std::sync::Arc::make_mut(&mut shape.keys) { key.shift_components(offset); key.at += offset; }
            vec![Graphic(shape)]
        }
        Highlight { mode, start, end } => vec![Highlight {
            mode: *mode,
            start: start + offset,
            end: end + offset,
        }],
        Property { property, .. } if is_line_property(*property) => vec![change.clone()],
        Font(_) | FontWeight(_) | Italic(_) | Underline(_) | Strikethrough(_)
        | ResetStyle(Some(_)) => vec![change.clone()],
        _ => Vec::new(),
    }
}

pub(crate) fn split_track(track: &Track, at: f64, property: Property) -> Result<(Track, Track)> {
    let mut common;
    let track = if track.has_channels() {
        common = track.clone();
        common.synchronize_channels(at);
        &common
    } else {
        track
    };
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
                channels: vec![],
                at,
                value,
                curve: Bezier::default(),
            });
            right.keys.insert(
                0,
                Keyframe {
                    channels: vec![],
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
        key.shift_components(-at);
        key.at -= at;
    }
    Ok((left, right))
}

impl Track {
    /// Insert a key without changing the interpolated motion on either side.
    pub(crate) fn insert_sample(&mut self, time: f64) -> usize {
        if let Some(i) = self.key_at(time) {
            return i;
        }
        if self.has_channels() {
            self.synchronize_channels(time);
            return self.key_at(time).unwrap();
        }
        let index = self.keys.partition_point(|k| k.at < time);
        if index == 0 || index == self.keys.len() {
            return self.set_key(time, self.sample(time));
        }
        let left = &self.keys[index - 1];
        let right = &self.keys[index];
        let (before, value, after) =
            split_curve(left, right, (time - left.at) / (right.at - left.at));
        self.keys[index - 1].curve = before;
        self.keys.insert(
            index,
            Keyframe {
                channels: vec![],
                at: time,
                value,
                curve: after,
            },
        );
        index
    }
}

fn split_curve(a: &Keyframe, b: &Keyframe, x: f64) -> (Bezier, Value, Bezier) {
    if a.curve.is_linear_default() {
        return (a.curve, a.value.interpolate(b.value, x), a.curve);
    }
    if a.curve.hold {
        return (a.curve, a.value, a.curve);
    }
    let scalar = matches!(a.value, Value::Scalar(_));
    let (start, end, controls) = if scalar {
        let (start, end) = (a.value.scalar(), b.value.scalar());
        (start, end, a.curve.control_values(start, end))
    } else {
        (0.0, 1.0, [a.curve.out[1], a.curve.incoming[1]])
    };
    let (before, y, after) = subdivide(a.curve, x, start, end, controls, scalar);
    let value = if scalar {
        Value::Scalar(y)
    } else {
        a.value.interpolate(b.value, y)
    };
    (before, value, after)
}

pub(super) fn split_easing(curve: Bezier, x: f64) -> (Bezier, Bezier) {
    if curve.hold || curve.is_linear_default() {
        return (curve, curve);
    }
    let (a, _, b) = subdivide(curve, x, 0., 1., [curve.out[1], curve.incoming[1]], false);
    (a, b)
}

fn subdivide(
    curve: Bezier,
    x: f64,
    start: f64,
    end: f64,
    controls: [f64; 2],
    scalar: bool,
) -> (Bezier, f64, Bezier) {
    let t = curve.parameter(x);
    let mix = |p: [f64; 2], q: [f64; 2]| std::array::from_fn(|i| p[i] + (q[i] - p[i]) * t);
    let p0 = [0.0, start];
    let p1 = [curve.out[0], controls[0]];
    let p2 = [curve.incoming[0], controls[1]];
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
    (curve(p0, cut, q0, r0), cut[1], curve(cut, p3, r1, q2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_karaoke_cannot_leave_an_unsavable_merge() {
        let mut project = Project::default();
        for i in 0..2 {
            project.add(i as f64, 2. + i as f64, "word");
            project.cues[i].layout.formatting.push(FormatChange {
                character: 0,
                changes: vec![Change::Highlight {
                    mode: super::super::formatting::Highlight::Sweep,
                    start: 0.,
                    end: 2.,
                }],
            });
        }
        let before = project.clone();
        assert!(project.merge_cues(&[1, 2].into()).is_err());
        assert_eq!(project, before);
        project.cues[0].replace_text("");
        assert!(!project.cues[0].has_karaoke());
    }

    #[test]
    fn merges_in_time_order_with_independent_line_styles_and_offsets() -> Result<()> {
        use crate::formats::{self, Format};

        let mut project = Project::default();
        let later = project.add(3.0, 5.0, "界A\nB");
        let earlier = project.add(1.0, 2.0, "é");
        let cue = &mut project.cues[0];
        cue.font = "Serif".into();
        cue.italic = true;
        cue.set_value(Property::Size, 3.0, 69.0);
        cue.set(Property::FillColor, 3.0, Value::Rgb([0.0, 255.0, 0.0]));
        cue.layout.soft_breaks.insert(2);
        cue.layout.formatting.push(FormatChange {
            character: 1,
            changes: vec![
                Change::ResetStyle(None),
                Change::Animated {
                    property: Property::Size,
                    track: {
                        let mut track = cue.tracks[&Property::Size].clone();
                        track.set_key(0.0, Value::Scalar(69.0));
                        track.set_key(2.0, Value::Scalar(72.0));
                        track
                    },
                },
            ],
        });
        project.cues[1].bold = true;
        project.cues[1].set(Property::FillColor, 1.0, Value::Rgb([255.0, 0.0, 0.0]));

        assert_eq!(
            project.merge_cues(&BTreeSet::from([later, earlier]))?,
            earlier
        );
        let cue = &project.cues[0];
        assert_eq!(project.cues.len(), 1);
        assert_eq!(
            (cue.start, cue.end, cue.text.as_str()),
            (1.0, 5.0, "é\n界A\nB")
        );
        assert_eq!(cue.layout.soft_breaks, BTreeSet::from([4]));
        assert!(cue.bold);
        let next_line = &cue.layout.formatting[0];
        assert_eq!(next_line.character, 2);
        assert!(next_line.changes.contains(&Change::Font("Serif".into())));
        assert!(next_line.changes.contains(&Change::FontWeight(400)));
        assert!(next_line.changes.contains(&Change::Italic(true)));
        assert!(next_line.changes.contains(&Change::Property {
            property: Property::FillColor,
            value: Value::Rgb([0.0, 255.0, 0.0]),
        }));
        let reset = &cue.layout.formatting[1];
        assert_eq!(reset.character, 3);
        assert!(reset.changes.contains(&Change::Font("Serif".into())));
        assert!(reset.changes.iter().any(|change| matches!(
            change,
            Change::Animated {track,..} if track.keys[0].at == 2.0 && track.keys[1].at == 4.0
        )));

        let path = tempfile::Builder::new()
            .suffix(".eths")
            .tempfile()?
            .into_temp_path();
        formats::write(&project, &path)?;
        let (saved, _) = formats::read(&path)?;
        assert_eq!(saved.cues[0].text, cue.text);
        assert_eq!(saved.cues[0].layout.soft_breaks, cue.layout.soft_breaks);
        let mut ass = Vec::new();
        formats::encode(&saved, Format::Ass, &mut ass)?;
        let ass = String::from_utf8(ass)?;
        assert!(ass.contains(r"\1c&H0000FF&"));
        assert!(ass.contains(r"\fnSerif\b0\i1"));
        assert!(ass.contains(r"\1c&H00FF00&"));
        assert!(ass.contains(r"\t(2000,4000,\fs72)"));
        if let Ok(mut renderer) = crate::libass::Renderer::new(&[]) {
            renderer.render(&saved, 1.5, (640, 360))?;
            let pixels = &renderer
                .overlay()
                .context("No text rendered after merging")?
                .bgra;
            let (pixels, _) = pixels.as_chunks::<4>();
            assert!(pixels.iter().any(|p| p[2] > 180 && p[1] < 40));
            assert!(pixels.iter().any(|p| p[1] > 180 && p[2] < 40));
        }
        Ok(())
    }

    #[test]
    fn merging_retains_key_times_and_values_in_the_second_line() -> Result<()> {
        let mut project = Project::default();
        let a = project.add(1.0, 2.0, "First");
        let b = project.add(3.0, 5.0, "Second");
        let size = project.cues[1].track_mut(Property::Size);
        size.set_key(0.0, Value::Scalar(42.0));
        size.set_key(2.0, Value::Scalar(64.0));
        project.merge_cues(&BTreeSet::from([a, b]))?;
        project.validate()?;
        assert!(project.cues[0].layout.formatting[0].changes.iter().any(|change| matches!(change,Change::Animated{property:Property::Size,track} if track.keys[0].at==2.0 && track.keys[1].at==4.0)));
        Ok(())
    }

    #[test]
    fn merging_across_an_unselected_clip_is_atomic() {
        let mut project = Project::default();
        let first = project.add(1.0, 2.0, "First");
        project.add(2.0, 3.0, "Between");
        let last = project.add(3.0, 4.0, "Last");
        let original = project.clone();
        assert!(project.merge_cues(&BTreeSet::from([first, last])).is_err());
        assert_eq!(project, original);
    }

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
