mod ass;

use std::fs;
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::model::{Project, parse_time, timecode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Project,
    Srt,
    Vtt,
    Ass,
}

impl Format {
    pub fn from_path(path: &Path) -> Result<Self> {
        match path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("ether" | "json") => Ok(Self::Project),
            Some("srt") => Ok(Self::Srt),
            Some("vtt") => Ok(Self::Vtt),
            Some("ass" | "ssa") => Ok(Self::Ass),
            _ => bail!("Use .ether, .srt, .vtt, or .ass"),
        }
    }
}

pub fn write_preview(project: &Project, out: &mut impl Write) -> Result<()> {
    ass::encode(project, out, true)?;
    Ok(())
}

pub fn read(path: &Path) -> Result<(Project, Vec<&'static str>)> {
    let content = fs::read_to_string(path).with_context(|| format!("Read {}", path.display()))?;
    decode(Format::from_path(path)?, &content).with_context(|| format!("Parse {}", path.display()))
}

pub fn write(project: &Project, path: &Path) -> Result<Vec<&'static str>> {
    let format = Format::from_path(path)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    let warnings;
    {
        let mut out = BufWriter::new(file.as_file_mut());
        warnings = encode(project, format, &mut out)?;
        out.flush()?;
    }
    file.as_file().sync_all()?;
    file.persist(path)
        .with_context(|| format!("Save {}", path.display()))?;
    Ok(warnings)
}

fn decode(format: Format, text: &str) -> Result<(Project, Vec<&'static str>)> {
    let text = text.trim_start_matches('\u{feff}');
    let (project, warnings) = match format {
        Format::Project => (serde_json::from_str(text)?, Vec::new()),
        Format::Ass => ass::decode(&text.replace('\r', ""))?,
        Format::Srt | Format::Vtt => read_timed_text(format, text)?,
    };
    project.validate()?;
    Ok((project, warnings))
}

fn encode(project: &Project, format: Format, out: &mut impl Write) -> Result<Vec<&'static str>> {
    project.validate()?;
    match format {
        Format::Project => {
            serde_json::to_writer_pretty(&mut *out, project)?;
            writeln!(out)?;
            Ok(Vec::new())
        }
        Format::Ass => ass::encode(project, out, false),
        Format::Srt | Format::Vtt => write_timed_text(project, format, out),
    }
}

fn read_timed_text(format: Format, text: &str) -> Result<(Project, Vec<&'static str>)> {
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
        while lines.peek().is_some_and(|line| !line.trim().is_empty()) {
            lines.next();
        }
    }
    while let Some(first) = lines.find(|line| !line.trim().is_empty()) {
        let block: Vec<_> = std::iter::once(first)
            .chain(lines.by_ref().take_while(|line| !line.trim().is_empty()))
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
        let (text, bold, italic, reduced) =
            parse_markup(&block[timing_index + 1..].join("\n"), web);
        let id = project.add(start, end, text);
        let cue = project.cues.last_mut().expect("inserted cue");
        debug_assert_eq!(cue.id, id);
        cue.bold = bold;
        cue.italic = italic;
        if reduced {
            note(
                &mut warnings,
                "Inline formatting was reduced to whole-cue bold and italic",
            );
        }
        if web {
            for field in fields {
                let (name, value) = field.split_once(':').unwrap_or_default();
                let (value, alignment) = value.split_once(',').unwrap_or((value, ""));
                let percent = value
                    .strip_suffix('%')
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|value| value.is_finite())
                    .map(|value| value / 100.0);
                use crate::model::Property;
                match (name, percent, alignment) {
                    ("position", Some(value), "" | "center") => {
                        cue.set_value(Property::X, start, value, false)
                    }
                    ("line", Some(value), "" | "center") => {
                        cue.set_value(Property::Y, start, value, false)
                    }
                    ("size", Some(value), "") => {
                        cue.set_value(Property::Width, start, value, false)
                    }
                    ("align", _, _) if value == "center" => {}
                    _ => note(
                        &mut warnings,
                        "Some WebVTT cue placement settings were omitted",
                    ),
                }
            }
        }
    }
    Ok((project, warnings))
}

fn parse_markup(text: &str, web: bool) -> (String, bool, bool, bool) {
    let mut remaining = text.trim();
    let mut bold = false;
    let mut italic = false;
    loop {
        if let Some(inner) = remaining
            .strip_prefix("<b>")
            .and_then(|s| s.strip_suffix("</b>"))
        {
            bold = true;
            remaining = inner;
        } else if let Some(inner) = remaining
            .strip_prefix("<i>")
            .and_then(|s| s.strip_suffix("</i>"))
        {
            italic = true;
            remaining = inner;
        } else {
            break;
        }
    }
    let mut clean = String::new();
    let mut reduced = false;
    while let Some(index) = remaining.find('<') {
        clean.push_str(&remaining[..index]);
        remaining = &remaining[index..];
        if let Some(end) = remaining.find('>') {
            let token = remaining[1..end].trim_start_matches('/');
            if web
                || token.starts_with("font ")
                || matches!(token, "b" | "i" | "u" | "s" | "font" | "br" | "br/")
            {
                if matches!(token, "br" | "br/") {
                    clean.push('\n');
                } else {
                    reduced = true;
                }
                remaining = &remaining[end + 1..];
                continue;
            }
        }
        clean.push('<');
        remaining = &remaining[1..];
    }
    clean.push_str(remaining);
    (
        clean
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&nbsp;", "\u{a0}")
            .replace("&lrm;", "\u{200e}")
            .replace("&rlm;", "\u{200f}")
            .replace("&amp;", "&"),
        bold,
        italic,
        reduced,
    )
}

