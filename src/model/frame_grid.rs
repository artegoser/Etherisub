use std::sync::Arc;

use super::{Cue, formatting::Change};

const EPSILON: f64 = 0.000_001;

/// Decoded frame starts followed by the end boundary of the last frame.
#[derive(Clone, Debug, Default)]
pub(crate) struct FrameGrid(Arc<[f64]>);

impl PartialEq for FrameGrid {
    fn eq(&self, _: &Self) -> bool {
        // The index is runtime media information, outside project history and storage.
        true
    }
}

impl FrameGrid {
    pub fn new(mut starts: Vec<f64>, end: f64, fps: f64) -> Self {
        starts.retain(|time| time.is_finite() && *time >= 0.0);
        starts.sort_unstable_by(f64::total_cmp);
        starts.dedup_by(|a, b| (*a - *b).abs() <= EPSILON);
        if let Some(&last) = starts.last() {
            let end = if end.is_finite() && end > last + EPSILON {
                end
            } else {
                last + 1.0 / fps
            };
            starts.push(end);
        }
        Self(starts.into())
    }

    pub fn starts(&self) -> &[f64] {
        &self.0[..self.0.len().saturating_sub(1)]
    }

    pub fn frame_at(&self, time: f64, fps: f64) -> u64 {
        if let Some(&end) = self.0.last() {
            if time >= end - EPSILON {
                return (self.0.len() as u64 - 1)
                    .saturating_add(((time - end + EPSILON).max(0.0) * fps).floor() as u64);
            }
            self.0
                .partition_point(|&start| start <= time + EPSILON)
                .saturating_sub(1) as u64
        } else {
            (time.max(0.0) * fps + 1e-7).floor() as u64
        }
    }

    pub fn time_at(&self, frame: u64, fps: f64) -> f64 {
        self.0.get(frame as usize).copied().unwrap_or_else(|| {
            let anchor = self.0.len().saturating_sub(1) as u64;
            self.0.last().copied().unwrap_or(0.0) + frame.saturating_sub(anchor) as f64 / fps
        })
    }

    fn nearest_frame(&self, time: f64, fps: f64) -> u64 {
        let before = self.frame_at(time, fps);
        let after = before.saturating_add(1);
        if time - self.time_at(before, fps) < self.time_at(after, fps) - time {
            before
        } else {
            after
        }
    }

    pub fn nearest_time(&self, time: f64, fps: f64) -> f64 {
        if self.0.is_empty() {
            (time.max(0.0) * fps).round() / fps
        } else {
            self.time_at(self.nearest_frame(time, fps), fps)
        }
    }

    pub(super) fn normalize_cue(&self, cue: &mut Cue, fps: f64) -> anyhow::Result<bool> {
        let id = cue.id;
        let old_start = cue.start;
        let old_duration = cue.end - old_start;
        let first = self.nearest_frame(old_start, fps);
        let last = self
            .nearest_frame(cue.end, fps)
            .max(first.saturating_add(1));
        let new_start = self.time_at(first, fps);
        let new_end = self.time_at(last, fps);
        let align = |at| self.nearest_frame(old_start + at, fps);
        let offset = |index| self.time_at(index, fps) - new_start;
        let mut changed = cue.start != new_start || cue.end != new_end;
        cue.start = new_start;
        cue.end = new_end;
        let inline = cue
            .layout
            .formatting
            .iter_mut()
            .flat_map(|block| &mut block.changes)
            .filter_map(|change| match change {
                Change::Animated { track, .. } => Some(track),
                _ => None,
            });
        for track in cue.tracks.values_mut().chain(inline).chain(
            cue.original_placement
                .iter_mut()
                .flat_map(|placement| placement.tracks.values_mut()),
        ) {
            changed |= align_keys(
                &mut track.keys,
                |key| &mut key.at,
                old_duration,
                first,
                last,
                align,
                offset,
            )
            .ok_or_else(|| {
                anyhow::anyhow!("Cue #{} has more keys than frames. No timings changed", id)
            })?;
        }
        for shape in cue.paths_mut().filter(|s| !s.keys.is_empty()) {
            changed |= align_keys(
                Arc::make_mut(&mut shape.keys).as_mut_slice(),
                |key| &mut key.at,
                old_duration,
                first,
                last,
                align,
                offset,
            )
            .ok_or_else(|| {
                anyhow::anyhow!("Cue #{} has more keys than frames. No timings changed", id)
            })?;
        }
        Ok(changed)
    }
}

fn align_keys<K: super::channels::Composite>(
    keys: &mut [K],
    time: impl Fn(&mut K) -> &mut f64,
    old_duration: f64,
    first: u64,
    last: u64,
    frame: impl Fn(f64) -> u64,
    offset: impl Fn(u64) -> f64,
) -> Option<bool> {
    let mut sequences = super::channels::sequences(keys);
    let mut changed = align_sequence(keys, time, old_duration, first, last, &frame, &offset)?;
    for (id, seq) in &mut sequences {
        changed |= align_sequence(
            seq,
            |k| &mut k.0,
            old_duration,
            first,
            last,
            &frame,
            &offset,
        )?;
        for (k, &(at, curve)) in keys.iter_mut().zip(seq.iter()) {
            k.set_channel(*id, at, curve);
        }
    }
    Some(changed)
}

