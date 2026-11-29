use gpui::{prelude::*, *};
use gpui_component::input::Input;

use super::drawing::{contains, fill_rect, line, offset, rect, text_run};
use super::{ACCENT, Editor, MUTED, Open, PANEL, Property, button, rgb};
use crate::model::Cue;

const BLACK: u32 = 0x090a0d;

pub(super) struct InlineEdit {
    pub id: u64,
    initial: String,
    created: bool,
    previously_dirty: bool,
}

#[derive(Clone, Copy)]
pub struct Drag {
    start: Point<Pixels>,
    frame: Bounds<Pixels>,
    x: f64,
    y: f64,
    width: f64,
    edge: i32,
    anchor_x: f64,
}

#[derive(Clone)]
struct Caption {
    id: u64,
    text: SharedString,
    font: Font,
    x: f64,
    y: f64,
    width: f64,
    size: f64,
    stroke: f64,
    fill: Hsla,
    border: Hsla,
    alignment: u8,
    wrap: u8,
}

impl Caption {
    fn new(cue: &Cue, time: f64) -> Self {
        let opacity = cue.sample(Property::Opacity, time) as f32;
        let color = |property, alpha| {
            let [r, g, b] = cue.color(property, time);
            Hsla::from(Rgba {
                r: f32::from(r) / 255.0,
                g: f32::from(g) / 255.0,
                b: f32::from(b) / 255.0,
                a: opacity * cue.sample(alpha, time) as f32,
            })
        };
        let family: SharedString = if cue.font.is_empty() {
            "sans-serif".into()
        } else {
            cue.font.clone().into()
        };
        let mut font = font(family);
        if cue.bold {
            font.weight = FontWeight::BOLD;
        }
        if cue.italic {
            font.style = FontStyle::Italic;
        }
        Self {
            id: cue.id,
            text: cue.text.clone().into(),
            font,
            x: cue.sample(Property::X, time),
            y: cue.sample(Property::Y, time),
            width: cue.sample(Property::Width, time),
            size: cue.sample(Property::Size, time),
            stroke: cue.sample(Property::Outline, time),
            fill: color(Property::FillColor, Property::FillOpacity),
            border: color(Property::StrokeColor, Property::StrokeOpacity),
            alignment: cue.layout.alignment,
            wrap: cue.layout.wrap,
        }
    }
}

struct Shaped {
    fill: Vec<WrappedLine>,
    border: Vec<WrappedLine>,
    bounds: Bounds<Pixels>,
    height: Pixels,
    stroke: f32,
    id: u64,
    align: TextAlign,
}

fn shape(caption: Caption, frame: Bounds<Pixels>, canvas_height: u32, window: &Window) -> Shaped {
    let scale = f32::from(frame.size.height) / canvas_height as f32;
    let size = (caption.size as f32 * scale).max(1.0);
    let height = px(size * 1.22);
    let width = frame.size.width * caption.width as f32;
    let anchor = frame.origin
        + point(
            frame.size.width * caption.x as f32,
            frame.size.height * caption.y as f32,
        );
    let shape = |color| {
        let run = text_run(caption.text.len(), caption.font.clone(), color);
        window
            .text_system()
            .shape_text(
                caption.text.clone(),
                px(size),
                &[run],
                (caption.wrap != 2).then_some(width),
                None,
            )
            .map(|lines| lines.into_vec())
            .unwrap_or_default()
    };
    let filled = shape(caption.fill);
    let stroke = (caption.stroke as f32 * scale).min(28.0);
    let border = if stroke >= 0.25 {
        shape(caption.border)
    } else {
        Vec::new()
    };
    let rows = filled
        .iter()
        .map(|line| line.wrap_boundaries().len() + 1)
        .sum::<usize>()
        .max(1);
    let box_height = height * rows as f32;
    let anchor_x = horizontal_anchor(caption.alignment);
    let anchor_y = match caption.alignment {
        1..=3 => 1.0,
        4..=6 => 0.5,
        _ => 0.0,
    };
    let align = match caption.alignment % 3 {
        1 => TextAlign::Left,
        0 => TextAlign::Right,
        _ => TextAlign::Center,
    };
    let bounds = Bounds::new(
        anchor - point(width * anchor_x as f32, box_height * anchor_y),
        gpui::size(width, box_height),
    );
    Shaped {
        fill: filled,
        border,
        bounds,
        height,
        stroke,
        id: caption.id,
        align,
    }
}

