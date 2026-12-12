use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Instant;

use gpui::{prelude::*, *};

use crate::model::{Cue, FrameGrid, Property};
use crate::ui::Editor;
use crate::ui::drawing::{contains, diamond, fill_rect, label, offset, pixel_line, snap_bounds};
use crate::ui::theme::{Palette, mix, palette, radii};

use super::{
    Axis, Clip, CueRangeDrag, GUTTER, Graph, KEY_LANE, NewLayer, Range, RangePane, SCROLLBAR,
    TimelineDrag, View, animated_tracks, clip_bounds, clip_bounds_at, clips, cue_key_lanes,
    paint_cue_overview, path_keys,
    ruler::{grid, playhead},
    selection::{Area, KeyId, clip_hits, key_hits},
    timeline_height, trim_handles,
};

const LAYER_NAME_SIZE: f32 = 11.0;
const LAYER_NAME_LINE: f32 = LAYER_NAME_SIZE + 4.0;

impl Editor {
    pub(in crate::ui) fn timeline(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let layers = self
            .timing_preview_project()
            .unwrap_or(&self.document.project)
            .layer_ids();
        let project = if self.track_sync.is_some()
            || matches!(self.timeline_drag, Some(TimelineDrag::Group(_)))
        {
            self.timeline_preview_project()
        } else {
            &self.document.project
        };
        let mut visible = clips(project, &layers, self.timeline_axis().cue_paint_view());
        let cue_lanes = layers.len();
        self.cue_lanes.set(cue_lanes);
        let names: Vec<_> = layers
            .iter()
            .map(|id| project.layers.get(id).cloned().unwrap_or_default())
            .collect();
        let active_layer = self.selected_layer;
        let (rows, sliding_clip, moving) = self.timeline_motion.frame(cue_lanes, Instant::now());
        let dragging_clip = matches!(self.timeline_drag, Some(TimelineDrag::Clip { edge: 0, .. }));
        let (clip_draft, new_layer) = match self.timeline_drag {
            Some(TimelineDrag::Clip {
                id,
                layer,
                draft: Some(draft),
                ..
            }) => {
                let row = match draft.new_layer {
                    Some(NewLayer::Above) => Some(0),
                    Some(NewLayer::Below) => Some(cue_lanes),
                    None => layers.iter().position(|&layer| layer == draft.layer),
                };
                if let Some(other) = draft.swap_cue
                    && let Some(clip) = visible.iter_mut().find(|clip| clip.id == other)
                    && let Some(source) = layers.iter().position(|&id| id == layer)
                {
                    clip.lane = source;
                }
                let clip = row
                    .zip(self.document.project.cues.iter().find(|cue| cue.id == id))
                    .map(|(row, cue)| {
                        let mut clip = Clip::new(cue, row);
                        clip.start = draft.start;
                        clip.end = draft.end;
                        (clip, draft.allowed)
                    });
                (clip, draft.new_layer)
            }
            _ => (None, None),
        };
        let layer_drop = match self.timeline_drag {
            Some(TimelineDrag::Layer { from, to, .. }) if from != to => {
                layers.iter().position(|&layer| layer == to)
            }
            _ => None,
        };
        let drop_row = layer_drop.map(|row| (row, true)).or_else(|| {
            clip_draft
                .as_ref()
                .map(|(clip, allowed)| (clip.lane, *allowed))
        });
        let layout_rows = cue_lanes + usize::from(new_layer.is_some());
        let outer_slots = (
            dragging_clip && self.document.project.next_outer_layer(true).is_some(),
            dragging_clip && self.document.project.next_outer_layer(false).is_some(),
        );
        let state = self.timeline_bounds.clone();
        let viewport_state = self.timeline_viewport.clone();
        let scroll = self.timeline_y;
        let lane = self.track_lane_height();
        let rename = self.layer_edit.as_ref().and_then(|edit| {
            let index = layers.iter().position(|&layer| layer == edit.layer)?;
            Some((
                index,
                rows[index],
                edit.field(p, px(LAYER_NAME_SIZE), px(LAYER_NAME_LINE)),
            ))
        });
        let editing_row = rename.as_ref().map(|(index, _, _)| *index);
        let view = self.view;
        let time = self.timeline_position(self.playback.time);
        let frames = self.document.project.frames.clone();
        let markers = self.document.project.markers.clone();
        let selected = project
            .cues
            .iter()
            .find(|cue| Some(cue.id) == self.selected)
            .filter(|_| self.track_sync.is_none())
            .cloned();
        let clip_selection = self.timeline_selection.clips.clone();
        let key_selection = self.timeline_selection.keys.clone();
        let blocked = self.timeline_selection.blocked;
        let trim_clip = (self.track_sync.is_none() && clip_selection.len() < 2)
            .then(|| visible.iter().find(|clip| Some(clip.id) == self.selected))
            .flatten()
            .cloned();
        let trim_id = trim_clip.as_ref().map(|clip| clip.id);
        let key_lanes = selected.as_ref().map_or(0, cue_key_lanes);
        let fps = self.document.project.fps;
        let show_playhead_keys = self.show_playhead_keys();
        let current_frame = show_playhead_keys.then(|| self.document.project.frame(time));
        let target = self.graph_target();
        let graph_format = self.graph_format(&target);
        let key = self.selected_graph_key(show_playhead_keys);
        let drag = self.timeline_drag;
        let snap_line = match drag {
            Some(TimelineDrag::Clip {
                draft: Some(draft), ..
            }) => draft.snap,
            _ => self.timeline_selection.snap,
        };
        let editor = cx.entity().downgrade();
        let draft = self
            .cue_range
            .filter(|range| range.pane == RangePane::Timeline);
        let graph_range = self.graph_range;
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .pb(px(SCROLLBAR))
            .overflow_hidden()
            .bg(rgb(p.base))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::timeline_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::timeline_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if this.track_sync.is_some()
                        || !contains(this.timeline_viewport.get(), event.position)
                    {
                        return;
                    }
                    let axis = this.timeline_axis();
                    if event.position.x < axis.start_x() {
                        if let Some(layer) = this.layer_at(axis, event.position.y) {
                            this.open_layer_menu(layer, event.position, window, cx);
                        }
                    } else if let Some(clip) = this.cue_at(axis, event.position) {
                        this.open_cue_menu(clip.id, event.position, window, cx);
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                this.wheel(
                    event,
                    window,
                    cx,
                    window.line_height(),
                    Self::scroll_timeline,
                );
            }))
            .child(TimelineCanvas {
                p,
                state,
                viewport_state,
                view,
                scroll,
                lane,
                layout_rows,
                key_lanes,
                moving,
                trim_clip,
                trim_id,
                rename,
                editing_row,
                editor,
                selected,
                target,
                key,
                drag,
                graph_range,
                graph_channel: self.graph_channel,
                graph_format,
                visible,
                key_selection,
                inline_keys: self.formatting_editor.inline_keys.clone(),
                clip_selection,
                blocked,
                sliding_clip,
                rows,
                layers,
                names,
                active_layer,
                frames,
                markers,
                fps,
                clip_draft,
                new_layer,
                outer_slots,
                drop_row,
                time,
                snap_line,
                draft,
                current_frame,
            })
            .children(self.track_scrollbars(cx))
    }
}

