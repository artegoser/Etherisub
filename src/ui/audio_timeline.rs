use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{prelude::*, *};

use crate::media::Waveform;
use crate::model::{Cue, Project};

use super::Editor;
use super::drawing::{fill_rect, label, offset, pixel_line, selection_box, time_fill, time_rule};
use super::theme::{Palette, mix, palette, radii};
use super::timeline::{Axis, GUTTER, RangePane, View, paint_cue_overview};

pub(super) const HEIGHT: f32 = 90.0;

#[derive(Clone, Copy)]
enum DragMode {
    Edge { left: bool },
    Move { grab: f64, duration: f64 },
}

#[derive(Clone, Copy)]
struct AudioDrag {
    id: u64,
    mode: DragMode,
    origin: Pixels,
    changed: bool,
}

#[derive(Debug, PartialEq)]
enum AudioHit {
    Empty,
    Compact,
    Cue(u64),
}

fn audio_hit(project: &Project, axis: Axis, time: f64, selected: Option<u64>) -> AudioHit {
    if axis.shows_cue_overview() {
        return AudioHit::Compact;
    }
    let mut fallback = AudioHit::Empty;
    let mut first: Option<&Cue> = None;
    for cue in project.cues.iter().filter(|cue| cue.contains(time)) {
        if !axis.cue_is_editable(cue.start, cue.end) {
            // A right click on a compact mark must not move another cue's end.
            fallback = AudioHit::Compact;
        } else if Some(cue.id) == selected {
            return AudioHit::Cue(cue.id);
        } else if first.is_none_or(|other| (cue.start, cue.id) < (other.start, other.id)) {
            first = Some(cue);
        }
    }
    first.map_or(fallback, |cue| AudioHit::Cue(cue.id))
}

fn boundary_at(axis: Axis, cue: &Cue, x: Pixels) -> Option<bool> {
    if !axis.cue_is_editable(cue.start, cue.end) {
        return None;
    }
    [(cue.start, true), (cue.end, false)]
        .into_iter()
        .find(|(time, _)| {
            (axis.view.start..=axis.view.end()).contains(time)
                && (x - axis.x(*time)).abs() < px(7.0)
        })
        .map(|(_, left)| left)
}

#[derive(Default)]
pub(super) struct AudioTimeline {
    bounds: Rc<Cell<Bounds<Pixels>>>,
    cache: Rc<RefCell<Option<SpectrumTexture>>>,
    drag: Option<AudioDrag>,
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
    colors: (u32, u32),
    image: Arc<RenderImage>,
}

fn signal_bounds(axis: Axis) -> Bounds<Pixels> {
    Bounds::new(
        point(axis.start_x(), axis.y(0.0)),
        size(px(axis.width() as f32), px(HEIGHT)),
    )
}

// Interpolate at the edges of a pixel's sampling window. A peak entering
// or leaving the window then fades instead of switching an entire column.
fn spectrum_column(spectrum: &[[u8; 32]], center: f64, width: f64) -> [u8; 32] {
    let radius = (width - 1.).max(0.) / 2.;
    let left = center - radius;
    let right = center + radius;
    let sample = |at: f64| {
        let i = at.floor() as isize;
        let a = spectrum.get(i as usize).unwrap_or(&[0; 32]);
        let b = spectrum.get((i + 1) as usize).unwrap_or(&[0; 32]);
        let t = (at - at.floor()) as f32;
        std::array::from_fn(|j| (f32::from(a[j]) * (1. - t) + f32::from(b[j]) * t).round() as u8)
    };
    let mut peaks = sample(left);
    if right > left {
        let first = (left.ceil() as usize).min(spectrum.len());
        let end = (right.ceil() as usize).min(spectrum.len());
        let last = sample(right);
        for values in spectrum[first..end].iter().chain([&last]) {
            for (peak, &value) in peaks.iter_mut().zip(values) {
                *peak = (*peak).max(value);
            }
        }
    }
    peaks
}

