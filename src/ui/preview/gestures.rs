use gpui::{prelude::*, *};

use crate::formats::ass::drawing as ass_drawing;
use crate::model::{Cue, Property, Track};
use crate::ui::Editor;
use crate::ui::drawing::contains;
use crate::ui::formatting::ColorSample;
use crate::ui::settings::Settings;
use crate::ui::theme::palette;
use crate::ui::vector_preview::{self, Tool};

use super::{
    ROTATION_HIT_SIZE, ROTATION_STEM,
    caption::{Caption, shape},
};

pub(super) fn rotation_grip(
    selection: Bounds<Pixels>,
    visible: Bounds<Pixels>,
) -> Option<(Point<Pixels>, Point<Pixels>)> {
    let radius = ROTATION_HIT_SIZE / 2.0;
    if selection.intersect(&visible).is_empty() || visible.size.width < ROTATION_HIT_SIZE {
        return None;
    }
    let x = selection
        .center()
        .x
        .clamp(visible.left() + radius, visible.right() - radius);
    if !(selection.left()..=selection.right()).contains(&x) {
        return None;
    }
    let (edge, center) = if selection.top() - ROTATION_STEM - radius >= visible.top() {
        (selection.top(), selection.top() - ROTATION_STEM)
    } else if selection.bottom() + ROTATION_STEM + radius <= visible.bottom() {
        (selection.bottom(), selection.bottom() + ROTATION_STEM)
    } else {
        return None;
    };
    Some((point(x, edge), point(x, center)))
}

pub(super) fn shape_rotation_grip(
    corners: [Point<Pixels>; 4],
    visible: Bounds<Pixels>,
) -> Option<(Point<Pixels>, Point<Pixels>)> {
    let pivot = (corners[0] + corners[1] + corners[2] + corners[3]) / 4.0;
    let radius = point(ROTATION_HIT_SIZE, ROTATION_HIT_SIZE) / 2.0;
    [0, 2, 1, 3].into_iter().find_map(|index| {
        let edge = (corners[index] + corners[(index + 1) % 4]) / 2.0;
        let outward = edge - pivot;
        let length = outward.magnitude();
        if length < 1e-3 || !visible.contains(&edge) {
            return None;
        }
        let center = edge + outward * f32::from(ROTATION_STEM) / length as f32;
        (visible.contains(&(center - radius)) && visible.contains(&(center + radius)))
            .then_some((edge, center))
    })
}

pub(in crate::ui) enum Drag {
    Move(MoveDrag),
    Rotate(RotateDrag),
}

impl Drag {
    pub(in crate::ui) fn is_translation(&self) -> bool {
        matches!(self, Self::Move(drag) if drag.edge == 0)
    }
}

#[derive(Clone, Copy)]
enum MoveAxis {
    Horizontal,
    Vertical,
}

pub(in crate::ui) struct MoveDrag {
    start: Point<Pixels>,
    frame: Bounds<Pixels>,
    last_delta: Point<Pixels>,
    axis: Option<MoveAxis>,
    snap_grid: Option<SnapGrid>,
    x: f64,
    y: f64,
    position_tracks: [Option<Track>; 2],
    width: f64,
    edge: i32,
    wrap_center: f64,
    clipped_shape: Option<Cue>,
    position_effect: Option<(usize, usize, crate::model::formatting::Change)>,
}

struct SnapGrid {
    center: Point<Pixels>,
    inset: f32,
    guides: [Option<Pixels>; 2],
}

impl SnapGrid {
    fn snap(
        &mut self,
        frame: Bounds<Pixels>,
        delta: Point<Pixels>,
        axis: Option<MoveAxis>,
    ) -> Point<Pixels> {
        self.guides = [None; 2];
        if delta == Point::default() {
            return delta;
        }
        let guide = |at: Pixels, start: Pixels, length: Pixels| {
            [self.inset, 0.5, 1.0 - self.inset]
                .map(|fraction| start + length * fraction)
                .into_iter()
                .min_by(|a, b| f32::from((*a - at).abs()).total_cmp(&f32::from((*b - at).abs())))
                .filter(|&line| (line - at).abs() <= px(6.0))
        };
        if !matches!(axis, Some(MoveAxis::Vertical)) {
            self.guides[0] = guide(self.center.x + delta.x, frame.left(), frame.size.width);
        }
        if !matches!(axis, Some(MoveAxis::Horizontal)) {
            self.guides[1] = guide(self.center.y + delta.y, frame.top(), frame.size.height);
        }
        point(
            self.guides[0].map_or(delta.x, |line| line - self.center.x),
            self.guides[1].map_or(delta.y, |line| line - self.center.y),
        )
    }
}

