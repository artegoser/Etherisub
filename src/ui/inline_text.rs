use std::ops::Range;

use gpui::{prelude::*, *};
use unicode_segmentation::UnicodeSegmentation;

use super::ACCENT;
use super::drawing::line;

#[derive(Clone)]
struct Row {
    origin: Point<Pixels>,
    width: Pixels,
    stops: Vec<(usize, Pixels)>,
}

#[derive(Clone, Default)]
pub(super) struct TextLayout {
    rows: Vec<Row>,
    line_height: Pixels,
}

impl TextLayout {
    pub fn new(
        lines: &[WrappedLine],
        bounds: Bounds<Pixels>,
        line_height: Pixels,
        align: TextAlign,
        ink: Option<Bounds<Pixels>>,
    ) -> Self {
        let mut rows = Vec::new();
        let mut offset = 0;
        for line in lines {
            let mut breaks = vec![(0, px(0.0))];
            for boundary in line.wrap_boundaries() {
                let glyph = &line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix];
                breaks.push((glyph.index, glyph.position.x));
            }
            let last_x = breaks.last().unwrap().1;
            let end_x = line
                .position_for_index(line.len(), line_height)
                .map_or(px(0.0), |point| point.x);
            breaks.push((line.len(), last_x + end_x));
            for range in breaks.windows(2) {
                let [(start, left), (end, right)] = range else {
                    unreachable!()
                };
                let width = (*right - *left).max(px(0.0));
                let mut stops = vec![(offset + start, px(0.0))];
                if let Some(text) = line.text.get(*start..*end) {
                    stops.extend(text.grapheme_indices(true).skip(1).map(|(at, _)| {
                        let at = start + at;
                        let x = line
                            .position_for_index(at, line_height)
                            .map_or(px(0.0), |point| point.x);
                        (offset + at, x)
                    }));
                }
                if end != start {
                    stops.push((offset + end, width));
                }
                rows.push(Row {
                    origin: point(
                        aligned_x(bounds, align, width),
                        bounds.top() + line_height * rows.len(),
                    ),
                    width,
                    stops,
                });
            }
            offset += line.len() + 1;
        }
        if rows.is_empty() {
            rows.push(Row {
                origin: point(aligned_x(bounds, align, px(0.0)), bounds.top()),
                width: px(0.0),
                stops: vec![(0, px(0.0))],
            });
        }
        if let Some(ink) = ink {
            let measured = rows.iter().map(|row| row.width).max().unwrap_or(px(0.0));
            if measured > px(1.0) {
                let factor = (ink.size.width / measured).clamp(0.4, 2.5);
                let center = ink.center();
                let height = line_height * rows.len();
                for (index, row) in rows.iter_mut().enumerate() {
                    for (_, x) in &mut row.stops {
                        *x *= factor;
                    }
                    row.width *= factor;
                    row.origin.x = aligned_x(ink, align, row.width);
                    row.origin.y = center.y - height / 2.0 + line_height * index;
                }
            }
        }
        Self { rows, line_height }
    }

    fn row_at(&self, byte: usize) -> Option<usize> {
        self.rows.iter().rposition(|row| row.stops[0].0 <= byte)
    }

    fn position(&self, byte: usize) -> Option<Point<Pixels>> {
        let row = &self.rows[self.row_at(byte)?];
        let (_, x) = row.stops.iter().rev().find(|(at, _)| byte >= *at)?;
        Some(row.origin + point(*x, px(0.0)))
    }

    pub fn hit(&self, position: Point<Pixels>) -> usize {
        let Some(first) = self.rows.first() else {
            return 0;
        };
        let index =
            ((position.y - first.origin.y) / self.line_height.max(px(1.0))).floor() as usize;
        self.closest(index.min(self.rows.len() - 1), position.x)
    }

    fn closest(&self, row: usize, x: Pixels) -> usize {
        let row = &self.rows[row];
        row.stops
            .iter()
            .min_by_key(|(_, stop)| (row.origin.x + *stop - x).abs())
            .map_or(0, |(byte, _)| *byte)
    }

    fn visual_move(&self, at: usize, key: &str) -> usize {
        let Some(index) = self.row_at(at) else {
            return at;
        };
        let row = &self.rows[index];
        match key {
            "home" => row.stops[0].0,
            "end" => row.stops.last().unwrap().0,
            "up" | "down" => {
                let target = if key == "up" {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(self.rows.len() - 1)
                };
                if target == index {
                    return at;
                }
                self.closest(
                    target,
                    self.position(at).map_or(row.origin.x, |point| point.x),
                )
            }
            _ => at,
        }
    }

    fn selection(&self, selected: Range<usize>) -> Vec<Bounds<Pixels>> {
        self.rows
            .iter()
            .filter_map(|row| {
                let first = row.stops.first()?.0;
                let last = row.stops.last()?.0;
                let start = selected.start.max(first);
                let end = selected.end.min(last);
                if start >= end {
                    return None;
                }
                let lookup = |at| {
                    row.stops
                        .iter()
                        .rev()
                        .find(|(byte, _)| at >= *byte)
                        .map_or(px(0.0), |(_, x)| *x)
                };
                let left = lookup(start);
                let right = lookup(end);
                Some(Bounds::new(
                    row.origin + point(left.min(right), px(0.0)),
                    size((right - left).abs().max(px(2.0)), self.line_height),
                ))
            })
            .collect()
    }
}

