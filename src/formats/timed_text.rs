use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashSet, fmt::Write as _, io::Write};

use super::{Format, note};
use crate::model::{
    Cue, Project, Property,
    formatting::{Change, FormatChange, Highlight},
    inline::{Emphasis, Run},
    parse_time, timecode,
};

pub(super) fn read(format: Format, text: &str) -> Result<(Project, Vec<&'static str>)> {
    let web = format == Format::Vtt;
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut project = Project::default();
    let mut lines = text.lines().peekable();
    let mut warnings = Vec::new();
    if web {
        let header = lines.next().unwrap_or_default();
        ensure!(
            header == "WEBVTT" || header.starts_with("WEBVTT ") || header.starts_with("WEBVTT\t"),
            "Missing WEBVTT header"
        );
        while lines.peek().is_some_and(|line| !line.is_empty()) {
            lines.next();
        }
    }
    while let Some(first) = lines.find(|line| !line.is_empty()) {
        let block: Vec<_> = std::iter::once(first)
            .chain(lines.by_ref().take_while(|line| !line.is_empty()))
            .collect();
        if web
            && (first == "STYLE"
                || first == "REGION"
                || first == "NOTE"
                || first.starts_with("NOTE "))
        {
            if matches!(first, "STYLE" | "REGION") {
                note(
                    &mut warnings,
                    "WebVTT stylesheet or region definitions were omitted",
                );
            }
            continue;
        }
        let Some((timing_index, (left, right))) = block
            .iter()
            .enumerate()
            .take(2)
            .find_map(|(index, line)| line.split_once("-->").map(|pair| (index, pair)))
        else {
            bail!("Missing cue timing near {first:?}");
        };
        let mut fields = right.split_whitespace();
        let start = parse_time(left).with_context(|| format!("Invalid cue start in {first:?}"))?;
        let end = fields
            .next()
            .and_then(parse_time)
            .with_context(|| format!("Invalid cue end in {first:?}"))?;
        ensure!(end > start, "Cue ends before or at its start in {first:?}");
        let text = block[timing_index + 1..]
            .iter()
            .map(|line| if *line == "\u{a0}" { "" } else { *line })
            .collect::<Vec<_>>()
            .join("\n");
        let mut cue = Cue::new(project.cues.len() as u64 + 1, start, end, "");
        parse_markup(&mut cue, &text, web, &mut warnings);
        if web {
            read_placement(&mut cue, fields, &mut warnings);
        }
        project.cues.push(cue);
    }
    Ok((project, warnings))
}

fn read_placement<'a>(
    cue: &mut Cue,
    fields: impl Iterator<Item = &'a str>,
    warnings: &mut Vec<&'static str>,
) {
    let (mut h, mut v) = (1, 1);
    let mut positioned = false;
    for field in fields {
        let (name, value) = field.split_once(':').unwrap_or_default();
        let (value, anchor) = value.split_once(',').unwrap_or((value, ""));
        let percent = value
            .strip_suffix('%')
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|value| (0.0..=100.0).contains(value))
            .map(|v| v / 100.);
        match (name, percent) {
            ("position", Some(x)) => {
                cue.set_value(Property::X, cue.start, x);
                positioned = true;
                match anchor {
                    "line-left" => h = 0,
                    "line-right" => h = 2,
                    _ => {}
                }
            }
            ("line", Some(y)) => {
                cue.set_value(Property::Y, cue.start, y);
                positioned = true;
                v = match anchor {
                    "start" => 2,
                    "end" => 0,
                    _ => 1,
                };
            }
            ("size", Some(size)) => cue.set_value(Property::Width, cue.start, size),
            ("align", _) => {
                h = match value {
                    "start" | "left" => 0,
                    "end" | "right" => 2,
                    _ => 1,
                }
            }
            _ => note(warnings, "Some WebVTT cue placement settings were omitted"),
        }
    }
    if positioned || h != 1 {
        cue.layout.alignment = 1 + 3 * v + h;
    }
}

