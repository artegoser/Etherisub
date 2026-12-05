mod ass;
mod ass_fonts;
mod ass_markup;
pub(crate) use ass::automatic_placement;
pub(crate) mod ass_drawing;
pub(crate) mod ass_inline;
mod ether;
mod eths;
mod native;

use std::fs;
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::model::{AssLine, Project, parse_time, timecode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Project,
    Eths,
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
            Some("eths") => Ok(Self::Eths),
            Some("srt") => Ok(Self::Srt),
            Some("vtt") => Ok(Self::Vtt),
            Some("ass" | "ssa") => Ok(Self::Ass),
            _ => bail!("Use .ether, .eths, .srt, .vtt, or .ass"),
        }
    }
}

pub fn write_preview(project: &Project, out: &mut impl Write) -> Result<()> {
    ass::encode(project, out, true)?;
    Ok(())
}

pub(crate) fn cue_effect(cue: &crate::model::Cue) -> String {
    cue.layout
        .motion
        .as_ref()
        .map_or_else(|| cue.layout.effect.clone(), ass_markup::effect)
}

pub(crate) fn set_cue_effect(cue: &mut crate::model::Cue, effect: &str) {
    cue.layout.motion = if cue.ass_event.is_some() {
        None
    } else {
        ass_markup::motion(effect)
    };
    if cue.layout.motion.is_some() {
        cue.layout.effect.clear();
    } else {
        cue.layout.effect = effect.to_owned();
    }
}

pub(crate) struct AssSource {
    pub text: String,
    groups: Vec<(u64, usize)>,
}

pub(crate) fn ass_source(project: &Project) -> Result<AssSource> {
    let mut buffer = Vec::new();
    let mut groups = Vec::new();
    ass::encode_mapped(project, &mut buffer, false, Some(&mut groups))?;
    Ok(AssSource {
        text: String::from_utf8(buffer)?,
        groups,
    })
}

impl AssSource {
    pub(crate) fn apply(
        &self,
        source: &str,
        previous: &Project,
    ) -> Result<(Project, Vec<&'static str>)> {
        use std::collections::HashMap;
        use std::sync::Arc;

        ensure!(
            source
                .lines()
                .any(|line| matches!(line.trim(), "[Script Info]" | "[Events]")),
            "ASS source needs a Script Info or Events section"
        );
        let (mut project, warnings) = decode(Format::Ass, source)?;
        project.speakers.clone_from(&previous.speakers);
        project.styles.clone_from(&previous.styles);
        let before = decode(Format::Ass, &self.text)?.0;
        let event_line = |cue: &crate::model::Cue| {
            cue.ass_event
                .as_ref()
                .map_or_else(String::new, |event| event.line.clone())
        };
        let before: Vec<_> = before.cues.iter().map(event_line).collect();
        let after: Vec<_> = project.cues.iter().map(event_line).collect();
        let mut positions = HashMap::<_, Vec<usize>>::new();
        for (index, line) in after.iter().enumerate() {
            positions.entry(line).or_default().push(index);
        }
        let mut old = 0;
        let mut occupied = vec![false; after.len()];
        let mut retained = HashMap::new();
        let originals: HashMap<_, _> = previous.cues.iter().map(|cue| (cue.id, cue)).collect();
        for &(id, count) in &self.groups {
            let Some(rows) = before.get(old..old + count) else {
                anyhow::bail!("Could not match ASS source cue boundaries");
            };
            old += count;
            let Some(first) = rows.first() else { continue };
            if let Some(start) =
                positions
                    .get(first)
                    .into_iter()
                    .flatten()
                    .copied()
                    .find(|&start| {
                        after.get(start..start + count) == Some(rows)
                            && occupied[start..start + count].iter().all(|used| !used)
                    })
            {
                occupied[start..start + count].fill(true);
                retained.insert(start, (id, count));
            }
        }
        let mut next = previous
            .cues
            .iter()
            .map(|cue| cue.id)
            .max()
            .unwrap_or_default();
        let mut ids = HashMap::new();
        let mut original_index = 0;
        let mut parsed = std::mem::take(&mut project.cues).into_iter().peekable();
        while let Some(mut cue) = parsed.next() {
            let first_id = cue.id;
            if let Some(&(id, count)) = retained.get(&original_index) {
                let original = originals[&id];
                if count > 1 {
                    cue = original.clone();
                    for _ in 1..count {
                        parsed.next();
                    }
                } else if cue.render_layer() == original.render_layer() {
                    cue.layer = original.layer;
                    cue.source_layer = original.source_layer;
                }
                cue.id = id;
                cue.style.clone_from(&original.style);
                original_index += count;
            } else {
                next = next.checked_add(1).context("No more available cue IDs")?;
                cue.id = next;
                original_index += 1;
            }
            ids.insert(first_id, cue.id);
            project.cues.push(cue);
        }
        if let Some(document) = &mut project.ass {
            Arc::make_mut(document).lines.retain_mut(|line| match line {
                AssLine::Dialogue(id) => {
                    if let Some(&next) = ids.get(id) {
                        *id = next;
                        true
                    } else {
                        false
                    }
                }
                AssLine::Source(_) => true,
            });
        }
        project.validate()?;
        Ok((project, warnings))
    }
}