impl Shaped {
    fn paint(&self, window: &mut Window, cx: &mut App) {
        let paint_lines =
            |lines: &[WrappedLine], shift: Point<Pixels>, window: &mut Window, cx: &mut App| {
                let mut at = self.bounds.origin + shift;
                for line in lines {
                    let _ = line.paint(at, self.height, self.align, Some(self.bounds), window, cx);
                    at.y += self.height * (line.wrap_boundaries().len() + 1) as f32;
                }
            };
        if !self.border.is_empty() {
            let rings = (self.stroke / 2.0).ceil().clamp(1.0, 6.0) as usize;
            for ring in 1..=rings {
                let radius = self.stroke * ring as f32 / rings as f32;
                let steps = (radius * 2.5).ceil().clamp(8.0, 24.0) as usize;
                for step in 0..steps {
                    let angle = step as f32 * std::f32::consts::TAU / steps as f32;
                    paint_lines(
                        &self.border,
                        point(px(radius * angle.cos()), px(radius * angle.sin())),
                        window,
                        cx,
                    );
                }
            }
        }
        paint_lines(&self.fill, point(px(0.0), px(0.0)), window, cx);
    }

    fn controls(&self, window: &mut Window) {
        let bounds = self.bounds;
        let x: f32 = bounds.origin.x.into();
        let y: f32 = bounds.origin.y.into();
        let w: f32 = bounds.size.width.into();
        let h: f32 = bounds.size.height.into();
        for bounds in [
            rect(x, y, w, 1.0),
            rect(x, y + h, w, 1.0),
            rect(x, y, 1.0, h),
            rect(x + w, y, 1.0, h),
        ] {
            fill_rect(window, bounds, rgb(ACCENT));
        }
        for x in [x, x + w] {
            fill_rect(
                window,
                rect(x - 3.0, y + h * 0.5 - 6.0, 7.0, 12.0),
                rgb(ACCENT),
            );
        }
        line(
            window,
            offset(bounds.center(), -4.0, 0.0),
            offset(bounds.center(), 4.0, 0.0),
            ACCENT,
            1.0,
        );
        line(
            window,
            offset(bounds.center(), 0.0, -4.0),
            offset(bounds.center(), 0.0, 4.0),
            ACCENT,
            1.0,
        );
    }
}

fn horizontal_anchor(alignment: u8) -> f64 {
    match alignment % 3 {
        1 => 0.0,
        0 => 1.0,
        _ => 0.5,
    }
}

fn fit(bounds: Bounds<Pixels>, ratio: f32) -> Bounds<Pixels> {
    let w = (f32::from(bounds.size.width) - 30.0).max(1.0);
    let h = (f32::from(bounds.size.height) - 28.0).max(1.0);
    let w = w.min(h * ratio);
    let h = w / ratio;
    Bounds::new(
        bounds.center() - point(px(w * 0.5), px(h * 0.5)),
        size(px(w), px(h)),
    )
}

