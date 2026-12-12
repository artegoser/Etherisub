use super::{Report, note, timed_text};
use crate::model::{Cue, Project, parse_time};
use anyhow::{Context, Result, ensure};
use std::io::Write;

fn timestamp(text: &str) -> Option<f64> {
    text.contains(':').then(|| parse_time(text))?
}

pub(super) fn read(text: &str) -> Result<(Project, Vec<&'static str>)> {
    let mut project = Project::default();
    let mut warnings = Vec::new();
    let mut lines = Vec::new();
    let mut offset = 0.;
    for line in text.lines() {
        let mut rest = line.trim_start();
        if let Some(value) = rest
            .strip_prefix("[offset:")
            .and_then(|v| v.strip_suffix(']'))
        {
            offset = value.trim().parse::<i64>().context("Invalid LRC offset")? as f64 / 1000.;
            continue;
        }
        let mut times = Vec::new();
        while let Some((tag, tail)) = rest.strip_prefix('[').and_then(|s| s.split_once(']'))
            && let Some(time) = timestamp(tag)
        {
            times.push(time);
            rest = tail;
        }
        if let Some(&first) = times.first() {
            lines.extend(times.into_iter().map(|t| (t, first, rest)));
        } else if !rest.is_empty() && !rest.starts_with('[') {
            note(&mut warnings, "Untimed LRC lines were skipped");
        }
    }
    ensure!(
        !lines.is_empty() || text.trim().is_empty(),
        "Missing LRC timestamps"
    );
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    // A positive LRC offset advances the lyrics. Equal starts share the next boundary.
    let mut next = 0;
    for (i, &(time, first, mut rest)) in lines.iter().enumerate() {
        if rest.is_empty() {
            continue;
        }
        if i >= next {
            next = i + lines[i..].partition_point(|line| line.0 == time);
        }
        let start = time - offset;
        let end = lines.get(next).map_or_else(
            || {
                note(
                    &mut warnings,
                    "The last LRC line has no end marker and was given three seconds",
                );
                start + 3.
            },
            |line| line.0 - offset,
        );
        if end <= 0. {
            continue;
        }
        let mut cue = Cue::new(project.cues.len() as u64 + 1, start.max(0.), end, "");
        let mut words = Vec::new();
        let mut chars = 0;
        while let Some((before, tail)) = rest.split_once('<') {
            let before = before.replace("[\u{2060}", "[");
            cue.text.push_str(&before);
            chars += before.chars().count();
            if let Some((tag, after)) = tail.split_once('>')
                && let Some(at) = timestamp(tag)
            {
                let local = cue.local(start + (at - first));
                if words.last().is_none_or(|&(_, prev)| local >= prev) {
                    words.push((chars, local));
                } else {
                    note(
                        &mut warnings,
                        "Out-of-order LRC word timestamps were skipped",
                    );
                }
                rest = after;
            } else {
                cue.text.push('<');
                chars += 1;
                rest = tail.strip_prefix('\u{2060}').unwrap_or(tail);
            }
        }
        cue.text.push_str(&rest.replace("[\u{2060}", "["));
        timed_text::apply_words(&mut cue, &words);
        if !cue.text.is_empty() {
            project.cues.push(cue);
        }
    }
    Ok((project, warnings))
}

fn stamp(time: f64) -> String {
    let ms = (time * 1000.).round() as u64;
    format!("{:02}:{:02}.{:03}", ms / 60000, ms / 1000 % 60, ms % 1000)
}

