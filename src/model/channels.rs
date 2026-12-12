//! Sparse component timing. A channel follows the parent key until the user
//! edits its graph. Component times use the same local seconds as the parent.
use super::{Bezier, Keyframe, Value, vector::PathKeyframe};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub index: usize,
    pub at: f64,
    #[serde(default, skip_serializing_if = "Bezier::is_linear_default")]
    pub curve: Bezier,
}

pub(crate) trait Composite {
    fn timing(&self) -> (f64, Bezier, &[Component]);
    fn components_mut(&mut self) -> &mut Vec<Component>;
    fn channel(&self, index: usize) -> (f64, Bezier) {
        let (at, curve, components) = self.timing();
        components
            .iter()
            .find(|c| c.index == index)
            .map_or((at, curve), |c| (c.at, c.curve))
    }
    fn set_channel(&mut self, index: usize, at: f64, curve: Bezier) {
        let (base, ease, _) = self.timing();
        let components = self.components_mut();
        let i = components.partition_point(|c| c.index < index);
        let exists = components.get(i).is_some_and(|c| c.index == index);
        if base == at && ease == curve {
            if exists {
                components.remove(i);
            }
        } else {
            let value = Component { index, at, curve };
            if exists {
                components[i] = value;
            } else {
                components.insert(i, value);
            }
        }
    }
    fn shift_components(&mut self, delta: f64) {
        for c in self.components_mut() {
            c.at += delta;
        }
    }
}

impl Composite for Keyframe {
    fn timing(&self) -> (f64, Bezier, &[Component]) {
        (self.at, self.curve, &self.channels)
    }
    fn components_mut(&mut self) -> &mut Vec<Component> {
        &mut self.channels
    }
}
impl Composite for PathKeyframe {
    fn timing(&self) -> (f64, Bezier, &[Component]) {
        (self.at, self.curve, &self.channels)
    }
    fn components_mut(&mut self) -> &mut Vec<Component> {
        &mut self.channels
    }
}

/// Run a bulk operation separately on each independent timing sequence.
pub(crate) fn sequences<K: Composite>(keys: &[K]) -> Vec<(usize, Vec<(f64, Bezier)>)> {
    let ids = keys
        .iter()
        .flat_map(|k| k.timing().2.iter().map(|c| c.index))
        .collect::<std::collections::BTreeSet<_>>();
    ids.into_iter()
        .map(|id| (id, keys.iter().map(|k| k.channel(id)).collect()))
        .collect()
}

pub(crate) fn valid<K: Composite>(keys: &[K], count: usize) -> bool {
    keys.iter().enumerate().all(|(i, k)| {
        let components = k.timing().2;
        components.windows(2).all(|p| p[0].index < p[1].index)
            && components.iter().all(|c| {
                c.index < count
                    && c.at.is_finite()
                    && c.at >= 0.
                    && c.curve.valid()
                    && c.curve.tangents.is_none()
                    && (i == 0 || keys[i - 1].channel(c.index).0 < c.at)
                    && keys
                        .get(i + 1)
                        .is_none_or(|next| next.channel(c.index).0 > c.at)
            })
    })
}

pub(super) fn sample<K: Composite>(
    keys: &[K],
    index: usize,
    time: f64,
    value: impl Fn(&K) -> f64,
) -> f64 {
    let next = keys.partition_point(|k| k.channel(index).0 <= time);
    if next == 0 {
        return value(&keys[0]);
    }
    let left = &keys[next - 1];
    let Some(right) = keys.get(next) else {
        return value(left);
    };
    let (a, curve) = left.channel(index);
    let b = right.channel(index).0;
    curve.sample_scalar((time - a) / (b - a), value(left), value(right))
}

pub(super) fn rgb(keys: &[Keyframe], time: f64) -> Value {
    Value::Rgb(std::array::from_fn(|i| {
        sample(keys, i, time, |k| match k.value {
            Value::Rgb(c) => c[i],
            _ => 0.,
        })
        .clamp(0., 255.)
    }))
}

/// Resample only at authored boundaries when a whole-track operation needs
/// common key times. Subdivide the easing on both sides of each new boundary.
pub(super) fn common_keys<K: Composite>(
    keys: &[K],
    extra: f64,
    mut make: impl FnMut(f64, Bezier) -> K,
) -> Vec<K> {
    let mut times = vec![extra];
    let mut channels = std::collections::BTreeSet::new();
    for key in keys {
        let (at, _, components) = key.timing();
        times.push(at);
        for c in components {
            times.push(c.at);
            channels.insert(c.index);
        }
    }
    times.sort_by(f64::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < 1e-8);
    let ease = |index: usize, start: f64, end: f64| {
        let next = keys.partition_point(|k| k.channel(index).0 <= start + 1e-8);
        if next == 0 || next == keys.len() {
            return Bezier::default();
        }
        let (left, mut curve) = keys[next - 1].channel(index);
        let right = keys[next].channel(index).0;
        if start > left + 1e-8 {
            curve = super::cue_tools::split_easing(curve, (start - left) / (right - left)).1;
        }
        if end < right - 1e-8 {
            curve = super::cue_tools::split_easing(curve, (end - start) / (right - start)).0;
        }
        curve
    };
    times
        .iter()
        .enumerate()
        .map(|(i, &t)| {
            let end = times.get(i + 1).copied().unwrap_or(t);
            let curve = |index| {
                if end > t {
                    ease(index, t, end)
                } else {
                    Bezier::default()
                }
            };
            let mut key = make(t, curve(usize::MAX));
            for &index in &channels {
                key.set_channel(index, t, curve(index));
            }
            key
        })
        .collect()
}