#[derive(IntoElement)]
struct TimelineCanvas {
    p: Palette,
    state: Rc<Cell<Bounds<Pixels>>>,
    viewport_state: Rc<Cell<Bounds<Pixels>>>,
    view: View,
    scroll: Pixels,
    lane: f32,
    layout_rows: usize,
    key_lanes: usize,
    moving: bool,
    trim_clip: Option<Clip>,
    trim_id: Option<u64>,
    rename: Option<(usize, f32, AnyElement)>,
    editing_row: Option<usize>,
    editor: WeakEntity<Editor>,
    selected: Option<Cue>,
    target: super::graph::Target,
    key: Option<usize>,
    drag: Option<TimelineDrag>,
    graph_range: Option<Range>,
    graph_channel: super::Channel,
    graph_format: crate::ui::number_input::NumberFormat,
    visible: Vec<Clip>,
    key_selection: BTreeSet<KeyId>,
    inline_keys: BTreeSet<usize>,
    clip_selection: BTreeSet<u64>,
    blocked: bool,
    sliding_clip: Option<(u64, f32)>,
    rows: Vec<f32>,
    layers: Vec<i32>,
    names: Vec<String>,
    active_layer: Option<i32>,
    frames: FrameGrid,
    markers: Vec<f64>,
    fps: f64,
    clip_draft: Option<(Clip, bool)>,
    new_layer: Option<NewLayer>,
    outer_slots: (bool, bool),
    drop_row: Option<(usize, bool)>,
    time: f64,
    snap_line: Option<f64>,
    draft: Option<CueRangeDrag>,
    current_frame: Option<u64>,
}

