mod caption;
mod controls;
mod gestures;
mod layout_handles;
mod motion;
mod rendering;

use caption::{Caption, Shaped, shape};
pub(super) use caption::{CaptionInk, InlineEdit};
pub(super) use gestures::Drag;
use gestures::{rotation_grip, shape_rotation_grip};
pub(super) use rendering::PendingPreview;

use gpui::{prelude::*, *};

use super::ass_render::Sync;
use super::drawing::{fill_rect, line};
use super::theme::{mix, palette, radii};
use super::vector_preview::{Shape as VectorShape, ShapeControls, Tool};
use super::{Editor, Open, rgb};

const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 6.0;
const ZOOM_STEP: f32 = 1.10;
const WHEEL_LINES_PER_DOUBLE: f32 = 12.0; // Four standard three-line notches.
const TRACKPAD_PIXELS_PER_DOUBLE: f32 = 150.0;
const ROTATION_HIT_SIZE: Pixels = px(24.0);
const ROTATION_STEM: Pixels = px(19.0);

fn wheel_zoom(delta: ScrollDelta) -> f32 {
    match delta {
        ScrollDelta::Lines(lines) => lines.y / WHEEL_LINES_PER_DOUBLE,
        ScrollDelta::Pixels(pixels) => f32::from(pixels.y) / TRACKPAD_PIXELS_PER_DOUBLE,
    }
    .exp2()
}

#[derive(Clone, Copy)]
pub(super) struct Camera {
    zoom: f32,
    center: Point<f32>,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            center: point(0.5, 0.5),
        }
    }
}

impl Camera {
    fn frame(self, fit: Bounds<Pixels>) -> Bounds<Pixels> {
        let size = size(fit.size.width * self.zoom, fit.size.height * self.zoom);
        Bounds::new(
            fit.center() - point(size.width * self.center.x, size.height * self.center.y),
            size,
        )
    }

    fn set_center(&mut self, center: Point<f32>) {
        self.center = point(center.x.clamp(0.0, 1.0), center.y.clamp(0.0, 1.0));
    }

    fn zoom_at(&mut self, factor: f32, anchor: Point<Pixels>, raster: Bounds<Pixels>) {
        let frame = self.frame(raster);
        let zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let scale = zoom / self.zoom;
        let from_frame = anchor - frame.origin;
        let from_stage = anchor - raster.center();
        self.set_center(point(
            from_frame.x / frame.size.width - from_stage.x / (frame.size.width * scale),
            from_frame.y / frame.size.height - from_stage.y / (frame.size.height * scale),
        ));
        self.zoom = zoom;
    }
}

#[derive(Clone, Copy)]
pub(super) struct Pan {
    button: MouseButton,
    origin: Point<Pixels>,
    center: Point<f32>,
    frame: Size<Pixels>,
}

fn fit(bounds: Bounds<Pixels>, ratio: f32) -> Bounds<Pixels> {
    let w = (f32::from(bounds.size.width) - 12.0).max(1.0);
    let h = (f32::from(bounds.size.height) - 12.0).max(1.0);
    let w = w.min(h * ratio);
    let h = w / ratio;
    Bounds::new(
        bounds.center() - point(px(w * 0.5), px(h * 0.5)),
        size(px(w), px(h)),
    )
}

fn video_raster(frame: Bounds<Pixels>, scale: f32) -> (Bounds<Pixels>, (u32, u32)) {
    let width = (f32::from(frame.size.width) * scale).ceil().max(1.0) as u32;
    let height = (f32::from(frame.size.height) * scale).ceil().max(1.0) as u32;
    // At very high zoom, let each raster pixel cover an integer number of display pixels.
    let step = width.max(height).div_ceil(4096);
    let width = width.div_ceil(step);
    let height = height.div_ceil(step);
    let frame = Bounds::new(
        frame
            .origin
            .map(|coordinate| px((f32::from(coordinate) * scale).floor() / scale)),
        size(
            px((width * step) as f32 / scale),
            px((height * step) as f32 / scale),
        ),
    );
    (frame, (width, height))
}

