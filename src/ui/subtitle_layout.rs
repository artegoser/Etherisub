use std::{collections::BTreeMap, ops::Range, sync::Arc};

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

pub(super) struct CueCheck<'a> {
    render: CueRender<'a>,
    fonts: &'a Arc<TextSystem>,
}

struct CueRender<'a> {
    sample: Project,
    dimensions: (u32, u32),
    attached_fonts: &'a [subtitle_tracks::Font],
    renderer: Option<anyhow::Result<libass::Renderer>>,
}

impl<'a> CueCheck<'a> {
    pub fn new(
        project: &Project,
        dimensions: (u32, u32),
        fonts: &'a Arc<TextSystem>,
        attached_fonts: &'a [subtitle_tracks::Font],
    ) -> Self {
        Self {
            render: CueRender::new(project, dimensions, attached_fonts),
            fonts,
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

        let (mut wrapper, width) = wrapper(cue, self.render.sample.width, self.fonts);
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
        let time = cue.start + (cue.end - cue.start) * 0.5;
        let image = self.render.sample_at(&[cue], time)?;
        let bands = image
            .ink_bands
            .into_iter()
            .map(|[left, top, right, bottom]| {
                Bounds::new(
                    point(px(left as f32), px(top as f32)),
                    size(px((right - left) as f32), px((bottom - top) as f32)),
                )
            });
        let scale = f64::from(self.render.dimensions.1) / f64::from(self.render.sample.height);
        let line_height =
            cue.sample(Property::Size, time) * cue.sample(Property::ScaleY, time) * scale * 1.22;
        Some(ink_lines(bands, px(line_height.max(1.0) as f32)).len())
    }

    pub fn overlaps(&mut self, project: &Project) -> BTreeMap<u64, Vec<u64>> {
        self.render.overlaps(project)
    }
}

impl<'a> CueRender<'a> {
    fn new(
        project: &Project,
        dimensions: (u32, u32),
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
            attached_fonts,
            renderer: None,
        }
    }

    fn sample_at(&mut self, cues: &[&Cue], time: f64) -> Option<libass::Overlay> {
        let renderer = self
            .renderer
            .get_or_insert_with(|| libass::Renderer::new(self.attached_fonts))
            .as_mut()
            .ok()?;
        self.sample.cues.clear();
        self.sample
            .cues
            .extend(cues.iter().map(|cue| (*cue).clone()));
        let snapshot = libass::snapshot(&self.sample, time);
        renderer.render(&snapshot, time, self.dimensions).ok()?;
        renderer.take_overlay()
    }

    fn overlaps(&mut self, project: &Project) -> BTreeMap<u64, Vec<u64>> {
        let mut overlaps = BTreeMap::<_, Vec<_>>::new();
        let mut active = Vec::<&Cue>::new();
        for cue in project.sorted().into_iter().filter(|cue| {
            !ass_drawing::is_drawing(cue) && !ass_drawing::display_text(cue).trim().is_empty()
        }) {
            active.retain(|previous| previous.end - cue.start >= 1e-8);
            for previous in &active {
                let duration = previous.end.min(cue.end) - cue.start;
                let fractions = if is_animated(previous) || is_animated(cue) {
                    &[0.1, 0.5, 0.9][..]
                } else {
                    &[0.5][..]
                };
                if fractions
                    .iter()
                    .any(|fraction| self.overlap_at(previous, cue, cue.start + duration * fraction))
                {
                    overlaps.entry(cue.id).or_default().push(previous.id);
                    overlaps.entry(previous.id).or_default().push(cue.id);
                }
            }
            active.push(cue);
        }
        overlaps
    }

    fn overlap_at(&mut self, first: &Cue, second: &Cue, time: f64) -> bool {
        let (Some(a), Some(b)) = (
            self.sample_at(&[first], time),
            self.sample_at(&[second], time),
        ) else {
            return false;
        };
        if !a.intersects(&b) {
            return false;
        }
        // libass can stack auto-positioned events on the same layer.
        first.render_layer() != second.render_layer()
            || self
                .sample_at(&[first, second], time)
                .is_some_and(|combined| !combined.has_ink_outside(&a, &b))
    }
}

fn is_animated(cue: &Cue) -> bool {
    !cue.layout.effect.is_empty()
        || cue.tracks.values().any(|track| track.keys.len() > 1)
        || cue.layout.ass_overrides.iter().any(|tag| {
            [r"\move(", r"\t(", r"\fad(", r"\fade("]
                .iter()
                .any(|animation| tag.code.contains(animation))
        })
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
    fn overlap_review_uses_rendered_text_positions() -> anyhow::Result<()> {
        let Ok(renderer) = libass::Renderer::new(&[]) else {
            return Ok(());
        };
        let fixture = tempfile::Builder::new().suffix(".ass").tempfile()?;
        std::fs::write(
            fixture.path(),
            concat!(
                "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n",
                "[Events]\n",
                "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
                "Dialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,Dialogue\n",
                "Dialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,Stacked dialogue\n",
                "Dialogue: 1,0:00:01.00,0:00:03.00,Default,,0,0,0,,{\\an5\\pos(500,80)}Title\n",
                "Dialogue: 1,0:00:02.00,0:00:03.00,Default,,0,0,0,,{\\an5\\pos(500,80)}Title\n",
                "Dialogue: 1,0:00:03.00,0:00:04.00,Default,,0,0,0,,{\\an5\\pos(500,80)}Title\n",
            ),
        )?;
        let (project, _) = crate::formats::read(fixture.path())?;
        let mut render = CueRender::new(&project, (640, 360), &[]);
        render.renderer = Some(Ok(renderer));
        assert_eq!(
            render.overlaps(&project),
            BTreeMap::from([(3, vec![4]), (4, vec![3])])
        );
        Ok(())
    }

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