pub(super) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", "\u{a0}")
        .replace("&lrm;", "\u{200e}")
        .replace("&rlm;", "\u{200f}")
        .replace("&amp;", "&")
}

const TAGS: [&str; 4] = ["b", "i", "u", "s"];
const FLAGS: [Emphasis; 4] = [
    Emphasis::Bold,
    Emphasis::Italic,
    Emphasis::Underline,
    Emphasis::Strike,
];

/// Authored word ranges, independent of style boundaries inside each word.
pub(super) fn word_ranges(cue: &Cue) -> impl Iterator<Item = (usize, usize, f64, f64)> + '_ {
    let length = cue.text.chars().count();
    let mut markers = cue
        .layout
        .formatting
        .iter()
        .flat_map(|b| {
            b.changes.iter().filter_map(move |change| match change {
                Change::Highlight { start, end, .. } => Some((b.character, Some((*start, *end)))),
                Change::Inherit(crate::model::document::Attribute::Highlight) => {
                    Some((b.character, None))
                }
                _ => None,
            })
        })
        .peekable();
    std::iter::from_fn(move || {
        loop {
            let (at, timing) = markers.next()?;
            if let Some((start, end)) = timing {
                return Some((at, markers.peek().map_or(length, |m| m.0), start, end));
            }
        }
    })
}

pub(super) fn apply_words(cue: &mut Cue, starts: &[(usize, f64)]) {
    let length = cue.text.chars().count();
    let mut highlighted = false;
    for (i, &(character, start)) in starts.iter().enumerate() {
        let (next, end) = starts
            .get(i + 1)
            .copied()
            .unwrap_or((length, cue.end - cue.start));
        if character >= next {
            continue;
        }
        let change = if end > start {
            highlighted = true;
            Change::Highlight {
                mode: Highlight::Sweep,
                start,
                end,
            }
        } else if std::mem::take(&mut highlighted) {
            Change::Inherit(crate::model::document::Attribute::Highlight)
        } else {
            continue;
        };
        cue.layout.formatting.push(FormatChange {
            character,
            changes: vec![change],
        });
    }
    cue.layout.formatting.sort_by_key(|b| b.character);
}

fn parse_markup(cue: &mut Cue, mut text: &str, web: bool, warnings: &mut Vec<&'static str>) {
    let mut open: [Vec<usize>; 4] = Default::default();
    let mut ranges = Vec::new();
    let mut words = Vec::new();
    let mut spans = Vec::new();
    let mut open_word = None;
    let mut clock = 0.;
    while let Some((before, rest)) = text.split_once('<') {
        cue.text.push_str(&unescape(before));
        let Some((tag, after)) = rest.split_once('>') else {
            cue.text.push('<');
            text = rest;
            break;
        };
        let lower = tag.to_ascii_lowercase();
        let name = lower.trim_start_matches('/');
        if let Some(i) = TAGS.iter().position(|t| *t == name) {
            if tag.starts_with('/') {
                if let Some(from) = open[i].pop() {
                    ranges.push((i, from..cue.text.len()));
                }
            } else {
                open[i].push(cue.text.len());
            }
        } else if matches!(name, "br" | "br/" | "br /") {
            cue.text.push('\n');
        } else if web && tag.starts_with("v ") {
            cue.layout.actor = unescape(&tag[2..]);
        } else if web && tag == "c.karaoke" {
            open_word = Some((cue.text.chars().count(), clock));
        } else if web
            && tag == "/c"
            && let Some((from, start)) = open_word.take()
        {
            spans.push((from, cue.text.chars().count(), start));
        } else if web && tag == "/v" {
        } else if web
            && tag.contains(':')
            && let Some(at) = parse_time(tag)
        {
            let t = cue.local(at);
            clock = t;
            let at = cue.text.chars().count();
            if t > 0. && at > 0 && words.is_empty() {
                words.push((0, 0.));
            }
            if words.last().is_none_or(|&(p, v)| p < at && v < t) {
                words.push((at, t));
            }
        } else if web || name.starts_with("font ") || name == "font" {
            note(warnings, "Some text markup was omitted");
        } else {
            cue.text.push('<');
            text = rest;
            continue;
        }
        text = after;
    }
    cue.text.push_str(&unescape(text));
    for (i, stack) in open.iter().enumerate() {
        for &at in stack {
            ranges.push((i, at..cue.text.len()));
        }
    }
    for (i, range) in ranges {
        if range == (0..cue.text.len()) {
            match i {
                0 => cue.bold = true,
                1 => cue.italic = true,
                2 => cue.underline = true,
                _ => cue.strike = true,
            }
        } else if !range.is_empty() {
            FLAGS[i].set(cue, range, true);
        }
    }
    if !spans.is_empty() {
        let times = std::mem::take(&mut words);
        let length = cue.text.chars().count();
        let mut spans = spans.into_iter().peekable();
        while let Some((start, end, from)) = spans.next() {
            let to = times
                .iter()
                .find(|&&(at, t)| at >= end && t > from)
                .map_or(cue.end - cue.start, |x| x.1);
            if start < end && to > from {
                words.push((start, from));
                words.push((end, to));
                let until = spans.peek().map_or(length, |x| x.0);
                if until > end {
                    words.push((until, to));
                }
            }
        }
    }
    apply_words(cue, &words);
}

