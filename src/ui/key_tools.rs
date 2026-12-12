//! Editing keyframes independently of the timeline's zoom and scroll state.
use super::{
    Editor,
    formatting::Address,
    selector::{Choice, Selector},
    timeline::Channel,
};
use crate::model::channels::Composite;
use crate::model::{
    Bezier, Cue, Keyframe, Property, Track,
    formatting::Change,
    vector::{AnimatedPath, PathKeyframe},
};
use gpui::{Context, IntoElement};
use std::sync::Arc;

#[derive(Clone)]
pub(super) enum CopiedKey {
    Value(Property, Keyframe),
    Path(PathKeyframe),
}

impl CopiedKey {
    fn value(p: Property, t: &Track, index: usize) -> Option<Self> {
        let key = t.keys.get(index)?.clone();
        Some(Self::Value(p, key))
    }

    fn at(&self) -> f64 {
        match self {
            Self::Value(_, k) => k.at,
            Self::Path(k) => k.at,
        }
    }

    fn scaled(&self, from: [u32; 2], to: [u32; 2]) -> Self {
        let mut copy = self.clone();
        if from != to {
            let ratio = |i: usize| f64::from(to[i]) / f64::from(from[i]);
            match &mut copy {
                Self::Value(property, key) => {
                    if let Some(axis) = property.pixel_axis() {
                        let factor = ratio(axis);
                        key.value = crate::model::Value::Scalar(key.value.scalar() * factor);
                        if let Some(t) = &mut key.curve.tangents {
                            *t = t.map(|v| v * factor);
                        }
                    }
                }
                Self::Path(key) => key.path.map_points(|[x, y]| [x * ratio(0), y * ratio(1)]),
            }
        }
        copy
    }

    fn paste(&self, cue: &mut Cue, at: f64, inline: Option<&Address>) -> bool {
        if inline.is_some_and(|address| address.get(cue).is_none()) {
            return false;
        }
        let target = inline
            .and_then(|address| address.list(cue))
            .and_then(|(changes, j)| changes.get_mut(j));
        match self {
            Self::Value(property, key) => {
                let track = match target {
                    Some(Change::Animated { property: p, track }) if property == p => track,
                    Some(_) => return false,
                    None => {
                        if matches!(property, Property::X | Property::Y) {
                            cue.layout.automatic_placement = Some(false);
                        }
                        cue.track_mut(*property)
                    }
                };
                let i = track.set_key(at, key.value);
                track.keys[i].curve = key.curve;
                track.keys[i].channels.clone_from(&key.channels);
                track.keys[i].shift_components(at - key.at);
            }
            Self::Path(key) => {
                let path = match target {
                    Some(op) => op.path_mut(),
                    None => cue.shape.as_mut().map(|s| &mut s.geometry),
                };
                let Some(path) = path.filter(|path| path.path.matches_topology(&key.path)) else {
                    return false;
                };
                path.add_key(at);
                let Some(index) = path.key_at(at) else {
                    return false;
                };
                let dest = &mut Arc::make_mut(&mut path.keys)[index];
                dest.path = key.path.clone();
                dest.curve = key.curve;
                dest.channels.clone_from(&key.channels);
                dest.shift_components(at - key.at);
            }
        }
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Reverse,
    Even,
    Fit,
    Align,
    Copy,
    Paste,
    Interpolate(usize),
    Graph(Channel),
}

fn reverse_curve(c: Bezier) -> Bezier {
    let flip = |[x, y]: [f64; 2]| [1. - x, 1. - y];
    Bezier {
        out: flip(c.incoming),
        incoming: flip(c.out),
        tangents: c.tangents.map(|[a, b]| [b, a]),
        hold: c.hold,
    }
}

fn retime<T: Composite>(
    keys: &mut [T],
    action: Action,
    duration: f64,
    at: f64,
    fields: impl Fn(&mut T) -> (&mut f64, &mut Bezier),
) -> bool {
    let mut sequences = crate::model::channels::sequences(keys);
    if !sequences
        .iter_mut()
        .all(|(_, keys)| retime_sequence(keys, action, duration, at, |k| (&mut k.0, &mut k.1)))
        || !retime_sequence(keys, action, duration, at, fields)
    {
        return false;
    }
    for (id, seq) in sequences {
        for (k, (at, curve)) in keys.iter_mut().zip(seq) {
            k.set_channel(id, at, curve);
        }
    }
    true
}

fn retime_sequence<T>(
    keys: &mut [T],
    action: Action,
    duration: f64,
    at: f64,
    fields: impl Fn(&mut T) -> (&mut f64, &mut Bezier),
) -> bool {
    if keys.is_empty() {
        return false;
    }
    let last = keys.len() - 1;
    let start = *fields(&mut keys[0]).0;
    let end = *fields(&mut keys[last]).0;
    let span = end - start;
    if last == 0 && action != Action::Align {
        return false;
    }
    if action == Action::Align && at + span > duration + 1e-8 {
        return false;
    }
    if action == Action::Reverse {
        keys.reverse();
        let unused = *fields(&mut keys[0]).1;
        for i in 0..last {
            let curve = reverse_curve(*fields(&mut keys[i + 1]).1);
            *fields(&mut keys[i]).1 = curve;
        }
        *fields(&mut keys[last]).1 = unused;
    }
    for (i, key) in keys.iter_mut().enumerate() {
        let t = fields(key).0;
        *t = match action {
            Action::Align => at + (*t - start),
            Action::Reverse => start + (end - *t),
            Action::Even => start + span * i as f64 / last as f64,
            Action::Fit => duration * ((*t - start) / span),
            _ => return false,
        };
    }
    true
}

impl Editor {
    pub(super) fn copy_keys(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(cue) = self.cue() else {
            return false;
        };
        let property_key = |p, i| {
            cue.tracks
                .get(&p)
                .and_then(|track| CopiedKey::value(p, track, i))
        };
        let keys: Vec<_> = if let Some((address, _)) = &self.formatting_editor.inline_key {
            self.formatting_editor
                .inline_keys
                .iter()
                .filter_map(|i| match address.get(cue) {
                    Some(Change::Animated { property, track }) => {
                        CopiedKey::value(*property, track, *i)
                    }
                    Some(Change::Graphic(shape)) => {
                        shape.keys.get(*i).cloned().map(CopiedKey::Path)
                    }
                    Some(Change::Mask(mask)) => mask.keys.get(*i).cloned().map(CopiedKey::Path),
                    _ => None,
                })
                .collect()
        } else if !self.timeline_selection.keys.is_empty() {
            self.timeline_selection
                .keys
                .iter()
                .filter_map(|k| match k.property {
                    Some(p) => property_key(p, k.index),
                    None => cue
                        .shape
                        .as_ref()?
                        .keys
                        .get(k.index)
                        .cloned()
                        .map(CopiedKey::Path),
                })
                .collect()
        } else {
            self.graph_key(true)
                .and_then(|i| property_key(self.property, i))
                .into_iter()
                .collect()
        };
        if keys.is_empty() {
            return false;
        }
        self.copied_inline = self.formatting_editor.inline_key.is_some();
        self.copied_canvas = self.document.project.canvas_size();
        self.copied_keys = keys;
        self.status(format!("Copied {} keyframes", self.copied_keys.len()), cx);
        true
    }

