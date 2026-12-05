use std::ops::Range;

use gpui::{prelude::*, *};
use unicode_segmentation::UnicodeSegmentation;

use super::drawing::line;
use super::theme::palette;

#[derive(Clone)]
struct Row {
    origin: Point<Pixels>,
    ink: (Pixels, Pixels),
    stops: Vec<(usize, Pixels)>,
    hard_break: bool,
    caret_span: Option<(Pixels, Pixels)>,
}

pub(super) struct RenderedLine {
    pub bounds: Bounds<Pixels>,
    pub stops: Vec<(usize, Pixels)>,
}

#[derive(Clone, Default)]
pub(super) struct TextLayout {
    rows: Vec<Row>,
    line_height: Pixels,
    measured: bool,
}

pub(super) fn ink_lines(
    bands: impl IntoIterator<Item = Bounds<Pixels>>,
    line_height: Pixels,
) -> Vec<Bounds<Pixels>> {
    let mut lines: Vec<Bounds<Pixels>> = Vec::new();
    for band in bands {
        // Accents and dots can be separated from the rest of a glyph's ink.
        if let Some(last) = lines.last_mut().filter(|last| {
            let contains_accent = band.size.height.min(last.size.height) <= line_height * 0.25;
            let fits_one_line = band.bottom() - last.top() <= line_height;
            contains_accent && fits_one_line && band.top() - last.bottom() <= line_height * 0.13
        }) {
            *last = last.union(&band);
        } else {
            lines.push(band);
        }
    }
    lines
}

