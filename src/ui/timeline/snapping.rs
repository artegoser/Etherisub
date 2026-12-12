use super::{Axis, CLIP_SNAP_DISTANCE, Project, path_keys};
use gpui::Window;

pub(super) fn enabled(window: &Window, playhead: f64) -> Option<f64> {
    let mods = window.modifiers();
    (!mods.alt && !mods.shift).then_some(playhead)
}

/// Match raw pointer positions before frame rounding. Try lower-priority
/// candidates only if the caller cannot place a higher-priority one.
pub(super) fn targets(
    project: &Project,
    axis: Axis,
    playhead: f64,
    sources: &[f64],
    moving: impl Fn(u64) -> bool,
    include_own_edges: bool,
) -> impl Iterator<Item = (usize, f64)> {
    let radius = (CLIP_SNAP_DISTANCE * axis.view.span / axis.width()).min(0.5);
    let mut matches = Vec::new();
    let mut add = |rank: u8, target: f64| {
        if !(axis.view.start..=axis.view.end()).contains(&target) {
            return;
        }
        for (i, &source) in sources.iter().enumerate() {
            let distance = (source - target).abs();
            if distance < radius {
                matches.push((rank, distance, i, target));
            }
        }
    };
    for cue in &project.cues {
        if cue.end < axis.view.start || cue.start > axis.view.end() {
            continue;
        }
        let own = moving(cue.id);
        if !own || include_own_edges {
            add(0, cue.start);
            add(0, cue.end);
        }
        if own && !include_own_edges {
            continue;
        }
        let mut key = |offset: f64| {
            let time = cue.start + offset;
            if time <= cue.end && !(own && (time - playhead).abs() < 1e-6) {
                add(2, time)
            }
        };
        for track in cue.tracks.values() {
            for k in &track.keys {
                key(k.at)
            }
        }
        for k in path_keys(cue) {
            key(k.at)
        }
        for block in &cue.layout.formatting {
            use crate::model::formatting::Change;
            for change in &block.changes {
                match change {
                    Change::Animated { track, .. } => {
                        for k in &track.keys {
                            key(k.at)
                        }
                    }
                    Change::Mask(mask) => {
                        for k in mask.keys.iter() {
                            key(k.at)
                        }
                    }
                    Change::Graphic(shape) => {
                        for k in shape.keys.iter() {
                            key(k.at)
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    add(1, playhead);
    for &marker in &project.markers {
        add(3, marker)
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    matches
        .into_iter()
        .map(|(_, _, source, target)| (source, target))
}
