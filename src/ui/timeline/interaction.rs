use std::time::Instant;

use gpui::*;

use super::graph::Target;
use crate::model::Project;
use crate::ui::Editor;
use crate::ui::drawing::contains;

use super::{
    Axis, CURVE_LABEL_HEIGHT, Clip, ClipPlacement, Graph, KEY_LANE, MIN_EDITABLE_CLIP_WIDTH,
    NewLayer, RangePane, TimelineDrag, animated_tracks, clip_bounds, editable_clip_bounds,
    retime_key,
    selection::{Area, DragTarget, KeyId, Marquee, key_points},
    trim_handles,
};

impl Editor {
    pub(super) fn layer_at(&self, axis: Axis, y: Pixels) -> Option<i32> {
        let row = axis.cue_lane_at(y)?;
        self.document.project.layer_ids().get(row).copied()
    }

    fn clip_target(
        &self,
        axis: Axis,
        y: Pixels,
        layers: &[i32],
        origin: i32,
        previous: Option<NewLayer>,
    ) -> (i32, Option<NewLayer>) {
        let viewport = self.timeline_viewport.get();
        let top = axis.bounds.top();
        let bottom = axis.y(axis.lane * layers.len() as f32);
        let edge = px(axis.lane * 0.22);
        let above = if previous == Some(NewLayer::Above) {
            px(axis.lane) - edge
        } else {
            edge
        };
        if top + edge >= viewport.top()
            && (top - px(16.0)..=top + above).contains(&y)
            && let Some(layer) = self.document.project.next_outer_layer(true)
        {
            return (layer, Some(NewLayer::Above));
        }
        if bottom - edge <= viewport.bottom()
            && (bottom - edge..=bottom + px(22.0)).contains(&y)
            && let Some(layer) = self.document.project.next_outer_layer(false)
        {
            return (layer, Some(NewLayer::Below));
        }
        let y = if previous == Some(NewLayer::Above) {
            y - px(axis.lane)
        } else {
            y
        };
        let row = axis.cue_lane_at(y);
        (
            row.and_then(|row| layers.get(row).copied())
                .unwrap_or(origin),
            None,
        )
    }

    pub(in crate::ui) fn timeline_preview_project(&self) -> &Project {
        if let Some(project) = self.timing_preview_project() {
            return project;
        }
        self.timeline_motion
            .scene
            .as_ref()
            .unwrap_or(&self.document.project)
    }

    pub(in crate::ui) fn cancel_placement_drag(&mut self) {
        let now = Instant::now();
        if let Some(TimelineDrag::Clip { id, layer, .. }) = self.timeline_drag
            && let Some(row) = self
                .document
                .project
                .layer_ids()
                .iter()
                .position(|&id| id == layer)
        {
            self.timeline_motion.preview_clip(id, row, row, now);
        }
        self.timeline_motion.restore_rows(now);
        self.timeline_motion.scene = None;
        self.timeline_selection.blocked = false;
        self.timeline_selection.snap = None;
        self.timeline_drag = None;
    }

    pub(super) fn cue_at(&self, axis: Axis, at: Point<Pixels>) -> Option<Clip> {
        let row = axis.cue_lane_at(at.y)?;
        let layer = self.document.project.layer_ids().get(row).copied()?;
        self.document
            .project
            .cues
            .iter()
            .filter(|cue| {
                cue.layer == layer && cue.end > axis.view.start && cue.start < axis.view.end()
            })
            .find_map(|cue| {
                let clip = Clip::new(cue, row);
                contains(editable_clip_bounds(axis, &clip)?, at).then_some(clip)
            })
    }