fn spectrum_texture(
    axis: Axis,
    wave: &Waveform,
    cache: &mut Option<SpectrumTexture>,
    window: &mut Window,
    p: Palette,
) -> Option<Arc<RenderImage>> {
    if wave.spectrum.is_empty() {
        return None;
    }
    let width = axis.width().ceil().clamp(1.0, 1800.0) as u32;
    let colors = (p.canvas(), p.wave);
    if let Some(texture) = cache.as_ref()
        && Arc::ptr_eq(&texture.source, &wave.spectrum)
        && texture.start == axis.view.start
        && texture.span == axis.view.span
        && texture.width == width
        && texture.colors == colors
    {
        return Some(texture.image.clone());
    }
    let ramp: [[u8; 4]; 256] = std::array::from_fn(|strength| {
        let [_, r, g, b] = mix(colors.0, colors.1, strength as u32 * 100 / 255).to_be_bytes();
        [b, g, r, 255]
    });
    let mut bytes = vec![0; width as usize * 32 * 4];
    let bins = axis.view.span * wave.spectrum_per_second / f64::from(width);
    for x in 0..width {
        let center = axis.view.start * wave.spectrum_per_second + (f64::from(x) + 0.5) * bins;
        let peaks = spectrum_column(&wave.spectrum, center, bins);
        for (band, peak) in peaks.into_iter().enumerate() {
            let pos = ((31 - band) * width as usize + x as usize) * 4;
            bytes[pos..pos + 4].copy_from_slice(&ramp[usize::from(peak)]);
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
        colors,
        image: image.clone(),
    });
    Some(image)
}

// A cue end and the next start can be less than one pixel apart.
// Combine their strokes before blending so their shared edge never flashes.
fn merge_edges(edges: &mut [Pixels], width: Pixels, mut paint: impl FnMut(Pixels, Pixels)) {
    edges.sort_unstable();
    let Some((&first, rest)) = edges.split_first() else {
        return;
    };
    let mut left = first;
    let mut right = first;
    for &x in rest {
        if x - right > width {
            paint(left - width / 2., right + width / 2.);
            left = x;
        }
        right = x;
    }
    paint(left - width / 2., right + width / 2.);
}

fn intervals(
    axis: Axis,
    clips: &[(u64, f64, f64)],
    selected: Option<u64>,
    window: &mut Window,
    p: Palette,
    handle_radius: Pixels,
) {
    let area = signal_bounds(axis);
    let bounds = |l: Pixels, r: Pixels| {
        Bounds::from_corners(
            point(l.max(area.left()), area.top()),
            point(r.min(area.right()), area.bottom()),
        )
    };
    let visible = |x: &Pixels| *x >= area.left() && *x <= area.right();
    let normal = clips.iter().filter(|clip| Some(clip.0) != selected);
    let shade = rgba((p.muted << 8) | 0x1a);
    if axis.shows_cue_overview() {
        paint_cue_overview(
            axis,
            normal.map(|clip| (clip.1, clip.2)),
            area.top(),
            area.size.height,
            shade,
            window,
        );
    } else {
        let mut edges = Vec::with_capacity(clips.len() * 2);
        for &(_, start, end) in normal {
            let left = axis.x(start);
            let right = axis.x(end);
            time_fill(window, bounds(left, right), shade);
            edges.extend([left, right].into_iter().filter(visible));
        }
        let width = px(0.8_f32.max(1. / window.scale_factor()));
        merge_edges(&mut edges, width, |l, r| {
            time_fill(window, bounds(l, r), rgb(p.scroll_thumb()));
        });
    }

    let Some(&(_, start, end)) = clips.iter().find(|clip| Some(clip.0) == selected) else {
        return;
    };
    let left = axis.x(start);
    let right = axis.x(end);
    time_fill(window, bounds(left, right), rgba((p.accent << 8) | 0x35));
    for x in [left, right].into_iter().filter(visible) {
        time_rule(window, x, area.top(), area.bottom(), p.accent, 1.7);
        if axis.cue_is_editable(start, end) {
            selection_box(
                window,
                Bounds::new(
                    point(x - px(3.5), area.center().y - px(10.0)),
                    size(px(7.0), px(20.0)),
                ),
                handle_radius,
                p.accent,
                p.selected(),
            );
        }
    }
}