impl MoveDrag {
    pub(super) fn snap_guides(&self) -> Option<[Option<Pixels>; 2]> {
        self.snap_grid.as_ref().map(|grid| grid.guides)
    }

    fn delta(&mut self, position: Point<Pixels>, shift: bool) -> Point<Pixels> {
        let delta = position - self.start;
        if self.edge != 0 || !shift {
            self.axis = None;
            return delta;
        }
        if delta == Point::default() {
            return delta;
        }
        // Choose the direction in screen space before scaling to the video frame.
        match self.axis.get_or_insert_with(|| {
            if delta.x.abs() >= delta.y.abs() {
                MoveAxis::Horizontal
            } else {
                MoveAxis::Vertical
            }
        }) {
            MoveAxis::Horizontal => point(delta.x, px(0.0)),
            MoveAxis::Vertical => point(px(0.0), delta.y),
        }
    }
}

pub(in crate::ui) struct RotateDrag {
    cue: u64,
    origin: Point<Pixels>,
    aspect: f64,
    pointer_angle: Option<f64>,
    angle: f64,
    initial_track: Option<Track>,
}

impl RotateDrag {
    fn pointer_angle(&self, position: Point<Pixels>) -> Option<f64> {
        let delta = position - self.origin;
        (delta.magnitude() >= 4.0).then(|| {
            (f64::from(f32::from(delta.y)) * self.aspect)
                .atan2(f64::from(f32::from(delta.x)))
                .to_degrees()
        })
    }

    fn update(&mut self, position: Point<Pixels>, snap: bool) -> Option<f64> {
        let pointer_angle = self.pointer_angle(position)?;
        let previous = self.pointer_angle.replace(pointer_angle)?;
        // ASS angles turn counterclockwise in a frame with Y increasing downward.
        self.angle += (previous - pointer_angle + 180.0).rem_euclid(360.0) - 180.0;
        Some(if snap {
            (self.angle / 15.0).round() * 15.0
        } else {
            self.angle
        })
    }
}

