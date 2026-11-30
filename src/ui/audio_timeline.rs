use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{prelude::*, *};

use crate::media::Waveform;

use super::Editor;
use super::drawing::{fill_rect, label, line, offset};
use super::theme::{Appearance, Palette, palette};
use super::timeline::{Axis, GUTTER, RangePane, View, paint_cue_overview};

pub(super) const HEIGHT: f32 = 90.0;

#[derive(Clone, Copy)]
struct BoundaryDrag {
    id: u64,
    left: bool,
    origin: Pixels,
    changed: bool,
}

#[derive(Default)]
pub(super) struct AudioTimeline {
    bounds: Rc<Cell<Bounds<Pixels>>>,
    cache: Rc<RefCell<Option<SpectrumTexture>>>,
    drag: Option<BoundaryDrag>,
    show_spectrum: bool,
    renderer: Rc<RefCell<super::waveform::Renderer>>,
}

impl AudioTimeline {
    pub fn reset(&mut self, window: &mut Window) {
        self.drag = None;
        *self.renderer.borrow_mut() = Default::default();
        if let Some(texture) = self.cache.borrow_mut().take() {
            let _ = window.drop_image(texture.image);
        }
    }

    pub fn editing(&self) -> bool {
        self.drag.is_some()
    }

    pub fn cancel_drag(&mut self) {
        self.drag = None;
    }

    fn axis(&self, view: View) -> Axis {
        Axis::new(view, self.bounds.get())
    }
}

struct SpectrumTexture {
    source: Arc<Vec<[u8; 32]>>,
    start: f64,
    span: f64,
    width: u32,
    image: Arc<RenderImage>,
}

fn signal_bounds(axis: Axis) -> Bounds<Pixels> {
    Bounds::new(
        point(axis.start_x(), axis.y(0.0)),
        size(px(axis.width() as f32), px(HEIGHT)),
    )
}

fn spectrum_texture(
    axis: Axis,
    wave: &Waveform,
    cache: &mut Option<SpectrumTexture>,
    window: &mut Window,
) -> Option<Arc<RenderImage>> {
    if wave.spectrum.is_empty() {
        return None;
    }
    let width = axis.width().ceil().clamp(1.0, 1800.0) as u32;
    if let Some(texture) = cache.as_ref()
        && Arc::ptr_eq(&texture.source, &wave.spectrum)
        && texture.start == axis.view.start
        && texture.span == axis.view.span
        && texture.width == width
    {
        return Some(texture.image.clone());
    }
    let mut bytes = vec![0; width as usize * 32 * 4];
    for x in 0..width {
        let first = (axis.view.start + f64::from(x) / f64::from(width) * axis.view.span)
            * wave.spectrum_per_second;
        let last = first + axis.view.span / f64::from(width) * wave.spectrum_per_second;
        let a = (first.floor() as usize).min(wave.spectrum.len());
        let b = (last.ceil() as usize).max(a + 1).min(wave.spectrum.len());
        if a >= b {
            continue;
        }
        for band in 0..32 {
            let peak = wave.spectrum[a..b]
                .iter()
                .map(|samples| samples[band])
                .max()
                .unwrap_or(0);
            let strength = f32::from(peak) / 255.0;
            let colors = [
                [12.0, 19.0, 25.0],
                [22.0, 56.0, 84.0],
                [30.0, 123.0, 149.0],
                [96.0, 194.0, 172.0],
                [255.0, 213.0, 120.0],
            ];
            let t = strength * 4.0;
            let low = (t as usize).min(3);
            let merge = |channel| {
                let a: f32 = colors[low][channel];
                let b: f32 = colors[low + 1][channel];
                (a + (b - a) * (t - low as f32)) as u8
            };
            let pos = ((31 - band) * width as usize + x as usize) * 4;
            bytes[pos..pos + 4].copy_from_slice(&[merge(2), merge(1), merge(0), 255]);
        }
    }
    let image = Arc::new(RenderImage::new(vec![image::Frame::new(
        image::RgbaImage::from_raw(width, 32, bytes)?,
    )]));
    if let Some(texture) = cache.take() {
        let _ = window.drop_image(texture.image);
    }
    *cache = Some(SpectrumTexture {
        source: wave.spectrum.clone(),
        start: axis.view.start,
        span: axis.view.span,
        width,
        image: image.clone(),
    });
    Some(image)
}