impl Editor {
    pub(super) fn preview(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let gutter = px(8.0);
        let tools_width = px(42.0);
        if self.track_sync.is_some() {
            return div()
                .size_full()
                .flex()
                .child(self.preview_stage(gutter, window, cx));
        }
        let controls_left = gutter * 2.0 + tools_width;
        div()
            .size_full()
            .relative()
            .flex()
            .child(self.preview_stage(controls_left, window, cx))
            .child(
                div()
                    .absolute()
                    .left(gutter)
                    .top(gutter)
                    .bottom(gutter)
                    .w(tools_width)
                    .flex()
                    .items_start()
                    .child(self.preview_toolbar(window, cx)),
            )
            .child(
                div()
                    .absolute()
                    .left(controls_left)
                    .right(controls_left)
                    .top(gutter)
                    .flex()
                    .items_start()
                    .justify_center()
                    .child(self.text_toolbar(cx)),
            )
    }

    fn preview_stage(
        &self,
        controls_left: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let sync = self.preview_sync();
        let presentation = self.ass_preview.borrow();
        let stage = div()
            .h_full()
            .flex_1()
            .min_w_0()
            .relative()
            .overflow_hidden()
            .bg(rgb(palette(cx).base));
        if presentation.holding() {
            let renderer = self.ass_preview.clone();
            let area = self.preview_area.clone();
            return stage
                .child(
                    canvas(
                        move |bounds, _, _| area.set(bounds),
                        move |_, _, window, _| renderer.borrow().paint_held(window),
                    )
                    .size_full(),
                )
                .child(
                    div()
                        .absolute()
                        .bottom(px(8.))
                        .right(px(8.))
                        .child(self.preview_controls(cx)),
                );
        }
        let video = presentation.presented_video();
        let picture = video.map(|video| video.image.clone());
        let ready = sync == Sync::Canvas || picture.is_some();
        let time = video.map_or(self.playback.time, |video| video.time);
        let project =
            video.map_or_else(|| self.timeline_preview_project(), |video| video.project());
        let mut captions: Vec<_> = project
            .cues
            .iter()
            .filter(|cue| cue.contains(time))
            .collect();
        let ink_cue = match captions.as_slice() {
            [cue] => Some((cue.id, SharedString::from(cue.text.clone()))),
            _ => None,
        };
        captions.sort_by_key(|cue| (cue.render_layer(), cue.id));
        let captions: Vec<_> = captions
            .into_iter()
            .filter(|cue| !cue.is_drawing())
            .map(|cue| Caption::new(cue, time, project))
            .collect();
        let edit_id = self.inline_edit.as_ref().map(|edit| edit.id);
        let area = self.preview_area.clone();
        let renderer = self.ass_preview.clone();
        let ink = self.inline_ink.clone();
        let p = palette(cx);
        let corners = radii(cx);
        let height = self.document.project.height;
        let ratio = self.preview_ratio();
        let displayed_at_playhead = sync == Sync::Canvas
            || self
                .picture_at_playhead()
                .zip(video)
                .is_some_and(|(frame, shown)| frame.timing.contains(shown.time));
        let selected = if self.track_sync.is_none()
            && self.playback.clock.is_none()
            && !self.scrubbing()
            && displayed_at_playhead
        {
            self.selected
        } else {
            None
        };
        let frame_bounds = self.preview_bounds.clone();
        let empty = self.playback.media.is_none()
            && self.document.project.cues.is_empty()
            && self.preview_tool.hint().is_none();
        let loading = self.playback.loading;
        let camera = self.camera;
        let vector = project
            .cues
            .iter()
            .find(|cue| Some(cue.id) == selected)
            .filter(|cue| Some(cue.id) == selected && cue.contains(time))
            .cloned();
        let script = [f64::from(self.document.project.width), f64::from(height)];
        let draft = self.vector_draft();
        let editing_mask = self.preview_tool == Tool::EditMask;
        let mask_index = vector
            .as_ref()
            .map_or(0, |cue| self.formatting_editor.mask_index(cue));
        let shape_controls = if self.preview_tool == Tool::EditPath {
            ShapeControls::Path
        } else {
            ShapeControls::Transform
        };
        if edit_id.is_some() {
            let raster = fit(area.get(), ratio);
            let frame = video_raster(camera.frame(raster), window.scale_factor()).0;
            *ink.borrow_mut() =
                CaptionInk::measure(&renderer.borrow(), ink_cue.as_ref(), frame, sync);
            frame_bounds.set(frame);
        }
        let sampling_color = self.color_sample.is_some();
        let layout = selected.and_then(|_| self.layout_handles());
        let motion = selected.and_then(|_| self.motion_path());
        let guides = match &self.preview_drag {
            Some(Drag::Move(drag)) => drag.snap_guides(),
            _ => None,
        };
        let inline = self
            .inline_edit
            .as_ref()
            .filter(|_| !sampling_color)
            .and_then(|edit| {
                let cue = self
                    .document
                    .project
                    .cues
                    .iter()
                    .find(|cue| cue.id == edit.id)?;
                Some(self.inline_editor(cue, window, cx))
            });
        let selection = if inline.is_some() {
            self.inline_input.read(cx).selection_rects()
        } else {
            Vec::new()
        };
        let show_selection = !selection.is_empty();
        let split = if sampling_color {
            None
        } else {
            self.split_target(window.mouse_position(), window)
        };
        let rotate_handle = if ready
            && selected.is_some()
            && !self.episodes.renaming()
            && !self.style_popup_open()
            && self.track_sync.is_none()
            && !self.inspector.font.confirming()
        {
            self.rotate_handle(cx)
        } else {
            None
        };

        stage
            .when(self.preview_tool == Tool::Text, |element| {
                element.cursor_text()
            })
            .when(
                self.preview_tool.draws() || self.preview_tool == Tool::Split,
                |element| element.cursor(CursorStyle::Crosshair),
            )
            .when(
                self.preview_tool == Tool::Pan || self.preview_pan.is_some(),
                |element| {
                    element.cursor(if self.preview_pan.is_some() {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                },
            )
            .when(
                matches!(self.preview_drag, Some(Drag::Rotate(_))),
                |element| element.cursor(CursorStyle::ClosedHand),
            )
            .when(sampling_color, |element| {
                element.cursor(CursorStyle::Crosshair)
            })
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::begin_preview_pan))
            .when_else(
                self.track_sync.is_none(),
                |stage| stage.on_mouse_down(MouseButton::Left, cx.listener(Self::preview_down)),
                |stage| {
                    stage.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|editor, _, window, cx| {
                            editor.focus.focus(window);
                            editor.toggle_play(window, cx);
                        }),
                    )
                },
            )
            .on_scroll_wheel(cx.listener(move |this, event: &ScrollWheelEvent, _, cx| {
                if !empty && !loading {
                    this.scroll_preview(event.delta, event.position, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let raster = fit(bounds, ratio);
                        let frame = video_raster(camera.frame(raster), window.scale_factor()).0;
                        area.set(bounds);
                        let frame_changed = frame_bounds.replace(frame) != frame;
                        let text: Vec<_> = captions
                            .into_iter()
                            .map(|caption| shape(caption, frame, height, window))
                            .collect();
                        let renderer = renderer.borrow();
                        let overlay = renderer.overlay(frame, sync);
                        let inverted = show_selection
                            .then(|| renderer.inverted_image(sync))
                            .flatten();
                        let measurement =
                            CaptionInk::measure(&renderer, ink_cue.as_ref(), frame, sync);
                        let controls = text
                            .iter()
                            .find(|caption| Some(caption.id) == selected)
                            .map(|caption| {
                                measurement
                                    .as_ref()
                                    .filter(|ink| ink.id == caption.id)
                                    .map_or(caption.bounds, |ink| {
                                        ink.controls(caption.bounds, caption.height)
                                    })
                            });
                        let shapes = vector.as_ref().map_or_else(Vec::new, |cue| {
                            if editing_mask {
                                VectorShape::clips(cue, frame, script, time)
                                    .nth(mask_index)
                                    .into_iter()
                                    .collect()
                            } else {
                                VectorShape::all(cue, frame, script, time)
                            }
                        });
                        let rotation = (|| {
                            let mut handle = rotate_handle?.into_any_element();
                            let (edge, center) = controls
                                .and_then(|selection| rotation_grip(selection, bounds))
                                .or_else(|| {
                                    shapes.iter().find_map(|shape| {
                                        shape_rotation_grip(shape.transform_corners(), bounds)
                                    })
                                })?;
                            let available = AvailableSpace::Definite(ROTATION_HIT_SIZE);
                            handle.layout_as_root(size(available, available), window, cx);
                            window.defer_draw(
                                handle,
                                center - point(ROTATION_HIT_SIZE, ROTATION_HIT_SIZE) / 2.0,
                                0,
                            );
                            Some((edge, center))
                        })();
                        let mut ink = ink.borrow_mut();
                        let ink_changed = *ink != measurement;
                        *ink = measurement;
                        if frame_changed || (edit_id.is_some() && ink_changed) {
                            window.request_animation_frame();
                        }
                        (frame, text, overlay, inverted, controls, rotation, shapes)
                    },
                    move |stage,
                          (frame, text, overlay, inverted, controls, rotation, shapes),
                          window,
                          cx| {
                        let visible = frame.intersect(&stage);
                        if (!ready || picture.is_none()) && !empty && !loading {
                            fill_rect(window, visible, rgb(p.canvas()));
                        }
                        if !ready {
                            return;
                        }
                        window.with_content_mask(Some(ContentMask { bounds: visible }), |window| {
                            if let Some(picture) = picture {
                                let _ = window.paint_image(
                                    super::ass_render::image_on_pixels(
                                        frame,
                                        window.scale_factor(),
                                    ),
                                    Corners::default(),
                                    picture,
                                    0,
                                    false,
                                );
                            }
                            let highlight = mix(p.accent, 0xffffff, 75);
                            if let Some(overlay) = overlay {
                                if let Some(overlay) = overlay {
                                    overlay.paint(&overlay.image, window);
                                    if let Some(inverted) = inverted {
                                        for selection in &selection {
                                            let selection = selection.intersect(&visible);
                                            fill_rect(window, selection, rgb(highlight));
                                            window.with_content_mask(
                                                Some(ContentMask { bounds: selection }),
                                                |window| overlay.paint(&inverted, window),
                                            );
                                        }
                                    }
                                }
                            } else {
                                for selection in &selection {
                                    fill_rect(
                                        window,
                                        selection.intersect(&visible),
                                        rgb(highlight),
                                    );
                                }
                                for caption in &text {
                                    caption.paint(window, cx);
                                }
                            }
                            if let Some(handles) = layout {
                                handles.paint(frame, p.accent_text(), p.base, window);
                            }
                            if let Some(path) = &motion {
                                path.paint(frame, p.accent_text(), p.base, window);
                            }
                            if let Some(draft) = draft.as_ref() {
                                draft.paint(frame, p.accent_text(), window);
                            }
                            if let Some([vertical, horizontal]) = guides {
                                let color = p.accent_text();
                                if let Some(x) = vertical {
                                    line(
                                        window,
                                        point(x, frame.top()),
                                        point(x, frame.bottom()),
                                        color,
                                        1.0,
                                    );
                                }
                                if let Some(y) = horizontal {
                                    line(
                                        window,
                                        point(frame.left(), y),
                                        point(frame.right(), y),
                                        color,
                                        1.0,
                                    );
                                }
                            }
                            if let Some(split) = &split {
                                let bottom = split.caret + point(px(0.0), split.height);
                                line(window, split.caret, bottom, p.base, 4.0);
                                line(window, split.caret, bottom, p.playhead, 2.0);
                            }
                        });
                        if !editing_mask && let Some(controls) = controls {
                            Shaped::controls(
                                controls,
                                selected == edit_id,
                                p.accent_text(),
                                window,
                            );
                        }
                        if let Some((edge, center)) = rotation {
                            line(window, edge, center, p.accent_text(), 1.0);
                        }
                        for shape in &shapes {
                            if editing_mask {
                                shape.paint(window, p.playhead, ShapeControls::Mask);
                            } else {
                                shape.paint(window, p.accent_text(), shape_controls);
                            }
                        }
                    },
                )
                .size_full(),
            )
            .when_some(inline, |preview, editor| preview.child(editor))
            .when(!empty && !loading, |preview| {
                let hint = if sampling_color {
                    Some("Click the video to sample a color · Esc to cancel")
                } else {
                    self.preview_tool.hint().or_else(|| {
                        self.playback
                            .info
                            .as_ref()
                            .filter(|info| !info.video)
                            .map(|_| "Audio preview")
                    })
                };
                preview.child(
                    div()
                        .absolute()
                        .bottom(px(8.0))
                        .left(controls_left)
                        .right(px(8.0))
                        .flex()
                        .items_end()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_start()
                                .children(hint.map(|hint| {
                                    div()
                                        .bg(rgb(p.panel))
                                        .border_1()
                                        .border_color(rgb(p.line))
                                        .rounded(corners.compact)
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .text_size(px(11.0))
                                        .text_color(rgb(p.text))
                                        .child(hint)
                                })),
                        )
                        .child(self.preview_controls(cx)),
                )
            })
            .when(empty || loading, |preview| {
                preview.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(rgb(p.canvas()))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .px(px(16.0))
                        .gap(px(8.0))
                        .text_center()
                        .child(
                            div()
                                .text_size(px(20.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text))
                                .child(if loading {
                                    "Opening media…"
                                } else {
                                    "Start editing"
                                }),
                        )
                        .when(empty && !loading, |element| {
                            element
                                .child(
                                    div()
                                        .text_color(rgb(p.muted))
                                        .child("Drop a project, videos or subtitles here"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .justify_center()
                                        .gap(px(8.0))
                                        .child(self.open_button(
                                            "project-preview",
                                            Open::Project,
                                            cx,
                                        ))
                                        .child(self.open_button("media-preview", Open::Media, cx))
                                        .child(self.open_button(
                                            "subtitles-preview",
                                            Open::Subtitles,
                                            cx,
                                        )),
                                )
                        }),
                )
            })
    }

    pub(super) fn scroll_preview(
        &mut self,
        delta: ScrollDelta,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.zoom_preview(wheel_zoom(delta), at, cx);
    }

    fn zoom_preview(&mut self, factor: f32, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        let area = self.preview_area.get();
        if factor != 1.0 && area.size.width > px(0.0) && area.size.height > px(0.0) {
            self.camera
                .zoom_at(factor, anchor, fit(area, self.preview_ratio()));
            cx.notify();
        }
    }

    fn begin_preview_pan(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let frame = self.preview_bounds.get();
        if frame.size.width <= px(0.0) || frame.size.height <= px(0.0) {
            return;
        }
        self.finish_inline(false, window, cx);
        self.focus.focus(window);
        self.preview_pan = Some(Pan {
            button: event.button,
            origin: event.position,
            center: self.camera.center,
            frame: frame.size,
        });
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn finish_preview_pan(&mut self, button: MouseButton, cx: &mut Context<Self>) {
        if self.preview_pan.is_some_and(|pan| pan.button == button) {
            self.preview_pan = None;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Camera, PendingPreview, wheel_zoom};
    use gpui::{Bounds, RenderImage, ScrollDelta, point, px, size};

    #[test]
    fn scrub_preview_finishes_a_pair_before_taking_the_newest_frame() {
        let image = || {
            Arc::new(RenderImage::new(vec![image::Frame::new(
                image::RgbaImage::new(1, 1),
            )]))
        };
        let first = image();
        let second = image();
        let newest = image();
        let mut scrub = PendingPreview::default();

        assert_eq!(scrub.target(Some((&first, 1.0))).unwrap().0.id, first.id);
        assert_eq!(scrub.target(Some((&second, 2.0))).unwrap().1, 1.0);
        assert_eq!(scrub.target(Some((&newest, 3.0))).unwrap().0.id, first.id);
        assert_eq!(scrub.finish().unwrap().id, first.id);
        let (image, time) = scrub.target(Some((&newest, 3.0))).unwrap();
        assert_eq!(image.id, newest.id);
        assert_eq!(time, 3.0);
    }

    #[test]
    fn zoom_keeps_the_image_point_under_the_pointer() {
        let fitted = Bounds::new(point(px(100.0), px(50.0)), size(px(800.0), px(450.0)));
        let cursor = point(px(320.0), px(260.0));
        let mut camera = Camera::default();
        let notch = wheel_zoom(ScrollDelta::Lines(point(0.0, 3.0)));
        for _ in 0..4 {
            camera.zoom_at(notch, cursor, fitted);
        }
        let zoomed = camera.frame(fitted);
        assert!((zoomed.size.width - px(1600.0)).abs() < px(0.01));
        let x_before = (cursor.x - fitted.left()) / fitted.size.width;
        let x_after = (cursor.x - zoomed.left()) / zoomed.size.width;
        let y_before = (cursor.y - fitted.top()) / fitted.size.height;
        let y_after = (cursor.y - zoomed.top()) / zoomed.size.height;
        assert!((x_before - x_after).abs() < 1e-6);
        assert!((y_before - y_after).abs() < 1e-6);
    }

    #[test]
    fn wheel_zoom_is_proportional_and_reversible() {
        let up = wheel_zoom(ScrollDelta::Lines(point(0.0, 3.0)));
        let down = wheel_zoom(ScrollDelta::Lines(point(0.0, -3.0)));
        assert!((up * down - 1.0).abs() < 1e-6);
        let trackpad = wheel_zoom(ScrollDelta::Pixels(point(px(0.0), px(150.0))));
        let trackpad_half = wheel_zoom(ScrollDelta::Pixels(point(px(0.0), px(75.0))));
        assert_eq!(trackpad, 2.0);
        assert!((trackpad_half.powi(2) - trackpad).abs() < 1e-6);
    }
}