impl Editor {
    pub(super) fn rotate_handle(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if self.playback.clock.is_some()
            || self.playback.loading
            || self.render_settings_open
            || self.video_render.is_some()
            || self.preview_tool != Tool::Select
            || self.inline_edit.is_some()
            || self.preview_drag.is_some()
            || self.vector_gesture.is_some()
            || self.scrubbing()
            || self.color_sample.is_some()
        {
            return None;
        }
        self.cue().filter(|cue| {
            cue.contains(self.playback.time) && (cue.shape.is_some() || !cue.text.is_empty())
        })?;
        let p = palette(cx);
        const GROUP: &str = "rotation-grip";
        Some(
            div()
                .id("rotate-subtitle")
                .size(ROTATION_HIT_SIZE)
                .flex()
                .items_center()
                .justify_center()
                .group(GROUP)
                .occlude()
                .cursor(CursorStyle::OpenHand)
                .child(
                    div()
                        .id("rotation-grip-dot")
                        .size(px(10.0))
                        .rounded_full()
                        .bg(rgb(p.canvas()))
                        .border_1()
                        .border_color(rgb(p.accent_text()))
                        .group_hover(GROUP, move |style| style.bg(rgb(p.accent_text()))),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| {
                        gpui_component::tooltip::Tooltip::new(
                            "Drag to rotate · Hold Shift for 15° steps",
                        )
                    })
                    .into()
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, event: &MouseDownEvent, window, cx| {
                        editor.begin_rotation(
                            editor.preview_bounds.get(),
                            event.position,
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    }),
                ),
        )
    }

    fn begin_rotation(
        &mut self,
        frame: Bounds<Pixels>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cue) = self.cue() else { return };
        let property = Property::RotationZ;
        let time = self.property_edit_time(property);
        let canvas = [
            f64::from(self.document.project.width),
            f64::from(self.document.project.height),
        ];
        let [x, y] = cue.canvas_origin(self.playback.time, canvas);
        let mut drag = RotateDrag {
            cue: cue.id,
            origin: frame.origin
                + point(
                    frame.size.width * (x / canvas[0]) as f32,
                    frame.size.height * (y / canvas[1]) as f32,
                ),
            aspect: f64::from(frame.size.width / frame.size.height)
                * f64::from(self.document.project.height)
                / f64::from(self.document.project.width),
            pointer_angle: None,
            angle: cue.sample(property, time),
            initial_track: cue.tracks.get(&property).cloned(),
        };
        drag.pointer_angle = drag.pointer_angle(position);
        self.focus.focus(window);
        self.choose_property(property, cx);
        self.preview_drag = Some(Drag::Rotate(drag));
    }

    pub(in crate::ui) fn cancel_rotation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(self.preview_drag, Some(Drag::Rotate(_))) {
            return false;
        }
        let Some(Drag::Rotate(drag)) = self.preview_drag.take() else {
            unreachable!()
        };
        if let Some(cue) = self
            .document
            .project
            .cues
            .iter_mut()
            .find(|cue| cue.id == drag.cue)
        {
            if let Some(track) = drag.initial_track {
                cue.tracks.insert(Property::RotationZ, track);
            } else {
                cue.tracks.remove(&Property::RotationZ);
            }
        }
        self.note_change(cx);
        self.inspector
            .sync(self.cue(), self.playback.time, true, window, cx);
        true
    }

    pub(in crate::ui) fn preview_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.color_sample.is_some() {
            if let Some(color) = self.video_color_at(event.position) {
                let [_, r, g, b] = color.to_be_bytes();
                let [r, g, b] = crate::libass::color::convert(
                    [r, g, b],
                    self.playback
                        .info
                        .as_ref()
                        .and_then(|info| info.color_matrix),
                    self.document.project.rendering.color_matrix,
                );
                let color = u32::from_be_bytes([0, r, g, b]);
                match self.color_sample.take().unwrap() {
                    ColorSample::Property(property) => {
                        self.inspector.use_color_sample(property, color, window, cx)
                    }
                    ColorSample::Effect(address) => address.set_color(color, self, cx),
                }
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if self.preview_tool == Tool::Pan || (event.modifiers.shift && event.modifiers.alt) {
            self.begin_preview_pan(event, window, cx);
            return;
        }
        let frame = self.preview_bounds.get();
        let on_frame = contains(frame, event.position);
        let can_use_controls = self.selected.is_some()
            && !self.playback.loading
            && !self.playback.waiting_picture
            && self.playback.clock.is_none()
            && !self.scrubbing()
            && matches!(
                self.preview_tool,
                Tool::Select | Tool::EditPath | Tool::EditMask
            );
        if !on_frame && !can_use_controls {
            if self.preview_tool == Tool::Select {
                self.finish_inline(false, window, cx);
                self.focus.focus(window);
                self.deselect(cx);
            }
            return;
        }
        if self.inline_edit.is_some() {
            if self.inline_bounds.get().contains(&event.position) {
                return;
            }
            self.finish_inline(false, window, cx);
            self.focus.focus(window);
        }
        if self.preview_tool == Tool::Text {
            self.place_text(frame, event.position, window, cx);
            cx.stop_propagation();
            return;
        }
        if self.preview_tool == Tool::Split {
            if event.click_count == 1
                && let Some(split) = self.split_target(event.position, window)
            {
                self.split_cue(split.cue, Some(split.byte), window, cx);
            }
            cx.stop_propagation();
            return;
        }
        let picked = if on_frame && self.preview_tool == Tool::Select {
            self.ass_preview
                .borrow()
                .pick(frame, event.position, self.preview_sync())
        } else {
            None
        };
        if self.begin_vector(frame, event, picked, window, cx) {
            cx.stop_propagation();
            return;
        }
        let hit = self
            .document
            .project
            .cues
            .iter()
            .filter(|cue| {
                cue.contains(self.playback.time) && (on_frame || Some(cue.id) == self.selected)
            })
            .filter(|cue| !ass_drawing::is_drawing(cue))
            .filter_map(|cue| {
                let caption = Caption::new(cue, self.playback.time, &self.document.project);
                let shape = shape(caption.clone(), frame, self.document.project.height, window);
                let ink = self.inline_ink.borrow();
                let ink = ink
                    .as_ref()
                    .filter(|ink| ink.id == cue.id && ink.text.as_ref() == cue.text);
                let bounds =
                    ink.map_or(shape.bounds, |ink| ink.controls(shape.bounds, shape.height));
                let position = event.position;
                let on_text = on_frame
                    && (picked == Some(cue.id)
                        || (picked.is_none()
                            && ink.is_some_and(|ink| {
                                ink.bands
                                    .iter()
                                    .any(|band| band.dilate(px(4.0)).contains(&position))
                            })));
                let edge = if !on_text && (position.y - bounds.center().y).abs() <= px(12.0) {
                    if (position.x - bounds.left()).abs() <= px(9.0) {
                        -1
                    } else if (position.x - bounds.right()).abs() <= px(9.0) {
                        1
                    } else {
                        0
                    }
                } else {
                    0
                };
                (edge != 0 || on_text || contains(bounds, position)).then_some((
                    on_text,
                    cue.render_layer(),
                    caption,
                    edge,
                ))
            })
            .max_by_key(|(on_text, layer, caption, _)| {
                (
                    *on_text,
                    Some(caption.id) == self.selected,
                    *layer,
                    caption.id,
                )
            });
        if let Some((_, _, caption, edge)) = hit {
            if self.playback.clock.is_some() {
                self.toggle_play(window, cx);
            }
            self.select(caption.id, false, window, cx);
            if on_frame && event.click_count > 1 && edge == 0 {
                self.begin_inline(caption.id, false, Some(event.position), window, cx);
                cx.stop_propagation();
                return;
            }
            self.focus.focus(window);
            let center = (edge == 0).then(|| {
                self.ass_preview
                    .borrow()
                    .ink_bands(frame, caption.id, self.preview_sync())
                    .into_iter()
                    .reduce(|a, b| a.union(&b))
                    .unwrap_or_else(|| {
                        shape(caption, frame, self.document.project.height, window).bounds
                    })
                    .center()
            });
            self.begin_caption_move(event.position, frame, edge, center, cx);
            cx.stop_propagation();
        } else {
            self.focus.focus(window);
            self.deselect(cx);
        }
    }

    fn video_color_at(&self, position: Point<Pixels>) -> Option<u32> {
        let presentation = self.ass_preview.borrow();
        let picture = &presentation.presented_video()?.image;
        let frame = self.preview_bounds.get();
        if !frame.contains(&position) {
            return None;
        }
        let size = picture.size(0);
        let pixel = |offset: Pixels, length: Pixels, count: DevicePixels| {
            ((offset / length * count.0 as f32).floor() as usize).min(count.0 as usize - 1)
        };
        let x = pixel(position.x - frame.left(), frame.size.width, size.width);
        let y = pixel(position.y - frame.top(), frame.size.height, size.height);
        let [b, g, r, _] = *picture
            .as_bytes(0)?
            .get((y * size.width.0 as usize + x) * 4..)?
            .first_chunk::<4>()?;
        Some(u32::from_be_bytes([0, r, g, b]))
    }

    pub(in crate::ui) fn begin_caption_move(
        &mut self,
        start: Point<Pixels>,
        frame: Bounds<Pixels>,
        edge: i32,
        center: Option<Point<Pixels>>,
        cx: &App,
    ) {
        let Some(cue) = self.cue() else { return };
        let position_effect = if edge == 0 {
            cue.layout
                .formatting
                .iter()
                .enumerate()
                .find_map(|(block, markup)| {
                    markup
                        .changes
                        .iter()
                        .enumerate()
                        .find_map(|(index, change)| {
                            matches!(
                                change,
                                crate::model::formatting::Change::Position(_)
                                    | crate::model::formatting::Change::Motion { .. }
                            )
                            .then(|| (block, index, change.clone()))
                        })
                })
        } else {
            None
        };
        let clipped_shape = (edge == 0
            && ass_drawing::is_drawing(cue)
            && (ass_drawing::clip_inverse(cue).is_some()
                || cue.layout.inverse_clip
                || Property::CLIP
                    .iter()
                    .any(|property| cue.tracks.contains_key(property))))
        .then(|| cue.clone());
        self.preview_drag = Some(Drag::Move(MoveDrag {
            start,
            frame,
            last_delta: Point::default(),
            axis: None,
            snap_grid: center.and_then(|center| {
                let inset = cx.global::<Settings>().snap_grid_inset()?;
                Some(SnapGrid {
                    center,
                    inset,
                    guides: [None; 2],
                })
            }),
            x: cue.sample(Property::X, self.property_edit_time(Property::X)),
            y: cue.sample(Property::Y, self.property_edit_time(Property::Y)),
            position_tracks: [Property::X, Property::Y].map(|property| {
                (edge == 0 && position_effect.is_none())
                    .then(|| cue.tracks.get(&property).cloned())
                    .flatten()
            }),
            width: cue.sample(Property::Width, self.property_edit_time(Property::Width)),
            edge,
            wrap_center: cue.wrap_center(self.property_edit_time(Property::Width)),
            clipped_shape,
            position_effect,
        }));
    }

    pub(in crate::ui) fn move_preview(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pan) = self.preview_pan {
            let delta = point - pan.origin;
            self.camera.set_center(gpui::point(
                pan.center.x - delta.x / pan.frame.width,
                pan.center.y - delta.y / pan.frame.height,
            ));
            cx.notify();
            return;
        }
        if self.move_vector(point, window.modifiers(), cx) {
            return;
        }
        if self.preview_tool == Tool::Split && self.playback.clock.is_none() {
            cx.notify();
            return;
        }
        let property = Property::RotationZ;
        let rotation_time = self.property_edit_time(property);
        if let Some(Drag::Rotate(drag)) = &mut self.preview_drag {
            if let Some(angle) = drag.update(point, window.modifiers().shift)
                && let Some(cue) = self
                    .document
                    .project
                    .cues
                    .iter_mut()
                    .find(|cue| cue.id == drag.cue)
                && (cue.sample(property, rotation_time) - property.clamp(angle)).abs() > 1e-6
            {
                cue.set_value(property, rotation_time, angle, self.auto_key);
                self.note_change(cx);
                self.inspector
                    .sync(self.cue(), self.playback.time, false, window, cx);
            }
            return;
        }
        if !matches!(self.preview_drag, Some(Drag::Move(_))) {
            return;
        }
        let time = self.playback.time;
        let x_time = self.property_edit_time(Property::X);
        let y_time = self.property_edit_time(Property::Y);
        let width_time = self.property_edit_time(Property::Width);
        let auto_key = self.auto_key;
        let Some(Drag::Move(drag)) = &mut self.preview_drag else {
            unreachable!();
        };
        let mut delta = drag.delta(point, window.modifiers().shift);
        if let Some(grid) = &mut drag.snap_grid {
            let previous_guides = grid.guides;
            delta = grid.snap(drag.frame, delta, drag.axis);
            if grid.guides != previous_guides {
                cx.notify();
            }
        }
        let previous = std::mem::replace(&mut drag.last_delta, delta);
        if delta == previous || (drag.edge != 0 && delta.x == previous.x) {
            return;
        }
        let dx = f64::from(f32::from(delta.x)) / f64::from(f32::from(drag.frame.size.width));
        let dy = f64::from(f32::from(delta.y)) / f64::from(f32::from(drag.frame.size.height));
        let Some(cue) = self
            .document
            .project
            .cues
            .iter_mut()
            .find(|cue| Some(cue.id) == self.selected)
        else {
            return;
        };
        if drag.edge == 0 {
            if crate::formats::automatic_placement(cue) {
                cue.layout.automatic_placement = Some(false);
            }
            let canvas = [
                f64::from(self.document.project.width),
                f64::from(self.document.project.height),
            ];
            if drag.position_effect.is_none() {
                let movement = [
                    (Property::X, x_time, drag.x, dx, delta.x != previous.x),
                    (Property::Y, y_time, drag.y, dy, delta.y != previous.y),
                ];
                for ((property, at, origin, offset, changed), initial) in
                    movement.into_iter().zip(&drag.position_tracks)
                {
                    if !changed {
                        continue;
                    }
                    if offset != 0.0 {
                        cue.move_property(property, at, origin + offset, auto_key);
                    } else if let Some(track) = initial {
                        cue.tracks.insert(property, track.clone());
                    } else {
                        cue.tracks.remove(&property);
                    }
                }
            }
            if let Some(initial) = &drag.clipped_shape {
                let shift = if drag.position_effect.is_some() {
                    [dx, dy]
                } else {
                    [
                        cue.sample(Property::X, x_time) - drag.x,
                        cue.sample(Property::Y, y_time) - drag.y,
                    ]
                };
                vector_preview::translate_clipping(
                    cue,
                    initial,
                    shift,
                    [
                        f64::from(self.document.project.width),
                        f64::from(self.document.project.height),
                    ],
                    time,
                    auto_key,
                );
            }
            if let Some((block, index, initial)) = &drag.position_effect
                && let Some(change) = cue
                    .layout
                    .formatting
                    .get_mut(*block)
                    .and_then(|block| block.changes.get_mut(*index))
            {
                *change = initial.clone();
                change.translate_position([dx * canvas[0], dy * canvas[1]]);
            }
        } else {
            cue.resize_wrap(
                width_time,
                drag.width + 2.0 * dx * f64::from(drag.edge),
                drag.wrap_center,
                auto_key,
                self.document.project.rendering.wrapping,
            );
        }
        self.note_change(cx);
        self.inspector
            .sync(self.cue(), self.playback.time, false, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, point, px, size};

    use super::{MoveAxis, MoveDrag, RotateDrag, SnapGrid, rotation_grip, shape_rotation_grip};

    #[test]
    fn rotation_grips_attach_to_visible_transform_edges() {
        let visible = Bounds::new(point(px(0.0), px(0.0)), size(px(300.0), px(300.0)));
        let at = |x, y| point(px(x), px(y));
        let caption = Bounds::new(at(10.0, 5.0), size(px(120.0), px(30.0)));
        assert_eq!(
            rotation_grip(caption, visible),
            Some((at(70.0, 35.0), at(70.0, 54.0)))
        );
        let rotated = [
            at(180.0, 70.0),
            at(180.0, 170.0),
            at(120.0, 170.0),
            at(120.0, 70.0),
        ];
        assert_eq!(
            shape_rotation_grip(rotated, visible),
            Some((at(180.0, 120.0), at(199.0, 120.0)))
        );
    }

    #[test]
    fn rotation_crosses_the_angle_seam_and_snaps_to_steps() {
        let mut drag = RotateDrag {
            cue: 1,
            origin: point(px(0.0), px(0.0)),
            aspect: 1.0,
            pointer_angle: Some(175.0),
            angle: 30.0,
            initial_track: None,
        };
        let angle = drag.update(point(px(-100.0), px(-8.749)), false).unwrap();
        assert!((angle - 20.0).abs() < 0.01);
        assert_eq!(drag.update(point(px(-100.0), px(-8.749)), true), Some(15.0));
    }

    #[test]
    fn translation_locks_one_screen_axis_per_shift_hold() {
        let at = |x, y| point(px(x), px(y));
        let mut drag = MoveDrag {
            start: at(10.0, 20.0),
            frame: Bounds::new(at(0.0, 0.0), size(px(800.0), px(450.0))),
            last_delta: at(0.0, 0.0),
            axis: None,
            snap_grid: None,
            x: 0.5,
            y: 0.5,
            position_tracks: [None, None],
            width: 0.8,
            edge: 0,
            wrap_center: 0.5,
            clipped_shape: None,
            position_effect: None,
        };
        assert_eq!(drag.delta(drag.start, true), at(0.0, 0.0));
        assert_eq!(drag.delta(at(60.0, 60.0), true), at(50.0, 0.0));
        assert_eq!(drag.delta(at(60.0, 100.0), true), at(50.0, 0.0));
        assert_eq!(drag.delta(at(60.0, 100.0), false), at(50.0, 80.0));
        assert_eq!(drag.delta(at(60.0, 100.0), true), at(0.0, 80.0));
        drag.edge = 1;
        assert_eq!(drag.delta(at(60.0, 100.0), true), at(50.0, 80.0));
    }

    #[test]
    fn translation_snaps_the_cue_center_to_canvas_guides() {
        let at = |x, y| point(px(x), px(y));
        let frame = Bounds::new(at(100.0, 50.0), size(px(800.0), px(400.0)));
        let mut grid = SnapGrid {
            center: at(400.0, 200.0),
            inset: 0.1,
            guides: [None; 2],
        };

        assert_eq!(grid.snap(frame, at(97.0, 54.0), None), at(100.0, 50.0));
        assert_eq!(grid.guides, [Some(px(500.0)), Some(px(250.0))]);
        assert_eq!(grid.snap(frame, at(-215.0, 208.0), None), at(-220.0, 210.0));
        assert_eq!(grid.guides, [Some(px(180.0)), Some(px(410.0))]);
        assert_eq!(grid.snap(frame, at(-213.0, 202.0), None), at(-213.0, 202.0));
        assert_eq!(grid.guides, [None; 2]);

        grid.center = at(400.0, 246.0);
        assert_eq!(
            grid.snap(frame, at(97.0, 0.0), Some(MoveAxis::Horizontal)),
            at(100.0, 0.0)
        );
        assert_eq!(grid.guides, [Some(px(500.0)), None]);
        assert_eq!(grid.snap(frame, at(0.0, 0.0), None), at(0.0, 0.0));
        assert_eq!(grid.guides, [None; 2]);
    }
}
