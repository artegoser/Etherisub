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
                address: Address::root(cue.id, i, j),
                label: format!("{label} · {number}"),
                times,
                tab,
            })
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
        let nearest = lane
            .times
            .iter()
            .enumerate()
            .filter_map(|(i, &t)| {
                let d = (axis.x(start + t) - x).abs();
                (d <= px(7.0) && start + t <= end).then_some((d, i))
            })
            .min_by_key(|(d, _)| *d)
            .map(|(_, i)| i);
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
            self.formatting_editor.inline_key = Some((address.clone(), index));
            self.seek(start + t, window, cx);
            self.begin_adjustment(
                x,
                start + t,
                axis.view.span / axis.width(),
                window,
                cx,
                move |time, editor, window, cx| {
                    let time = editor
                        .document
                        .project
                        .snap(time.clamp(start, end))
                        .clamp(start, end);
                    let local = time - start;
                    if index > 0 && local <= lane.times[index - 1] + 1e-5
                        || lane
                            .times
                            .get(index + 1)
                            .is_some_and(|&next| local >= next - 1e-5)
                    {
                        return;
                    }
                    let Some((list, j)) = editor.cue_mut().and_then(|cue| address.list(cue)) else {
                        return;
                    };
                    let Some(change) = list.get_mut(j) else {
                        return;
                    };
                    match change {
                        Change::Animated { track, .. } if index < track.keys.len() => {
                            track.keys[index].at = local
                        }
                        _ => {
                            let Some(path) = change.path_mut().filter(|p| index < p.keys.len())
                            else {
                                return;
                            };
                            path.retime_key(index, local);
                        }
                    }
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
                self.formatting_editor.inline_key = index.map(|i| (address, i));
                self.note_change(cx);
            }
            self.seek(target, window, cx);
        }
        cx.stop_propagation();
        true
    }
}
