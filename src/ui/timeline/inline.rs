use super::{Axis, animated_tracks, path_keys};
use crate::model::{Cue, formatting::Change};
use crate::ui::{Editor, formatting::Address, inspector::InspectorTab};
use gpui::*;

pub(super) fn first_row(cue: &Cue) -> usize {
    animated_tracks(cue).count() + usize::from(!path_keys(cue).is_empty())
}

pub(super) struct Lane {
    pub(super) address: Address,
    pub label: String,
    pub times: Vec<f64>,
    tab: InspectorTab,
}

pub(super) fn lanes(cue: &Cue) -> impl Iterator<Item = Lane> + '_ {
    let mut mask = 0;
    cue.layout
        .formatting
        .iter()
        .enumerate()
        .flat_map(|(i, b)| {
            b.changes
                .iter()
                .enumerate()
                .map(move |(j, change)| (i, j, b.character, change))
        })
        .filter_map(move |(i, j, character, change)| {
            let number = if matches!(change, Change::Mask(_)) {
                mask += 1;
                mask
            } else {
                character + 1
            };
            let (label, times, tab) = match change {
                Change::Animated { property, track } if !track.keys.is_empty() => (
                    property.label(),
                    track.keys.iter().map(|k| k.at).collect(),
                    InspectorTab::Style,
                ),
                Change::Graphic(s) if !s.keys.is_empty() => (
                    "Drawing",
                    s.keys.iter().map(|k| k.at).collect(),
                    InspectorTab::Layout,
                ),
                Change::Mask(m) if !m.keys.is_empty() => (
                    "Mask",
                    m.keys.iter().map(|k| k.at).collect(),
                    InspectorTab::Layout,
                ),
                _ => return None,
            };
            Some(Lane {
                address: Address::root(cue, i, j),
                label: {
                    let end = cue
                        .layout
                        .formatting
                        .iter()
                        .skip(i + 1)
                        .find(|b| b.character > character)
                        .map_or(usize::MAX, |b| b.character);
                    let text = cue
                        .text
                        .chars()
                        .skip(character)
                        .take((end - character).min(12))
                        .collect::<String>()
                        .replace('\n', " ");
                    if text.trim().is_empty()
                        || matches!(change, Change::Mask(_) | Change::Graphic(_))
                    {
                        format!("{label} · {number}")
                    } else {
                        format!("{label} · “{}”", text.trim())
                    }
                },
                times,
                tab,
            })
        })
}

fn can_shift(
    times: &[f64],
    keys: &std::collections::BTreeSet<usize>,
    delta: f64,
    duration: f64,
) -> bool {
    keys.iter().all(|&i| {
        let Some(t) = times.get(i) else {
            return false;
        };
        let at = t + delta;
        (0.0..=duration).contains(&at)
            && (i == 0 || keys.contains(&(i - 1)) || times[i - 1] + 1e-5 < at)
            && (keys.contains(&(i + 1)) || times.get(i + 1).is_none_or(|next| at + 1e-5 < *next))
    })
}