    pub(in crate::ui) fn finish_timeline_drag(
        &mut self,
        button: MouseButton,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = self.timeline_drag
            && drag.button() == button
        {
            self.timeline_drag = None;
            let scene = self.timeline_motion.scene.take();
            let blocked = std::mem::take(&mut self.timeline_selection.blocked);
            self.timeline_selection.snap = None;
            match drag {
                TimelineDrag::Scrub(_) => self.seek(self.playback.time, window, cx),
                TimelineDrag::Marquee(marquee) => self.finish_marquee(marquee, window, cx),
                TimelineDrag::Group(drag) => {
                    if let Some(project) = scene {
                        match drag.target {
                            DragTarget::Keys(_) => self
                                .document
                                .project
                                .apply_timeline_scene(project, self.selected),
                            DragTarget::Clips(_) => self.document.project.apply_timeline_scene(
                                project,
                                self.timeline_selection.clips.iter().copied(),
                            ),
                        }
                        if let Some(cue) = self.cue() {
                            self.selected_layer = Some(cue.layer);
                        }
                        let keys = std::mem::take(&mut self.timeline_selection.keys);
                        self.note_change(cx);
                        self.timeline_selection.keys = keys;
                        self.sync_inspector(self.playback.time, true, window, cx);
                    } else if blocked {
                        self.report(
                            "Selected clips would overlap another clip on the same layer",
                            cx,
                        );
                    }
                }
                TimelineDrag::Layer { from, to, .. } => {
                    let layers = self.document.project.layer_ids();
                    if let (Some(a), Some(b)) = (
                        layers.iter().position(|&layer| layer == from),
                        layers.iter().position(|&layer| layer == to),
                    ) {
                        self.timeline_motion.commit_rows(a, b);
                    }
                    self.reorder_timeline_layer(from, to, window, cx);
                }
                TimelineDrag::Clip {
                    id,
                    layer,
                    draft: Some(draft),
                    ..
                } if self.selected == Some(id) => {
                    self.place_selected_cue(draft.layer, draft.start, draft.end, cx);
                    if draft.allowed {
                        if let Some(new_layer) = draft.new_layer {
                            self.timeline_motion
                                .commit_new_row(new_layer == NewLayer::Above, Instant::now());
                        }
                        self.sync_inspector(self.playback.time, true, window, cx);
                    } else if let Some(row) = self
                        .document
                        .project
                        .layer_ids()
                        .iter()
                        .position(|&id| id == layer)
                    {
                        self.timeline_motion
                            .preview_clip(id, row, row, Instant::now());
                    }
                }
                _ => {}
            }
            cx.notify();
        }
    }

    pub(in crate::ui) fn release_timeline_drag(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(
            drag @ (TimelineDrag::Clip { .. } | TimelineDrag::Group(_) | TimelineDrag::Marquee(_)),
        ) = self.timeline_drag
            && drag.button() == event.button
        {
            self.update_timeline_drag(drag, event.position, window, cx);
        }
        self.finish_timeline_drag(event.button, window, cx);
    }