fn interval(axis: Axis, start: f64, end: f64, selected: bool, window: &mut Window, p: Palette) {
    if end <= axis.view.start || start >= axis.view.end() {
        return;
    }
    let area = signal_bounds(axis);
    let left = axis.x(start);
    let right = axis.x(end);
    let inside = left.max(area.left());
    let outside = right.min(area.right());
    let background = if selected {
        rgba((p.accent << 8) | 0x35)
    } else {
        rgba((p.muted << 8) | 0x1a)
    };
    fill_rect(
        window,
        Bounds::new(
            point(inside, area.top()),
            size(outside - inside, area.size.height),
        ),
        background,
    );
    for x in [left, right]
        .into_iter()
        .filter(|x| *x >= area.left() && *x <= area.right())
    {
        let color = if selected { p.accent } else { p.scroll_thumb() };
        line(
            window,
            point(x, area.top()),
            point(x, area.bottom()),
            color,
            if selected { 1.7 } else { 0.8 },
        );
        if selected {
            window.paint_quad(quad(
                Bounds::new(
                    point(x - px(3.5), area.center().y - px(10.0)),
                    size(px(7.0), px(20.0)),
                ),
                px(2.0),
                rgb(color),
                px(1.0),
                rgb(p.selected()),
                BorderStyle::Solid,
            ));
        }
    }
}