impl RenderOnce for TimelineCanvas {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            p,
            state,
            viewport_state,
            view,
            scroll,
            lane,
            layout_rows,
            key_lanes,
            moving,
            trim_clip,
            trim_id,
            rename,
            editing_row,
            editor,
            selected,
            target,
            key,
            drag,
            graph_range,
            graph_channel,
            graph_format,
            visible,
            key_selection,
            inline_keys,
            clip_selection,
            blocked,
            sliding_clip,
            rows,
            layers,
            names,
            active_layer,
            frames,
            markers,
            fps,
            clip_draft,
            new_layer,
            outer_slots,
            drop_row,
            time,
            snap_line,
            draft,
            current_frame,
        } = self;
        let has_cue = selected.is_some();
        canvas(
            move |bounds, window, cx| {
                if moving {
                    window.request_animation_frame();
                }
                let viewport = bounds;
                let viewport_height = bounds.size.height;
                let height =
                    timeline_height(viewport_height, has_cue, lane, layout_rows, key_lanes);
                let scroll = scroll.clamp(px(0.0), height - viewport_height);
                let bounds = Bounds::new(
                    bounds.origin - point(px(0.0), scroll),
                    size(bounds.size.width, height),
                );
                viewport_state.set(viewport);
                state.set(bounds);
                let axis = Axis::new(view, bounds).with_lanes(lane, layout_rows, key_lanes);
                let trim_hitboxes: Vec<_> = trim_clip
                    .iter()
                    .flat_map(|clip| trim_handles(axis, clip, clip_bounds(axis, clip)))
                    .map(|(_, bounds)| bounds.intersect(&viewport))
                    .filter(|bounds| bounds.size.height > px(0.0))
                    .map(|bounds| window.insert_hitbox(bounds, HitboxBehavior::Normal))
                    .collect();
                let rename = rename.map(|(_, row, mut field)| {
                    let header = Bounds::new(
                        point(bounds.left(), axis.y(row * lane)),
                        size(px(GUTTER), px(lane)),
                    );
                    let name = layer_name_bounds(header);
                    let mask = ContentMask {
                        bounds: header.intersect(&viewport),
                    };
                    window.with_content_mask(Some(mask.clone()), |window| {
                        field.prepaint_as_root(
                            name.origin,
                            name.size.map(AvailableSpace::Definite),
                            window,
                            cx,
                        );
                    });
                    (field, mask)
                });
                (axis, viewport, rename, trim_hitboxes)
            },
            move |_, (axis, viewport, rename, trim_hitboxes), window, cx| {
                for hitbox in trim_hitboxes {
                    window.set_cursor_style(CursorStyle::ResizeLeftRight, &hitbox);
                }
                if matches!(drag, Some(TimelineDrag::Clip { edge: -1 | 1, .. })) {
                    window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                }
                if matches!(
                    drag,
                    Some(
                        TimelineDrag::Clip { .. }
                            | TimelineDrag::Layer { .. }
                            | TimelineDrag::Group(_)
                            | TimelineDrag::Marquee(_)
                    )
                ) {
                    // Drop zones can extend over another pane's hitbox.
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let _ = editor.update(cx, |editor, cx| {
                                if matches!(
                                    editor.timeline_drag,
                                    Some(
                                        TimelineDrag::Clip { .. }
                                            | TimelineDrag::Layer { .. }
                                            | TimelineDrag::Group(_)
                                            | TimelineDrag::Marquee(_)
                                    )
                                ) {
                                    editor.move_timeline(event, window, cx);
                                    cx.stop_propagation();
                                }
                            });
                        }
                    });
                }
                let graph = selected
                    .as_ref()
                    .map(|cue| Graph::new(cue, &target, key, drag, graph_range,graph_channel));
                let curve_top = axis.y(axis.graph_top());
                let marquee = match drag {
                    Some(TimelineDrag::Marquee(marquee)) => marquee
                        .bounds(axis, viewport)
                        .map(|bounds| (marquee, bounds)),
                    _ => None,
                };
                let box_clips = marquee
                    .filter(|(marquee, _)| marquee.area == Area::Clips)
                    .map(|(_, bounds)| clip_hits(axis, bounds, &visible).collect::<BTreeSet<_>>());
                let mut marked_keys = key_selection;
                if let Some((marquee, bounds)) = marquee
                    && marquee.area != Area::Clips
                    && let Some(cue) = &selected
                {
                    if !marquee.additive {
                        marked_keys.clear();
                    }
                    let graph = graph.as_ref().filter(|_| marquee.area == Area::Curve);
                    marked_keys.extend(key_hits(cue, axis, bounds, graph));
                }
                window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
                    let left = Bounds::new(
                        axis.bounds.origin,
                        size(px(GUTTER), axis.bounds.size.height),
                    );
                    fill_rect(window, left, rgb(p.panel));
                    let first_row =
                        (f32::from(viewport.top() - axis.bounds.top()) / lane).floor() as usize;
                    let last_row =
                        ((f32::from(viewport.bottom() - axis.bounds.top()) / lane).ceil() as usize)
                            .min(layout_rows);
                    let row_visible = |row: f32| {
                        axis.y((row + 1.0) * lane) > viewport.top()
                            && axis.y(row * lane) < viewport.bottom()
                    };
                    let position_of = |clip: &Clip| {
                        sliding_clip
                            .filter(|(id, _)| *id == clip.id)
                            .map_or(rows[clip.lane], |(_, row)| row)
                    };
                    if let Some((row, allowed)) = drop_row {
                        let bounds = Bounds::new(
                            point(axis.bounds.left(), axis.y(row as f32 * lane)),
                            size(axis.end_x() - axis.bounds.left(), px(lane)),
                        );
                        fill_rect(
                            window,
                            bounds,
                            rgb(if allowed { p.selected() } else { p.danger_bg() }),
                        );
                    }
                    for row in first_row..last_row {
                        let y = axis.y((row + 1) as f32 * lane);
                        pixel_line(
                            window,
                            point(left.left(), y),
                            point(left.right(), y),
                            p.line,
                            1.0,
                        );
                    }
                    for (index, &row) in rows
                        .iter()
                        .enumerate()
                        .filter(|(_, row)| row_visible(**row))
                    {
                        let bounds = Bounds::new(
                            point(axis.bounds.left(), axis.y(row * lane)),
                            size(px(GUTTER), px(lane)),
                        );
                        paint_layer_header(
                            window,
                            cx,
                            bounds,
                            if editing_row == Some(index) {
                                ""
                            } else {
                                &names[index]
                            },
                            active_layer == Some(layers[index]),
                            p,
                        );
                    }
                    if let Some((row, _)) = drop_row.filter(|_| new_layer.is_some()) {
                        let bounds = Bounds::new(
                            point(axis.bounds.left(), axis.y(row as f32 * lane)),
                            size(px(GUTTER), px(lane)),
                        );
                        paint_layer_header(window, cx, bounds, "New layer", true, p);
                    }
                    if let Some(cue) = &selected {
                        let lanes = animated_tracks(cue)
                            .map(|(property, _)| Some(property))
                            .chain((!path_keys(cue).is_empty()).then_some(None));
                        for (row, track) in lanes.enumerate() {
                            let top = axis.key_lane_top(row);
                            let active = track.map_or_else(||target == super::graph::Target::Shape, |p|target == super::graph::Target::Cue(p));
                            fill_rect(
                                window,
                                Bounds::new(
                                    point(axis.bounds.left(), axis.y(top)),
                                    size(axis.end_x() - axis.bounds.left(), px(KEY_LANE)),
                                ),
                                rgb(if active {
                                    p.selected()
                                } else if row % 2 == 0 {
                                    p.panel
                                } else {
                                    p.field
                                }),
                            );
                            label(
                                window,
                                cx,
                                offset(axis.bounds.origin, 13.0, top + 2.0),
                                track.map_or("Path", Property::label),
                                11.0,
                                if active { p.accent_text() } else { p.muted },
                                false,
                            );
                            pixel_line(
                                window,
                                point(axis.bounds.left(), axis.y(top)),
                                point(axis.end_x(), axis.y(top)),
                                p.line,
                                1.0,
                            );
                        }
                    }
                    if let Some(cue) = &selected {
                        for (row, lane) in super::inline::lanes(cue).enumerate() {
                            let top = axis.key_lane_top(super::inline::first_row(cue) + row);
                            let active = matches!(&target, super::graph::Target::Inline(address) if address == &lane.address);
                            if active {
                                fill_rect(window,Bounds::new(point(axis.bounds.left(),axis.y(top)),size(axis.end_x()-axis.bounds.left(),px(KEY_LANE))),rgb(p.selected()));
                            }
                            label(
                                window,
                                cx,
                                offset(axis.bounds.origin, 13.0, top + 2.0),
                                lane.label,
                                11.0,
                                if active {p.accent_text()} else {p.muted},
                                false,
                            );
                        }
                    }
                    if graph.is_some() {
                        let bounds = Bounds::from_corners(
                            point(axis.bounds.left(), curve_top),
                            axis.bounds.bottom_right(),
                        );
                        fill_rect(window, bounds, rgb(p.canvas()));
                        pixel_line(
                            window,
                            bounds.origin,
                            point(bounds.right(), curve_top),
                            p.line,
                            1.0,
                        );
                    }
                    pixel_line(
                        window,
                        point(axis.start_x(), axis.bounds.top()),
                        point(axis.start_x(), axis.bounds.bottom()),
                        p.line,
                        1.0,
                    );
                    window.with_content_mask(
                        Some(ContentMask {
                            bounds: axis.audio_rect(),
                        }),
                        |window| {
                            grid(axis, &frames, fps, window, p);
                            for &at in &markers {
                                if (view.start..=view.end()).contains(&at) {
                                    let x = axis.x(at);
                                    let y = viewport.top()+px(5.);
                                    pixel_line(window,point(x,y),point(x,viewport.bottom()),p.accent,1.);
                                    diamond(window,point(x,y),4.,p.accent);
                                }
                            }
                            for row in first_row..last_row {
                                let y = axis.y((row + 1) as f32 * lane);
                                pixel_line(
                                    window,
                                    point(axis.start_x(), y),
                                    point(axis.end_x(), y),
                                    p.line,
                                    1.0,
                                );
                            }
                            let selected_id = selected.as_ref().map(|cue| cue.id);
                            let is_selected = |id| {
                                box_clips.as_ref().map_or_else(
                                    || Some(id) == selected_id || clip_selection.contains(&id),
                                    |selected| selected.contains(&id),
                                )
                            };
                            let normal =
                                visible.iter().filter(|clip| row_visible(position_of(clip)));
                            let unselected = normal.clone().filter(|clip| !is_selected(clip.id));
                            if axis.shows_cue_overview() {
                                for (index, &row) in rows
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, row)| row_visible(**row))
                                {
                                    for vector in [false, true] {
                                        paint_cue_overview(
                                            axis,
                                            unselected
                                                .clone()
                                                .filter(|clip| {
                                                    clip.lane == index && clip.vector == vector
                                                })
                                                .map(|clip| (clip.start, clip.end)),
                                            axis.y(6.0 + row * lane),
                                            px((lane - 9.0).max(3.0)),
                                            rgb(if vector {
                                                vector_color(p)
                                            } else {
                                                p.cue_outline()
                                            }),
                                            window,
                                        );
                                    }
                                }
                            } else {
                                for clip in unselected {
                                    cue_rect(
                                        window,
                                        cx,
                                        axis,
                                        clip_bounds_at(axis, clip, position_of(clip)),
                                        clip,
                                        ClipStyle::Normal,
                                    );
                                }
                            }
                            for clip in visible.iter().filter(|clip| is_selected(clip.id)) {
                                if clip_draft
                                    .as_ref()
                                    .is_some_and(|(draft, allowed)| *allowed && draft.id == clip.id)
                                {
                                    continue;
                                }
                                let row = if clip_draft.is_some() {
                                    rows[clip.lane]
                                } else {
                                    position_of(clip)
                                };
                                if row_visible(row) {
                                    let rect=clip_bounds_at(axis,clip,row);
                                    cue_rect(
                                        window,
                                        cx,
                                        axis,
                                        rect,
                                        clip,
                                        if blocked {
                                            ClipStyle::Blocked
                                        } else if trim_id == Some(clip.id) && box_clips.is_none() {
                                            ClipStyle::Trim
                                        } else {
                                            ClipStyle::Selected
                                        },
                                    );
                                    for at in [clip.start,clip.end] {
                                        let frame = frames.frame_at(at,fps);
                                        let effective = frames.time_at(frame+u64::from(frames.time_at(frame,fps)<at-1e-6),fps);
                                        let x=axis.x(effective);
                                        if (axis.x(at)-x).abs()>px(1.) {
                                            pixel_line(window,point(x,rect.top()),point(x,rect.bottom()),p.playhead,1.);
                                        }
                                    }
                                }
                            }
                            if let Some((clip, allowed)) = &clip_draft
                                && clip.end > view.start
                                && clip.start < view.end()
                            {
                                let row = sliding_clip
                                    .filter(|(id, _)| *id == clip.id)
                                    .map_or(clip.lane as f32, |(_, row)| row);
                                let bounds = clip_bounds_at(axis, clip, row);
                                if *allowed {
                                    cue_rect(window, cx, axis, bounds, clip, ClipStyle::Trim);
                                } else {
                                    window.paint_quad(quad(
                                        snap_bounds(window, bounds),
                                        radii(cx).control / 2.0,
                                        rgb(p.danger_bg()),
                                        px(1.0),
                                        rgb(p.danger),
                                        BorderStyle::Solid,
                                    ));
                                }
                            }
                            if let Some(range) = draft {
                                range.paint(
                                    axis,
                                    axis.bounds.top(),
                                    axis.y(axis.key_lane_top(0)),
                                    window,
                                    p,
                                );
                            }
                            if let Some(cue) = &selected {
                                for (row, (track, animation)) in animated_tracks(cue).enumerate() {
                                    let center = axis.y(axis.key_lane_top(row) + KEY_LANE / 2.0);
                                    let left = axis.x(cue.start).max(axis.start_x());
                                    let right = axis.x(cue.end).min(axis.end_x());
                                    if right > left {
                                        pixel_line(
                                            window,
                                            point(left, center),
                                            point(right, center),
                                            if target == super::graph::Target::Cue(track) {
                                                p.cue_outline()
                                            } else {
                                                p.line
                                            },
                                            1.0,
                                        );
                                    }
                                    paint_key_counts(window,cx,axis,center,animation.keys.iter().map(|k|cue.start+k.at),p);
                                    for (index, k) in animation.keys.iter().enumerate() {
                                        let at = cue.start + k.at;
                                        let x = axis.x(at);
                                        if at <= cue.end
                                            && (axis.start_x()..=axis.end_x()).contains(&x)
                                        {
                                            let at_frame =
                                                current_frame == Some(frames.frame_at(at, fps));
                                            let focused = (target == super::graph::Target::Cue(track) && key == Some(index))
                                                || marked_keys.contains(&KeyId {
                                                    property: Some(track),
                                                    index,
                                                });
                                            diamond(
                                                window,
                                                point(x, center),
                                                if focused { 5.0 } else { 4.0 },
                                                if focused || at_frame {
                                                    p.playhead
                                                } else {
                                                    p.accent
                                                },
                                            );
                                        }
                                    }
                                }
                                for (row, lane) in super::inline::lanes(cue).enumerate() {
                                    let center = axis
                                        .y(axis.key_lane_top(super::inline::first_row(cue) + row)
                                            + KEY_LANE / 2.0);
                                    let selected_lane = matches!(&target, super::graph::Target::Inline(address) if address == &lane.address);
                                    paint_key_counts(window,cx,axis,center,lane.times.iter().map(|t|cue.start+t),p);
                                    for (index,local) in lane.times.into_iter().enumerate() {
                                        let at = cue.start + local;
                                        let x = axis.x(at);
                                        if at <= cue.end
                                            && (axis.start_x()..=axis.end_x()).contains(&x)
                                        {
                                            let active = (selected_lane && inline_keys.contains(&index)) ||
                                                current_frame == Some(frames.frame_at(at, fps));
                                            diamond(
                                                window,
                                                point(x, center),
                                                4.0,
                                                if active { p.playhead } else { p.accent },
                                            );
                                        }
                                    }
                                }
                                let row = animated_tracks(cue).count();
                                let y = axis.y(axis.key_lane_top(row) + KEY_LANE / 2.0);
                                paint_key_counts(window,cx,axis,y,path_keys(cue).iter().map(|k|cue.start+k.at),p);
                                for (index, key) in path_keys(cue).iter().enumerate() {
                                    let at = cue.start + key.at;
                                    let x = axis.x(at);
                                    if at <= cue.end && (axis.start_x()..=axis.end_x()).contains(&x)
                                    {
                                        let selected = marked_keys.contains(&KeyId {
                                            property: None,
                                            index,
                                        });
                                        let active = selected
                                            || current_frame == Some(frames.frame_at(at, fps));
                                        diamond(
                                            window,
                                            point(x, y),
                                            if selected { 5.0 } else { 4.0 },
                                            if active { p.playhead } else { p.accent },
                                        );
                                    }
                                }
                            }
                            for (enabled, y) in [
                                (
                                    outer_slots.0 && new_layer != Some(NewLayer::Above),
                                    axis.bounds.top(),
                                ),
                                (
                                    outer_slots.1 && new_layer != Some(NewLayer::Below),
                                    axis.y(layout_rows as f32 * lane),
                                ),
                            ] {
                                if enabled {
                                    pixel_line(
                                        window,
                                        point(axis.bounds.left(), y),
                                        point(axis.end_x(), y),
                                        p.cue_outline(),
                                        1.0,
                                    );
                                }
                            }
                            if let Some((row, allowed)) = drop_row {
                                let y = axis.y(row as f32 * lane);
                                pixel_line(
                                    window,
                                    point(axis.bounds.left(), y),
                                    point(axis.end_x(), y),
                                    if allowed { p.accent } else { p.danger },
                                    2.0,
                                );
                            }
                            if let Some(graph) = &graph {
                                let bounds = Bounds::new(
                                    point(axis.start_x(), curve_top),
                                    size(px(axis.width() as f32), axis.bounds.bottom() - curve_top),
                                );
                                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                    if graph.inline {
                                        marked_keys=inline_keys.iter().map(|&index| KeyId{property:graph.property,index}).collect();
                                    }
                                    graph.paint(axis, time, &marked_keys, window, p)
                                });
                            }
                            if let Some(snap) = snap_line
                                && (view.start..=view.end()).contains(&snap)
                            {
                                let x = axis.x(snap);
                                pixel_line(
                                    window,
                                    point(x, viewport.top()),
                                    point(x, axis.y(axis.key_lane_top(0)).min(viewport.bottom())),
                                    p.accent_text(),
                                    1.0,
                                );
                            }
                            playhead(axis, time, 2.0, window, p);
                            if let Some((_, bounds)) = marquee {
                                window.paint_quad(quad(
                                    snap_bounds(window, bounds),
                                    px(0.0),
                                    rgba((p.accent << 8) | 0x28),
                                    px(1.0),
                                    rgb(p.accent),
                                    BorderStyle::Solid,
                                ));
                            }
                        },
                    );
                    if let Some(graph) = &graph {
                        graph.paint_scale(axis, graph_format, window, cx);
                        if graph_range.is_some() {
                            label(
                                window,
                                cx,
                                point(axis.end_x() - px(42.0), curve_top + px(5.0)),
                                "Fit Y",
                                11.0,
                                p.accent,
                                false,
                            );
                        }
                    }
                });
                if let Some((mut field, mask)) = rename {
                    window.with_content_mask(Some(mask), |window| field.paint(window, cx));
                }
            },
        )
        .w_full()
        .flex_1()
        .min_h_0()
    }
}

