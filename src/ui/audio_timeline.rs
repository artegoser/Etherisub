use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{prelude::*, *};

use crate::media::Waveform;

use super::drawing::{fill_rect, label, line, offset};
use super::timeline::{Axis, GUTTER, View};
use super::{ACCENT, ACCENT_BG, BASE, Editor, LINE, MUTED, PANEL, PLAYHEAD, TEXT, WAVE, button};

const HEIGHT: f32 = 112.0;
const RULER: f32 = 22.0;
const BOTTOM: f32 = 19.0;

#[derive(Clone, Copy)]
enum Drag {
    Mark { start: f64, end: f64 },
    Boundary { id: u64, left: bool },
}

#[derive(Default)]
pub(super) struct AudioTimeline {
    pub view: View,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    cache: Rc<RefCell<Option<SpectrumTexture>>>,
    drag: Option<Drag>,
    show_spectrum: bool,
    gain_db: f32,
}

impl AudioTimeline {
    pub fn reveal(&mut self, time: f64) {
        if self.drag.is_none() && (time < self.view.start || time >= self.view.end()) {
            self.view.start = (time - self.view.span * 0.22).max(0.0);
        }
    }

    pub fn reset(&mut self, window: &mut Window) {
        self.view = View::default();
        self.drag = None;
        if let Some(texture) = self.cache.borrow_mut().take() {
            let _ = window.drop_image(texture.image);
        }
    }

    fn axis(&self) -> Axis {
        Axis {
            view: self.view,
            bounds: self.bounds.get(),
        }
    }
}

struct SpectrumTexture {
    source: Arc<Vec<[u8; 32]>>,
    start: f64,
    span: f64,
    width: u32,
    gain_db: f32,
    image: Arc<RenderImage>,
}

fn signal_bounds(axis: Axis) -> Bounds<Pixels> {
    Bounds::new(
        point(axis.start_x(), axis.y(RULER)),
        size(px(axis.width() as f32), px(HEIGHT - RULER - BOTTOM)),
    )
}

fn spectrum_texture(
    axis: Axis,
    wave: &Waveform,
    gain_db: f32,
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
        && texture.gain_db == gain_db
    {
        return Some(texture.image.clone());
    }
    let gain = gain_db / 72.0;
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
            let strength = (f32::from(peak) / 255.0 + gain).clamp(0.0, 1.0);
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
        gain_db,
        image: image.clone(),
    });
    Some(image)
}

fn waveform(axis: Axis, source: &Waveform, gain: f32, window: &mut Window) {
    let signal = signal_bounds(axis);
    let center = signal.center().y;
    let scale = 10.0_f32.powf(gain / 20.0);
    let mut path = PathBuilder::stroke(px(1.15));
    for i in 0..(axis.width() / 2.0).ceil() as usize {
        let x = axis.start_x() + px((2 * i) as f32);
        let a = (axis.time(x) * source.bins_per_second) as usize;
        let b = ((axis.time(x + px(2.0)) * source.bins_per_second).ceil() as usize)
            .max(a + 1)
            .min(source.peaks.len());
        if a >= b {
            break;
        }
        let peak = source.peaks[a..b].iter().copied().fold(0.0, f32::max);
        let amplitude = (peak * scale).min(1.0).sqrt();
        let half = (signal.size.height * (amplitude * 0.48)).max(px(0.5));
        path.move_to(point(x, center - half));
        path.line_to(point(x, center + half));
    }
    line(
        window,
        point(signal.left(), center),
        point(signal.right(), center),
        LINE,
        1.0,
    );
    if let Ok(p) = path.build() {
        window.paint_path(p, rgb(WAVE));
    }
}