impl Editor {
    pub(super) fn waveform_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let audio = &self.audio_timeline;
        let bounds_cell = audio.bounds.clone();
        let cache = audio.cache.clone();
        let view = self.view;
        let draft = self
            .cue_range
            .filter(|range| range.pane == RangePane::Audio);
        let show_spectrum = audio.show_spectrum;
        let renderer = audio.renderer.clone();
        let data = self.waveform.clone();
        let preview = data.clone();
        let time = self.time;
        let selected = self.selected;
        let clips: Vec<_> = self
            .project
            .sorted()
            .into_iter()
            .filter(|cue| cue.end > view.start && cue.start < view.end())
            .map(|cue| (cue.id, cue.start, cue.end))
            .collect();
        let heading = if self.info.as_ref().is_none_or(|info| !info.audio) {
            "No audio"
        } else if !data.complete {
            "Analyzing audio…"
        } else {
            "Audio"
        };
        div()
            .h(px(HEIGHT))
            .flex_none()
            .relative()
            .overflow_hidden()
            .bg(rgb(p.canvas()))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::audio_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::begin_timeline_pan))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::audio_end_here))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                this.wheel(event, window, cx, window.line_height(), Self::audio_scroll);
            }))
            .child(
                canvas(
                    move |bounds, window, _| {
                        bounds_cell.set(bounds);
                        let axis = Axis::new(view, bounds);
                        let texture = if show_spectrum {
                            spectrum_texture(axis, &data, &mut cache.borrow_mut(), window)
                        } else {
                            None
                        };
                        (axis, texture)
                    },
                    move |_, (axis, texture), window, cx| {
                        fill_rect(
                            window,
                            Bounds::new(
                                axis.bounds.origin,
                                size(px(GUTTER), axis.bounds.size.height),
                            ),
                            rgb(p.panel),
                        );
                        label(
                            window,
                            cx,
                            offset(axis.bounds.origin, 12.0, 5.0),
                            heading,
                            12.0,
                            p.text,
                            false,
                        );
                        line(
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
                                // The spectrogram is a dark raster in every theme.
                                let p = if texture.is_some() {
                                    Appearance::Dark.palette()
                                } else {
                                    p
                                };
                                if let Some(texture) = texture {
                                    let _ = window.paint_image(
                                        signal_bounds(axis),
                                        Corners::default(),
                                        texture,
                                        0,
                                        false,
                                    );
                                } else if !show_spectrum {
                                    renderer.borrow_mut().paint(
                                        axis,
                                        signal_bounds(axis),
                                        &preview,
                                        window,
                                        p,
                                    );
                                }
                                let unselected =
                                    clips.iter().filter(|clip| Some(clip.0) != selected);
                                if axis.dense_cues(clips.len()) {
                                    let signal = signal_bounds(axis);
                                    paint_cue_overview(
                                        axis,
                                        unselected.map(|clip| (clip.1, clip.2)),
                                        signal.top(),
                                        signal.size.height,
                                        rgba((p.muted << 8) | 0x1a),
                                        window,
                                    );
                                } else {
                                    for (_, start, end) in unselected {
                                        interval(axis, *start, *end, false, window, p);
                                    }
                                }
                                if let Some((_, start, end)) =
                                    clips.iter().find(|clip| Some(clip.0) == selected)
                                {
                                    interval(axis, *start, *end, true, window, p);
                                }
                                if let Some(range) = draft {
                                    range.paint(
                                        axis,
                                        axis.bounds.top(),
                                        axis.bounds.bottom(),
                                        window,
                                        p,
                                    );
                                }
                                if view.start <= time && time <= view.end() {
                                    let x = axis.x(time);
                                    line(
                                        window,
                                        point(x, axis.y(0.0)),
                                        point(x, axis.y(HEIGHT)),
                                        p.playhead,
                                        1.1,
                                    );
                                }
                                let border = signal_bounds(axis);
                                line(
                                    window,
                                    point(border.left(), border.top()),
                                    point(border.right(), border.top()),
                                    p.line,
                                    1.0,
                                );
                                line(
                                    window,
                                    point(border.left(), border.bottom()),
                                    point(border.right(), border.bottom()),
                                    p.line,
                                    1.0,
                                );
                            },
                        );
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(8.0))
                    .top(px(27.0))
                    .w(px(GUTTER - 16.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(super::icon_button(
                        "audio-mode",
                        if show_spectrum {
                            "chart-bar"
                        } else {
                            "wave-sine"
                        },
                        if show_spectrum {
                            "Spectrogram"
                        } else {
                            "Waveform"
                        },
                        show_spectrum,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.audio_timeline.show_spectrum = !this.audio_timeline.show_spectrum;
                            cx.notify();
                        }),
                        cx,
                    )),
            )
    }

    fn audio_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let axis = self.audio_timeline.axis(self.view);
        if event.position.x < axis.start_x() {
            self.clear_cue_selection(cx);
            return;
        }
        if event.modifiers.shift && event.modifiers.alt {
            self.begin_timeline_pan(event, window, cx);
            return;
        }
        self.focus.focus(window);
        let click = axis.time(event.position.x);
        let signal = signal_bounds(axis);
        if signal.contains(&event.position) {
            if event.modifiers.control || event.modifiers.platform {
                self.begin_cue_range(event, axis, RangePane::Audio, window, cx);
                return;
            }
            if let Some(cue) = self.cue() {
                let (left, right) = (axis.x(cue.start), axis.x(cue.end));
                let boundary = if (event.position.x - left).abs() < px(7.0) {
                    Some(true)
                } else if (event.position.x - right).abs() < px(7.0) {
                    Some(false)
                } else {
                    None
                };
                if let Some(left) = boundary {
                    self.audio_timeline.drag = Some(BoundaryDrag {
                        id: cue.id,
                        left,
                        origin: event.position.x,
                        changed: false,
                    });
                    return;
                }
            }
            if let Some(id) = self.audio_cue_at(click) {
                self.select(id, true, window, cx);
            } else {
                self.clear_cue_selection(cx);
            }
        }
    }

    fn audio_cue_at(&self, time: f64) -> Option<u64> {
        self.project
            .sorted()
            .into_iter()
            .rev()
            .filter(|cue| cue.contains(time))
            .max_by_key(|cue| Some(cue.id) == self.selected)
            .map(|cue| cue.id)
    }

    fn audio_end_here(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = self.audio_timeline.axis(self.view);
        if event.position.x < axis.start_x() {
            return;
        }
        let at = axis.time(event.position.x);
        if !event.modifiers.shift
            && let Some(id) = self.audio_cue_at(at)
        {
            self.open_cue_menu(id, event.position, window, cx);
            return;
        }
        let time = self.project.snap(at);
        let frame = 1.0 / self.project.fps;
        if let Some(cue) = self.cue_mut() {
            cue.end = time.max(cue.start + frame);
            self.note_change(cx);
        }
    }

    fn audio_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = self.audio_timeline.axis(self.view);
        self.pan_zoom_timeline(axis, event, event.delta.pixel_delta(window.line_height()));
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn move_audio_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.audio_timeline.drag else {
            return;
        };
        if !event.dragging() {
            self.finish_audio_drag(window, cx);
            self.finish_history();
            return;
        }
        let axis = self.audio_timeline.axis(self.view);
        let at = self
            .project
            .snap(axis.time(event.position.x.clamp(axis.start_x(), axis.end_x())));
        let BoundaryDrag {
            id,
            left,
            origin,
            changed,
        } = drag;
        if !changed && (event.position.x - origin).abs() < px(4.0) {
            return;
        }
        let frame = 1.0 / self.project.fps;
        if let Some(cue) = self.project.cues.iter_mut().find(|cue| cue.id == id) {
            let (edge, time) = if left {
                let time = at.min((cue.end - frame).max(0.0));
                (&mut cue.start, time)
            } else {
                let time = at.max(cue.start + frame);
                (&mut cue.end, time)
            };
            if *edge != time {
                *edge = time;
                self.audio_timeline.drag = Some(BoundaryDrag {
                    id,
                    left,
                    origin,
                    changed: true,
                });
                self.note_change(cx);
            }
        }
    }

    pub(super) fn finish_audio_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(BoundaryDrag {
            id, changed: false, ..
        }) = self.audio_timeline.drag.take()
        {
            self.select(id, true, window, cx);
        }
    }
}