fn aligned_x(bounds: Bounds<Pixels>, align: TextAlign, width: Pixels) -> Pixels {
    match align {
        TextAlign::Left => bounds.left(),
        TextAlign::Center => bounds.center().x - width / 2.0,
        TextAlign::Right => bounds.right() - width,
    }
}

pub(super) enum Event {
    Changed,
    Blurred,
}

pub(super) struct InlineInput {
    focus: FocusHandle,
    text: String,
    head: usize,
    anchor: usize,
    marked: Option<Range<usize>>,
    layout: TextLayout,
    bounds: Bounds<Pixels>,
    dragging: bool,
    _blur: Subscription,
}

impl EventEmitter<Event> for InlineInput {}

impl InlineInput {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let blur = cx.on_blur(&focus, window, |_, _, cx| cx.emit(Event::Blurred));
        Self {
            focus,
            text: String::new(),
            head: 0,
            anchor: 0,
            marked: None,
            layout: TextLayout::default(),
            bounds: Bounds::default(),
            dragging: false,
            _blur: blur,
        }
    }

    pub fn value(&self) -> &str {
        &self.text
    }

    pub fn focus_text(
        &mut self,
        text: String,
        at: Option<Point<Pixels>>,
        layout: TextLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = text.floor_char_boundary(at.map_or(text.len(), |point| layout.hit(point)));
        self.text = text;
        self.layout = layout;
        self.head = start;
        self.anchor = start;
        self.marked = None;
        self.dragging = false;
        self.focus.focus(window);
        cx.notify();
    }

    pub fn place(&mut self, layout: TextLayout, bounds: Bounds<Pixels>) {
        self.layout = layout;
        self.bounds = bounds;
    }

    pub fn drag_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.dragging {
            self.set_head(self.layout.hit(at), true, cx);
        }
    }

    fn selected(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn set_head(&mut self, at: usize, extend: bool, cx: &mut Context<Self>) {
        self.head = self.text.floor_char_boundary(at);
        if !extend {
            self.anchor = self.head;
        }
        cx.notify();
    }

    fn previous(&self) -> usize {
        self.text
            .grapheme_indices(true)
            .rev()
            .find_map(|(at, _)| (at < self.head).then_some(at))
            .unwrap_or(0)
    }

    fn next(&self) -> usize {
        self.text
            .grapheme_indices(true)
            .find_map(|(at, _)| (at > self.head).then_some(at))
            .unwrap_or(self.text.len())
    }

    fn change(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.text.replace_range(range.clone(), text);
        self.head = range.start + text.len();
        self.anchor = self.head;
        self.marked = None;
        cx.emit(Event::Changed);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let selected = self.selected();
        let extend = key.modifiers.shift;
        if key.modifiers.control || key.modifiers.platform {
            match key.key.as_str() {
                "a" => {
                    self.anchor = 0;
                    self.set_head(self.text.len(), true, cx);
                }
                "c" | "x" => {
                    if !selected.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            self.text[selected.clone()].to_owned(),
                        ));
                        if key.key == "x" {
                            self.change(selected, "", cx);
                        }
                    }
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.change(
                            selected,
                            &text.replace("\r\n", "\n").replace('\r', "\n"),
                            cx,
                        );
                    }
                }
                "left" | "right" => {
                    let direction = key.key == "right";
                    let at = self.word_boundary(direction);
                    self.set_head(at, extend, cx);
                }
                _ => return,
            }
        } else {
            match key.key.as_str() {
                "left" => self.set_head(
                    if extend || selected.is_empty() {
                        self.previous()
                    } else {
                        selected.start
                    },
                    extend,
                    cx,
                ),
                "right" => self.set_head(
                    if extend || selected.is_empty() {
                        self.next()
                    } else {
                        selected.end
                    },
                    extend,
                    cx,
                ),
                "home" | "end" | "up" | "down" => {
                    self.set_head(self.layout.visual_move(self.head, &key.key), extend, cx)
                }
                "backspace" => self.change(
                    if selected.is_empty() {
                        self.previous()..self.head
                    } else {
                        selected
                    },
                    "",
                    cx,
                ),
                "delete" => self.change(
                    if selected.is_empty() {
                        self.head..self.next()
                    } else {
                        selected
                    },
                    "",
                    cx,
                ),
                "enter" => self.change(selected, "\n", cx),
                _ => return,
            }
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn word_boundary(&self, forward: bool) -> usize {
        if forward {
            self.text
                .unicode_word_indices()
                .find_map(|(at, word)| (at + word.len() > self.head).then_some(at + word.len()))
                .unwrap_or(self.text.len())
        } else {
            self.text
                .unicode_word_indices()
                .rev()
                .find_map(|(at, _)| (at < self.head).then_some(at))
                .unwrap_or(0)
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window);
        self.dragging = true;
        let clicked = self
            .text
            .floor_char_boundary(self.layout.hit(event.position));
        if event.click_count > 1
            && let Some((start, word)) = self
                .text
                .unicode_word_indices()
                .find(|(start, word)| *start <= clicked && clicked < start + word.len())
        {
            self.anchor = start;
            self.set_head(start + word.len(), true, cx);
        } else {
            self.set_head(clicked, event.modifiers.shift, cx);
        }
        cx.stop_propagation();
    }

    fn utf16_to_bytes(&self, range: Range<usize>) -> Range<usize> {
        byte_index(&self.text, range.start)..byte_index(&self.text, range.end)
    }

    fn to_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.text[..range.start].encode_utf16().count()
            ..self.text[..range.end].encode_utf16().count()
    }
}