fn align_sequence<K>(
    keys: &mut [K],
    time: impl Fn(&mut K) -> &mut f64,
    old_duration: f64,
    first: u64,
    last: u64,
    frame: impl Fn(f64) -> u64,
    offset: impl Fn(u64) -> f64,
) -> Option<bool> {
    let active = keys
        .iter_mut()
        .position(|key| *time(key) > old_duration + EPSILON)
        .unwrap_or(keys.len());
    if active as u64 > (last - first).saturating_add(1) {
        return None;
    }
    let mut previous = first;
    let mut changed = false;
    for (index, key) in keys.iter_mut().enumerate() {
        let at = time(key);
        let frame = if index < active {
            let maximum = last - (active - index - 1) as u64;
            frame(*at).clamp(previous, maximum)
        } else {
            // Retain keys that were outside the cue for later trimming.
            frame(*at).max(previous).max(last.saturating_add(1))
        };
        let next = offset(frame);
        changed |= *at != next;
        *at = next;
        previous = frame.saturating_add(1);
    }
    Some(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        Project, Property, Value,
        vector::{Kind, Shape},
    };

    #[test]
    fn variable_frame_intervals_drive_lookups_and_split_points() {
        let mut project = Project {
            frames: FrameGrid::new(vec![0.080, 0.000, 0.012, 0.025], 0.110, 24.0),
            ..Project::default()
        };
        assert_eq!(project.frame(0.060), 2);
        assert_eq!(project.snap(0.060), 0.080);
        assert_eq!(project.frame_time(2), 0.025);
        assert_eq!(project.frame_time(4), 0.110);
        project.add(0.0, 0.025, "one two");
        assert_eq!(
            project.split_point(&project.cues[0], 4).unwrap(),
            (0.012, "one", "two")
        );
    }

    #[test]
    fn normalization_keeps_adjacent_keys_editable_on_distinct_frames() {
        let mut project = Project {
            frames: FrameGrid::new(vec![0.0, 0.031, 0.082, 0.095, 0.160, 0.220], 0.250, 24.0),
            ..Project::default()
        };
        project.add(0.028, 0.164, "Animated");
        let cue = &mut project.cues[0];
        let mut shape = Shape::primitive(Kind::Rectangle, 0.3, 0.25);
        shape.add_key(0.047);
        shape.add_key(0.055);
        cue.shape = Some(shape);
        let track = cue.track_mut(Property::X);
        track.set_key(0.047, Value::Scalar(0.25));
        track.set_key(0.055, Value::Scalar(0.75));
        track.set_key(0.139, Value::Scalar(0.9));

        assert_eq!(project.quantize(None).unwrap(), 1);
        let cue = &project.cues[0];
        assert_eq!((cue.start, cue.end), (0.031, 0.160));
        let track = &cue.tracks[&Property::X];
        assert_eq!(
            track
                .keys
                .iter()
                .map(|key| cue.start + key.at)
                .collect::<Vec<_>>(),
            [0.082, 0.095, 0.220]
        );
        assert_eq!(track.keys[1].value, Value::Scalar(0.75));
        assert_eq!(
            cue.shape
                .as_ref()
                .unwrap()
                .keys
                .iter()
                .map(|key| cue.start + key.at)
                .collect::<Vec<_>>(),
            [0.082, 0.095]
        );
        assert_eq!(project.quantize(None).unwrap(), 0);
        project.validate().unwrap();
    }

    #[test]
    fn attaching_video_preserves_dense_keys_and_quantization_is_atomic() {
        let mut p = Project::default();
        let other = p.add(0.012, 0.137, "Other");
        p.add(0.212, 0.337, "Dense");
        for i in 0..6 {
            p.cues[1]
                .track_mut(Property::X)
                .set_key(i as f64 * 0.02, Value::Scalar(0.1 * i as f64));
        }
        let before = p.clone();
        p.apply_frame_grid(FrameGrid::new(vec![0., 0.1, 0.2, 0.3], 0.4, 10.));
        assert_eq!(p, before);
        assert!(p.quantize(None).is_err());
        assert_eq!(p, before);
        assert_eq!(p.quantize(Some(&[other].into())).unwrap(), 1);
        assert_eq!(p.cues[1], before.cues[1]);
    }

    #[test]
    fn imported_cues_collapsing_to_one_frame_keep_separate_editor_rows() {
        let mut project = Project::default();
        project.add(0.026, 0.029, "First");
        project.add(0.029, 0.033, "Second");
        project.separate_layer_overlaps();
        assert_eq!(project.cues[0].layer, project.cues[1].layer);

        project.apply_frame_grid(FrameGrid::new(vec![0.0, 0.031, 0.082], 0.1, 24.0));
        assert_eq!(project.cues[0].start, 0.026);
        assert_eq!(project.quantize(None).unwrap(), 2);
        for cue in &project.cues {
            assert_eq!((cue.start, cue.end), (0.031, 0.082));
        }
        assert_ne!(project.cues[0].layer, project.cues[1].layer);
        assert_eq!(
            project.cues[0].render_layer(),
            project.cues[1].render_layer()
        );
    }
}