fn interval(axis: Axis, start: f64, end: f64, selected: bool, draft: bool, window: &mut Window) {
    if end <= axis.view.start || start >= axis.view.end() {
        return;
    }
    let area = signal_bounds(axis);
    let left = axis.x(start);
    let right = axis.x(end);
    let inside = left.max(area.left());
    let outside = right.min(area.right());
    let background = if draft {
        rgba(0xffcb8540)
    } else if selected {
        rgba(0x68b7ed35)
    } else {
        rgba(0x88a5b31a)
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
        let color = if draft {
            PLAYHEAD
        } else if selected {
            ACCENT
        } else {
            0x607783
        };
        line(
            window,
            point(x, area.top()),
            point(x, area.bottom()),
            color,
            if selected || draft { 1.7 } else { 0.8 },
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
                rgb(ACCENT_BG),
                BorderStyle::Solid,
            ));
        }
    }
}

fn ruler(axis: Axis, window: &mut Window, cx: &mut App) {
    let approx = axis.view.span * 82.0 / axis.width();
    let power = 10.0_f64.powf(approx.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|n| n * power)
        .find(|n| *n >= approx)
        .unwrap_or(power);
    let minor = step / 5.0;
    let first = (axis.view.start / minor).ceil() as i64;
    let last = (axis.view.end() / minor).floor() as i64;
    for index in first..=last {
        let time = index as f64 * minor;
        let x = axis.x(time);
        let major = index % 5 == 0;
        line(
            window,
            point(x, axis.y(if major { 12.0 } else { 17.0 })),
            point(x, axis.y(RULER)),
            if major { MUTED } else { LINE },
            1.0,
        );
        if major {
            let text = if time >= 60.0 {
                let minutes = time as u64 / 60;
                format!("{minutes:02}:{:02}", time as u64 % 60)
            } else if step < 1.0 {
                format!("{time:.2}")
            } else {
                format!("{time:.0}s")
            };
            label(
                window,
                cx,
                point(x + px(4.0), axis.y(1.0)),
                text,
                10.0,
                MUTED,
                true,
            );
        }
    }
}