/// Group only at authored boundaries, keeping offsets on Unicode characters.
pub(super) fn runs<'a>(
    project: &'a Project,
    cue: &'a Cue,
) -> impl Iterator<Item = (&'a str, Run<'a>, Option<(f64, f64)>)> {
    let mut points = std::collections::BTreeMap::from([(0, None)]);
    let mut chars = cue.text.char_indices().enumerate().peekable();
    for block in &cue.layout.formatting {
        while chars.peek().is_some_and(|(i, _)| *i < block.character) {
            chars.next();
        }
        let Some(&(_, (at, _))) = chars.peek() else {
            break;
        };
        let entry = points.entry(at).or_default();
        for change in &block.changes {
            if let Change::Highlight { start, end, .. } = change {
                *entry = Some((*start, *end));
            }
        }
    }
    let mut iter = points.into_iter().peekable();
    std::iter::from_fn(move || {
        let (start, timing) = iter.next()?;
        let end = iter.peek().map_or(cue.text.len(), |e| e.0);
        Some((
            &cue.text[start..end],
            Run::at(cue, start, &project.styles),
            timing,
        ))
    })
}

fn markup(project: &Project, cue: &Cue, web: bool, warnings: &mut Vec<&'static str>) -> String {
    let mut text = String::new();
    let voice = web && !cue.layout.actor.is_empty();
    if voice {
        let _ = write!(
            text,
            "<v {}>",
            escape(&cue.layout.actor.replace(['\r', '\n'], " "))
        );
    }
    let mut open = Vec::new();
    let mut last_time = (cue.start * 1000.).round();
    let mut words = word_ranges(cue).peekable();
    let mut active = None;
    let mut character = 0;
    for (part, run, timing) in runs(project, cue) {
        let enabled: Vec<_> = FLAGS
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                if !f.active(run) {
                    return None;
                }
                if web && i == 3 {
                    note(warnings, "WebVTT omits strikethrough");
                    return None;
                }
                Some(TAGS[i])
            })
            .collect();
        let boundary = web && (timing.is_some() || active.is_some_and(|(to, _)| to == character));
        let common = open
            .iter()
            .zip(&enabled)
            .take_while(|(a, b)| !boundary && a == b)
            .count();
        for tag in open.drain(common..).rev() {
            let _ = write!(text, "</{tag}>");
        }
        let mut timestamp = |time: f64, text: &mut String| {
            let time = cue.start + time;
            let ms = (time * 1000.).round();
            if ms > last_time && ms < (cue.end * 1000.).round() {
                let _ = write!(text, "<{}>", timecode(time, '.', 3));
                last_time = ms;
            }
        };
        if boundary {
            if let Some((_, end)) = active.take() {
                text.push_str("</c>");
                timestamp(end, &mut text);
            }
            if timing.is_some()
                && let Some((_, to, start, end)) = words.next()
            {
                timestamp(start, &mut text);
                text.push_str("<c.karaoke>");
                active = Some((to, end));
            }
        }
        character += part.chars().count();
        for &tag in &enabled[common..] {
            let _ = write!(text, "<{tag}>");
            open.push(tag);
        }
        text.push_str(&escape(part));
    }
    for tag in open.iter().rev() {
        let _ = write!(text, "</{tag}>");
    }
    if let Some((_, end)) = active {
        text.push_str("</c>");
        let time = cue.start + end;
        let ms = (time * 1000.).round();
        if ms > last_time && ms < (cue.end * 1000.).round() {
            let _ = write!(text, "<{}>", timecode(time, '.', 3));
        }
    }
    if voice {
        text.push_str("</v>");
    }
    text.split('\n')
        .map(|line| if line.is_empty() { "\u{a0}" } else { line })
        .collect::<Vec<_>>()
        .join("\n")
}

