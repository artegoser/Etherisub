use std::collections::BTreeSet;

use gpui::*;

use super::{
    Axis, Clip, Editor, Graph, KEY_LANE, TimelineDrag, animated_tracks, editable_clip_bounds,
    path_keys,
};
use crate::model::{Cue, CuePlacement, Project, Property};

#[derive(Default)]
pub(in crate::ui) struct Selection {
    pub clips: BTreeSet<u64>,
    pub keys: BTreeSet<KeyId>,
    pub blocked: bool,
    pub snap: Option<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::ui) struct KeyId {
    pub property: Option<Property>,
    pub index: usize,
}

impl KeyId {
    fn remap(self, before: &Cue, after: &Cue) -> Option<Self> {
        let time = self.at(before)?;
        let index = match self.property {
            Some(property) => after.tracks.get(&property)?.key_at(time)?,
            None => path_keys(after).iter().position(|key| key.at == time)?,
        };
        Some(Self { index, ..self })
    }

    pub fn at(self, cue: &Cue) -> Option<f64> {
        match self.property {
            Some(property) => Some(cue.tracks.get(&property)?.keys.get(self.index)?.at),
            None => Some(path_keys(cue).get(self.index)?.at),
        }
    }
}

impl Selection {
    // A background edit can insert or delete keys before the user's selection.
    pub fn remap_keys(
        &mut self,
        before: &Cue,
        after: &Cue,
        property: Property,
        active: &mut Option<usize>,
    ) {
        self.keys = std::mem::take(&mut self.keys)
            .into_iter()
            .filter_map(|k| k.remap(before, after))
            .collect();
        *active = active.and_then(|index| {
            KeyId {
                property: Some(property),
                index,
            }
            .remap(before, after)
            .map(|key| key.index)
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Area {
    Clips,
    Keys,
    Curve,
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct Marquee {
    pub(super) origin: Point<Pixels>,
    pub(super) end: Point<Pixels>,
    pub(super) area: Area,
    pub(super) additive: bool,
}

impl Marquee {
    pub fn bounds(self, axis: Axis, viewport: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        if (self.end - self.origin).magnitude() < 4.0 {
            return None;
        }
        let limit = match self.area {
            Area::Clips => (axis.bounds.top(), axis.y(axis.key_lane_top(0))),
            Area::Keys => (
                axis.y(axis.key_lane_top(0)),
                axis.y(axis.key_lane_top(axis.key_lanes)),
            ),
            Area::Curve => (axis.y(axis.graph_top()), axis.bounds.bottom()),
        };
        let pane =
            Bounds::from_corners(point(axis.start_x(), limit.0), point(axis.end_x(), limit.1));
        Some(
            Bounds::from_corners(
                point(self.origin.x.min(self.end.x), self.origin.y.min(self.end.y)),
                point(self.origin.x.max(self.end.x), self.origin.y.max(self.end.y)),
            )
            .dilate(px(0.5))
            .intersect(&pane)
            .intersect(&viewport),
        )
    }
}

pub(super) fn clip_hits(
    axis: Axis,
    region: Bounds<Pixels>,
    clips: &[Clip],
) -> impl Iterator<Item = u64> + '_ {
    clips.iter().filter_map(move |clip| {
        region
            .intersects(&editable_clip_bounds(axis, clip)?)
            .then_some(clip.id)
    })
}

pub(super) fn key_points(
    cue: &Cue,
    axis: Axis,
) -> impl Iterator<Item = (KeyId, Point<Pixels>)> + '_ {
    let tracks = animated_tracks(cue);
    let path_row = tracks.count();
    let properties = animated_tracks(cue)
        .enumerate()
        .flat_map(move |(row, (property, track))| {
            track.keys.iter().enumerate().map(move |(index, key)| {
                (
                    KeyId {
                        property: Some(property),
                        index,
                    },
                    row,
                    key.at,
                )
            })
        });
    let paths = path_keys(cue).iter().enumerate().map(move |(index, key)| {
        (
            KeyId {
                property: None,
                index,
            },
            path_row,
            key.at,
        )
    });
    properties.chain(paths).filter_map(move |(key, row, at)| {
        let time = cue.start + at;
        (time <= cue.end).then(|| {
            (
                key,
                point(
                    axis.x(time),
                    axis.y(axis.key_lane_top(row) + KEY_LANE / 2.0),
                ),
            )
        })
    })
}

pub(super) fn key_hits(
    cue: &Cue,
    axis: Axis,
    region: Bounds<Pixels>,
    graph: Option<&Graph<'_>>,
) -> BTreeSet<KeyId> {
    if let Some(graph) = graph {
        if graph.inline {
            return BTreeSet::new();
        }
        graph
            .keys
            .iter()
            .enumerate()
            .filter(|(index, key)| {
                cue.start + key.at <= cue.end && region.contains(&graph.point(axis, *index))
            })
            .map(|(index, _)| KeyId {
                property: graph.property,
                index,
            })
            .collect()
    } else {
        key_points(cue, axis)
            .filter(|(_, position)| region.contains(position))
            .map(|(key, _)| key)
            .collect()
    }
}

#[derive(Clone, Copy)]
pub(super) enum DragTarget {
    Clips(u64),
    Keys(KeyId),
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct GroupDrag {
    pub(super) target: DragTarget,
    press: Point<Pixels>,
    mouse_time: f64,
    playhead: f64,
    row: usize,
    active: bool,
}

struct Timing<'a> {
    project: &'a Project,
    frames: bool,
}

impl<'a> Timing<'a> {
    fn new(project: &'a Project) -> Self {
        Self {
            project,
            frames: !project.frames.starts().is_empty(),
        }
    }

    fn units(&self, time: f64) -> f64 {
        if self.frames {
            self.project.frame(time) as f64
        } else {
            time
        }
    }

    fn seconds(&self, units: f64) -> f64 {
        if self.frames {
            self.project.frame_time(units as u64)
        } else {
            units
        }
    }

    fn delta(&self, anchor: f64, seconds: f64) -> f64 {
        if self.frames {
            self.units(self.project.snap(anchor + seconds)) - self.units(anchor)
        } else {
            (seconds * self.project.fps).round() / self.project.fps
        }
    }
}

fn shift_keys(project: &Project, cue: &Cue, keys: &BTreeSet<KeyId>, delta: f64) -> Option<Project> {
    let mut edited = cue.clone();
    for &id in keys {
        let at = id.at(cue)? + delta;
        if at < -1e-8 || at > cue.end - cue.start + 1e-8 {
            return None;
        }
        let at = at.clamp(0., cue.end - cue.start);
        if let Some(property) = id.property {
            edited.tracks.get_mut(&property)?.keys[id.index].retime(at);
        } else {
            edited.shape.as_mut()?.retime_key(id.index, at);
        }
    }
    project.validate_cue(&edited).ok()?;
    let mut scene = project.clone();
    *scene.cues.iter_mut().find(|c| c.id == cue.id)? = edited;
    Some(scene)
}

fn key_move(
    project: &Project,
    cue: &Cue,
    keys: &BTreeSet<KeyId>,
    anchor: KeyId,
    raw: f64,
) -> Option<Project> {
    let timing = Timing::new(project);
    let anchor = cue.start + anchor.at(cue)?;
    let delta = timing.delta(anchor, raw);
    if timing.frames
        && keys.iter().any(|&a| {
            let b = KeyId {
                index: a.index + 1,
                ..a
            };
            keys.contains(&b)
                && a.at(cue).zip(b.at(cue)).is_some_and(|(x, y)| {
                    project.frame(cue.start + x) == project.frame(cue.start + y)
                })
        })
    {
        return shift_keys(project, cue, keys, project.snap(anchor + raw) - anchor);
    }
    let start = timing.units(cue.start);
    let end = timing.units(cue.end);
    let separation = if timing.frames { 1.0 } else { 0.00002 };
    let mut lower = f64::NEG_INFINITY;
    let mut upper = f64::INFINITY;
    for &id in keys {
        let at = timing.units(cue.start + id.at(cue)?);
        lower = lower.max(start - at);
        upper = upper.min(end - at);
        if let Some(previous) = id.index.checked_sub(1).map(|index| KeyId { index, ..id })
            && !keys.contains(&previous)
        {
            lower =
                lower.max((timing.units(cue.start + previous.at(cue)?) + separation - at).min(0.0));
        }
        let next = KeyId {
            index: id.index + 1,
            ..id
        };
        if let Some(next_time) = next.at(cue)
            && !keys.contains(&next)
        {
            upper = upper.min((timing.units(cue.start + next_time) - separation - at).max(0.0));
        }
    }
    let delta = delta.clamp(lower.min(0.0), upper.max(0.0));
    if delta == 0.0 {
        return None;
    }
    let mut scene = project.clone();
    let edited = scene.cues.iter_mut().find(|edited| edited.id == cue.id)?;
    for &id in keys {
        let moved = timing.seconds(timing.units(cue.start + id.at(cue)?) + delta) - cue.start;
        if let Some(property) = id.property {
            edited.tracks.get_mut(&property)?.keys[id.index].retime(moved);
        } else {
            edited.shape.as_mut()?.retime_key(id.index, moved);
        }
    }
    project.validate_cue(edited).ok()?;
    Some(scene)
}

fn clip_move(
    project: &Project,
    ids: &BTreeSet<u64>,
    axis: Axis,
    pointer_row: usize,
    drag: GroupDrag,
    raw: f64,
    magnets: Option<f64>,
) -> (Option<Project>, bool, Option<f64>) {
    let DragTarget::Clips(anchor) = drag.target else {
        return (None, false, None);
    };
    let layers = project.layer_ids();
    let layer_index = |layer| layers.iter().position(|&id| id == layer).unwrap_or(0);
    let moving: Vec<_> = project
        .cues
        .iter()
        .filter(|cue| ids.contains(&cue.id))
        .collect();
    let Some(anchor) = moving.iter().find(|cue| cue.id == anchor) else {
        return (None, false, None);
    };
    let first = moving
        .iter()
        .map(|cue| layer_index(cue.layer))
        .min()
        .unwrap_or(0);
    let last = moving
        .iter()
        .map(|cue| layer_index(cue.layer))
        .max()
        .unwrap_or(first);
    let rows = (pointer_row as isize - drag.row as isize)
        .clamp(-(first as isize), (layers.len() - 1 - last) as isize);
    let timing = Timing::new(project);
    let minimum = -moving
        .iter()
        .map(|cue| timing.units(cue.start))
        .fold(f64::INFINITY, f64::min);
    let delta = timing.delta(anchor.start, raw).max(minimum);
    let placements = |delta, offset| {
        moving
            .iter()
            .map(|cue| CuePlacement {
                id: cue.id,
                layer: layers[(layer_index(cue.layer) as isize + rows) as usize],
                start: if delta == 0. {
                    cue.start
                } else {
                    timing.seconds(timing.units(cue.start) + delta)
                } + offset,
                end: if delta == 0. {
                    cue.end
                } else {
                    timing.seconds(timing.units(cue.end) + delta)
                } + offset,
            })
            .collect::<Vec<_>>()
    };

    if let Some(playhead) = magnets
        && raw.abs() > 1e-8
    {
        let sources = moving
            .iter()
            .flat_map(|cue| [cue.start + raw, cue.end + raw])
            .collect::<Vec<_>>();
        let mut scene = None;
        for (from, edge) in super::snapping::targets(
            project,
            axis,
            playhead,
            &sources,
            |id| ids.contains(&id),
            None,
        ) {
            let cue = moving[from / 2];
            let at = if from % 2 == 0 { cue.start } else { cue.end };
            let aligned = timing.units(edge) - timing.units(at);
            if aligned < minimum {
                continue;
            }
            let offset = edge
                - if aligned == 0. {
                    at
                } else {
                    timing.seconds(timing.units(at) + aligned)
                };
            if scene
                .get_or_insert_with(|| project.clone())
                .place_cues(&placements(aligned, offset))
                .is_ok()
            {
                return (scene, false, Some(edge));
            }
        }
    }
    if rows == 0 && delta.abs() < 1e-8 {
        return (None, false, None);
    }
    let mut scene = project.clone();
    match scene.place_cues(&placements(delta, 0.)) {
        Ok(()) => (Some(scene), false, None),
        Err(_) => (None, true, None),
    }
}

impl Editor {
    pub(super) fn select_timeline_clip(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = std::mem::take(&mut self.timeline_selection.clips);
        self.select(id, false, window, cx);
        self.timeline_selection.clips = selection;
    }

    pub(super) fn select_timeline_key(
        &mut self,
        key: KeyId,
        toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        let Some(time) = self.cue().and_then(|cue| Some(cue.start + key.at(cue)?)) else {
            return;
        };
        let next = key
            .property
            .map_or(super::graph::Target::Shape, super::graph::Target::Cue);
        if self.graph_target() != next {
            self.graph_range = None;
        }
        self.formatting_editor.inline_key = None;
        self.formatting_editor.inline_keys.clear();
        let keys = &mut self.timeline_selection.keys;
        if toggle {
            if !keys.remove(&key) {
                keys.insert(key);
            }
        } else if !keys.contains(&key) {
            keys.clear();
            keys.insert(key);
        }
        if let Some(property) = key.property {
            self.choose_property(property, cx);
            if self.timeline_selection.keys.contains(&key) {
                self.key = Some(key.index);
            }
        } else {
            self.key = None;
        }
        if !toggle && self.timeline_selection.keys.len() == 1 {
            if key.property.is_some() {
                self.select_property_key(key.index, window, cx);
            } else {
                self.seek(time, window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn begin_group_drag(
        &mut self,
        target: DragTarget,
        axis: Axis,
        at: Point<Pixels>,
        playhead: f64,
    ) {
        self.timeline_drag = Some(TimelineDrag::Group(GroupDrag {
            target,
            press: at,
            mouse_time: axis.time(at.x),
            playhead,
            row: axis.cue_lane_at(at.y).unwrap_or(0),
            active: false,
        }));
    }

    pub(super) fn update_group_drag(
        &mut self,
        mut drag: GroupDrag,
        axis: Axis,
        position: Point<Pixels>,
        window: &Window,
    ) {
        if !drag.active && (position - drag.press).magnitude() < 4.0 {
            return;
        }
        drag.active = true;
        self.timeline_drag = Some(TimelineDrag::Group(drag));
        let raw = axis.time(position.x.clamp(axis.start_x(), axis.end_x())) - drag.mouse_time;
        let (scene, blocked, snap) = match drag.target {
            DragTarget::Clips(_) => {
                let row = axis.cue_lane_at(position.y).unwrap_or_else(|| {
                    if position.y < axis.bounds.top() {
                        0
                    } else {
                        axis.cue_lanes.saturating_sub(1)
                    }
                });
                clip_move(
                    &self.document.project,
                    &self.timeline_selection.clips,
                    axis,
                    row,
                    drag,
                    raw,
                    super::snapping::enabled(window, drag.playhead),
                )
            }
            DragTarget::Keys(anchor) => {
                let Some(cue) = self.cue() else { return };
                let project = &self.document.project;
                let keys = &self.timeline_selection.keys;
                let at = cue.start + anchor.at(cue).unwrap_or_default();
                let snap = super::snapping::enabled(window, drag.playhead).and_then(|playhead| {
                    super::snapping::targets(
                        project,
                        axis,
                        playhead,
                        &[at + raw],
                        |id| id == cue.id,
                        Some(&keys.iter().filter_map(|k| k.at(cue)).collect::<Vec<_>>()),
                    )
                    .find_map(|(_, edge)| {
                        shift_keys(project, cue, keys, edge - at).map(|p| (p, edge))
                    })
                });
                match snap {
                    Some((p, edge)) => (Some(p), false, Some(edge)),
                    None => (key_move(project, cue, keys, anchor, raw), false, None),
                }
            }
        };
        self.timeline_selection.blocked = blocked;
        self.timeline_selection.snap = snap;
        self.timeline_motion.scene = scene;
    }

    pub(super) fn finish_marquee(
        &mut self,
        marquee: Marquee,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = self.timeline_axis();
        let bounds = marquee.bounds(axis, self.timeline_viewport.get());
        match marquee.area {
            Area::Clips => {
                let visible = super::clips(
                    &self.document.project,
                    &self.document.project.layer_ids(),
                    self.view,
                );
                self.timeline_selection.clips = bounds.map_or_else(BTreeSet::new, |bounds| {
                    clip_hits(axis, bounds, &visible).collect()
                });
                let primary = self
                    .selected
                    .filter(|id| self.timeline_selection.clips.contains(id))
                    .or_else(|| {
                        visible
                            .iter()
                            .map(|clip| clip.id)
                            .find(|id| self.timeline_selection.clips.contains(id))
                    });
                if let Some(id) = primary {
                    self.timeline_selection.keys.clear();
                    self.key = None;
                    self.select_timeline_clip(id, window, cx);
                } else {
                    self.clear_cue_selection(cx);
                }
            }
            Area::Keys | Area::Curve => {
                let hits = self
                    .cue()
                    .zip(bounds)
                    .map_or_else(BTreeSet::new, |(cue, bounds)| {
                        let graph = (marquee.area == Area::Curve).then(|| {
                            Graph::new(
                                cue,
                                &self.graph_target(),
                                self.key,
                                None,
                                self.graph_range,
                                self.graph_channel,
                            )
                        });
                        key_hits(cue, axis, bounds, graph.as_ref())
                    });
                if !marquee.additive {
                    self.timeline_selection.keys.clear();
                }
                self.formatting_editor.inline_key = None;
                self.formatting_editor.inline_keys.clear();
                self.timeline_selection.keys.extend(hits);
                self.key = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Axis, BTreeSet, DragTarget, GroupDrag, KeyId, Project, Property, clip_move, key_move,
    };
    use crate::model::{
        FrameGrid, Value,
        vector::{Kind, Shape},
    };
    use gpui::{Bounds, point, px, size};

    #[test]
    fn background_edits_follow_surviving_keys_by_property_and_time() {
        let mut p = Project::default();
        p.add(0., 3., "test");
        let before = &mut p.cues[0];
        let t = before.track_mut(Property::X);
        t.set_key(1., Value::Scalar(0.1));
        t.set_key(2., Value::Scalar(0.2));
        let mut after = before.clone();
        let t = after.track_mut(Property::X);
        t.remove_key(1);
        t.set_key(0., Value::Scalar(0.3));
        let mut selection = super::Selection::default();
        selection.keys = (0..2)
            .map(|index| KeyId {
                property: Some(Property::X),
                index,
            })
            .collect();
        let mut active = Some(0);
        selection.remap_keys(before, &after, Property::X, &mut active);
        assert_eq!(active, Some(1));
        assert_eq!(selection.keys.len(), 1);
        assert_eq!(selection.keys.first().unwrap().at(&after), Some(1.));
    }

    #[test]
    fn moves_property_and_path_keys_by_a_shared_frame_delta() {
        let mut project = Project {
            frames: FrameGrid::new(vec![0.0, 0.02, 0.08, 0.14, 0.21, 0.30], 0.4, 24.0),
            ..Project::default()
        };
        project.add(0.0, 0.30, "");
        let cue = &mut project.cues[0];
        let track = cue.track_mut(Property::X);
        track.set_key(0.02, Value::Scalar(0.2));
        track.set_key(0.08, Value::Scalar(0.3));
        track.set_key(0.21, Value::Scalar(0.7));
        let mut shape = Shape::primitive(Kind::Rectangle, 0.3, 0.25);
        shape.add_key(0.0);
        shape.add_key(0.02);
        cue.shape = Some(shape);
        let x = KeyId {
            property: Some(Property::X),
            index: 0,
        };
        let next = KeyId {
            property: Some(Property::X),
            index: 1,
        };
        let path = KeyId {
            property: None,
            index: 1,
        };
        let keys = BTreeSet::from([x, next, path]);
        let result = key_move(&project, &project.cues[0], &keys, x, 0.20).unwrap();
        assert_eq!(x.at(&result.cues[0]), Some(0.08));
        assert_eq!(next.at(&result.cues[0]), Some(0.14));
        assert_eq!(path.at(&result.cues[0]), Some(0.08));
        assert_eq!(project.cues[0].tracks[&Property::X].keys[0].at, 0.02);
        assert_eq!(
            result.cues[0].tracks[&Property::X].keys[1].value,
            Value::Scalar(0.3)
        );
    }

    #[test]
    fn clip_move_can_enter_another_selected_clips_old_range() {
        let mut project = Project::default();
        let first = project.add(1.0, 2.0, "One");
        let second = project.add(2.0, 3.0, "Two");
        project.add(4.0, 5.0, "Other");
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1126.0), px(100.0)));
        let axis = Axis::new(super::super::View::default(), bounds);
        let group = GroupDrag {
            target: DragTarget::Clips(first),
            press: bounds.origin,
            mouse_time: 1.0,
            playhead: 0.,
            row: 0,
            active: true,
        };
        let ids = BTreeSet::from([first, second]);

        let (moved, blocked, _) = clip_move(&project, &ids, axis, 0, group, 1.0, None);
        assert!(!blocked);
        let moved = moved.unwrap();
        assert_eq!((moved.cues[0].start, moved.cues[1].start), (2.0, 3.0));
        let (moved, blocked, _) = clip_move(&project, &ids, axis, 0, group, 2.0, None);
        assert!(blocked && moved.is_none());
        assert_eq!((project.cues[0].start, project.cues[1].start), (1.0, 2.0));
    }

    #[test]
    fn clip_group_snaps_to_the_nearest_edge_that_fits() {
        let mut project = Project::default();
        let first = project.add(1.0, 2.0, "One");
        let second = project.add(2.0, 3.0, "Two");
        project.add(4.0, 5.0, "Destination");
        project.add_layer_cue(3.8, 4.02, "Closer edge on another layer", 1);
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1126.0), px(100.0)));
        let axis = Axis::new(super::super::View::default(), bounds);
        let group = GroupDrag {
            target: DragTarget::Clips(first),
            press: bounds.origin,
            mouse_time: 1.0,
            playhead: 0.,
            row: 0,
            active: true,
        };
        let ids = BTreeSet::from([first, second]);

        let (moved, blocked, snap) = clip_move(&project, &ids, axis, 0, group, 1.02, Some(0.));
        assert_eq!((blocked, snap), (false, Some(4.0)));
        let moved = moved.unwrap();
        assert_eq!((moved.cues[0].start, moved.cues[1].end), (2.0, 4.0));
    }
}