fn is_project_json(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

pub(crate) fn serialize_project<S: serde::Serializer>(
    project: &Project,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(native::project(project).0.as_ref(), serializer)
}

pub fn read(path: &Path) -> Result<(Project, Vec<&'static str>)> {
    let format = Format::from_path(path)?;
    let bytes = fs::read(path).with_context(|| format!("Read {}", path.display()))?;
    if is_project_json(path) {
        let project: Project = serde_json::from_slice(&bytes).context("Decode JSON project")?;
        project.validate()?;
        return Ok((project, Vec::new()));
    }
    decode_bytes(format, &bytes).with_context(|| format!("Parse {}", path.display()))
}

fn decode_bytes(format: Format, bytes: &[u8]) -> Result<(Project, Vec<&'static str>)> {
    match format {
        Format::Project => Ok((ether::read(bytes)?, Vec::new())),
        Format::Eths => Ok((eths::read(bytes)?, Vec::new())),
        _ => decode(format, std::str::from_utf8(bytes)?),
    }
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
        warnings = if is_project_json(path) {
            project.validate()?;
            let (project, warnings) = native::project(project);
            serde_json::to_writer_pretty(&mut out, project.as_ref())?;
            writeln!(out)?;
            warnings
        } else {
            encode(project, format, &mut out)?
        };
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
        Format::Project | Format::Eths => bail!("Use the native file reader"),
        Format::Ass => ass::decode(&text.replace('\r', ""))?,
        Format::Srt | Format::Vtt => read_timed_text(format, text)?,
    };
    project.validate()?;
    Ok((project, warnings))
}