    pub(super) fn paste_keys(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(first) = self
            .copied_keys
            .iter()
            .map(CopiedKey::at)
            .min_by(f64::total_cmp)
        else {
            return false;
        };
        let Some(mut cue) = self.cue().cloned() else {
            return false;
        };
        let inline = self
            .formatting_editor
            .inline_key
            .as_ref()
            .map(|(a, _)| a)
            .or_else(|| {
                self.formatting_editor
                    .selected
                    .as_ref()
                    .filter(|a| self.copied_inline && a.get(&cue).is_some())
            });
        if self.copied_inline && inline.is_none() {
            self.report("Select a destination text, drawing or mask track", cx);
            return true;
        }
        let start = cue.local(self.playback.time);
        for key in &self.copied_keys {
            let key = key.scaled(self.copied_canvas, self.document.project.canvas_size());
            let t = start + (key.at() - first);
            if t > cue.end - cue.start + 1e-8 || !key.paste(&mut cue, t, inline) {
                self.report(
                    "Keys must fit inside the cue and match the destination track",
                    cx,
                );
                return true;
            }
        }
        if let Err(error) = self.document.project.validate_cue(&cue) {
            self.report(error, cx);
            return true;
        }
        if let Some(target) = self.cue_mut() {
            *target = cue;
        }
        self.clear_key_selection();
        self.note_change(cx);
        true
    }

