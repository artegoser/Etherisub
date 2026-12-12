pub(crate) mod ass;
pub(crate) use ass::automatic_placement;
mod ether;
mod eths;
mod native;

use std::fs;
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::formats::ass::source::AssLine;
use crate::model::{Project, parse_time, timecode};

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

pub(crate) fn for_video_canvas(
    project: &Project,
    size: [u32; 2],
) -> (std::borrow::Cow<'_, Project>, Vec<&'static str>) {
    if project.canvas_from_video && project.canvas_size() == size {
        return (std::borrow::Cow::Borrowed(project), Vec::new());
    }
    let (project, warnings) = native::project(project);
    let mut project = project.into_owned();
    project.fit_video_canvas(size);
    (std::borrow::Cow::Owned(project), warnings)
}

pub(crate) fn for_editing(
    project: Project,
    mut warnings: Vec<&'static str>,
) -> (Project, Vec<&'static str>) {
    let (native, additional) = native::project(&project);
    for warning in additional {
        note(&mut warnings, warning);
    }
    let mut project = match native {
        std::borrow::Cow::Owned(project) => project,
        std::borrow::Cow::Borrowed(_) => project,
    };
    if project
        .rendering
        .fonts
        .iter()
        .any(|font| font.families.is_empty())
    {
        let fonts = &mut std::sync::Arc::make_mut(&mut project.rendering).fonts;
        for font in std::sync::Arc::make_mut(fonts) {
            if font.families.is_empty() {
                font.read_families();
            }
        }
    }
    (project, warnings)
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
                if count > 1
                    || (original.ass_event.is_none()
                        && original.tracks.values().any(|track| track.keys.len() > 1))
                {
                    cue = original.clone();
                    for _ in 1..count {
                        parsed.next();
                    }
                } else if cue.render_layer() == original.render_layer() {
                    cue.layer = original.layer;
                    cue.compositing_order = original.compositing_order;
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
    let (project, _) = native::project(project);
    serde::Serialize::serialize(project.with_storage_canvas().as_ref(), serializer)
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
            project.validate()?;
            serde_json::to_writer_pretty(&mut out, project.with_storage_canvas().as_ref())?;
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
                        cue.set_value(Property::X, start, value)
                    }
                    ("line", Some(value), "" | "center") => {
                        cue.set_value(Property::Y, start, value)
                    }
                    ("size", Some(value), "") => cue.set_value(Property::Width, start, value),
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
        let plain = ass::drawing::without_drawings(cue);
        if cue.shape.is_some() || plain != cue.text {
            note(&mut warnings, "The target format omits vector drawings");
            if plain.trim().is_empty() {
                continue;
            }
        }
        if !cue.layout.ass_overrides.is_empty()
            || !cue.layout.formatting.is_empty()
            || !cue.layout.effect.is_empty()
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
    use std::sync::Arc;

    use super::*;
    use crate::model::{Property, Value};

    #[test]
    fn fitting_ass_to_video_keeps_rendered_text_and_drawing_positions() -> Result<()> {
        let Ok(mut renderer) = crate::libass::Renderer::new(&[]) else {
            return Ok(());
        };
        let input = concat!(
            "[Script Info]\nScriptType: v4.00+\nPlayResX: 320\nPlayResY: 240\n",
            "ScaledBorderAndShadow: yes\n",
            "[V4+ Styles]\n",
            "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n",
            "Style: Alternate,DejaVu Sans,24,&HFFFFFF,&HFFFFFF,&H000000,&H000000,0,0,0,0,100,100,1,0,1,2,1,5,0,0,0,1\n",
            "[Events]\n",
            "Dialogue: 0,0:00:00.00,0:00:03.00,Default,,10,20,12,,",
            "{\\an5\\pos(160,150)\\fs24\\bord2\\xshad3\\yshad2\\fsp2}Cap{\\rAlternate}tion\n",
            "Dialogue: 1,0:00:00.00,0:00:03.00,Default,,0,0,0,,",
            "{\\an7\\pos(20,30)\\bord0\\clip(10,25,70,100)\\p1}m 0 0 l 60 0 60 45 0 45{\\p0}\n",
        );
        let (source, warnings) = decode(Format::Ass, input)?;
        let (mut project, _) = for_editing(source, warnings);
        let size = (640, 360);
        renderer.render(&project, 1.0, size)?;
        let alpha = |overlay: &crate::libass::Overlay| {
            let mut canvas = vec![0; (size.0 * size.1) as usize];
            for (row, pixels) in overlay
                .bgra
                .chunks_exact(overlay.width as usize * 4)
                .enumerate()
            {
                let start = ((overlay.y as usize + row) * size.0 as usize) + overlay.x as usize;
                for (column, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                    canvas[start + column] = pixel[3];
                }
            }
            canvas
        };
        let before = renderer.overlay().unwrap();
        let expected = (before.ink_bands.clone(), alpha(before));
        project.fit_video_canvas([size.0, size.1]);
        renderer.render(&project, 1.0, size)?;
        let after = renderer.overlay().unwrap();
        assert_eq!(after.ink_bands, expected.0);
        let difference: usize = alpha(after)
            .into_iter()
            .zip(&expected.1)
            .map(|(after, before)| usize::from(after.abs_diff(*before)))
            .sum();
        let coverage: usize = expected.1.into_iter().map(usize::from).sum();
        // ASS rounds clipping coordinates to whole pixels.
        assert!(difference * 50 < coverage, "{difference} / {coverage}");
        Ok(())
    }

    #[test]
    fn video_linked_projects_persist_without_canvas_sizes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut project = Project {
            media: Some("video.mkv".into()),
            ..Project::default()
        };
        project.add(1.0, 3.0, "Caption");
        project.fit_video_canvas([2560, 1440]);
        assert_eq!(project.cues[0].sample(Property::Size, 1.0), 72.0);
        for extension in ["ether", "json"] {
            let path = directory.path().join(format!("project.{extension}"));
            write(&project, &path)?;
            let bytes = fs::read(&path)?;
            assert!(!bytes.windows(5).any(|window| window == b"width"));
            assert!(!bytes.windows(6).any(|window| window == b"height"));
            let (mut reopened, _) = read(&path)?;
            assert_eq!(reopened.canvas_size(), crate::model::DEFAULT_CANVAS);
            assert_eq!(reopened.media, project.media);
            reopened.fit_video_canvas([2560, 1440]);
            assert_eq!(reopened, project);
        }
        let ass = ass_source(&project)?.text;
        assert!(ass.contains("PlayResX: 2560\nPlayResY: 1440"));
        assert!(ass.contains("LayoutResX: 2560\nLayoutResY: 1440"));
        // Embedded extraction discards the media path before exporting the track.
        project.media = None;
        let mut track = Vec::new();
        encode(&project, Format::Eths, &mut track)?;
        let (mut track, _) = decode_bytes(Format::Eths, &track)?;
        assert_eq!(track.canvas_size(), crate::model::DEFAULT_CANVAS);
        assert_eq!(track.cues[0].sample(Property::Size, 1.0), 54.0);
        track.fit_video_canvas([1280, 720]);
        assert_eq!(track.cues[0].sample(Property::Size, 1.0), 36.0);
        Ok(())
    }

    #[test]
    fn ass_import_keeps_default_wrapping_editable() -> Result<()> {
        let input = concat!(
            "[Script Info]\nScriptType: v4.00+\n",
            "[Events]\n",
            "Dialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,Inherited\n",
            "Dialogue: 0,0:00:02.00,0:00:04.00,Default,,0,0,0,,{\\q2}Manual\n",
        );
        let (source, warnings) = decode(Format::Ass, input)?;
        let (mut project, _) = for_editing(source, warnings);
        assert_eq!(project.rendering.wrapping, Some(0));
        assert!(project.cues[0].layout.wrap_from_project);
        assert!(!project.cues[1].layout.wrap_from_project);

        Arc::make_mut(&mut project.rendering).wrapping = Some(3);
        let wrapping = project.rendering.wrapping;
        assert_eq!(project.cues[0].wrapping(wrapping), 3);
        assert_eq!(project.cues[1].wrapping(wrapping), 2);
        let exported = ass_source(&project)?.text;
        assert!(exported.contains("WrapStyle: 3"));
        let mut cues = exported
            .lines()
            .filter(|line| line.starts_with("Dialogue:"));
        assert!(!cues.next().unwrap().contains(r"\q"));
        assert!(cues.next().unwrap().contains(r"\q2"));
        Ok(())
    }

    #[test]
    fn imported_fonts_soft_breaks_and_styles_survive_reopening() {
        let input = concat!(
            "[Script Info]\nScriptType: v4.00+\nTitle: Preserve me\n",
            "PlayResX: 640\nPlayResY: 360\nYCbCr Matrix: TV.709\n",
            "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            "Dialogue: 1,0:00:00.00,0:00:05.00,Default,Speaker,15,12,10,,",
            "{\\t(0,200,\\clip(m 1 1 l 2 2 3 2)\\frz20)\\fad(100,300)\\kt25}A\\n{\\fs22\\kf12}B\n",
            "[Fonts]\nfontname: sample.ttf\nABCD\n"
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
        use crate::model::inline::{Emphasis, Run};
        Emphasis::Bold.set(&mut styled.cues[0], 0..1, true);
        let at = |i| Run::at(&styled.cues[0], i, &styled.styles);
        assert!(Emphasis::Bold.active(at(0)));
        assert!(!Emphasis::Bold.active(at(2)));
        let exported = ass_source(&styled).unwrap().text;
        assert!(exported.contains("YCbCr Matrix: TV.709"));
        assert!(exported.contains(r"{\b1}A{\b0}\n{\fs22\kt25\kf12}B"));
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
    fn partial_karaoke_survives_ass_and_native_save() -> Result<()> {
        let (source, _) = ass::decode(
            "[Script Info]\n[Events]\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,One {\\kf100}two{\\kt0\\k0} three",
        )?;
        let mut bytes = Vec::new();
        encode(&source, Format::Project, &mut bytes)?;
        let reopened = ether::read(&bytes)?;
        let spans = serde_json::to_value(&reopened)?["cues"][0]["spans"].clone();
        assert_eq!(spans[0]["start"], 4);
        assert_eq!(spans[0]["end"], 7);
        assert_eq!(spans.as_array().unwrap().len(), 1);
        Ok(())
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
        let mut project = Project {
            playhead: Some(2.375),
            ..Default::default()
        };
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