impl Editor {
    pub(super) fn waveform_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let audio = &self.audio_timeline;
        let bounds_cell = audio.bounds.clone();
        let cache = audio.cache.clone();
        let view = audio.view;
        let draft = audio.drag;
        let show_spectrum = audio.show_spectrum;
        let gain = audio.gain_db;
        let data = self.waveform.clone();
        let preview = data.clone();
        let time = self.time;
        let selected = self.selected;
        let clips: Vec<_> = self
            .project
            .sorted()
            .into_iter()
            .filter(|cue| cue.end > view.start && cue.start < view.end())
            .map(|cue| {
                (
                    cue.id,
                    cue.start,
                    cue.end,
                    cue.text.lines().next().unwrap_or("").to_owned(),
                )
            })
            .collect();
        let media_status = if self.info.as_ref().is_none_or(|info| !info.audio) {
            "No audio"
        } else if !data.complete {
            "Analyzing…"
        } else {
            "Drag to set timing"
        };
        let zoom = |factor, editor: &mut Self, cx: &mut Context<Self>| {
            editor.audio_timeline.view.zoom(factor, editor.time);
            cx.notify();
        };
        div()
            .h(px(HEIGHT))
            .flex_none()
            .relative()
            .overflow_hidden()
            .bg(rgb(0x10171d))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::audio_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::audio_end_here))
            .on_scroll_wheel(cx.listener(Self::audio_scroll))
            .child(
                canvas(
                    move |bounds, window, _| {
                        bounds_cell.set(bounds);
                        let axis = Axis { view, bounds };
                        let texture = if show_spectrum {
                            spectrum_texture(axis, &data, gain, &mut cache.borrow_mut(), window)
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
                            rgb(PANEL),
                        );
                        label(
                            window,
                            cx,
                            offset(axis.bounds.origin, 12.0, 5.0),
                            "Audio",
                            12.0,
                            TEXT,
                            false,
                        );
                        line(
                            window,
                            point(axis.start_x(), axis.bounds.top()),
                            point(axis.start_x(), axis.bounds.bottom()),
                            LINE,
                            1.0,
                        );
                        label(
                            window,
                            cx,
                            offset(axis.bounds.origin, 12.0, 91.0),
                            media_status,
                            10.0,
                            MUTED,
                            false,
                        );
                        window.with_content_mask(
                            Some(ContentMask {
                                bounds: axis.audio_rect(),
                            }),
                            |window| {
                                fill_rect(
                                    window,
                                    Bounds::new(
                                        point(axis.start_x(), axis.bounds.top()),
                                        size(px(axis.width() as f32), px(RULER)),
                                    ),
                                    rgb(BASE),
                                );
                                ruler(axis, window, cx);
                                if let Some(texture) = texture {
                                    let _ = window.paint_image(
                                        signal_bounds(axis),
                                        Corners::default(),
                                        texture,
                                        0,
                                        false,
                                    );
                                } else if !show_spectrum {
                                    waveform(axis, &preview, gain, window);
                                }
                                let current = clips
                                    .iter()
                                    .filter(|clip| Some(clip.0) != selected)
                                    .chain(clips.iter().filter(|clip| Some(clip.0) == selected));
                                for (id, start, end, text) in current {
                                    let picked = Some(*id) == selected;
                                    let active = *start <= time && time < *end;
                                    interval(axis, *start, *end, picked, false, window);
                                    let left = axis.x(*start).max(axis.start_x());
                                    let right = axis.x(*end).min(axis.bounds.right());
                                    if right - left > px(12.0) {
                                        let bounds = Bounds::new(
                                            point(left, axis.y(HEIGHT - BOTTOM)),
                                            size(right - left, px(BOTTOM)),
                                        );
                                        fill_rect(
                                            window,
                                            bounds,
                                            rgb(if picked {
                                                ACCENT_BG
                                            } else if active {
                                                0x213e4c
                                            } else {
                                                0x202a33
                                            }),
                                        );
                                        window.with_content_mask(
                                            Some(ContentMask { bounds }),
                                            |window| {
                                                let title = if text.is_empty() {
                                                    format!("Cue {id}")
                                                } else {
                                                    text.clone()
                                                };
                                                label(
                                                    window,
                                                    cx,
                                                    offset(bounds.origin, 5.0, 2.0),
                                                    title,
                                                    10.0,
                                                    if picked || active { TEXT } else { MUTED },
                                                    false,
                                                );
                                            },
                                        );
                                    }
                                }
                                if let Some(Drag::Mark { start, end }) = draft {
                                    interval(
                                        axis,
                                        start.min(end),
                                        start.max(end),
                                        false,
                                        true,
                                        window,
                                    );
                                }
                                if view.start <= time && time <= view.end() {
                                    let x = axis.x(time);
                                    line(
                                        window,
                                        point(x, axis.y(0.0)),
                                        point(x, axis.y(HEIGHT - BOTTOM)),
                                        PLAYHEAD,
                                        1.1,
                                    );
                                }
                                let border = signal_bounds(axis);
                                line(
                                    window,
                                    point(border.left(), border.top()),
                                    point(border.right(), border.top()),
                                    LINE,
                                    1.0,
                                );
                                line(
                                    window,
                                    point(border.left(), border.bottom()),
                                    point(border.right(), border.bottom()),
                                    LINE,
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
                    .child(button(
                        "audio-mode",
                        if show_spectrum {
                            "Spectrogram"
                        } else {
                            "Waveform"
                        },
                        show_spectrum,
                        cx.listener(|this, _, _, cx| {
                            this.audio_timeline.show_spectrum = !this.audio_timeline.show_spectrum;
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(4.0))
                            .child(button(
                                "audio-minus",
                                "−",
                                false,
                                cx.listener(move |this, _, _, cx| zoom(1.35, this, cx)),
                            ))
                            .child(button(
                                "audio-plus",
                                "+",
                                false,
                                cx.listener(move |this, _, _, cx| zoom(1.0 / 1.35, this, cx)),
                            ))
                            .child(button(
                                "audio-gain",
                                format!("{gain:+.0} dB"),
                                gain != 0.0,
                                cx.listener(|this, _, _, cx| {
                                    this.audio_timeline.gain_db =
                                        if this.audio_timeline.gain_db >= 24.0 {
                                            0.0
                                        } else {
                                            (this.audio_timeline.gain_db + 6.0).min(24.0)
                                        };
                                    cx.notify();
                                }),
                            )),
                    ),
            )
    }

    fn audio_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let axis = self.audio_timeline.axis();
        if event.position.x < axis.start_x() {
            return;
        }
        self.focus.focus(window);
        let at = self.project.snap(axis.time(event.position.x));
        let signal = signal_bounds(axis);
        if event.position.y >= signal.bottom()
            && let Some(id) = self
                .project
                .sorted()
                .into_iter()
                .rev()
                .find(|cue| cue.contains(at))
                .map(|cue| cue.id)
        {
            self.select(id, true, window, cx);
            return;
        }
        if signal.contains(&event.position) {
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
                    self.audio_timeline.drag = Some(Drag::Boundary { id: cue.id, left });
                    return;
                }
            }
            if event.click_count > 1 {
                let id = self
                    .project
                    .sorted()
                    .into_iter()
                    .rev()
                    .find(|cue| cue.contains(at))
                    .map(|cue| cue.id);
                if let Some(id) = id {
                    self.select(id, true, window, cx);
                    return;
                }
            }
            self.audio_timeline.drag = Some(Drag::Mark { start: at, end: at });
        }
        self.seek(at, window, cx);
    }

    fn audio_end_here(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let axis = self.audio_timeline.axis();
        if !signal_bounds(axis).contains(&event.position) {
            return;
        }
        let time = self.project.snap(axis.time(event.position.x));
        let frame = 1.0 / self.project.fps;
        if let Some(cue) = self.cue_mut() {
            cue.end = time.max(cue.start + frame);
            self.note_change(cx);
            self.seek(time, window, cx);
        }
    }

    fn audio_scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let axis = self.audio_timeline.axis();
        let delta = event.delta.pixel_delta(px(28.0));
        let offset = f64::from(f32::from(if delta.x == px(0.0) {
            delta.y
        } else {
            delta.x
        }));
        if event.modifiers.alt {
            self.audio_timeline.gain_db =
                (self.audio_timeline.gain_db + offset as f32 * 0.16).clamp(-12.0, 24.0);
        } else if event.modifiers.control || event.modifiers.platform {
            self.audio_timeline
                .view
                .zoom((-offset * 0.007).exp(), axis.time(event.position.x));
        } else {
            self.audio_timeline.view.start = (axis.view.start
                - offset / axis.width() * axis.view.span)
                .clamp(0.0, self.duration().max(10.0));
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn move_audio_drag(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.audio_timeline.drag else {
            return;
        };
        let axis = self.audio_timeline.axis();
        let at = self
            .project
            .snap(axis.time(point.x.clamp(axis.start_x(), axis.bounds.right())));
        match drag {
            Drag::Mark { start, .. } => {
                self.audio_timeline.drag = Some(Drag::Mark { start, end: at });
                cx.notify();
            }
            Drag::Boundary { id, left } => {
                let frame = 1.0 / self.project.fps;
                if let Some(cue) = self.project.cues.iter_mut().find(|cue| cue.id == id) {
                    if left {
                        cue.start = at.min((cue.end - frame).max(0.0));
                    } else {
                        cue.end = at.max(cue.start + frame);
                    }
                    self.note_change(cx);
                    self.seek(at, window, cx);
                }
            }
        }
    }

    pub(super) fn finish_audio_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Drag::Mark { start, end }) = self.audio_timeline.drag.take() else {
            return;
        };
        let (start, end) = (start.min(end), start.max(end));
        if (end - start) * self.project.fps < 0.99 {
            return;
        }
        if let Some(cue) = self.cue_mut() {
            cue.start = start;
            cue.end = end;
            self.seek(start, window, cx);
        } else {
            let id = self.project.add(start, end, "");
            self.select(id, true, window, cx);
        }
        self.note_change(cx);
    }
}