    pub(super) fn add_timeline_key(
        &self,
        cue: &Cue,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = cue.id;
        let mut add = Selector::new(
            "animate-property",
            "Add key",
            cx.entity().downgrade(),
            move |property, editor, window, cx| {
                let Some(cue) = editor.cue().filter(|cue| cue.id == id) else {
                    return;
                };
                let time = if cue.contains(editor.playback.time) {
                    editor.playback.time
                } else {
                    cue.start
                };
                if editor.playback.clock.is_some() {
                    editor.toggle_play(window, cx);
                }
                if time != editor.playback.time {
                    editor.seek(time, window, cx);
                }
                editor.clear_key_selection();
                editor.choose_property(property, cx);
                if editor.key_at_frame(property, time).is_none() {
                    editor.toggle_key_at(property, time, cx);
                }
                editor.focus.focus(window);
            },
        )
        .icon("plus");
        for (group, properties) in [
            ("Transform", Property::TRANSFORM),
            ("Typography", Property::TYPE),
            ("Appearance", Property::EFFECTS),
            ("Color", &Property::COLORS),
            (
                "Clipping",
                if cue.masks().next().is_some() {
                    &[Property::Feather][..]
                } else {
                    Property::CLIP
                },
            ),
        ] {
            if properties == Property::TYPE && crate::formats::ass::drawing::is_drawing(cue) {
                continue;
            }
            let choices = properties
                .iter()
                .map(|&p| Choice::new(p, p.label()))
                .collect();
            add = add.group(group, choices);
        }
        add.width(gpui::px(108.)).menu_width(gpui::px(230.))
    }