impl TextLayout {
    pub fn new(
        lines: &[WrappedLine],
        bounds: Bounds<Pixels>,
        mut line_height: Pixels,
        align: TextAlign,
        ink_bands: &[Bounds<Pixels>],
        wrap: Option<Pixels>,
    ) -> Self {
        let ink_lines = ink_lines(ink_bands.iter().copied(), line_height);

        let mut rows = Vec::new();
        let mut offset = 0;
        for (logical, line) in lines.iter().enumerate() {
            let mut breaks = vec![0];
            if !line.wrap_boundaries().is_empty() {
                breaks.extend(
                    line.wrap_boundaries().iter().map(|boundary| {
                        line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index
                    }),
                );
            } else if let Some(width) = wrap {
                breaks.extend(word_breaks(
                    line,
                    width,
                    if lines.len() == 1 { &ink_lines } else { &[] },
                ));
            }
            breaks.push(line.len());
            let x = |at| line.unwrapped_layout.x_for_index(at);
            for pair in breaks.windows(2) {
                let (start, end) = (pair[0], pair[1]);
                let Some(text) = line.text.get(start..end) else {
                    continue;
                };
                let left = x(start);
                let width = (x(end) - left).max(px(0.0));
                let mut stops: Vec<_> = text
                    .grapheme_indices(true)
                    .map(|(at, _)| (offset + start + at, x(start + at) - left))
                    .collect();
                stops.push((offset + end, width));
                let trimmed = text.trim_matches(' ');
                let ink = if trimmed.is_empty() {
                    (px(0.0), px(0.0))
                } else {
                    (
                        x(end - text.trim_start_matches(' ').len()) - left,
                        x(start + text.trim_end_matches(' ').len()) - left,
                    )
                };
                rows.push(Row {
                    origin: point(
                        aligned_x(bounds, align, width),
                        bounds.top() + line_height * rows.len(),
                    ),
                    ink,
                    stops,
                    hard_break: end == line.len() && logical + 1 < lines.len(),
                    caret_span: None,
                });
            }
            offset += line.len() + 1;
        }
        if rows.is_empty() {
            rows.push(Row {
                origin: point(aligned_x(bounds, align, px(0.0)), bounds.top()),
                ink: (px(0.0), px(0.0)),
                stops: vec![(0, px(0.0))],
                hard_break: false,
                caret_span: None,
            });
        }

        let visible: Vec<_> = rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| (row.ink.1 > row.ink.0).then_some(index))
            .collect();
        if let (Some(&first), Some(&last)) = (visible.first(), visible.last())
            && ink_lines.len() == visible.len()
        {
            if last > first {
                let pitch = (ink_lines.last().unwrap().center().y - ink_lines[0].center().y)
                    / (last - first) as f32;
                line_height = pitch.clamp(line_height * 0.65, line_height * 1.35);
            }
            let top = ink_lines[0].center().y - line_height * (first as f32 + 0.5);
            for (index, row) in rows.iter_mut().enumerate() {
                row.origin.y = top + line_height * index;
            }
            for (index, ink) in visible.into_iter().zip(ink_lines) {
                let row = &mut rows[index];
                let (left, right) = row.ink;
                let factor = (ink.size.width / (right - left)).clamp(0.4, 2.5);
                row.origin = point(
                    ink.left() - left * factor,
                    ink.center().y - line_height / 2.0,
                );
                let caret_height = (ink.size.height + px(4.0))
                    .max(line_height * 0.62)
                    .min(line_height);
                row.caret_span = Some((ink.center().y - caret_height / 2.0, caret_height));
                for (_, x) in &mut row.stops {
                    *x = (*x).clamp(left, right) * factor;
                }
            }
        }
        Self {
            rows,
            line_height,
            measured: false,
        }
    }

    pub fn align_to_rendered(&mut self, rendered: impl Iterator<Item = RenderedLine>) {
        let visible = self.rows.iter_mut().filter(|row| row.ink.1 > row.ink.0);
        for (row, measured) in visible.zip(rendered) {
            let first = row.stops[0].0;
            let last = row.stops.last().unwrap().0;
            let Some(&(start, _)) = measured.stops.first() else {
                continue;
            };
            let end = measured.stops.last().unwrap().0;
            if !(first..=last).contains(&start) || !(first..=last).contains(&end) {
                continue;
            }
            self.measured = true;
            let height = (measured.bounds.size.height + px(4.0)).min(self.line_height);
            row.caret_span = Some((measured.bounds.center().y - height / 2.0, height));
            row.origin.y = measured.bounds.center().y - self.line_height / 2.0;
            for (byte, x) in &mut row.stops {
                let i = measured.stops.partition_point(|(at, _)| at < byte);
                let rendered_x = match (
                    i.checked_sub(1).map(|i| measured.stops[i]),
                    measured.stops.get(i),
                ) {
                    (_, Some(&(_, next))) if i == 0 || measured.stops[i].0 == *byte => next,
                    (Some((before, left)), Some(&(after, right))) => {
                        left + (right - left) * ((*byte - before) as f32 / (after - before) as f32)
                    }
                    (Some((_, last)), None) => last,
                    (None, _) => continue,
                };
                *x = rendered_x - row.origin.x;
            }
        }
    }

    fn row_at(&self, byte: usize, preferred: Option<usize>) -> Option<usize> {
        preferred
            .filter(|&index| {
                self.rows.get(index).is_some_and(|row| {
                    (row.stops[0].0..=row.stops.last().unwrap().0).contains(&byte)
                })
            })
            .or_else(|| self.rows.iter().rposition(|row| row.stops[0].0 <= byte))
    }

    fn position(&self, byte: usize, preferred: Option<usize>) -> Option<Point<Pixels>> {
        let row = &self.rows[self.row_at(byte, preferred)?];
        let (_, x) = row.stops.iter().rev().find(|(at, _)| byte >= *at)?;
        Some(row.origin + point(*x, px(0.0)))
    }

    fn caret(&self, byte: usize, preferred: Option<usize>) -> Option<(Point<Pixels>, Pixels)> {
        let row = &self.rows[self.row_at(byte, preferred)?];
        let mut position = self.position(byte, preferred)?;
        let height;
        (position.y, height) = row.caret_span.unwrap_or((
            row.origin.y + self.line_height * 0.1,
            self.line_height * 0.8,
        ));
        Some((position, height))
    }

    pub fn hit(&self, position: Point<Pixels>) -> (usize, usize) {
        let Some((row, _)) = self
            .rows
            .iter()
            .enumerate()
            .min_by_key(|(_, row)| (position.y - row.origin.y - self.line_height / 2.0).abs())
        else {
            return (0, 0);
        };
        (self.closest(row, position.x), row)
    }

    pub fn split_hit(&self, position: Point<Pixels>) -> Option<(usize, Point<Pixels>, Pixels)> {
        let (byte, index) = self.hit(position);
        let row = self.rows.get(index)?;
        let left = row.stops.iter().map(|(_, x)| *x).min()?;
        let right = row.stops.iter().map(|(_, x)| *x).max()?;
        let at = position - row.origin;
        if right <= left
            || !(left - px(3.0)..=right + px(3.0)).contains(&at.x)
            || !(px(0.0)..=self.line_height).contains(&at.y)
        {
            return None;
        }
        let (caret, height) = self.caret(byte, Some(index))?;
        Some((byte, caret, height))
    }

    fn closest(&self, row: usize, x: Pixels) -> usize {
        let row = &self.rows[row];
        row.stops
            .iter()
            .min_by_key(|(_, stop)| (row.origin.x + *stop - x).abs())
            .map_or(0, |(byte, _)| *byte)
    }

    fn visual_move(
        &self,
        at: usize,
        preferred: Option<usize>,
        column: Option<Pixels>,
        key: &str,
    ) -> (usize, Option<usize>) {
        let Some(index) = self.row_at(at, preferred) else {
            return (at, None);
        };
        let row = &self.rows[index];
        match key {
            "home" => (row.stops[0].0, Some(index)),
            "end" => {
                let (last, x) = row.stops.last().copied().unwrap();
                let end = row
                    .stops
                    .iter()
                    .find(|(_, stop)| *stop == x)
                    .map_or(last, |(byte, _)| *byte);
                (end, Some(index))
            }
            "up" | "down" => {
                let target = if key == "up" {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(self.rows.len() - 1)
                };
                let x = column.unwrap_or(row.origin.x);
                (self.closest(target, x), Some(target))
            }
            _ => (at, preferred),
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
                let newline = row.hard_break && selected.start <= last && selected.end > last;
                if start >= end && !newline {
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
                let right = lookup(end) + if newline { px(5.0) } else { px(0.0) };
                let (top, height) = row.caret_span.unwrap_or((row.origin.y, self.line_height));
                Some(Bounds::new(
                    point(row.origin.x + left.min(right), top),
                    size((right - left).abs().max(px(2.0)), height),
                ))
            })
            .collect()
    }
}

