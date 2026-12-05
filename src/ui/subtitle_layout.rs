use std::{ops::Range, sync::Arc};

use gpui::{
    AppContext, Bounds, Context, LineFragment, LineWrapperHandle, Pixels, TextSystem, Window,
    point, px, size,
};
use unicode_segmentation::UnicodeSegmentation;

use super::{Editor, drawing::cue_font, inline_text::ink_lines};
use crate::formats::ass_drawing;
use crate::libass;
use crate::model::{Cue, Project, Property};
use crate::subtitle_tracks;

const LINE_LIMIT: usize = 42;

fn wrapper(cue: &Cue, script_width: u32, fonts: &Arc<TextSystem>) -> (LineWrapperHandle, Pixels) {
    let time = cue.start;
    let width = f64::from(script_width) * cue.sample(Property::Width, time);
    let font_size =
        (cue.sample(Property::Size, time) * cue.sample(Property::ScaleX, time)).max(1.0);
    (
        fonts.line_wrapper(cue_font(cue), px(font_size as f32)),
        px(width as f32),
    )
}

pub(super) struct LineCheck<'a> {
    sample: Project,
    dimensions: (u32, u32),
    fonts: &'a Arc<TextSystem>,
    attached_fonts: &'a [subtitle_tracks::Font],
    renderer: Option<anyhow::Result<libass::Renderer>>,
}

impl<'a> LineCheck<'a> {
    pub fn new(
        project: &Project,
        dimensions: (u32, u32),
        fonts: &'a Arc<TextSystem>,
        attached_fonts: &'a [subtitle_tracks::Font],
    ) -> Self {
        Self {
            sample: Project {
                width: project.width,
                height: project.height,
                fps: project.fps,
                ass: project.ass.clone(),
                ..Project::default()
            },
            dimensions,
            fonts,
            attached_fonts,
            renderer: None,
        }
    }

    pub fn long_line(&mut self, cue: &Cue, text: &str) -> bool {
        let too_long = |line: &str| line.trim().graphemes(true).nth(LINE_LIMIT).is_some();
        let mut candidates = text.lines().filter(|line| too_long(line));
        let Some(first) = candidates.next() else {
            return false;
        };
        if cue.layout.wrap == 2 {
            return true;
        }

        let (mut wrapper, width) = wrapper(cue, self.sample.width, self.fonts);
        if std::iter::once(first).chain(candidates).any(|line| {
            if line.unicode_words().any(too_long) {
                return true;
            }
            let fragments = [LineFragment::text(line)];
            let mut start = 0;
            wrapper
                .wrap_line(&fragments, width)
                .map(|boundary| boundary.ix)
                .chain(std::iter::once(line.len()))
                .any(|end| too_long(&line[std::mem::replace(&mut start, end)..end]))
        }) {
            return true;
        }

        // A system-font estimate can predict wrapping that the ASS renderer never performs.
        let logical_lines = text.lines().filter(|line| !line.trim().is_empty()).count();
        self.rendered_line_count(cue)
            .is_some_and(|count| count > 0 && count <= logical_lines)
    }

    fn rendered_line_count(&mut self, cue: &Cue) -> Option<usize> {
        let renderer = self
            .renderer
            .get_or_insert_with(|| libass::Renderer::new(self.attached_fonts))
            .as_mut()
            .ok()?;
        self.sample.cues.clear();
        self.sample.cues.push(cue.clone());
        let time = cue.start + (cue.end - cue.start) * 0.5;
        let snapshot = libass::snapshot(&self.sample, time);
        renderer.render(&snapshot, time, self.dimensions).ok()?;
        let bands = renderer
            .overlay()?
            .ink_bands
            .iter()
            .map(|&[left, top, right, bottom]| {
                Bounds::new(
                    point(px(left as f32), px(top as f32)),
                    size(px((right - left) as f32), px((bottom - top) as f32)),
                )
            });
        let scale = f64::from(self.dimensions.1) / f64::from(self.sample.height);
        let line_height =
            cue.sample(Property::Size, time) * cue.sample(Property::ScaleY, time) * scale * 1.22;
        Some(ink_lines(bands, px(line_height.max(1.0) as f32)).len())
    }
}