pub(crate) fn encode(
    project: &Project,
    format: Format,
    out: &mut impl Write,
) -> Result<Vec<&'static str>> {
    project.validate()?;
    match format {
        Format::Project => ether::write(project, out),
        Format::Eths => eths::write(project, out),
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
    let mut index = 0;
    for cue in project.sorted() {
        let plain = ass_drawing::without_drawings(cue);
        if cue.shape.is_some() || plain != cue.text {
            note(&mut warnings, "The target format omits vector drawings");
            if plain.trim().is_empty() {
                continue;
            }
        }
        if !cue.layout.ass_overrides.is_empty()
            || !cue.layout.formatting.is_empty()
            || cue.layout.motion.is_some()
        {
            note(
                &mut warnings,
                "The target format omits ASS inline overrides",
            );
        }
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
            index += 1;
            writeln!(out, "{index}")?;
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
        let escaped = plain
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

pub(crate) fn note(warnings: &mut Vec<&'static str>, warning: &'static str) {
    if !warnings.contains(&warning) {
        warnings.push(warning);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Property, Value};

    #[test]
    fn imported_render_resources_use_native_project_fields() {
        let input = concat!(
            "[Script Info]\nScriptType: v4.00+\nTitle: Preserve me\n",
            "PlayResX: 640\nPlayResY: 360\nYCbCr Matrix: TV.709\n",
            "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            "Comment: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Comment\n",
            "Dialogue: 1,0:00:00.00,0:00:05.00,Default,Speaker,15,12,10,,",
            "{\\t(0,200,\\clip(m 1 1 l 2 2 3 2)\\frz20)\\fad(100,300)\\kt25}A\\n{\\fs22\\kf12}B\n",
            "[Fonts]\nfontname: sample.ttf\nABCD\n[Custom Section]\nData: value\n"
        );
        let (source, _) = decode(Format::Ass, input).unwrap();
        let mut native = Vec::new();
        encode(&source, Format::Project, &mut native).unwrap();
        let (reopened, _) = decode_bytes(Format::Project, &native).unwrap();
        assert_eq!(reopened.rendering.title, "Preserve me");
        assert_eq!(reopened.rendering.fonts[0].name, "sample.ttf");
        assert_eq!(
            reopened.rendering.color_matrix,
            Some(crate::model::formatting::ColorMatrix::Bt709Limited)
        );
        assert!(reopened.ass.is_none());
        assert!(reopened.cues[0].layout.ass_overrides.is_empty());
        assert_eq!(
            reopened.cues[0]
                .layout
                .soft_breaks
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [1]
        );
        let mut styled = reopened;
        ass_inline::Emphasis::Bold.toggle(&mut styled.cues[0], 0..1);
        assert!(ass_inline::Emphasis::Bold.active(&styled.cues[0], 0));
        assert!(!ass_inline::Emphasis::Bold.active(&styled.cues[0], 2));
        let exported = ass_source(&styled).unwrap().text;
        assert!(exported.contains("YCbCr Matrix: TV.709"));
        assert!(exported.contains(r"{\b1}A{\b0}\n{\fs22\kf12}B"));
        assert!(!exported.contains("[Custom Section]"));
    }

    #[test]
    fn both_formats_store_the_same_native_cues_without_source_records() -> Result<()> {
        let input = concat!(
            "[Script Info]\nPlayResX: 640\nPlayResY: 360\n[Events]\n",
            "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            "Dialogue: 0,0:00:01.00,0:00:03.00,Default,Speaker,12,16,24,,",
            "{\\an7\\move(70,80,170,80)\\fs28\\fad(100,300)}Obsolete caption\\n",
            "{\\i1}second\\hline\n",
        );
        let (mut project, _) = decode(Format::Ass, input)?;
        let cue = &mut project.cues[0];
        cue.replace_text("Edited caption\nsecond\u{a0}line");
        cue.set_value(Property::X, 2.0, 0.6, true);
        cue.set_value(Property::Size, 1.0, 35.0, false);
        cue.bold = true;
        let mut binary = Vec::new();
        encode(&project, Format::Project, &mut binary)?;
        let mut subtitles = Vec::new();
        encode(&project, Format::Eths, &mut subtitles)?;
        for bytes in [&binary, &subtitles] {
            for old in [
                b"ass_event".as_slice(),
                b"ass_overrides",
                b"ass_style",
                b"Obsolete caption",
                b"Dialogue: ",
                b"[Events]",
            ] {
                assert!(!bytes.windows(old.len()).any(|window| window == old));
            }
        }
        let (reopened, _) = decode_bytes(Format::Project, &binary)?;
        let (standalone, _) = decode_bytes(Format::Eths, &subtitles)?;
        assert_eq!(reopened.cues, standalone.cues);
        assert_eq!(reopened.cues[0].text, project.cues[0].text);
        assert_eq!(
            reopened.cues[0].tracks.get(&Property::X),
            project.cues[0].tracks.get(&Property::X)
        );
        assert_eq!(reopened.cues[0].sample(Property::Size, 1.0), 35.0);
        assert!(ass_source(&reopened)?.text.contains(r"{\i1}second\hline"));
        Ok(())
    }

    #[test]
    fn imported_hex_opacity_keeps_its_value_without_the_optional_marker() -> Result<()> {
        let (project, _) = decode(
            Format::Ass,
            "[Events]\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,{\\alpha&50&}Text\n",
        )?;
        let mut encoded = Vec::new();
        encode(&project, Format::Project, &mut encoded)?;
        let (project, _) = decode_bytes(Format::Project, &encoded)?;
        assert_eq!(
            project.cues[0].sample(Property::Opacity, 0.0),
            1.0 - 80.0 / 255.0
        );
        Ok(())
    }

    #[test]
    fn editing_ass_metadata_keeps_unmodified_sampled_native_tracks() {
        let mut project = Project::default();
        let id = project.add(1.0, 3.0, "Animated");
        let track = project.cues[0].track_mut(Property::X);
        track.set_key(0.0, Value::Scalar(0.2));
        track.set_key(2.0, Value::Scalar(0.8));
        let source = ass_source(&project).unwrap();
        let changed = source
            .text
            .replace("WrapStyle: 1", "WrapStyle: 1\nTitle: Changed");
        let (restored, _) = source.apply(&changed, &project).unwrap();
        assert_eq!(restored.cues, project.cues);
        assert_eq!(restored.cues[0].id, id);
        assert!(
            ass_source(&restored)
                .unwrap()
                .text
                .contains("Title: Changed")
        );
    }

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
            std::str::from_utf8(&exported)
                .unwrap()
                .contains("Dialogue: 0,00:00:01.01,00:00:02.30,")
        );

        let mut imported = decode(Format::Ass, std::str::from_utf8(&exported).unwrap())
            .unwrap()
            .0;
        imported.cues[0].start = 1.006;
        imported.cues[0].end = 2.304;
        let mut preview = Vec::new();
        write_preview(&imported, &mut preview).unwrap();
        assert!(String::from_utf8(preview).unwrap().lines().any(|line| {
            line.starts_with("Dialogue:") && line.contains(",00:00:01.00,00:00:02.31,")
        }));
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
        project.playhead = Some(2.375);
        project.add(0.0, 4.0, "Hello");
        let track = project.cues[0].track_mut(Property::X);
        track.set_key(0.0, Value::Scalar(0.25));
        track.set_key(3.0, Value::Scalar(0.8));
        track.keys[0].curve.set_handle(false, [0.6, 0.0]);
        let mut bytes = Vec::new();
        encode(&project, Format::Project, &mut bytes).unwrap();
        assert_eq!(decode_bytes(Format::Project, &bytes).unwrap().0, project);
        assert!(
            !encode(&project, Format::Srt, &mut Vec::new())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn native_project_and_json_keep_the_media_reference() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("native.ether");
        let json_path = path.with_extension("json");
        let mut project = Project {
            media: Some("video.mkv".into()),
            ..Project::default()
        };
        project.add(1.0, 3.0, "旧");
        write(&project, &json_path)?;
        let json = fs::read(&json_path)?;
        assert_eq!(serde_json::from_slice::<Project>(&json)?, project);

        assert_eq!(read(&json_path)?.0, project);
        fs::write(&path, &json)?;
        assert!(read(&path).is_err());
        write(&project, &path)?;
        let mut bytes = fs::read(&path)?;
        assert!(bytes.starts_with(b"ETHP\x01\x00"));
        assert_eq!(read(&path)?.0, project);
        let mut obsolete = bytes.clone();
        obsolete[..4].copy_from_slice(b"ETHR");
        assert!(decode_bytes(Format::Project, &obsolete).is_err());
        bytes.push(0);
        assert!(decode_bytes(Format::Project, &bytes).is_err());
        bytes[4] = 2;
        assert!(
            decode_bytes(Format::Project, &bytes)
                .unwrap_err()
                .to_string()
                .contains("format version 2")
        );
        Ok(())
    }
}