fn vector_color(p: Palette) -> u32 {
    mix(p.panel, 0x9b58bb, 35)
}

fn paint_trim_handle(
    window: &mut Window,
    handle: Bounds<Pixels>,
    edge: i8,
    radius: Pixels,
    color: u32,
) {
    let width = px(3.0).min(handle.size.width / 2.0);
    let inset = width / 2.0;
    let (x, direction) = if edge < 0 {
        (handle.left() + inset, 1.0)
    } else {
        (handle.right() - inset, -1.0)
    };
    let top = handle.top() + inset;
    let bottom = handle.bottom() - inset;
    let cap = handle.size.width - width;
    let turn = radius.max(px(2.0)).min(cap).min(handle.size.height / 3.0);
    let mut path = PathBuilder::stroke(width);
    path.move_to(point(x + cap * direction, bottom));
    path.line_to(point(x + turn * direction, bottom));
    path.curve_to(point(x, bottom - turn), point(x, bottom));
    path.line_to(point(x, top + turn));
    path.curve_to(point(x + turn * direction, top), point(x, top));
    path.line_to(point(x + cap * direction, top));
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(color));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipStyle {
    Normal,
    Selected,
    Trim,
    Blocked,
}

fn paint_key_counts(
    window: &mut Window,
    cx: &mut App,
    axis: Axis,
    y: Pixels,
    times: impl Iterator<Item = f64>,
    p: Palette,
) {
    let mut xs = times
        .map(|at| axis.x(at))
        .filter(|x| (axis.start_x()..=axis.end_x()).contains(x))
        .peekable();
    while let Some(x) = xs.next() {
        let mut count = 1;
        while xs.next_if(|next| *next - x <= px(4.)).is_some() {
            count += 1;
        }
        if count > 1 {
            label(
                window,
                cx,
                point(x + px(8.), y - px(8.)),
                format!("×{count}"),
                10.,
                p.accent_text(),
                true,
            );
        }
    }
}

