use gpui::{Context, Window};

use crate::debug_log;
use crate::model::Property;

use super::{Editor, TimelineDrag};

impl Editor {
    pub(super) fn clear_key_selection(&mut self) {
        if self.formatting_editor.inline_key.is_some()
            || self
                .timeline_selection
                .keys
                .iter()
                .any(|k| k.property.is_none())
        {
            self.graph_range = None;
        }
        self.key = None;
        self.formatting_editor.inline_key = None;
        self.formatting_editor.inline_keys.clear();
        self.timeline_selection.keys.clear();
    }

    pub(super) fn select_inline_key(&mut self, address: super::formatting::Address, index: usize) {
        if self
            .formatting_editor
            .inline_key
            .as_ref()
            .is_none_or(|(a, _)| *a != address)
        {
            self.clear_key_selection();
            self.graph_range = None;
        }
        self.formatting_editor.inline_keys = [index].into();
        self.formatting_editor.inline_key = Some((address, index));
    }

    pub(super) fn delete_key_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some((address, _)) = self.formatting_editor.inline_key.take() {
            let keys = std::mem::take(&mut self.formatting_editor.inline_keys);
            if let Some((list, i)) = self.cue_mut().and_then(|cue| address.list(cue))
                && let Some(change) = list.get_mut(i)
            {
                for index in keys.into_iter().rev() {
                    change.remove_key(index);
                }
                self.note_change(cx);
            }
            return true;
        }
        if !self.timeline_selection.keys.is_empty() {
            let keys = std::mem::take(&mut self.timeline_selection.keys);
            self.key = None;
            if let Some(cue) = self.cue_mut() {
                for key in keys.into_iter().rev() {
                    if key.at(cue).is_none() {
                        continue;
                    }
                    if let Some(property) = key.property {
                        if let Some(track) = cue.tracks.get_mut(&property) {
                            track.remove_key(key.index);
                        }
                    } else if let Some(shape) = cue.shape.as_mut() {
                        shape.remove_key(key.index);
                    }
                }
                self.note_change(cx);
            }
            return true;
        }
        if self.graph_key(true).is_some() {
            self.remove_selected_key(cx);
            return true;
        }
        false
    }

    pub(super) fn choose_property(&mut self, property: Property, cx: &mut Context<Self>) {
        if self.property != property
            || self.formatting_editor.inline_key.is_some()
            || self
                .timeline_selection
                .keys
                .iter()
                .any(|k| k.property.is_none())
        {
            self.graph_range = None;
        }
        self.formatting_editor.inline_key = None;
        self.formatting_editor.inline_keys.clear();
        self.property = property;
        self.key = None;
        cx.notify();
    }

    pub(super) fn set_value(&mut self, property: Property, value: f64, cx: &mut Context<Self>) {
        let time = self.property_edit_time(property);
        let project_wrap = self.document.project.rendering.wrapping;
        let value = property.clamp(value);
        if let Some(cue) = self.cue_mut()
            && (cue.sample(property, time) - value).abs() > f64::EPSILON
        {
            if matches!(property, Property::X | Property::Y)
                && crate::formats::automatic_placement(cue)
            {
                cue.layout.automatic_placement = Some(false);
            }
            if property == Property::Width {
                cue.resize_wrap(time, value, cue.wrap_center(time), project_wrap);
            } else {
                cue.set_value(property, time, value);
            }
            self.note_change(cx);
        }
    }

    pub(super) fn toggle_key(&mut self, property: Property, cx: &mut Context<Self>) {
        self.toggle_key_at(property, self.playback.time, cx);
    }

    pub(super) fn toggle_key_at(&mut self, property: Property, time: f64, cx: &mut Context<Self>) {
        let existing = self.key_at_frame(property, time);
        if let Some(cue) = self.cue_mut() {
            if existing.is_none() && !(cue.start..=cue.end).contains(&time) {
                return;
            }
            if existing.is_none()
                && matches!(property, Property::X | Property::Y)
                && crate::formats::automatic_placement(cue)
            {
                cue.layout.automatic_placement = Some(false);
            }
            let local = cue.local(time);
            self.key = if let Some(index) =
                existing.or_else(|| cue.tracks.get(&property)?.key_at(local))
            {
                let track = cue.track_mut(property);
                track.remove_key(index);
                debug_log::event(
                    "keyframe.remove",
                    format_args!("{property:?} time={time:.6}"),
                );
                None
            } else {
                debug_log::event("keyframe.add", format_args!("{property:?} time={time:.6}"));
                Some(cue.key_property(property, time))
            };
            if self.property != property {
                self.graph_range = None;
            }
            self.property = property;
            self.note_change(cx);
        }
    }

    pub(super) fn key_at_frame(&self, property: Property, time: f64) -> Option<usize> {
        let cue = self.cue()?;
        let frame = self.document.project.frame(time);
        let keys = &cue.tracks.get(&property)?.keys;
        if property == self.property
            && let Some(index) = self.key
            && let Some(selected) = keys.get(index)
            && selected.at <= cue.end - cue.start
            && self.document.project.frame(cue.start + selected.at) == frame
        {
            return Some(index);
        }
        keys.iter()
            .enumerate()
            .filter(|(_, key)| {
                key.at <= cue.end - cue.start
                    && self.document.project.frame(cue.start + key.at) == frame
            })
            .min_by(|(_, a), (_, b)| {
                (cue.start + a.at - time)
                    .abs()
                    .total_cmp(&(cue.start + b.at - time).abs())
            })
            .map(|(index, _)| index)
    }

    pub(super) fn property_key_time(&self, property: Property, index: usize) -> Option<f64> {
        let cue = self.cue()?;
        Some(cue.start + cue.tracks.get(&property)?.keys.get(index)?.at)
    }

    pub(super) fn property_edit_time(&self, property: Property) -> f64 {
        self.key_at_frame(property, self.playback.time)
            .and_then(|index| self.property_key_time(property, index))
            .unwrap_or(self.playback.time)
    }

    pub(super) fn select_property_key(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(time) = self.property_key_time(self.property, index) {
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            self.key = Some(index);
            self.seek(time, window, cx);
        }
    }

    pub(super) fn show_playhead_keys(&self) -> bool {
        self.playback.clock.is_none() || self.scrubbing()
    }

    pub(super) fn graph_key(&self, include_playhead: bool) -> Option<usize> {
        self.key.or_else(|| {
            if include_playhead
                && !matches!(
                    self.timeline_drag,
                    Some(TimelineDrag::Key { .. } | TimelineDrag::Handle { .. })
                )
            {
                self.key_at_frame(self.property, self.playback.time)
            } else {
                None
            }
        })
    }

    pub(super) fn adjacent_key_target(
        &self,
        property: Property,
        forward: bool,
    ) -> Option<(usize, f64)> {
        self.cue().and_then(|cue| {
            let track = cue.tracks.get(&property)?;
            let selected = if property == self.property {
                self.graph_key(true)
            } else {
                self.key_at_frame(property, self.playback.time)
            };
            let anchor = selected
                .and_then(|index| track.keys.get(index))
                .map_or(self.playback.time, |key| cue.start + key.at);
            let mut keys = track
                .keys
                .iter()
                .enumerate()
                .filter(|(_, key)| key.at <= cue.end - cue.start)
                .map(|(index, key)| (index, cue.start + key.at));
            if forward {
                keys.find(|(_, time)| *time > anchor + 0.00001)
            } else {
                keys.rfind(|(_, time)| *time < anchor - 0.00001)
            }
        })
    }

    pub(super) fn adjacent_key(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((index, time)) = self.adjacent_key_target(self.property, forward) {
            debug_log::event(
                "keyframe.navigate",
                format_args!(
                    "{:?} forward={forward} index={index} time={time:.6}",
                    self.property
                ),
            );
            self.clear_key_selection();
            self.key = Some(index);
            self.seek(time, window, cx);
            self.reveal_time();
            self.reveal_key(index);
        }
    }

    pub(super) fn remove_selected_key(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.graph_key(true) else {
            return;
        };
        self.key = None;
        if matches!(
            self.timeline_drag,
            Some(TimelineDrag::Key { .. } | TimelineDrag::Handle { .. })
        ) {
            self.timeline_drag = None;
        }
        let property = self.property;
        if let Some(track) = self.cue_mut().and_then(|cue| cue.tracks.get_mut(&property))
            && index < track.keys.len()
        {
            track.remove_key(index);
            self.note_change(cx);
        }
        cx.notify();
    }
}