    pub(super) fn track_actions(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let cue = self.cue()?;
        let inline = self
            .formatting_editor
            .inline_key
            .as_ref()
            .map(|(a, _)| a.clone());
        let shape = self
            .timeline_selection
            .keys
            .iter()
            .any(|k| k.property.is_none());
        let property = self.property;
        let name = if inline.is_some() {
            "Inline keys"
        } else if shape {
            "Path keys"
        } else if cue
            .tracks
            .get(&property)
            .is_some_and(|t| !t.keys.is_empty())
        {
            property.label()
        } else {
            return None;
        };
        let segment = (!shape && inline.is_none())
            .then(|| cue.tracks.get(&property))
            .flatten()
            .filter(|track| track.keys.len() > 1)
            .map(|track| {
                let local = cue.local(self.playback.time);
                self.key
                    .unwrap_or_else(|| {
                        track
                            .keys
                            .partition_point(|k| k.at <= local)
                            .saturating_sub(1)
                    })
                    .min(track.keys.len() - 2)
            });
        let change = inline.as_ref().and_then(|a| a.get(cue));
        let path = match change {
            Some(Change::Mask(m)) => Some(&m.geometry),
            Some(Change::Graphic(s)) => Some(&s.geometry),
            _ if shape => cue.shape.as_ref().map(|s| &s.geometry),
            _ => None,
        };
        let mut channels = Vec::new();
        let mut add_channel = |channel, label: String| {
            let item = Choice::new(Action::Graph(channel), label);
            let selected = self.graph_channel == channel
                || (channel == Channel::Color(0)
                    && !matches!(self.graph_channel, Channel::Color(_)));
            channels.push(if selected { item.icon("check") } else { item });
        };
        if let Some(path) = path {
            add_channel(Channel::Default, "Path progress".into());
            if let Some(key) = path.keys.first() {
                for (i, _) in key.path.points().enumerate() {
                    for (axis, name) in ["X", "Y"].into_iter().enumerate() {
                        add_channel(Channel::Point(i, axis), format!("Point {} · {name}", i + 1));
                    }
                }
            }
        } else if match change {
            Some(Change::Animated { property, .. }) => property.is_color(),
            _ => property.is_color(),
        } {
            for (i, name) in ["Red", "Green", "Blue"].into_iter().enumerate() {
                add_channel(Channel::Color(i), name.into());
            }
        }
        let presets = super::formatting::curve_presets();
        let id = cue.id;
        Some(
            Selector::new(
                "track-actions",
                if self.timeline_viewport.get().size.width < gpui::px(630.) {
                    "Keys".to_owned()
                } else {
                    format!("Edit · {name}")
                },
                cx.entity().downgrade(),
                move |action, editor, window, cx| {
                    editor.focus.focus(window);
                    match action {
                        Action::Graph(channel) => {
                            editor.graph_channel = channel;
                            editor.graph_range = None;
                            cx.notify();
                            return;
                        }
                        Action::Interpolate(i) => {
                            let channel = editor.graph_channel.color();
                            if let Some(key) = editor
                                .cue_mut()
                                .filter(|cue| cue.id == id)
                                .and_then(|cue| cue.tracks.get_mut(&property))
                                .and_then(|track| track.keys.get_mut(segment?))
                            {
                                if property.is_color() {
                                    key.set_channel(channel, key.channel(channel).0, presets[i].1);
                                } else {
                                    key.curve = presets[i].1;
                                }
                                editor.note_change(cx);
                                editor.sync_inspector(editor.playback.time, false, window, cx);
                            }
                            return;
                        }
                        Action::Copy => {
                            if !editor.copy_keys(cx) {
                                editor.status("Select a key to copy", cx);
                            }
                            return;
                        }
                        Action::Paste => {
                            if !editor.paste_keys(cx) {
                                editor.status("Copy keys first", cx);
                            }
                            return;
                        }
                        _ => {}
                    }
                    let time = editor.playback.time;
                    let Some(cue) = editor.cue_mut().filter(|c| c.id == id) else {
                        return;
                    };
                    let duration = cue.end - cue.start;
                    let at = cue.local(time);
                    let edit_track = |track: &mut Track| {
                        retime(&mut track.keys, action, duration, at, |k| {
                            (&mut k.at, &mut k.curve)
                        })
                    };
                    let edit_path = |path: &mut AnimatedPath| {
                        retime(
                            Arc::make_mut(&mut path.keys).as_mut_slice(),
                            action,
                            duration,
                            at,
                            |k| (&mut k.at, &mut k.curve),
                        )
                    };
                    let changed = if let Some(address) = &inline {
                        address
                            .list(cue)
                            .and_then(|(ops, j)| ops.get_mut(j))
                            .is_some_and(|op| match op {
                                Change::Animated { track, .. } => edit_track(track),
                                _ => op.path_mut().is_some_and(edit_path),
                            })
                    } else if shape {
                        cue.shape
                            .as_mut()
                            .is_some_and(|s| edit_path(&mut s.geometry))
                    } else {
                        cue.tracks.get_mut(&property).is_some_and(edit_track)
                    };
                    if changed {
                        editor.clear_key_selection();
                        editor.note_change(cx);
                    } else {
                        editor.status("Check key count and available space in the cue", cx);
                    }
                },
            )
            .icon("adjustments")
            .fit_width(gpui::px(178.))
            .menu_width(gpui::px(232.))
            .group(
                "Selection",
                vec![
                    Choice::new(Action::Copy, "Copy keys · Ctrl+C"),
                    Choice::new(Action::Paste, "Paste at playhead · Ctrl+V"),
                ],
            )
            .group(
                "Interpolation",
                segment
                    .map(|index| {
                        let key = &cue.tracks[&property].keys[index];
                        let current = if property.is_color() {
                            key.channel(self.graph_channel.color()).1
                        } else {
                            key.curve
                        };
                        presets
                            .iter()
                            .enumerate()
                            .map(|(i, (name, curve))| {
                                let choice = Choice::new(Action::Interpolate(i), *name);
                                if *curve == current {
                                    choice.icon("check")
                                } else {
                                    choice
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            )
            .group("Graph channel", channels)
            .group(
                "Whole track",
                vec![
                    Choice::new(Action::Reverse, "Reverse"),
                    Choice::new(Action::Even, "Space evenly"),
                    Choice::new(Action::Fit, "Fit to cue"),
                    Choice::new(Action::Align, "Move start to playhead"),
                ],
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Value;
    #[test]
    fn copied_keys_keep_the_value_from_the_time_of_copy() {
        let mut cue = Cue::new(1, 0., 4., "text");
        let p = Property::Size;
        let track = cue.track_mut(p);
        track.set_key(0., Value::Scalar(35.));
        let copy = CopiedKey::value(p, track, 0).unwrap();
        track.set_key(0., Value::Scalar(42.));
        assert!(copy.paste(&mut cue, 2., None));
        assert_eq!(cue.sample(p, 2.), 35.);
        let scaled = copy.scaled([1280, 720], [1920, 1080]);
        assert!(scaled.paste(&mut cue, 3., None));
        assert_eq!(cue.sample(p, 3.), 52.5);
    }
    #[test]
    fn reversed_keys_keep_the_original_motion_and_can_be_fitted() {
        let mut cue = Cue::new(1, 0., 4., "text");
        let track = cue.track_mut(Property::X);
        for (t, v) in [(0.5, 0.2), (1., 0.9), (3., 0.6)] {
            track.set_key(t, Value::Scalar(v));
        }
        track.keys[0].curve.tangents = Some([0.3, -0.1]);
        let before = track.clone();
        assert!(retime(&mut track.keys, Action::Reverse, 4., 0., |k| (
            &mut k.at,
            &mut k.curve
        )));
        for i in 0..=20 {
            let t = 0.5 + i as f64 / 8.;
            assert!((before.sample(t).scalar() - track.sample(3.5 - t).scalar()).abs() < 1e-6);
        }
        assert!(retime(&mut track.keys, Action::Fit, 4., 0., |k| (
            &mut k.at,
            &mut k.curve
        )));
        assert_eq!(track.keys[0].at, 0.);
        assert_eq!(track.keys[2].at, 4.);
    }
}