fn line_breaks(text: &str, mut width_limit: impl FnMut(&str) -> usize) -> Vec<Range<usize>> {
    let mut breaks = Vec::new();
    let mut offset = 0;
    let is_space = |ch: char| ch.is_whitespace() && !matches!(ch, '\u{00a0}' | '\u{202f}');
    for line in text.split('\n') {
        let mut start = 0;
        while start < line.len() {
            let rest = &line[start..];
            let width = width_limit(rest);
            let mut ends = rest
                .grapheme_indices(true)
                .map(|(at, glyph)| at + glyph.len());
            let first = ends.next().unwrap();
            let limit = ends
                .take(LINE_LIMIT - 1)
                .take_while(|&end| end <= width)
                .last()
                .unwrap_or(first);
            if limit == rest.len() {
                break;
            }

            let candidates: Vec<_> = rest
                .char_indices()
                .take_while(|&(at, _)| at <= limit)
                .filter(|&(_, ch)| is_space(ch))
                .map(|(at, _)| at)
                .filter(|&at| !rest[..at].trim_end_matches(is_space).is_empty())
                .collect();
            let balanced = rest
                .graphemes(true)
                .nth(LINE_LIMIT * 2)
                .is_none()
                .then(|| balanced_break(rest, &candidates, is_space, &mut width_limit))
                .flatten();
            let cut = balanced
                .or_else(|| candidates.last().copied())
                .unwrap_or(limit);
            let left = rest[..cut].trim_end_matches(is_space).len();
            let next = rest.len() - rest[cut..].trim_start_matches(is_space).len();
            if next == rest.len() {
                break;
            }
            if left > 0 {
                breaks.push(offset + start + left..offset + start + next);
            }
            start += next;
        }
        offset += line.len() + 1;
    }
    breaks
}

fn balanced_break(
    text: &str,
    candidates: &[usize],
    is_space: impl Fn(char) -> bool,
    width_limit: &mut impl FnMut(&str) -> usize,
) -> Option<usize> {
    candidates
        .iter()
        .copied()
        .filter_map(|at| {
            let tail = text[at..].trim_matches(&is_space);
            let right = tail.graphemes(true).count();
            if right == 0 || right > LINE_LIMIT || width_limit(tail) < tail.len() {
                return None;
            }
            let left = text[..at]
                .trim_end_matches(&is_space)
                .graphemes(true)
                .count();
            Some((left.abs_diff(right), at))
        })
        .min()
        .map(|(_, at)| at)
}

impl Editor {
    pub(super) fn fit_subtitle_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_cue_list_edit(false, window, cx);
        self.finish_inline(false, window, cx);
        let Some(cue) = self
            .cue()
            .filter(|cue| cue.shape.is_none() && ass_drawing::spans(cue).next().is_none())
            .cloned()
        else {
            return;
        };
        let width = self.project.width;
        let fonts = cx.text_system().clone();
        let task = cx.background_spawn(async move {
            let (mut wrapper, available) = wrapper(&cue, width, &fonts);
            let breaks = line_breaks(&cue.text, |line| {
                wrapper
                    .wrap_line(&[LineFragment::text(line)], available)
                    .next()
                    .map_or(line.len(), |boundary| boundary.ix)
            });
            (cue, breaks)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let (original, breaks) = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                if editor.project.width != width || editor.cue() != Some(&original) {
                    return;
                }
                if breaks.is_empty() {
                    editor.status("Subtitle lines already fit", cx);
                    return;
                }
                let cue = editor.cue_mut().expect("checked selected cue");
                for range in breaks.into_iter().rev() {
                    cue.replace_text_span(range, "\n");
                }
                editor.note_change(cx);
                editor
                    .inspector
                    .sync(editor.cue(), editor.time, true, window, cx);
                editor.status("Fitted subtitle lines", cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_fitting_prefers_word_breaks_and_keeps_graphemes_together() {
        let text = "one two three\nЖ👩‍💻ЖЖЖ";
        let mut fitted = text.to_owned();
        let breaks = line_breaks(text, |line| {
            line.grapheme_indices(true)
                .nth(7)
                .map_or(line.len(), |(at, _)| at)
        });
        for range in breaks.into_iter().rev() {
            fitted.replace_range(range, "\n");
        }
        assert_eq!(fitted, "one two\nthree\nЖ👩‍💻ЖЖЖ");

        let word = "Ж👩‍💻Ж";
        let breaks = line_breaks(word, |line| {
            line.grapheme_indices(true)
                .nth(2)
                .map_or(line.len(), |(at, _)| at)
        });
        assert_eq!(breaks, vec!["Ж👩‍💻".len().."Ж👩‍💻".len()]);
        assert_eq!(line_breaks(&"w".repeat(43), str::len), vec![42..42]);
    }
}
