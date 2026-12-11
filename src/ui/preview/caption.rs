use gpui::{prelude::*, *};

use crate::formats::ass::drawing as ass_drawing;
use crate::model::{Cue, Property, horizontal_anchor};
use crate::ui::Editor;
use crate::ui::ass_render::{Renderer, Sync};
use crate::ui::drawing::{cue_font, fill_rect, line, offset, rect, text_run};
use crate::ui::inline_text::TextLayout;
use crate::ui::vector_preview::Tool;

#[derive(PartialEq)]
pub(in crate::ui) struct CaptionInk {
    pub(super) id: u64,
    pub(super) text: SharedString,
    pub(super) bounds: Bounds<Pixels>,
    pub(super) bands: Vec<Bounds<Pixels>>,
}

impl CaptionInk {
    pub(super) fn measure(
        renderer: &Renderer,
        cue: Option<&(u64, SharedString)>,
        frame: Bounds<Pixels>,
        sync: Sync,
    ) -> Option<Self> {
        let (id, text) = cue?;
        let bands = renderer.ink_bands(frame, *id, sync);
        let bounds = bands.iter().copied().reduce(|a, b| a.union(&b))?;
        Some(Self {
            id: *id,
            text: text.clone(),
            bounds,
            bands,
        })
    }

    pub(super) fn controls(&self, bounds: Bounds<Pixels>, line_height: Pixels) -> Bounds<Pixels> {
        let height = (self.bounds.size.height + line_height * 0.28).max(line_height);
        Bounds::new(
            point(bounds.left(), self.bounds.center().y - height * 0.5),
            size(bounds.size.width, height),
        )
    }
}

pub(in crate::ui) struct InlineEdit {
    pub id: u64,
    initial: String,
    overrides: Vec<crate::formats::ass::source::AssOverride>,
    formatting: Vec<crate::model::formatting::FormatChange>,
    soft_breaks: std::collections::BTreeSet<usize>,
    created: bool,
}

#[derive(Clone)]
pub(super) struct Caption {
    pub(super) id: u64,
    text: SharedString,
    font: Font,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) size: f64,
    stroke: f64,
    fill: Hsla,
    border: Hsla,
    underline: bool,
    strike: bool,
    pub(super) alignment: u8,
    wrap: u8,
}

pub(super) struct SplitTarget {
    pub(super) cue: u64,
    pub(super) byte: usize,
    pub(super) caret: Point<Pixels>,
    pub(super) height: Pixels,
}

impl Caption {
    pub(super) fn new(cue: &Cue, time: f64, project: &crate::model::Project) -> Self {
        let canvas = [f64::from(project.width), f64::from(project.height)];
        let [x, y] = cue.canvas_position(time, canvas);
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
        Self {
            id: cue.id,
            text: cue.text.clone().into(),
            font: cue_font(cue),
            x: x / canvas[0],
            y: y / canvas[1],
            width: cue.sample(Property::Width, time),
            size: cue.sample(Property::Size, time),
            stroke: cue.sample(Property::Outline, time),
            fill: color(Property::FillColor, Property::FillOpacity),
            border: color(Property::StrokeColor, Property::StrokeOpacity),
            underline: cue.underline,
            strike: cue.strike,
            alignment: cue.canvas_alignment(),
            wrap: cue.wrapping(project.rendering.wrapping),
        }
    }
}

pub(super) struct Shaped {
    fill: Vec<WrappedLine>,
    border: Vec<WrappedLine>,
    pub(super) bounds: Bounds<Pixels>,
    pub(super) height: Pixels,
    stroke: f32,
    pub(super) id: u64,
    align: TextAlign,
}

pub(super) fn shape(
    caption: Caption,
    frame: Bounds<Pixels>,
    canvas_height: u32,
    window: &Window,
) -> Shaped {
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
        let mut run = text_run(caption.text.len(), caption.font.clone(), color);
        let thickness = px((size / 18.0).max(1.0));
        run.underline = caption.underline.then_some(UnderlineStyle {
            thickness,
            color: Some(color),
            wavy: false,
        });
        run.strikethrough = caption.strike.then_some(StrikethroughStyle {
            thickness,
            color: Some(color),
        });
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
    pub(super) fn paint(&self, window: &mut Window, cx: &mut App) {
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

    pub(super) fn controls(bounds: Bounds<Pixels>, editing: bool, color: u32, window: &mut Window) {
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
            fill_rect(window, bounds, rgb(color));
        }
        if editing {
            return;
        }
        for x in [x, x + w] {
            fill_rect(
                window,
                rect(x - 3.0, y + h * 0.5 - 6.0, 7.0, 12.0),
                rgb(color),
            );
        }
        line(
            window,
            offset(bounds.center(), -4.0, 0.0),
            offset(bounds.center(), 4.0, 0.0),
            color,
            1.0,
        );
        line(
            window,
            offset(bounds.center(), 0.0, -4.0),
            offset(bounds.center(), 0.0, 4.0),
            color,
            1.0,
        );
    }
}

impl Editor {
    fn inline_layout(&self, cue: &Cue, window: &Window) -> (TextLayout, Bounds<Pixels>) {
        let ink = self.inline_ink.borrow();
        let ink = ink
            .as_ref()
            .filter(|ink| ink.id == cue.id && ink.text.as_ref() == cue.text);
        let (mut layout, bounds) = self.caption_layout(cue, ink, window);
        let renderer = self.ass_preview.borrow();
        if let Some(lines) =
            renderer.text_lines(cue, self.preview_bounds.get(), self.preview_sync())
        {
            layout.align_to_rendered(lines);
        }
        (layout, bounds)
    }