fn word_breaks(line: &WrappedLine, width: Pixels, ink: &[Bounds<Pixels>]) -> Vec<usize> {
    let x = |at| line.unwrapped_layout.x_for_index(at);
    let mut words = Vec::new();
    let mut offset = 0;
    for word in line.text.split_inclusive(' ') {
        let trimmed = word.trim_end_matches(' ');
        if !trimmed.is_empty() {
            words.push((offset, x(offset), x(offset + trimmed.len())));
        }
        offset += word.len();
    }
    if words.len() < 2 || ink.len() == 1 {
        return Vec::new();
    }

    let advance = |first: usize, last: usize| words[last].2 - words[first].1;
    let mut breaks = Vec::new();
    let mut first = 0;
    // Fit word boundaries to the observed line widths. This also follows ASS smart wrapping.
    if (2..=words.len()).contains(&ink.len()) {
        let spaces = (x(line.len())
            - words
                .iter()
                .map(|&(_, start, end)| end - start)
                .fold(px(0.0), |sum, width| sum + width))
            / (words.len() - 1) as f32;
        let ink_width = ink
            .iter()
            .map(|row| row.size.width)
            .fold(px(0.0), |sum, width| sum + width);
        let scale = (advance(0, words.len() - 1) - spaces * (ink.len() - 1)) / ink_width;
        for (index, row) in ink.iter().enumerate().take(ink.len() - 1) {
            let last = words.len() - (ink.len() - index);
            let target = row.size.width * scale;
            let candidates = &words[first..=last];
            let above = candidates.partition_point(|&(_, _, end)| end - words[first].1 < target);
            let nearest = [above.saturating_sub(1), above.min(candidates.len() - 1)]
                .into_iter()
                .min_by_key(|&index| (advance(first, first + index) - target).abs())
                .unwrap_or(0);
            first += nearest + 1;
            breaks.push(words[first].0);
        }
    } else {
        for (index, &(start, _, _)) in words.iter().enumerate().skip(1) {
            if advance(first, index) > width {
                breaks.push(start);
                first = index;
            }
        }
    }
    breaks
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
    SelectionChanged,
    Blurred,
    Zoom(ScrollDelta, Point<Pixels>),
}

struct SelectionDrag {
    origin: Point<Pixels>,
    moved: bool,
}