fn write_timed_text(
    project: &Project,
    format: Format,
    out: &mut impl Write,
) -> Result<Vec<&'static str>> {
    use crate::model::Property;
    let web = format == Format::Vtt;
    if web {
        writeln!(out, "WEBVTT\n")?;
    }
    let mut warnings = Vec::new();
    if project.media.is_some() {
        note(
            &mut warnings,
            "The media reference is only stored in the project format",
        );
    }
    for (index, cue) in project.sorted().into_iter().enumerate() {
        if cue.layer != 0
            || !cue.font.is_empty()
            || cue.tracks.iter().any(|(&property, track)| {
                !track.keys.is_empty()
                    || track.offset != 0.0
                    || ((!web || !matches!(property, Property::X | Property::Y | Property::Width))
                        && track.value != property.default_value())
            })
        {
            note(
                &mut warnings,
                "The target format omits some styling, placement or animation",
            );
        }
        let sep = if web { '.' } else { ',' };
        let end = cue.end.max(((cue.start * 1000.0).round() + 1.0) / 1000.0);
        if !web {
            writeln!(out, "{}", index + 1)?;
        }
        write!(
            out,
            "{} --> {}",
            timecode(cue.start, sep, 3),
            timecode(end, sep, 3)
        )?;
        if web
            && [Property::X, Property::Y, Property::Width]
                .into_iter()
                .any(|p| cue.tracks.contains_key(&p))
        {
            let at = cue.start;
            write!(
                out,
                " line:{:.3}%,center position:{:.3}%,center size:{:.3}%",
                cue.sample(Property::Y, at) * 100.0,
                cue.sample(Property::X, at) * 100.0,
                cue.sample(Property::Width, at) * 100.0
            )?;
        }
        let escaped = cue
            .text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let text = escaped
            .split('\n')
            .map(|line| {
                if line.trim().is_empty() {
                    "\u{a0}"
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let text = if cue.italic {
            format!("<i>{text}</i>")
        } else {
            text
        };
        let text = if cue.bold {
            format!("<b>{text}</b>")
        } else {
            text
        };
        writeln!(out, "\n{text}\n")?;
    }
    Ok(warnings)
}

pub(super) fn note(warnings: &mut Vec<&'static str>, warning: &'static str) {
    if !warnings.contains(&warning) {
        warnings.push(warning);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_keeps_the_first_and_last_millisecond_of_a_cue() {
        let mut project = Project::default();
        project.add(1.006, 2.304, "Hello");

        let mut preview = Vec::new();
        write_preview(&project, &mut preview).unwrap();
        assert!(
            String::from_utf8(preview)
                .unwrap()
                .contains("Dialogue: 0,00:00:01.00,00:00:02.31,")
        );

        let mut exported = Vec::new();
        encode(&project, Format::Ass, &mut exported).unwrap();
        assert!(
            String::from_utf8(exported)
                .unwrap()
                .contains("Dialogue: 0,00:00:01.01,00:00:02.30,")
        );
    }

    #[test]
    fn vtt_round_trip_preserves_text_timing_and_supported_placement() {
        let (project, _) = decode(Format::Vtt, "WEBVTT\n\nintro\n00:01.250 --> 00:03.500 position:25%,center\n<b>Hello &lt;world&gt;</b>\n").unwrap();
        let mut bytes = Vec::new();
        encode(&project, Format::Vtt, &mut bytes).unwrap();
        let (restored, _) = decode(Format::Vtt, std::str::from_utf8(&bytes).unwrap()).unwrap();
        assert_eq!(restored.cues[0].text, "Hello <world>");
        assert!(restored.cues[0].bold);
        assert_eq!(restored.cues[0].start, 1.25);
        assert_eq!(
            restored.cues[0].sample(crate::model::Property::X, 1.25),
            0.25
        );
    }

    #[test]
    fn project_round_trip_keeps_bezier_handles_and_reports_loss_in_srt() {
        use crate::model::{Property, Value};
        let mut project = Project::default();
        project.add(0.0, 4.0, "Hello");
        let track = project.cues[0].track_mut(Property::X);
        track.set_key(0.0, Value::Scalar(0.25));
        track.set_key(3.0, Value::Scalar(0.8));
        track.keys[0].curve.set_handle(false, [0.6, 0.0]);
        let mut bytes = Vec::new();
        encode(&project, Format::Project, &mut bytes).unwrap();
        assert_eq!(
            decode(Format::Project, std::str::from_utf8(&bytes).unwrap())
                .unwrap()
                .0,
            project
        );
        assert!(
            !encode(&project, Format::Srt, &mut Vec::new())
                .unwrap()
                .is_empty()
        );
    }
}