impl Editor {
    pub(super) fn inline_key_press(
        &mut self,
        row: usize,
        axis: Axis,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(cue) = self.cue() else {
            return false;
        };
        let Some(row) = row.checked_sub(first_row(cue)) else {
            return false;
        };
        let Some(lane) = lanes(cue).nth(row) else {
            return false;
        };
        let start = cue.start;
        let end = cue.end;
        let x = event.position.x;
        let address = lane.address;
        let mask = matches!(address.get(cue), Some(Change::Mask(_)));
        let hits = lane
            .times
            .iter()
            .enumerate()
            .filter_map(|(i, &t)| {
                let d = (axis.x(start + t) - x).abs();
                (d <= px(7.0) && start + t <= end).then_some((d, i))
            })
            .collect::<Vec<_>>();
        let nearest = hits.iter().map(|(d, _)| *d).min().map(|best| {
            let group = hits
                .iter()
                .filter(|(d, _)| *d <= best + px(2.))
                .map(|(_, i)| *i)
                .collect::<Vec<_>>();
            let last = self
                .formatting_editor
                .inline_key
                .as_ref()
                .filter(|(a, _)| a == &address)
                .and_then(|(_, j)| group.iter().position(|i| i == j));
            group[last.map_or(0, |i| (i + 1) % group.len())]
        });
        let cue_id = cue.id;
        let toggle = event.modifiers.control || event.modifiers.platform;
        let mut keys = std::collections::BTreeSet::new();
        if let Some((previous, anchor)) = &self.formatting_editor.inline_key
            && previous == &address
            && let Some(i) = nearest
        {
            if event.modifiers.shift {
                keys.extend(i.min(*anchor)..=i.max(*anchor));
            } else if toggle || self.formatting_editor.inline_keys.contains(&i) {
                keys = self.formatting_editor.inline_keys.clone();
                if toggle && keys.remove(&i) {
                    self.formatting_editor.inline_key = keys.last().map(|&j| (address, j));
                    self.formatting_editor.inline_keys = keys;
                    cx.notify();
                    cx.stop_propagation();
                    return true;
                }
            }
        }
        self.focus.focus(window);
        self.clear_key_selection();
        self.graph_range = None;
        if self.has_selected_text() {
            self.deselect_subtitle_text(window, cx);
        }
        self.select_inspector_tab(lane.tab, window, cx);
        if mask {
            self.inspector.show_clipping();
        }
        self.formatting_editor.selected = Some(address.clone());
        let target = self.document.project.snap(axis.time(x)).clamp(start, end);
        if let Some(index) = nearest {
            let t = lane.times[index];
            keys.insert(index);
            self.formatting_editor.inline_keys = keys.clone();
            self.formatting_editor.inline_key = Some((address.clone(), index));
            let last_delta = std::cell::Cell::new(0.);
            let playhead = self.playback.time;
            self.seek(start + t, window, cx);
            self.begin_adjustment(
                x,
                start + t,
                axis.view.span / axis.width(),
                window,
                cx,
                move |time, editor, window, cx| {
                    let project = &editor.document.project;
                    let time = super::snapping::enabled(window, playhead)
                        .and_then(|playhead| {
                            super::snapping::targets(
                                project,
                                axis,
                                playhead,
                                &[time],
                                |id| id == cue_id,
                                Some(
                                    &keys
                                        .iter()
                                        .map(|&i| lane.times[i] + last_delta.get())
                                        .collect::<Vec<_>>(),
                                ),
                            )
                            .map(|(_, t)| t)
                            .find(|&at| can_shift(&lane.times, &keys, at - start - t, end - start))
                        })
                        .unwrap_or_else(|| project.snap(time.clamp(start, end)).clamp(start, end));
                    let delta = time - start - t;
                    if !can_shift(&lane.times, &keys, delta, end - start) {
                        return;
                    }
                    let Some((list, j)) = editor.cue_mut().and_then(|cue| address.list(cue)) else {
                        return;
                    };
                    let Some(change) = list.get_mut(j) else {
                        return;
                    };
                    let original = change.clone();
                    for &key in &keys {
                        let at = lane.times[key] + delta;
                        match change {
                            Change::Animated { track, .. } => track.keys[key].retime(at),
                            _ => {
                                let Some(path) = change.path_mut() else {
                                    return;
                                };
                                path.retime_key(key, at);
                            }
                        }
                    }
                    let valid = match change {
                        Change::Animated { track, .. } => {
                            crate::model::channels::valid(&track.keys, 3)
                        }
                        _ => change.path_mut().is_some_and(|p| p.valid()),
                    };
                    if !valid {
                        *change = original;
                        return;
                    }
                    last_delta.set(delta);
                    editor.note_change(cx);
                    editor.seek(time, window, cx);
                },
            );
        } else {
            if event.click_count > 1
                && let Some((list, j)) = self.cue_mut().and_then(|cue| address.list(cue))
            {
                let at = target - start;
                let index = match &mut list[j] {
                    Change::Animated { track, .. } => Some(track.insert_sample(at)),
                    op => op.path_mut().and_then(|path| {
                        path.add_key(at);
                        path.key_at(at)
                    }),
                };
                if let Some(i) = index {
                    self.select_inline_key(address, i);
                }
                self.note_change(cx);
            }
            self.seek(target, window, cx);
        }
        cx.stop_propagation();
        true
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn inline_groups_stop_at_unselected_neighbors_and_cue_edges() {
        let times = [0., 0.4, 0.5, 0.9];
        let keys = [1, 2].into();
        assert!(super::can_shift(&times, &keys, 0.3, 1.));
        assert!(!super::can_shift(&times, &keys, 0.4, 1.));
        assert!(!super::can_shift(&times, &keys, -0.4, 1.));
        assert!(!super::can_shift(&times, &[1, 3].into(), 0.11, 1.));
    }
}