    pub(super) fn timeline_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = self.timeline_axis();
        let playhead = self.playback.time;
        let at = event.position;
        if !contains(self.timeline_viewport.get(), at) {
            return;
        }
        let toggle = event.modifiers.control || event.modifiers.platform;
        let pan =
            event.button == MouseButton::Middle || (event.modifiers.shift && event.modifiers.alt);
        if self.track_sync.is_some() && !pan {
            if at.x >= axis.start_x() && event.button == MouseButton::Left {
                self.focus.focus(window);
                self.timeline_drag = Some(TimelineDrag::Scrub(event.button));
                self.start_scrub(axis.time(at.x), window, cx);
            }
            return;
        }
        let clip = (!pan && at.x >= axis.start_x())
            .then(|| self.cue_at(axis, at))
            .flatten();
        if event.button == MouseButton::Left
            && toggle
            && let Some(clip) = &clip
        {
            let id = clip.id;
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            if self.timeline_selection.clips.is_empty()
                && let Some(cue) = self.cue()
                && axis.x(cue.end) - axis.x(cue.start) >= MIN_EDITABLE_CLIP_WIDTH
            {
                self.timeline_selection.clips.insert(cue.id);
            }
            if self.timeline_selection.clips.remove(&id) {
                if self.selected == Some(id) {
                    if let Some(&next) = self.timeline_selection.clips.first() {
                        self.select_timeline_clip(next, window, cx);
                    } else {
                        self.clear_cue_selection(cx);
                    }
                }
            } else {
                self.timeline_selection.clips.insert(id);
                self.select_timeline_clip(id, window, cx);
            }
            self.focus.focus(window);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if event.button == MouseButton::Left
            && !pan
            && at.x >= axis.start_x()
            && ((toggle && at.y < axis.y(axis.key_lane_top(0)))
                || (event.modifiers.shift && clip.is_some()))
        {
            self.begin_cue_range(event, axis, RangePane::Timeline, window, cx);
            return;
        }
        if event.button == MouseButton::Left
            && !pan
            && at.x >= axis.start_x()
            && let Some(row) = axis.key_lane_at(at.y)
        {
            if self.inline_key_press(row, axis, event, window, cx) {
                return;
            }
            let nearest = self.cue().and_then(|cue| {
                let hits = key_points(cue, axis)
                    .filter(|(_, position)| {
                        (position.y - at.y).abs() <= px(KEY_LANE / 2.0)
                            && (position.x - at.x).abs() <= px(7.0)
                    })
                    .map(|(key, position)| (key, (position.x - at.x).abs()))
                    .collect::<Vec<_>>();
                let best = hits.iter().map(|(_, d)| *d).min()?;
                let group = hits
                    .iter()
                    .filter(|(_, d)| *d <= best + px(2.))
                    .map(|(id, _)| *id)
                    .collect::<Vec<_>>();
                let last = group
                    .iter()
                    .position(|key| self.timeline_selection.keys.contains(key));
                Some(group[last.map_or(0, |i| (i + 1) % group.len())])
            });
            self.focus.focus(window);
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            if let Some(key) = nearest {
                self.select_timeline_key(key, toggle, window, cx);
                if !toggle {
                    self.begin_group_drag(DragTarget::Keys(key), axis, at, playhead);
                }
            } else if event.click_count > 1 {
                let time = self.document.project.snap(axis.time(at.x));
                let property = self
                    .cue()
                    .and_then(|cue| animated_tracks(cue).nth(row).map(|(p, _)| p));
                if let Some(property) = property {
                    self.choose_property(property, cx);
                    self.toggle_key_at(property, time, cx);
                } else {
                    self.toggle_path_key_at(time, cx);
                }
                self.seek(time, window, cx);
            } else {
                self.timeline_drag = Some(TimelineDrag::Marquee(Marquee {
                    origin: at,
                    end: at,
                    area: Area::Keys,
                    additive: toggle,
                }));
            }
            cx.stop_propagation();
            return;
        }
        if event.button == MouseButton::Left && self.cue().is_some() {
            let top = axis.y(axis.graph_top());
            if (top..top + px(CURVE_LABEL_HEIGHT)).contains(&at.y)
                && at.x >= axis.end_x() - px(56.0)
                && self.graph_range.take().is_some()
            {
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if at.x < axis.start_x() {
            if event.button == MouseButton::Left
                && let Some(layer) = self.layer_at(axis, at.y)
            {
                if event.click_count == 2 {
                    self.rename_layer(layer, window, cx);
                } else {
                    self.select_layer(layer, window, cx);
                    self.timeline_drag = Some(TimelineDrag::Layer {
                        from: layer,
                        to: layer,
                        press: at.y,
                    });
                }
                cx.stop_propagation();
            }
            return;
        }
        self.focus.focus(window);
        self.view_transition = None;
        let unsnapped = axis.time(at.x);
        let time = self.document.project.snap(unsnapped);
        if event.button == MouseButton::Middle || (event.modifiers.shift && event.modifiers.alt) {
            self.begin_timeline_pan(event, window, cx);
            return;
        }
        if at.y >= axis.y(axis.graph_top()) {
            if let Some(cue) = self.cue() {
                let target = self.graph_target();
                let graph = Graph::new(
                    cue,
                    &target,
                    self.selected_graph_key(self.show_playhead_keys()),
                    self.timeline_drag,
                    self.graph_range,
                    self.graph_channel,
                );
                let near = |point: Point<Pixels>| {
                    (point.x - at.x).abs() <= px(7.0) && (point.y - at.y).abs() <= px(7.0)
                };
                let handle = graph
                    .handles()
                    .find(|(index, incoming)| near(graph.handle(axis, *index, *incoming)));
                if !toggle && let Some((index, incoming)) = handle {
                    self.timeline_drag = Some(TimelineDrag::Handle {
                        index,
                        incoming,
                        range: graph.range,
                    });
                    return;
                }
                if let Some((index, _)) = graph
                    .keys
                    .iter()
                    .enumerate()
                    .find(|(i, _)| near(graph.point(axis, *i)))
                {
                    let range = graph.range;
                    if let Target::Inline(address) = target {
                        let time = cue.start + graph.keys[index].at;
                        self.select_inline_key(address, index);
                        self.seek(time, window, cx);
                        self.timeline_drag = Some(TimelineDrag::Key {
                            playhead,
                            index,
                            range,
                            press: Some(at),
                        });
                    } else {
                        let key = KeyId {
                            property: graph.property,
                            index,
                        };
                        self.select_timeline_key(key, toggle, window, cx);
                        if !toggle {
                            if self.timeline_selection.keys.len() > 1 {
                                self.begin_group_drag(DragTarget::Keys(key), axis, at, playhead);
                            } else {
                                self.timeline_drag = Some(TimelineDrag::Key {
                                    playhead,
                                    index,
                                    range,
                                    press: Some(at),
                                });
                            }
                        }
                    }
                    cx.notify();
                    return;
                }
                if event.click_count > 1 {
                    if !(cue.start..=cue.end).contains(&time) {
                        return;
                    }
                    let local = cue.local(time);
                    if let Target::Cue(property) = target {
                        self.toggle_key_at(property, time, cx);
                    } else if let Some(index) = self
                        .cue_mut()
                        .and_then(|cue| target.editable(cue))
                        .and_then(|track| track.insert(local))
                    {
                        if let Target::Inline(address) = target {
                            self.select_inline_key(address, index);
                        } else {
                            self.clear_key_selection();
                            self.timeline_selection.keys.insert(KeyId {
                                property: None,
                                index,
                            });
                        }
                        self.note_graph_change(cx);
                        self.seek(time, window, cx);
                    }
                    return;
                }
                if graph.inline {
                    self.seek(time, window, cx);
                    return;
                }
            }
        } else if let Some(clip) = clip {
            let edge = trim_handles(axis, &clip, clip_bounds(axis, &clip))
                .find_map(|(edge, bounds)| contains(bounds, at).then_some(edge))
                .unwrap_or(0);
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            if self.timeline_selection.clips.len() > 1
                && self.timeline_selection.clips.contains(&clip.id)
            {
                self.select_timeline_clip(clip.id, window, cx);
                if self.document.project.cues.iter().any(|cue| {
                    self.timeline_selection.clips.contains(&cue.id)
                        && axis.x(cue.end) - axis.x(cue.start) < MIN_EDITABLE_CLIP_WIDTH
                }) {
                    self.report("Zoom in to move all selected clips", cx);
                    return;
                }
                self.begin_group_drag(DragTarget::Clips(clip.id), axis, at, playhead);
                return;
            }
            self.select(clip.id, false, window, cx);
            self.timeline_drag = Some(TimelineDrag::Clip {
                id: clip.id,
                start: clip.start,
                end: clip.end,
                mouse_at: unsnapped,
                edge,
                layer: self.cue().map_or(0, |cue| cue.layer),
                press_y: at.y,
                draft: None,
            });
            return;
        }
        let area = if at.y < axis.y(axis.cue_lanes as f32 * axis.lane) || self.cue().is_none() {
            Area::Clips
        } else if at.y < axis.y(axis.graph_top()) {
            Area::Keys
        } else {
            Area::Curve
        };
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.timeline_drag = Some(TimelineDrag::Marquee(Marquee {
            origin: at,
            end: at,
            area,
            additive: toggle,
        }));
        cx.stop_propagation();
        cx.notify();
    }

    pub(in crate::ui) fn move_timeline(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.timeline_drag else {
            return;
        };
        if event.pressed_button != Some(drag.button()) {
            self.finish_timeline_drag(drag.button(), window, cx);
            self.finish_history();
            return;
        }
        self.update_timeline_drag(drag, event.position, window, cx);
    }

    fn update_timeline_drag(
        &mut self,
        drag: TimelineDrag,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bounds = if matches!(drag, TimelineDrag::Scrub(_)) {
            self.ruler_bounds.get()
        } else {
            self.timeline_bounds.get()
        };
        let axis = Axis::new(self.view, bounds).with_lanes(
            self.track_lane_height(),
            self.cue_lanes.get(),
            self.key_lane_count(),
        );
        let at = axis.time(position.x.clamp(axis.start_x(), axis.end_x()));
        let time = self.document.project.snap(at);
        match drag {
            TimelineDrag::Scrub(_) => {
                self.scrub_to(if self.has_video_preview() { at } else { time }, window, cx)
            }
            TimelineDrag::Pan {
                origin,
                time,
                tracks,
                ..
            } => {
                let delta = position - origin;
                self.view.start =
                    time - f64::from(f32::from(delta.x)) / axis.width() * self.view.span;
                self.clamp_time_scroll();
                self.scroll_track(tracks - delta.y);
                cx.notify();
            }
            TimelineDrag::Layer { from, to, press } => {
                let layers = self.document.project.layer_ids();
                let row = axis.cue_lane_at(position.y);
                if (from != to || (position.y - press).abs() >= px(4.0))
                    && let Some(row) = row
                    && let Some(&target) = layers.get(row)
                    && target != to
                    && let Some(original) = layers.iter().position(|&id| id == from)
                {
                    self.timeline_motion
                        .preview_rows(layers.len(), original, row, Instant::now());
                    self.timeline_motion.scene = if from == target {
                        None
                    } else {
                        let mut scene = self.document.project.clone();
                        scene.move_layer(from, target);
                        Some(scene)
                    };
                    self.timeline_drag = Some(TimelineDrag::Layer {
                        from,
                        to: target,
                        press,
                    });
                    cx.notify();
                }
            }
            TimelineDrag::Clip {
                id,
                start,
                end,
                mouse_at,
                edge,
                layer,
                press_y,
                draft: previous,
            } => {
                let layers = self.document.project.layer_ids();
                let (target, new_layer) = if edge == 0 && (position.y - press_y).abs() >= px(4.0) {
                    self.clip_target(
                        axis,
                        position.y,
                        &layers,
                        layer,
                        previous.and_then(|draft| draft.new_layer),
                    )
                } else {
                    (layer, None)
                };
                let mut placement = ClipPlacement {
                    layer: target,
                    start,
                    end,
                    allowed: false,
                    swap_cue: None,
                    new_layer,
                    snap: None,
                };
                placement.retime(
                    &self.document.project,
                    axis,
                    id,
                    edge,
                    at - mouse_at,
                    super::snapping::enabled(window, self.playback.time),
                );
                let draft = ((layer, start, end) != (target, placement.start, placement.end))
                    .then_some(placement);
                if draft != previous {
                    let now = Instant::now();
                    if let Some(new_layer) = new_layer {
                        self.timeline_motion.open_row(
                            layers.len(),
                            new_layer == NewLayer::Above,
                            now,
                        );
                    } else if previous.is_some_and(|draft| draft.new_layer.is_some()) {
                        self.timeline_motion.restore_rows(now);
                    }
                    if let Some(from) = layers.iter().position(|&id| id == layer) {
                        let to = match new_layer {
                            Some(NewLayer::Above) => 0,
                            Some(NewLayer::Below) => layers.len(),
                            None => layers.iter().position(|&id| id == target).unwrap_or(from),
                        };
                        self.timeline_motion.preview_clip(id, from, to, now);
                    }
                    self.timeline_motion.scene = draft
                        .filter(|draft| draft.allowed && edge == 0)
                        .and_then(|draft| {
                            let mut scene = self.document.project.clone();
                            scene
                                .place_cue(id, draft.layer, draft.start, draft.end)
                                .ok()?;
                            Some(scene)
                        });
                    self.timeline_drag = Some(TimelineDrag::Clip {
                        id,
                        start,
                        end,
                        mouse_at,
                        edge,
                        layer,
                        press_y,
                        draft,
                    });
                    cx.notify();
                }
            }
            TimelineDrag::Group(drag) => {
                self.update_group_drag(drag, axis, position, window);
                cx.notify();
            }
            TimelineDrag::Marquee(mut marquee) => {
                marquee.end = position;
                self.timeline_drag = Some(TimelineDrag::Marquee(marquee));
                cx.notify();
            }
            TimelineDrag::Key {
                playhead,
                index,
                range,
                press,
            } => {
                if let Some(press) = press {
                    if (position - press).magnitude() < 4.0 {
                        return;
                    }
                    self.timeline_drag = Some(TimelineDrag::Key {
                        playhead,
                        index,
                        range,
                        press: None,
                    });
                }
                let Some(cue) = self.cue() else {
                    return;
                };
                let target = self.graph_target();
                let graph = Graph::new(
                    cue,
                    &target,
                    Some(index),
                    Some(drag),
                    None,
                    self.graph_channel,
                );
                if index >= graph.keys.len() {
                    return;
                }
                let previous = index.checked_sub(1).map(|i| graph.keys[i].at);
                let next = graph.keys.get(index + 1).map(|key| key.at);
                let project = &self.document.project;
                let snapped = super::snapping::enabled(window, playhead).and_then(|playhead| {
                    super::snapping::targets(
                        project,
                        axis,
                        playhead,
                        &[at],
                        |id| id == cue.id,
                        Some(&[graph.keys[index].at]),
                    )
                    .map(|(_, t)| t)
                    .find(|&t| {
                        (cue.start..=cue.end).contains(&t)
                            && previous.is_none_or(|v| t - cue.start > v + 1e-5)
                            && next.is_none_or(|v| t - cue.start < v - 1e-5)
                    })
                });
                let to = snapped
                    .or_else(|| retime_key(project, cue, at, previous, next, 0.00002))
                    .unwrap_or(cue.start + graph.keys[index].at);
                let local = to - cue.start;
                let channel = self.graph_channel;
                let Some(track) = self.cue_mut().and_then(|cue| target.editable(cue)) else {
                    return;
                };
                track.move_key(index, local, range.value(axis, position.y), channel);
                self.seek(to, window, cx);
                self.note_graph_change(cx);
            }
            TimelineDrag::Handle {
                index,
                incoming,
                range,
            } => {
                let target = self.graph_target();
                let channel = self.graph_channel;
                let Some(cue) = self.cue_mut() else { return };
                let local = at - cue.start;
                if target
                    .editable(cue)
                    .and_then(|track| {
                        track.move_handle(
                            index,
                            incoming,
                            local,
                            range.value(axis, position.y),
                            channel,
                        )
                    })
                    .is_none()
                {
                    return;
                }
                self.note_graph_change(cx);
                self.sync_inspector(self.playback.time, false, window, cx);
            }
        }
    }
}