fn cue_rect(
    window: &mut Window,
    cx: &mut App,
    axis: Axis,
    bounds: Bounds<Pixels>,
    clip: &Clip,
    style: ClipStyle,
) {
    let selected = style != ClipStyle::Normal;
    let p = palette(cx);
    let bounds = snap_bounds(window, bounds);
    let radius = radii(cx).control / 2.0;
    if clip.vector && !selected {
        window.paint_quad(fill(bounds, rgb(vector_color(p))).corner_radii(radius));
    } else {
        window.paint_quad(quad(
            bounds,
            radius,
            rgb(match style {
                ClipStyle::Blocked => p.danger_bg(),
                ClipStyle::Selected | ClipStyle::Trim => p.accent,
                ClipStyle::Normal => p.cue(),
            }),
            px(1.0),
            rgb(match style {
                ClipStyle::Blocked => p.danger,
                ClipStyle::Selected | ClipStyle::Trim => p.on_accent,
                ClipStyle::Normal => p.cue_outline(),
            }),
            BorderStyle::Solid,
        ));
    }
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        if style == ClipStyle::Trim {
            for (edge, handle) in trim_handles(axis, clip, bounds) {
                paint_trim_handle(window, handle, edge, radius, p.on_accent);
            }
        }
        if bounds.size.width < px(17.0) || bounds.size.height < px(10.0) {
            return;
        }
        let at = point(bounds.left() + px(10.0), bounds.center().y);
        let label_color = if selected { p.on_accent } else { p.text };
        if clip.vector {
            diamond(window, at, 4.0, label_color);
        } else {
            let color = if selected { p.on_accent } else { p.muted };
            pixel_line(
                window,
                offset(at, -3.0, -3.0),
                offset(at, 3.0, -3.0),
                color,
                1.0,
            );
            pixel_line(
                window,
                offset(at, 0.0, -3.0),
                offset(at, 0.0, 3.0),
                color,
                1.0,
            );
        }
        if bounds.size.width >= px(30.0) {
            let text = if clip.text.is_empty() {
                format!("Cue {}", clip.id)
            } else {
                clip.text.clone()
            };
            label(
                window,
                cx,
                point(bounds.left() + px(20.0), bounds.center().y - px(7.5)),
                text,
                10.5,
                label_color,
                selected,
            );
        }
    });
}

fn layer_name_bounds(header: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(header.left() + px(10.0), header.center().y - px(8.0)),
        size(header.size.width - px(34.0), px(LAYER_NAME_LINE)),
    )
}

fn paint_layer_header(
    window: &mut Window,
    cx: &mut App,
    bounds: Bounds<Pixels>,
    name: &str,
    active: bool,
    p: Palette,
) {
    if active {
        fill_rect(window, bounds, rgb(p.selected()));
    }
    let at = point(bounds.right() - px(13.0), bounds.center().y);
    let color = if active { p.accent_text() } else { p.muted };
    for y in [-3.0, 0.0, 3.0] {
        pixel_line(window, offset(at, -4.0, y), offset(at, 4.0, y), color, 1.0);
    }
    if name.is_empty() {
        return;
    }
    let title = layer_name_bounds(bounds);
    window.with_content_mask(
        Some(ContentMask {
            bounds: title.intersect(&bounds),
        }),
        |window| {
            label(
                window,
                cx,
                title.origin,
                name.to_owned(),
                LAYER_NAME_SIZE,
                if active { p.accent_text() } else { p.text },
                false,
            );
        },
    );
}