    fn caption_layout(
        &self,
        cue: &Cue,
        ink: Option<&CaptionInk>,
        window: &Window,
    ) -> (TextLayout, Bounds<Pixels>) {
        let frame = self.preview_bounds.get();
        let mut caption = Caption::new(cue, self.playback.time, &self.document.project);
        let wrap = ink
            .filter(|_| caption.wrap != 2)
            .map(|_| frame.size.width * caption.width as f32);
        if ink.is_some() {
            caption.wrap = 2;
        }
        let shaped = shape(caption, frame, self.document.project.height, window);
        let controls = ink.map_or(shaped.bounds, |ink| {
            ink.controls(shaped.bounds, shaped.height)
        });
        let layout = TextLayout::new(
            &shaped.fill,
            controls,
            shaped.height,
            shaped.align,
            ink.map_or(&[], |ink| ink.bands.as_slice()),
            wrap,
        );
        let bounds = ink
            .map_or(controls, |ink| controls.union(&ink.bounds))
            .dilate(px(5.0))
            .intersect(&frame.intersect(&self.preview_area.get()));
        (layout, bounds)
    }

    pub(super) fn split_target(
        &self,
        position: Point<Pixels>,
        window: &Window,
    ) -> Option<SplitTarget> {
        if self.preview_tool != Tool::Split
            || self.playback.clock.is_some()
            || self.playback.loading
        {
            return None;
        }
        let frame = self.preview_bounds.get();
        if !frame
            .intersect(&self.preview_area.get())
            .contains(&position)
        {
            return None;
        }

        let renderer = self.ass_preview.borrow();
        let picked = renderer.pick(frame, position, self.preview_sync());
        let cue = self
            .document
            .project
            .cues
            .iter()
            .filter(|cue| {
                cue.contains(self.playback.time)
                    && cue.shape.is_none()
                    && ass_drawing::spans(cue).next().is_none()
            })
            .max_by_key(|cue| {
                (
                    picked == Some(cue.id),
                    self.selected == Some(cue.id),
                    cue.render_layer(),
                    cue.id,
                )
            })?;
        let sync = self.preview_sync();
        let (byte, caret, height) = if renderer.has_rendered_text(sync) {
            renderer.split_hit(cue, frame, position, sync)?
        } else {
            let (layout, _) = self.caption_layout(cue, None, window);
            layout.split_hit(position)?
        };
        self.document.project.split_point(cue, byte).ok()?;
        Some(SplitTarget {
            cue: cue.id,
            byte,
            caret,
            height,
        })
    }

    pub(super) fn inline_editor(
        &self,
        cue: &Cue,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (layout, bounds) = self.inline_layout(cue, window);
        let area = self.preview_area.get();
        self.inline_bounds.set(bounds);
        self.inline_input.update(cx, |input, _| {
            input.place(layout, self.preview_bounds.get().intersect(&area))
        });
        div()
            .absolute()
            .left(bounds.left() - area.left())
            .top(bounds.top() - area.top())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .child(self.inline_input.clone())
            .into_any_element()
    }

    pub(super) fn begin_inline(
        &mut self,
        id: u64,
        created: bool,
        position: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.deselect_subtitle_text(window, cx);
        let Some(cue) = self.document.project.cues.iter().find(|cue| cue.id == id) else {
            return;
        };
        let initial = cue.text.clone();
        let (layout, _) = self.inline_layout(cue, window);
        self.inline_edit = Some(InlineEdit {
            id,
            initial: initial.clone(),
            overrides: cue.layout.ass_overrides.clone(),
            formatting: cue.layout.formatting.clone(),
            soft_breaks: cue.layout.soft_breaks.clone(),
            created,
        });
        self.inline_input.update(cx, |input, cx| {
            input.focus_text(initial, position, layout, window, cx);
        });
        cx.notify();
    }

    pub(in crate::ui) fn finish_inline(
        &mut self,
        cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.inline_edit.take() else {
            return;
        };
        self.inspector.clear_selection();
        if self.inline_input.read(cx).is_focused(window) {
            self.focus.focus(window);
        }
        if cancel || edit.created {
            self.cue_list_rows.invalidate();
        }
        if edit.created
            && (cancel
                || self
                    .document
                    .project
                    .cues
                    .iter()
                    .find(|cue| cue.id == edit.id)
                    .is_some_and(|cue| cue.text.trim().is_empty()))
        {
            self.document.project.cues.retain(|cue| cue.id != edit.id);
            if self.selected == Some(edit.id) {
                self.selected = None;
            }
        } else if cancel
            && let Some(cue) = self
                .document
                .project
                .cues
                .iter_mut()
                .find(|cue| cue.id == edit.id)
        {
            cue.text = edit.initial;
            cue.layout.ass_overrides = edit.overrides;
            cue.layout.formatting = edit.formatting;
            cue.layout.soft_breaks = edit.soft_breaks;
        }
        self.finish_history();
        self.inspector
            .sync(self.cue(), self.playback.time, true, window, cx);
        cx.notify();
    }

    pub(super) fn place_text(
        &mut self,
        frame: Bounds<Pixels>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.preview_tool = Tool::Select;
        let start = self.document.project.snap(self.playback.time);
        let id = self.add_empty_cue(
            start,
            start + 2.0,
            self.selected_layer.unwrap_or(0),
            window,
            cx,
        );
        let cue = self.document.project.cues.last_mut().unwrap();
        let x = f64::from((at.x - frame.left()) / frame.size.width);
        let y = f64::from((at.y - frame.top()) / frame.size.height);
        cue.layout.alignment = 4;
        cue.set_value(Property::X, start, x, false);
        cue.set_value(Property::Y, start, y, false);
        cue.set_value(Property::Width, start, 0.55, false);
        self.select(id, true, window, cx);
        self.begin_inline(id, true, None, window, cx);
        self.note_change(cx);
    }
}