pub(super) fn write(
    project: &Project,
    out: &mut impl Write,
    mut report: Option<&mut Report>,
) -> Result<Vec<&'static str>> {
    let (project, mut warnings) = super::native::project(project);
    let mut issues = Vec::new();
    let mut previous_end = None;
    for cue in project.sorted() {
        let written = timed_text::has_text(cue, &mut issues);
        if written {
            if let Some(end) = previous_end {
                if end < cue.start {
                    writeln!(out, "[{}]", stamp(end))?;
                } else if end > cue.start {
                    note(
                        &mut issues,
                        "LRC cannot represent independent end times for overlapping lyrics",
                    );
                }
            }
            if cue.text.contains(['\n', '\r']) {
                note(&mut issues, "LRC replaces line breaks with spaces");
            }
            if cue.has_karaoke() {
                note(
                    &mut issues,
                    "Enhanced LRC keeps word starts and the final word end. Highlight effects and gaps may change",
                );
            }
            if cue.style.is_some()
                || !cue.font.is_empty()
                || cue.bold
                || cue.italic
                || cue.underline
                || cue.strike
                || !cue.tracks.is_empty()
                || cue.layer != 0
                || cue.layout.alignment != 5
                || !cue.layout.actor.is_empty()
                || cue
                    .layout
                    .formatting
                    .iter()
                    .flat_map(|b| &b.changes)
                    .any(|c| !matches!(c, crate::model::formatting::Change::Highlight { .. }))
            {
                note(
                    &mut issues,
                    "LRC omits styling, actors, placement and animation",
                );
            }
            write!(out, "[{}]", stamp(cue.start))?;
            let mut words = timed_text::word_ranges(cue).peekable();
            let mut active = None;
            let mut ended = None;
            for (i, (byte, ch)) in cue.text.char_indices().enumerate() {
                if active.is_some_and(|(to, _)| to == i)
                    && let Some((_, end)) = active.take()
                {
                    write!(out, "<{}>", stamp(cue.start + end))?;
                    ended = Some((i, end));
                }
                if let Some((_, to, start, end)) = words.next_if(|w| w.0 == i) {
                    if let Some((from, prev)) = ended
                        && from < i
                    {
                        write!(out, "<{}>", stamp(cue.start + prev))?;
                    }
                    write!(out, "<{}>", stamp(cue.start + start))?;
                    ended = None;
                    active = Some((to, end));
                }
                write!(out, "{}", if matches!(ch, '\r' | '\n') { ' ' } else { ch })?;
                if matches!(ch, '<' | '[') {
                    let rest = &cue.text[byte + 1..];
                    let close = if ch == '<' { '>' } else { ']' };
                    if !rest.starts_with('\u{2060}')
                        && !rest
                            .split_once(close)
                            .is_some_and(|(tag, _)| timestamp(tag).is_some())
                    {
                        continue;
                    }
                    write!(out, "\u{2060}")?;
                    note(
                        &mut issues,
                        "Literal LRC tag delimiters were protected using a word joiner",
                    );
                }
            }
            if let Some(end) = active
                .map(|(_, end)| end)
                .or_else(|| ended.map(|(_, end)| end))
            {
                write!(out, "<{}>", stamp(cue.start + end))?;
            }
            writeln!(out)?;
            previous_end = Some(cue.end.max(((cue.start * 1000.).round() + 1.) / 1000.));
        }
        timed_text::record(&mut report, &mut warnings, cue, written, &mut issues);
    }
    if let Some(end) = previous_end {
        writeln!(out, "[{}]", stamp(end))?;
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_lines_keep_word_timing_with_offset_and_gaps() -> Result<()> {
        let (p, warnings) = read(
            "[offset:+100]\n[00:01.20][00:03.20]<00:01.20>да <00:01.70>♪<00:02.20>\n[00:04.30]\n[61:00.00]Last\n[61:02.00]",
        )?;
        assert!(warnings.is_empty());
        assert_eq!(p.cues.len(), 3);
        assert_eq!(p.cues[1].text, "да ♪");
        assert!((p.cues[0].start - 1.1).abs() < 1e-6);
        let mut out = Vec::new();
        write(&p, &mut out, None)?;
        let (q, warnings) = read(std::str::from_utf8(&out)?)?;
        assert!(warnings.is_empty());
        q.validate()?;
        assert_eq!(q.cues[1].end, 4.2);
        let words: Vec<_> = timed_text::runs(&q, &q.cues[1])
            .filter_map(|(_, _, word)| word)
            .map(|(start, end)| (stamp(start), stamp(end)))
            .collect();
        assert_eq!(words, [(stamp(0.), stamp(0.5)), (stamp(0.5), stamp(1.))]);
        assert_eq!(q.cues[2].end, 3661.9);
        Ok(())
    }
}