fn placement(cue: &Cue, out: &mut String, warnings: &mut Vec<&'static str>) {
    let alignment = cue.layout.alignment - 1;
    let horizontal = (alignment % 3) as usize;
    let vertical = (alignment / 3) as usize;
    let [mut x, mut y, width] =
        [Property::X, Property::Y, Property::Width].map(|p| cue.sample(p, cue.start));
    if !(0.0..=1.).contains(&x) || !(0.0..=1.).contains(&y) {
        note(
            warnings,
            "Off-screen WebVTT positions were fitted inside the viewport",
        );
        if !(0.0..=1.).contains(&x) {
            let anchor = horizontal as f64 / 2.;
            x = x.clamp(width * anchor, 1. - width * (1. - anchor));
        }
        y = y.clamp(0., 1.);
    }

    let _ = write!(
        out,
        " line:{:.3}%,{} position:{:.3}%,{} size:{:.3}% align:{}",
        y * 100.,
        ["end", "center", "start"][vertical],
        x * 100.,
        ["line-left", "center", "line-right"][horizontal],
        width * 100.,
        ["start", "center", "end"][horizontal]
    );
}

pub(super) fn has_text(cue: &Cue, warnings: &mut Vec<&'static str>) -> bool {
    if cue.shape.is_some()
        || cue
            .layout
            .formatting
            .iter()
            .flat_map(|b| &b.changes)
            .any(|c| matches!(c, Change::Graphic(_)))
    {
        note(warnings, "The target format omits vector drawings");
    }
    !cue.text.is_empty()
}

pub(super) fn record(
    report: &mut Option<&mut super::Report>,
    warnings: &mut Vec<&'static str>,
    cue: &Cue,
    written: bool,
    issues: &mut Vec<&'static str>,
) {
    if let Some(r) = report {
        r.groups.push((cue.id, usize::from(written)));
    }
    for issue in issues.drain(..) {
        if let Some(r) = report {
            r.issue(cue.id, issue);
        }
        note(warnings, issue);
    }
}