pub(super) struct InlineInput {
    focus: FocusHandle,
    text: String,
    head: usize,
    anchor: usize,
    caret_row: Option<usize>,
    pending_hit: Option<Point<Pixels>>,
    desired_x: Option<Pixels>,
    marked: Option<Range<usize>>,
    layout: TextLayout,
    bounds: Bounds<Pixels>,
    drag: Option<SelectionDrag>,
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
            caret_row: None,
            pending_hit: None,
            desired_x: None,
            marked: None,
            layout: TextLayout::default(),
            bounds: Bounds::default(),
            drag: None,
            _blur: blur,
        }
    }

    pub(super) fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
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
        let hit = at.map(|point| layout.hit(point));
        let start = text.floor_char_boundary(hit.map_or(text.len(), |(byte, _)| byte));
        self.pending_hit = at.filter(|_| !layout.measured && !text.is_empty());
        self.text = text;
        self.layout = layout;
        self.head = start;
        self.anchor = start;
        self.caret_row = hit.map(|(_, row)| row);
        self.desired_x = None;
        self.marked = None;
        self.drag = None;
        self.focus.focus(window);
        cx.notify();
    }

    pub fn place(&mut self, layout: TextLayout, bounds: Bounds<Pixels>) {
        if layout.measured
            && let Some(point) = self.pending_hit.take()
        {
            let (byte, row) = layout.hit(point);
            self.head = self.text.floor_char_boundary(byte);
            self.anchor = self.head;
            self.caret_row = Some(row);
        }
        self.layout = layout;
        self.bounds = bounds;
    }

    pub fn split_index(&self) -> usize {
        self.selected().start
    }

    pub(super) fn selection(&self) -> Range<usize> {
        self.selected()
    }

    pub fn selection_rects(&self) -> Vec<Bounds<Pixels>> {
        self.layout.selection(self.selected())
    }

    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        if !drag.moved && (position - drag.origin).magnitude() < 2.0 {
            return;
        }
        drag.moved = true;
        let (at, row) = self.layout.hit(position);
        if self.head != at || self.caret_row != Some(row) {
            self.set_head(at, true, cx);
            self.caret_row = Some(row);
        }
    }

    fn selected(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn set_head(&mut self, at: usize, extend: bool, cx: &mut Context<Self>) {
        self.pending_hit = None;
        let before = self.selected();
        self.head = self.text.floor_char_boundary(at);
        self.caret_row = None;
        self.desired_x = None;
        if !extend {
            self.anchor = self.head;
        }
        if self.selected() != before {
            cx.emit(Event::SelectionChanged);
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
        self.pending_hit = None;
        if range.is_empty() && text.is_empty() {
            return;
        }
        self.text.replace_range(range.clone(), text);
        self.caret_row = None;
        self.desired_x = None;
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
        let command = key.modifiers.control || key.modifiers.platform;
        let word = key.modifiers.control || (cfg!(target_os = "macos") && key.modifiers.alt);
        if word && matches!(key.key.as_str(), "left" | "right" | "backspace" | "delete") {
            let forward = matches!(key.key.as_str(), "right" | "delete");
            let boundary = self.word_boundary(forward);
            if matches!(key.key.as_str(), "left" | "right") {
                self.set_head(boundary, extend, cx);
            } else {
                let range = if selected.is_empty() {
                    self.head.min(boundary)..self.head.max(boundary)
                } else {
                    selected
                };
                self.change(range, "", cx);
            }
        } else if command {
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
                "home" | "end" => self.set_head(
                    if key.key == "home" {
                        0
                    } else {
                        self.text.len()
                    },
                    extend,
                    cx,
                ),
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
                    let vertical = matches!(key.key.as_str(), "up" | "down");
                    let column = self.desired_x.or_else(|| {
                        self.layout
                            .position(self.head, self.caret_row)
                            .map(|point| point.x)
                    });
                    let (at, row) =
                        self.layout
                            .visual_move(self.head, self.caret_row, column, &key.key);
                    self.set_head(at, extend, cx);
                    self.caret_row = row;
                    self.desired_x = if vertical { column } else { None };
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
        self.drag = Some(SelectionDrag {
            origin: event.position,
            moved: false,
        });
        let (byte, row) = self.layout.hit(event.position);
        let clicked = self.text.floor_char_boundary(byte);
        if event.click_count >= 3 {
            let start = self.text[..clicked].rfind('\n').map_or(0, |at| at + 1);
            let end = self.text[clicked..]
                .find('\n')
                .map_or(self.text.len(), |at| clicked + at);
            self.anchor = start;
            self.set_head(end, true, cx);
        } else if event.click_count == 2
            && let Some(word) = super::text_input::word_at(&self.text, clicked)
        {
            self.anchor = word.start;
            self.set_head(word.end, true, cx);
        } else {
            self.set_head(clicked, event.modifiers.shift, cx);
            self.caret_row = Some(row);
        }
        window.prevent_default();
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
        let start = self.layout.position(range.start, self.caret_row)?;
        let end = self.layout.position(range.end, self.caret_row)?;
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
            self.text[..self.text.floor_char_boundary(self.layout.hit(point).0)]
                .encode_utf16()
                .count(),
        )
    }
}

impl Render for InlineInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.focus.clone();
        let input = cx.entity();
        let drag_input = input.clone();
        let release_input = input.clone();
        let caret = self
            .selected()
            .is_empty()
            .then(|| self.layout.caret(self.head, self.caret_row))
            .flatten();
        let marked = self
            .marked
            .clone()
            .map(|range| self.layout.selection(range))
            .unwrap_or_default();
        let paint_bounds = self.bounds;
        let p = palette(cx);
        div()
            .size_full()
            .id("subtitle-text")
            .track_focus(&self.focus)
            .cursor_text()
            .occlude()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_scroll_wheel(cx.listener(|_, event: &ScrollWheelEvent, _, cx| {
                cx.emit(Event::Zoom(event.delta, event.position));
                cx.stop_propagation();
            }))
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |_, bounds, window, cx| {
                        window.handle_input(&handle, ElementInputHandler::new(bounds, input), cx);
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                drag_input.update(cx, |input, cx| {
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        input.drag_to(event.position, cx);
                                    } else {
                                        input.drag = None;
                                    }
                                });
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left
                            {
                                release_input.update(cx, |input, cx| {
                                    input.drag_to(event.position, cx);
                                    input.drag = None;
                                });
                            }
                        });
                        window.with_content_mask(
                            Some(ContentMask {
                                bounds: paint_bounds,
                            }),
                            |window| {
                                for rect in marked {
                                    line(
                                        window,
                                        point(rect.left(), rect.bottom()),
                                        point(rect.right(), rect.bottom()),
                                        p.accent_text(),
                                        1.0,
                                    );
                                }
                                if let Some((caret, height)) = caret {
                                    let bottom = caret + point(px(0.0), height);
                                    line(window, caret, bottom, p.on_accent, 3.0);
                                    line(window, caret, bottom, p.accent_text(), 1.5);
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
    use super::{RenderedLine, Row, TextLayout, byte_index};
    use gpui::{Bounds, point, px, size};

    #[test]
    fn selection_and_caret_share_the_rendered_cyrillic_boundaries() {
        let mut layout = TextLayout {
            rows: vec![Row {
                origin: point(px(0.0), px(50.0)),
                ink: (px(0.0), px(100.0)),
                stops: vec![
                    (0, px(0.0)),
                    (2, px(25.0)),
                    (4, px(50.0)),
                    (6, px(75.0)),
                    (7, px(100.0)),
                ],
                hard_break: false,
                caret_span: None,
            }],
            line_height: px(32.0),
            measured: false,
        };
        layout.align_to_rendered(std::iter::once(RenderedLine {
            bounds: Bounds::new(point(px(10.0), px(10.0)), size(px(120.0), px(20.0))),
            stops: vec![
                (0, px(10.0)),
                (2, px(46.0)),
                (4, px(84.0)),
                (6, px(115.0)),
                (7, px(130.0)),
            ],
        }));
        assert_eq!(layout.hit(point(px(45.0), px(20.0))), (2, 0));
        assert_eq!(layout.hit(point(px(83.0), px(20.0))), (4, 0));
        let selection = layout.selection(2..4);
        assert_eq!(selection[0].left(), layout.caret(2, None).unwrap().0.x);
        assert_eq!(selection[0].right(), layout.caret(4, None).unwrap().0.x);
        assert_eq!(selection[0].size.height, px(24.0));
    }

    #[test]
    fn utf16_positions_stay_on_utf8_boundaries() {
        let text = "a😀é";
        assert_eq!(byte_index(text, 1), 1);
        assert_eq!(byte_index(text, 2), 1);
        assert_eq!(byte_index(text, 3), 5);
        assert_eq!(byte_index(text, 4), text.len());
    }
}