fn byte_index(text: &str, mut utf16: usize) -> usize {
    for (at, ch) in text.char_indices() {
        if utf16 < ch.len_utf16() {
            return at;
        }
        utf16 -= ch.len_utf16();
    }
    text.len()
}

impl EntityInputHandler for InlineInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.utf16_to_bytes(range);
        *actual = Some(self.to_utf16(bytes.clone()));
        Some(self.text[bytes].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.to_utf16(self.selected()),
            reversed: self.head < self.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|range| self.to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|range| self.utf16_to_bytes(range))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.selected());
        self.change(range, text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|range| self.utf16_to_bytes(range))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.selected());
        let start = range.start;
        self.change(range, text, cx);
        self.marked = (!text.is_empty()).then_some(start..start + text.len());
        if let Some(selection) = selection {
            self.anchor = start + byte_index(text, selection.start);
            self.head = start + byte_index(text, selection.end);
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.utf16_to_bytes(range);
        let start = self.layout.position(range.start)?;
        let end = self.layout.position(range.end)?;
        Some(Bounds::new(
            start,
            size(
                (end.x - start.x).abs().max(px(1.0)),
                self.layout.line_height,
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(
            self.text[..self.text.floor_char_boundary(self.layout.hit(point))]
                .encode_utf16()
                .count(),
        )
    }
}

impl Render for InlineInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.focus.clone();
        let input = cx.entity();
        let caret = self.layout.position(self.head);
        let height = self.layout.line_height;
        let selected = self.layout.selection(self.selected());
        let marked = self
            .marked
            .clone()
            .map(|range| self.layout.selection(range))
            .unwrap_or_default();
        let paint_bounds = self.bounds;
        div()
            .size_full()
            .id("subtitle-text")
            .track_focus(&self.focus)
            .cursor_text()
            .occlude()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |_, bounds, window, cx| {
                        window.handle_input(&handle, ElementInputHandler::new(bounds, input), cx);
                        window.with_content_mask(
                            Some(ContentMask {
                                bounds: paint_bounds,
                            }),
                            |window| {
                                for rect in selected {
                                    window.paint_quad(quad(
                                        rect,
                                        px(1.0),
                                        rgba(0x226bc4a8),
                                        px(1.0),
                                        rgb(0x82b9ff),
                                        BorderStyle::Solid,
                                    ));
                                }
                                for rect in marked {
                                    line(
                                        window,
                                        point(rect.left(), rect.bottom()),
                                        point(rect.right(), rect.bottom()),
                                        ACCENT,
                                        1.0,
                                    );
                                }
                                if let Some(caret) = caret {
                                    let bottom = caret + point(px(0.0), height);
                                    line(window, caret, bottom, 0x182633, 3.0);
                                    line(window, caret, bottom, 0xe4f3ff, 1.5);
                                }
                            },
                        );
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::byte_index;

    #[test]
    fn utf16_positions_stay_on_utf8_boundaries() {
        let text = "a😀é";
        assert_eq!(byte_index(text, 1), 1);
        assert_eq!(byte_index(text, 2), 1);
        assert_eq!(byte_index(text, 3), 5);
        assert_eq!(byte_index(text, 4), text.len());
    }
}
