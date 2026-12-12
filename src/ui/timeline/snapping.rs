use super::{Axis, CLIP_SNAP_DISTANCE, Project};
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
    moving_keys: Option<&[f64]>,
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
        if !own || moving_keys.is_some() {
            add(0, cue.start);
            add(0, cue.end);
        }
        if own && moving_keys.is_none() {
            continue;
        }
        for offset in cue.key_times() {
            if own
                && moving_keys
                    .is_some_and(|times| times.iter().any(|&at| (offset - at).abs() < 1e-6))
            {
                continue;
            }
            let time = cue.start + offset;
            if time <= cue.end {
                add(2, time);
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