fn render_row(project: &Project, cue: &Cue, web: bool, warnings: &mut Vec<&'static str>) -> String {
    if cue.has_karaoke() {
        note(
            warnings,
            if web {
                "WebVTT stores word timestamps and text ranges. Players may omit highlighting or gaps"
            } else {
                "SubRip omits word timing"
            },
        );
    }
    if cue.layer != 0
        || !cue.font.is_empty()
        || (!web && !cue.layout.actor.is_empty())
        || cue
            .layout
            .formatting
            .iter()
            .flat_map(|b| &b.changes)
            .any(|c| {
                !matches!(
                    c,
                    Change::FontWeight(_)
                        | Change::Italic(_)
                        | Change::Underline(_)
                        | Change::Strikethrough(_)
                        | Change::Highlight { .. }
                        | Change::Inherit(_)
                )
            })
        || cue.tracks.iter().any(|(&p, t)| {
            !t.keys.is_empty()
                || ((!web || !matches!(p, Property::X | Property::Y | Property::Width))
                    && t.value != p.default_value())
        })
    {
        note(
            warnings,
            "The target format omits some styling, placement or animation",
        );
    }
    let sep = if web { '.' } else { ',' };
    let end = cue.end.max(((cue.start * 1000.).round() + 1.) / 1000.);
    let mut row = format!(
        "{} --> {}",
        timecode(cue.start, sep, 3),
        timecode(end, sep, 3)
    );
    if web
        && (cue.layout.alignment != 5
            || [Property::X, Property::Y, Property::Width]
                .iter()
                .any(|p| cue.tracks.contains_key(p)))
    {
        placement(cue, &mut row, warnings);
    }
    row.push('\n');
    row.push_str(&markup(project, cue, web, warnings));

    row
}

pub(super) fn write(
    project: &Project,
    format: Format,
    out: &mut impl Write,
    mut report: Option<&mut super::Report>,
) -> Result<Vec<&'static str>> {
    let (project, mut warnings) = super::native::project(project);
    let web = format == Format::Vtt;
    if web {
        writeln!(out, "WEBVTT\n")?;
    }
    if project.media.is_some() {
        note(
            &mut warnings,
            "The media reference is only stored in the project format",
        );
    }
    let mut seen = HashSet::new();
    let mut issues = Vec::new();
    for cue in project.sorted() {
        let mut row_written = false;
        if has_text(cue, &mut issues) {
            let row = render_row(&project, cue, web, &mut issues);
            if seen.contains(&row) {
                note(
                    &mut issues,
                    "Identical text cues with the same timing and placement were combined",
                );
            } else {
                if !web {
                    writeln!(out, "{}", seen.len() + 1)?;
                }
                writeln!(out, "{row}\n")?;
                seen.insert(row);
                row_written = true;
            }
        }
        record(&mut report, &mut warnings, cue, row_written, &mut issues);
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn styled_unicode_text_keeps_empty_lines_and_spaces() -> Result<()> {
        for format in [Format::Srt, Format::Vtt] {
            let mut project = Project::default();
            let text = "  Привет\n\n\nOne & two <3  ";
            project.add(1., 3., text);
            let cue = &mut project.cues[0];
            cue.underline = true;
            Emphasis::Italic.set(cue, 2..14, true);
            cue.layout.alignment = 7;
            cue.set_value(Property::X, 1., 1.5);
            let mut copy = cue.clone();
            copy.id = 2;
            project.cues.push(copy);
            let mut out = Vec::new();
            let warnings = write(&project, format, &mut out, None)?;
            assert!(warnings.iter().any(|w| w.contains("combined")));
            let (data, _) = read(format, std::str::from_utf8(&out)?)?;
            assert_eq!(data.cues.len(), 1);
            let cue = &data.cues[0];
            assert_eq!(cue.text, text);
            assert!(Emphasis::Italic.active(Run::at(cue, 2, &data.styles)));
            assert!(!Emphasis::Italic.active(Run::at(cue, 0, &data.styles)));
            assert!(Emphasis::Underline.active(Run::at(cue, 0, &data.styles)));
            if format == Format::Vtt {
                assert_eq!(cue.layout.alignment, 7);
                assert!(cue.sample(Property::X, 1.) <= 1.);
            }
        }
        Ok(())
    }
}