impl Editor {
    pub(super) fn waveform_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let handle_radius = radii(cx).compact / 2.0;
        let audio = &self.audio_timeline;
        let bounds_cell = audio.bounds.clone();
        let cache = audio.cache.clone();
        let view = self.view;
        let draft = self
            .cue_range
            .filter(|range| range.pane == RangePane::Audio);
        let show_spectrum = audio.show_spectrum;
        let renderer = audio.renderer.clone();
        let data = self.playback.waveform.clone();
        let preview = data.clone();
        let signal_view = super::timeline::View {
            start: view.start - self.sync_audio_seconds(cx),
            ..view
        };
        let time = self.playback.time;
        let selected = self.selected;
        let paint_view = audio.axis(view).cue_paint_view();
        let clips: Vec<_> =
            super::timeline::cues_in_view(self.timeline_preview_project(), paint_view)
                .into_iter()
                .map(|cue| (cue.id, cue.start, cue.end))
                .collect();
        let heading = if self.playback.info.as_ref().is_none_or(|info| !info.audio) {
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
            .on_scroll_wheel(cx.listener(Self::timeline_wheel))
            .child(
                canvas(
                    move |bounds, window, _| {
                        bounds_cell.set(bounds);
                        let axis = Axis::new(view, bounds);
                        let texture = if show_spectrum {
                            spectrum_texture(
                                Axis::new(signal_view, bounds),
                                &data,
                                &mut cache.borrow_mut(),
                                window,
                                p,
                            )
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
                                        Axis::new(signal_view, axis.bounds),
                                        signal_bounds(axis),
                                        &preview,
                                        window,
                                        p,
                                    );
                                }
                                intervals(axis, &clips, selected, window, p, handle_radius);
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
                                    time_rule(
                                        window,
                                        x,
                                        axis.y(0.),
                                        axis.y(HEIGHT),
                                        p.playhead,
                                        1.3,
                                    );
                                }
                                let border = signal_bounds(axis);
                                pixel_line(
                                    window,
                                    point(border.left(), border.top()),
                                    point(border.right(), border.top()),
                                    p.line,
                                    1.0,
                                );
                                pixel_line(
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
                        super::IconLabel::Text(if show_spectrum {
                            "Spectrogram"
                        } else {
                            "Waveform"
                        }),
                        show_spectrum,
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
        if self.track_sync.is_some() {
            self.timeline_drag = Some(super::TimelineDrag::Scrub(MouseButton::Left));
            self.start_scrub(click, window, cx);
            return;
        }
        let signal = signal_bounds(axis);
        if signal.contains(&event.position) {
            if event.modifiers.shift {
                self.begin_cue_range(event, axis, RangePane::Audio, window, cx);
                return;
            }
            if event.modifiers.control || event.modifiers.platform {
                match audio_hit(&self.document.project, axis, click, self.selected) {
                    AudioHit::Cue(id) => {
                        self.view_transition = None;
                        self.select(id, false, window, cx);
                        if let Some(cue) = self.cue() {
                            self.audio_timeline.drag = Some(AudioDrag {
                                id,
                                mode: DragMode::Move {
                                    grab: click - cue.start,
                                    duration: cue.end - cue.start,
                                },
                                origin: event.position.x,
                                changed: false,
                            });
                        }
                    }
                    AudioHit::Empty => {
                        self.begin_cue_range(event, axis, RangePane::Audio, window, cx)
                    }
                    AudioHit::Compact => {}
                }
                return;
            }
            if let Some(cue) = self.cue()
                && let Some(left) = boundary_at(axis, cue, event.position.x)
            {
                self.audio_timeline.drag = Some(AudioDrag {
                    id: cue.id,
                    mode: DragMode::Edge { left },
                    origin: event.position.x,
                    changed: false,
                });
                return;
            }
            if let AudioHit::Cue(id) = audio_hit(&self.document.project, axis, click, self.selected)
            {
                self.select(id, true, window, cx);
            } else {
                self.clear_cue_selection(cx);
            }
        }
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
        if self.track_sync.is_some() {
            return;
        }
        if !event.modifiers.shift {
            match audio_hit(&self.document.project, axis, at, self.selected) {
                AudioHit::Cue(id) => {
                    self.open_cue_menu(id, event.position, window, cx);
                    return;
                }
                AudioHit::Compact => return,
                AudioHit::Empty => {}
            }
        }
        let time = self.document.project.snap(at);
        if let Some(cue) = self.cue()
            && axis.cue_is_editable(cue.start, cue.end)
        {
            let earliest = if self.document.project.frames.starts().is_empty() {
                cue.start + 1.0 / self.document.project.fps
            } else {
                self.document
                    .project
                    .frame_time(self.document.project.frame(cue.start).saturating_add(1))
            };
            self.place_selected_cue(cue.layer, cue.start, time.max(earliest), cx);
        }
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
        let pointer = axis.time(event.position.x.clamp(axis.start_x(), axis.end_x()));
        let AudioDrag {
            id,
            origin,
            changed,
            mode,
        } = drag;
        if !changed && (event.position.x - origin).abs() < px(4.0) {
            return;
        }
        let left = match mode {
            DragMode::Edge { left } => left,
            DragMode::Move { grab, duration } => {
                let start = self.document.project.snap((pointer - grab).max(0.0));
                if let Some(layer) = self.document.project.cue(id).map(|cue| cue.layer)
                    && let Ok(true) =
                        self.document
                            .project
                            .place_cue(id, layer, start, start + duration)
                {
                    self.audio_timeline.drag = Some(AudioDrag {
                        changed: true,
                        ..drag
                    });
                    self.note_change(cx);
                }
                return;
            }
        };
        let at = self.document.project.snap(pointer);
        if let Some(index) = self.document.project.index(id) {
            let cue = &self.document.project.cues[index];
            let time = if self.document.project.frames.starts().is_empty() {
                let frame = 1.0 / self.document.project.fps;
                if left {
                    at.min((cue.end - frame).max(0.0))
                } else {
                    at.max(cue.start + frame)
                }
            } else if left {
                at.min(
                    self.document
                        .project
                        .frame_time(self.document.project.frame(cue.end).saturating_sub(1)),
                )
            } else {
                at.max(
                    self.document
                        .project
                        .frame_time(self.document.project.frame(cue.start).saturating_add(1)),
                )
            };
            let cue = self.document.project.at_mut(index);
            let edge = if left { &mut cue.start } else { &mut cue.end };
            if *edge != time {
                *edge = time;
                self.audio_timeline.drag = Some(AudioDrag {
                    changed: true,
                    ..drag
                });
                self.note_change(cx);
            }
        }
    }

    pub(super) fn finish_audio_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(AudioDrag {
            id, changed: false, ..
        }) = self.audio_timeline.drag.take()
        {
            self.select(id, true, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AudioHit, Axis, GUTTER, HEIGHT, Project, View, audio_hit, boundary_at};
    use gpui::{Bounds, point, px, size};

    #[test]
    fn spectrum_scrolls_between_bins_and_keeps_interior_peaks() {
        let spectrum = [[0; 32], [200; 32], [0; 32], [0; 32]];
        for i in 0..=8 {
            let at = f64::from(i) / 8.;
            assert_eq!(super::spectrum_column(&spectrum, at, 0.5), [i * 25; 32]);
            assert_eq!(super::spectrum_column(&spectrum, at + 1., 3.), [200; 32]);
            assert_eq!(
                super::spectrum_column(&spectrum, at + 2., 3.),
                [200 - i * 25; 32]
            );
        }
    }

    #[test]
    fn neighboring_boundaries_keep_their_combined_width_while_scrolling() {
        for step in 0..32 {
            let x = px(10. + step as f32 / 32.);
            let mut edges = [x, x + px(0.5), x, x + px(4.)];
            let mut widths = Vec::new();
            super::merge_edges(&mut edges, px(1.), |a, b| widths.push(b - a));
            assert_eq!(widths, [px(1.5), px(1.)]);
        }
    }

    fn axis(span: f64) -> Axis {
        Axis::new(
            View { start: 0.0, span },
            Bounds::new(point(px(0.), px(0.)), size(px(GUTTER + 1000.), px(HEIGHT))),
        )
    }

    #[test]
    fn waveform_obeys_the_visible_clip_width_and_overview_rules() {
        let mut project = Project::default();
        let short = project.add(1.0, 1.29, "29 pixels");
        let wide = project.add(2.0, 2.3, "30 pixels");
        let clipped = project.add(9.8, 20.0, "20 visible pixels");
        let detail = axis(10.0);
        assert_eq!(
            audio_hit(&project, detail, 1.1, Some(short)),
            AudioHit::Compact
        );
        assert_eq!(audio_hit(&project, detail, 2.1, None), AudioHit::Cue(wide));
        assert_eq!(
            audio_hit(&project, detail, 9.9, Some(clipped)),
            AudioHit::Compact
        );
        assert_eq!(audio_hit(&project, detail, 5.0, None), AudioHit::Empty);
        assert_eq!(boundary_at(detail, &project.cues[0], detail.x(1.0)), None);
        assert_eq!(
            boundary_at(detail, &project.cues[1], detail.x(2.3)),
            Some(false)
        );
        let overview = axis(120.0);
        assert_eq!(audio_hit(&project, overview, 12.0, None), AudioHit::Compact);
        assert_eq!(
            boundary_at(overview, &project.cues[2], overview.x(9.8)),
            None
        );
    }

    #[test]
    fn compact_marks_do_not_mask_editable_waveform_intervals() {
        let mut project = Project::default();
        let narrow = project.add(1.0, 1.1, "Narrow");
        let wide = project.add(1.0, 4.0, "Wide");
        let other = project.add(1.0, 5.0, "Other");
        assert_eq!(
            audio_hit(&project, axis(10.), 1.05, Some(narrow)),
            AudioHit::Cue(wide)
        );
        assert_eq!(
            audio_hit(&project, axis(10.), 1.05, Some(other)),
            AudioHit::Cue(other)
        );
        assert_eq!(
            audio_hit(&project, axis(2.), 1.05, Some(narrow)),
            AudioHit::Cue(narrow)
        );
    }
}