impl Editor {
    pub(super) fn preview(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut captions: Vec<_> = self
            .project
            .cues
            .iter()
            .filter(|cue| cue.contains(self.time))
            .collect();
        captions.sort_by_key(|cue| (cue.layer, cue.id));
        let captions: Vec<_> = captions
            .into_iter()
            .map(|cue| Caption::new(cue, self.time))
            .collect();
        let edit_id = self.inline_edit.as_ref().map(|edit| edit.id);
        let mut snapshot = super::ass_render::snapshot(&self.project, self.time);
        snapshot.cues.retain(|cue| Some(cue.id) != edit_id);
        let area = self.preview_area.clone();
        let inline = self.inline_edit.as_ref().and_then(|edit| {
            let cue = self.project.cues.iter().find(|cue| cue.id == edit.id)?;
            Some(self.inline_editor(cue, window, cx))
        });
        let renderer = self.ass_preview.clone();
        let time = self.time;
        let height = self.project.height;
        let ratio = self
            .info
            .as_ref()
            .filter(|info| info.video)
            .map_or(self.project.width as f32 / height as f32, |info| {
                info.width as f32 / info.height as f32
            });
        let picture = self.picture.clone();
        let selected = if self.clock.is_none() {
            self.selected
        } else {
            None
        };
        let frame_bounds = self.preview_bounds.clone();
        let empty = self.media.is_none() && self.project.cues.is_empty() && !self.text_tool;
        let loading = self.loading;
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(0x0e1115))
            .when(self.text_tool, |element| element.cursor_text())
            .on_mouse_down(MouseButton::Left, cx.listener(Self::preview_down))
            .child(
                canvas(
                    move |bounds, window, _| {
                        let frame = fit(bounds, ratio);
                        area.set(bounds);
                        frame_bounds.set(frame);
                        let text: Vec<_> = captions
                            .into_iter()
                            .map(|caption| shape(caption, frame, height, window))
                            .collect();
                        let mut renderer = renderer.borrow_mut();
                        let overlay = renderer.as_mut().and_then(|renderer| {
                            renderer.render(&snapshot, time, frame, window).ok()
                        });
                        (frame, text, overlay)
                    },
                    move |_, (frame, text, overlay), window, cx| {
                        fill_rect(window, frame, rgb(BLACK));
                        window.with_content_mask(Some(ContentMask { bounds: frame }), |window| {
                            if let Some(picture) = picture {
                                let _ = window.paint_image(
                                    frame,
                                    Corners::default(),
                                    picture,
                                    0,
                                    false,
                                );
                            }
                            if let Some(overlay) = overlay {
                                if let Some((image, bounds)) = overlay {
                                    let _ = window.paint_image(
                                        bounds,
                                        Corners::default(),
                                        image,
                                        0,
                                        false,
                                    );
                                }
                            } else {
                                for caption in
                                    text.iter().filter(|caption| Some(caption.id) != edit_id)
                                {
                                    caption.paint(window, cx);
                                }
                            }
                            if let Some(caption) = text
                                .iter()
                                .find(|caption| Some(caption.id) == selected && selected != edit_id)
                            {
                                caption.controls(window);
                            }
                        });
                    },
                )
                .size_full(),
            )
            .when_some(inline, |preview, editor| preview.child(editor))
            .when(self.text_tool, |preview| {
                preview.child(
                    div()
                        .absolute()
                        .top(px(20.0))
                        .left(px(22.0))
                        .bg(rgb(PANEL))
                        .rounded(px(5.0))
                        .px(px(9.0))
                        .py(px(5.0))
                        .text_size(px(11.0))
                        .text_color(rgb(ACCENT))
                        .child("Click to place a subtitle"),
                )
            })
            .when(empty || loading, |preview| {
                preview.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(14.0))
                                .text_color(rgb(MUTED))
                                .child(if loading {
                                    "Opening media…"
                                } else {
                                    "Open a video to start timing subtitles"
                                }),
                        )
                        .when(empty, |element| {
                            element.child(button(
                                "media-preview",
                                "Open media",
                                true,
                                cx.listener(|this, _, window, cx| {
                                    this.open_dialog(Open::Media, window, cx)
                                }),
                            ))
                        }),
                )
            })
            .when(
                !empty && self.info.as_ref().is_some_and(|info| !info.video),
                |preview| {
                    preview.child(
                        div()
                            .absolute()
                            .top(px(22.0))
                            .left(px(22.0))
                            .px(px(8.0))
                            .py(px(4.0))
                            .bg(rgb(PANEL))
                            .rounded(px(4.0))
                            .text_size(px(11.0))
                            .text_color(rgb(MUTED))
                            .child("Audio preview"),
                    )
                },
            )
    }

    fn inline_editor(&self, cue: &Cue, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let frame = self.preview_bounds.get();
        let area = self.preview_area.get();
        let caption = Caption::new(cue, self.time);
        let fg = caption.fill;
        let font_family = caption.font.family.clone();
        let font_style = caption.font.style;
        let weight = caption.font.weight;
        let size_in_preview = (caption.size as f32 * f32::from(frame.size.height)
            / self.project.height as f32)
            .clamp(15.0, 42.0);
        let shaped = shape(caption, frame, self.project.height, window);
        let text_width = shaped.fill.first().map_or(px(0.0), |line| line.width());
        let from = match shaped.align {
            TextAlign::Center => shaped.bounds.center().x - text_width / 2.0,
            TextAlign::Right => shaped.bounds.right() - text_width,
            TextAlign::Left => shaped.bounds.left(),
        };
        let x =
            (from - px(11.0)).clamp(frame.left(), (frame.right() - px(165.0)).max(frame.left()));
        let width = shaped
            .bounds
            .size
            .width
            .max(px(165.0))
            .min(frame.right() - x);
        let height = (shaped.bounds.size.height + px(16.0))
            .max(px(39.0))
            .min((frame.size.height - px(8.0)).max(px(39.0)));

        let y = (shaped.bounds.center().y - height / 2.0)
            .max(frame.top())
            .min(frame.bottom() - height);
        let bounds = Bounds::new(point(x, y), size(width, height));
        self.inline_bounds.set(bounds);
        div()
            .absolute()
            .left(x - area.left())
            .top(y - area.top())
            .w(width)
            .h(height)
            .bg(rgba(0x141a22ee))
            .rounded(px(4.0))
            .border_1()
            .border_color(rgb(ACCENT))
            .child(
                Input::new(&self.inline_input)
                    .appearance(false)
                    .h(height)
                    .text_size(px(size_in_preview))
                    .line_height(px(size_in_preview * 1.22))
                    .text_color(Hsla { a: 1.0, ..fg })
                    .font_family(font_family)
                    .when(font_style == FontStyle::Italic, |input| input.italic())
                    .font_weight(weight),
            )
            .child(div().absolute().top(px(-28.0)).right_0().child(button(
                "inline-done",
                "Done",
                true,
                cx.listener(|this, _, window, cx| {
                    this.finish_inline(false, window, cx);
                    this.focus.focus(window);
                }),
            )))
            .into_any_element()
    }

    fn begin_inline(
        &mut self,
        id: u64,
        created: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cue) = self.project.cues.iter().find(|cue| cue.id == id) else {
            return;
        };
        let initial = cue.text.clone();
        self.inline_edit = Some(InlineEdit {
            id,
            initial: initial.clone(),
            created,
            previously_dirty: self.dirty,
        });
        self.inline_input.update(cx, |input, cx| {
            input.set_value(initial, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn finish_inline(
        &mut self,
        cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.inline_edit.take() else {
            return;
        };
        if edit.created
            && (cancel
                || self
                    .project
                    .cues
                    .iter()
                    .find(|cue| cue.id == edit.id)
                    .is_some_and(|cue| cue.text.trim().is_empty()))
        {
            self.project.cues.retain(|cue| cue.id != edit.id);
            if self.selected == Some(edit.id) {
                self.selected = None;
            }
            self.dirty = edit.previously_dirty;
        } else if cancel
            && let Some(cue) = self.project.cues.iter_mut().find(|cue| cue.id == edit.id)
        {
            cue.text = edit.initial;
            self.dirty = edit.previously_dirty;
        }
        self.inspector.sync(self.cue(), self.time, true, window, cx);
        cx.notify();
    }

    fn place_text(
        &mut self,
        frame: Bounds<Pixels>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.finish_inline(false, window, cx);
        self.text_tool = false;
        let start = self.project.snap(self.time);
        let id = self.project.add(start, start + 2.0, "");
        let cue = self.project.cues.last_mut().unwrap();
        let x = f64::from((at.x - frame.left()) / frame.size.width);
        let y = f64::from((at.y - frame.top()) / frame.size.height);
        cue.layout.alignment = 4;
        cue.set_value(Property::X, start, x, false);
        cue.set_value(Property::Y, start, y, false);
        cue.set_value(Property::Width, start, 0.55, false);
        self.select(id, true, window, cx);
        self.begin_inline(id, true, window, cx);
        self.note_change(cx);
    }

    fn preview_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let frame = self.preview_bounds.get();
        if !contains(frame, event.position) {
            return;
        }
        if self.inline_edit.is_some() {
            let mut bounds = self.inline_bounds.get();
            bounds.origin.y -= px(28.0);
            bounds.size.height += px(28.0);
            if bounds.contains(&event.position) {
                return;
            }
            self.finish_inline(false, window, cx);
            self.focus.focus(window);
        }
        if self.text_tool {
            self.place_text(frame, event.position, window, cx);
            cx.stop_propagation();
            return;
        }
        let hit = self
            .project
            .cues
            .iter()
            .filter(|cue| cue.contains(self.time))
            .filter_map(|cue| {
                let caption = Caption::new(cue, self.time);
                let shape = shape(caption.clone(), frame, self.project.height, window);
                let bounds = shape.bounds;
                let position = event.position;
                let edge = if (position.y - bounds.center().y).abs() <= px(12.0) {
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
                (edge != 0 || contains(bounds, position)).then_some((cue.layer, caption, edge))
            })
            .max_by_key(|(layer, caption, _)| {
                (Some(caption.id) == self.selected, *layer, caption.id)
            });
        if let Some((_, caption, edge)) = hit {
            if self.clock.is_some() {
                self.toggle_play(window, cx);
            }
            self.select(caption.id, false, window, cx);
            if event.click_count > 1 && edge == 0 {
                self.begin_inline(caption.id, false, window, cx);
                cx.stop_propagation();
                return;
            }
            self.focus.focus(window);
            self.preview_drag = Some(Drag {
                start: event.position,
                frame,
                x: caption.x,
                y: caption.y,
                width: caption.width,
                edge,
                anchor_x: horizontal_anchor(caption.alignment),
            });
            cx.stop_propagation();
        }
    }

    pub(super) fn move_preview(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.preview_drag else {
            return;
        };
        let delta = point - drag.start;
        let dx = f64::from(f32::from(delta.x)) / f64::from(f32::from(drag.frame.size.width));
        let dy = f64::from(f32::from(delta.y)) / f64::from(f32::from(drag.frame.size.height));
        let time = self.time;
        let auto_key = self.auto_key;
        let Some(cue) = self.cue_mut() else {
            return;
        };
        if drag.edge == 0 {
            cue.move_property(Property::X, time, drag.x + dx, auto_key);
            cue.move_property(Property::Y, time, drag.y + dy, auto_key);
        } else {
            let width = Property::Width.clamp(drag.width + dx * f64::from(drag.edge));
            cue.move_property(Property::Width, time, width, auto_key);
            let factor = if drag.edge < 0 {
                drag.anchor_x - 1.0
            } else {
                drag.anchor_x
            };
            cue.move_property(
                Property::X,
                time,
                drag.x + (width - drag.width) * factor,
                auto_key,
            );
        }
        self.note_change(cx);
        self.inspector
            .sync(self.cue(), self.time, false, window, cx);
    }
}
