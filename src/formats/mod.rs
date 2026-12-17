mod ass;
mod ether;
mod eths;
mod export;
pub(crate) use export::PreparedExport;
use export::Report;
mod lrc;
mod timed_text;
mod ttml;

use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::model::Project;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Project,
    Eths,
    Srt,
    Vtt,
    Lrc,
    Ttml,
    Ass,
    Ssa,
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
            Some("lrc") => Ok(Self::Lrc),
            Some("ttml" | "dfxp") => Ok(Self::Ttml),
            Some("ass") => Ok(Self::Ass),
            Some("ssa") => Ok(Self::Ssa),
            _ => bail!("Use .ether, .eths, .srt, .vtt, .lrc, .ttml, .ass or .ssa"),
        }
    }
}

pub fn write_preview(project: &Project, out: &mut impl Write) -> Result<()> {
    ass::encode(project, out, true)?;
    Ok(())
}

pub(crate) fn for_video_canvas(project: &Project, size: [u32; 2]) -> std::borrow::Cow<'_, Project> {
    if project.canvas_from_video && project.canvas_size() == size {
        return std::borrow::Cow::Borrowed(project);
    }
    let mut project = project.clone();
    project.fit_video_canvas(size);
    std::borrow::Cow::Owned(project)
}

pub(crate) fn for_editing(
    mut project: Project,
    warnings: Vec<&'static str>,
) -> (Project, Vec<&'static str>) {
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
    let mut report = Report::default();
    ass::encode_mapped(project, &mut buffer, ass::Mode::Source, Some(&mut report))?;
    Ok(AssSource {
        text: String::from_utf8(buffer)?,
        groups: report.groups,
    })
}

impl AssSource {
    pub(crate) fn apply(
        &self,
        source: &str,
        previous: &Project,
    ) -> Result<(Project, Vec<&'static str>)> {
        use std::collections::HashMap;

        ensure!(
            source
                .lines()
                .any(|line| matches!(line.trim(), "[Script Info]" | "[Events]")),
            "ASS source needs a Script Info or Events section"
        );
        let (mut project, warnings) = decode(Format::Ass, source)?;
        project.speakers.clone_from(&previous.speakers);
        for (name, style) in &previous.styles {
            project
                .styles
                .entry(name.clone())
                .or_insert_with(|| style.clone());
        }
        let before = ass::dialogue_lines(&self.text);
        let after = ass::dialogue_lines(source);
        ensure!(
            after.len() == project.cues.len(),
            "Could not match ASS source cue boundaries"
        );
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
        let mut original_index = 0;
        let mut parsed = std::mem::take(&mut project.cues).into_iter().peekable();
        while let Some(mut cue) = parsed.next() {
            if let Some(&(id, count)) = retained.get(&original_index) {
                let original = originals[&id];
                if count > 1 || original.tracks.values().any(|track| track.keys.len() > 1) {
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
            project.cues.push(cue);
        }
        project.validate()?;
        Ok((project, warnings))
    }
}

fn is_project_json(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

pub(crate) fn recovery_project(bytes: &[u8]) -> Result<Project> {
    ether::read(bytes)
}

pub fn read(path: &Path) -> Result<(Project, Vec<&'static str>)> {
    let format = Format::from_path(path)?;
    let bytes = fs::read(path).with_context(|| format!("Read {}", path.display()))?;
    if is_project_json(path) {
        let project: Project = serde_json::from_slice(&bytes).context("Decode JSON project")?;
        project.validate()?;
        return Ok((project, Vec::new()));
    }
    let (mut project, warnings) =
        decode_bytes(format, &bytes).with_context(|| format!("Parse {}", path.display()))?;
    if format != Format::Project {
        project.deduplicate_styles();
    }
    Ok((project, warnings))
}

fn decode_bytes(format: Format, bytes: &[u8]) -> Result<(Project, Vec<&'static str>)> {
    match format {
        Format::Project => Ok((ether::read(bytes)?, Vec::new())),
        Format::Eths => Ok((eths::read(bytes)?, Vec::new())),
        _ => decode(format, std::str::from_utf8(bytes)?),
    }
}

/// Direct ASS copies preserve script sections and tags that have no native equivalent.
pub fn copy_ass(input: &Path, output: &Path) -> Result<()> {
    let text = fs::read_to_string(input).with_context(|| format!("Read {}", input.display()))?;
    let (project, _) =
        decode(Format::Ass, &text).with_context(|| format!("Parse {}", input.display()))?;
    let mut file = export::temporary_file(output)?;
    let mut out = std::io::BufWriter::new(file.as_file_mut());
    ass::copy_used_styles(&text, &project, &mut out)?;
    out.flush()?;
    drop(out);
    file.as_file().sync_all()?;
    file.persist(output)
        .with_context(|| format!("Save {}", output.display()))?;
    Ok(())
}

pub fn write(project: &Project, path: &Path) -> Result<Vec<&'static str>> {
    PreparedExport::new(project, path, false)?.save()
}

fn decode(format: Format, text: &str) -> Result<(Project, Vec<&'static str>)> {
    let text = text.trim_start_matches('\u{feff}');
    let (project, warnings) = match format {
        Format::Project | Format::Eths => bail!("Use the native file reader"),
        Format::Ssa | Format::Ass => ass::decode(&text.replace('\r', ""))?,
        Format::Lrc => lrc::read(text)?,
        Format::Ttml => ttml::read(text)?,
        Format::Srt | Format::Vtt => timed_text::read(format, text)?,
    };
    project.validate()?;
    Ok((project, warnings))
}

pub(crate) fn encode(
    project: &Project,
    format: Format,
    out: &mut impl Write,
) -> Result<Vec<&'static str>> {
    encode_report(project, format, out, None)
}

fn encode_report(
    project: &Project,
    format: Format,
    out: &mut impl Write,
    report: Option<&mut Report>,
) -> Result<Vec<&'static str>> {
    project.validate()?;
    match format {
        Format::Project => ether::write(project, out),
        Format::Eths => eths::write(project, out),
        Format::Ass => ass::encode_mapped(project, out, ass::Mode::Ass, report),
        Format::Ssa => ass::encode_mapped(project, out, ass::Mode::Ssa, report),
        Format::Srt | Format::Vtt => timed_text::write(project, format, out, report),
        Format::Lrc => lrc::write(project, out, report),
        Format::Ttml => ttml::write(project, out, report),
    }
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
    fn subtitle_import_merges_identical_styles_but_project_open_keeps_every_name() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let input = dir.path().join("input.ass");
        fs::write(
            &input,
            concat!(
                "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, Alignment\n",
                "Style: Alias,Arial,40,2\nStyle: Body,Arial,40,2\n",
                "Style: Top,Arial,40,8\nStyle: Unused,Arial,41,2\n",
                "[Events]\n",
                "Dialogue: 0,0:00:00.00,0:00:01.00,Alias,,0,0,0,,a{\\rAlias}b{\\rTop}c\n",
                "Dialogue: 0,0:00:01.00,0:00:02.00,Body,,0,0,0,,d\n",
                "Dialogue: 0,0:00:02.00,0:00:03.00,Body,,0,0,0,,e\n",
            ),
        )?;
        let (mut project, _) = read(&input)?;
        assert_eq!(project.styles.len(), 3);
        assert_eq!(project.cues[0].style.as_deref(), Some("Body"));
        assert_eq!(
            project.cues[0].inline_styles().collect::<Vec<_>>(),
            ["Body", "Top"]
        );
        assert!(
            project
                .insert_style_copy("Copy", project.styles["Body"].clone())
                .is_some()
        );
        let path = dir.path().join("all.ether");
        write(&project, &path)?;
        let (mut restored, _) = read(&path)?;
        assert_eq!(
            restored.styles.keys().collect::<Vec<_>>(),
            ["Body", "Copy", "Top", "Unused"]
        );
        restored.retain_used_styles();
        assert_eq!(restored.styles.keys().collect::<Vec<_>>(), ["Body", "Top"]);
        for format in [Format::Eths, Format::Ass, Format::Ssa] {
            let mut bytes = Vec::new();
            encode(&project, format, &mut bytes)?;
            let (export, _) = decode_bytes(format, &bytes)?;
            assert_eq!(
                export.styles.keys().collect::<Vec<_>>(),
                ["Body", "Top"],
                "{format:?}"
            );
            assert!(export.cues[0].inline_styles().any(|name| name == "Top"));
        }
        assert_eq!(project.styles.len(), 4);
        Ok(())
    }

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
    fn direct_ass_copy_preserves_source_and_validates_before_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let input = dir.path().join("input.ass");
        let output = dir.path().join("output.ass");
        let source = "\u{feff}[Script Info]\r\n; note\r\n[Events]\r\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,{\\unknown42}Text\r\n";
        fs::write(&input, source)?;
        copy_ass(&input, &output)?;
        assert_eq!(fs::read(&output)?, source.as_bytes());
        let source = concat!(
            "\u{feff}[V4+ Styles]\r\nFormat: Fontname, Name, Fontsize\r\n",
            "Style: Arial,Body,45\r\nStyle: Arial,Unused,24\r\nStyle: Arial,Inline,30\r\n",
            "[Events]\r\nDialogue: 0,0:00:00.00,0:00:02.00,Body,,0,0,0,,{\\unknown42}a{\\rInline}b\r\n"
        );
        fs::write(&input, source)?;
        copy_ass(&input, &output)?;
        let expected = source.replace("Style: Arial,Unused,24\r\n", "");
        assert_eq!(fs::read(&output)?, expected.as_bytes());
        fs::write(&input, "[Events]\nDialogue: bad")?;
        assert!(copy_ass(&input, &output).is_err());
        assert_eq!(fs::read(&output)?, expected.as_bytes());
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
    fn word_ranges_and_literal_timestamps_survive_lyric_exports() -> Result<()> {
        let (source, _) = ass::decode(
            "[Script Info]\n[Events]\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,One {\\kf100}two{\\kt0\\k0} three",
        )?;
        for format in [Format::Vtt, Format::Lrc] {
            let mut out = Vec::new();
            encode(&source, format, &mut out)?;
            let (p, _) = decode(format, std::str::from_utf8(&out)?)?;
            p.validate()?;
            assert_eq!(
                timed_text::word_ranges(&p.cues[0]).collect::<Vec<_>>(),
                [(4, 7, 0., 1.)]
            );
        }
        let mut p = Project::default();
        p.add(0., 2., "[00:45.00]hello <00:12.000>cue");
        let mut bytes = Vec::new();
        encode(&p, Format::Lrc, &mut bytes)?;
        let (q, _) = decode(Format::Lrc, std::str::from_utf8(&bytes)?)?;
        assert_eq!(q.cues.len(), 1);
        assert_eq!(q.cues[0].text, p.cues[0].text);
        Ok(())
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
    fn project_tabs_and_nested_styles_survive_save_but_stay_out_of_exports() -> Result<()> {
        use crate::model::{StyleLibrary, Workspace};
        let directory = tempfile::tempdir()?;
        let episode = |number| {
            let mut project = Project {
                media: Some(format!("episode-{number}.mkv").into()),
                playhead: Some(f64::from(number)),
                markers: vec![f64::from(number)],
                ..Project::default()
            };
            project.add(0., 4., format!("Episode {number}"));
            project
        };
        let mut active = episode(2);
        active.save_style(1, "Dialogue", 0.);
        active.assign_style(&[1].into(), Some("Dialogue"));
        let mut library = StyleLibrary::default();
        library
            .folders
            .entry("Cast".into())
            .or_default()
            .folders
            .entry("Leads".into())
            .or_default()
            .styles
            .insert(
                "Dialogue".into(),
                active.portable_style(&active.styles["Dialogue"]),
            );
        active.workspace = Some(
            Workspace {
                active: 1,
                others: vec![episode(1), episode(3)],
                groups: [(0, "Opening".into()), (1, "Opening".into())].into(),
                titles: [(1, "Серия 02".into())].into(),
                folders: ["Opening".into(), "Empty".into()].into(),
                library,
            }
            .into(),
        );
        for extension in ["ether", "json"] {
            let path = directory.path().join(format!("season.{extension}"));
            write(&active, &path)?;
            assert_eq!(read(&path)?.0, active);
        }
        let path = directory.path().join("episode.eths");
        write(&active, &path)?;
        let track = read(&path)?.0;
        assert!(track.workspace.is_none());
        assert_eq!(track.cues, active.cues);
        std::sync::Arc::make_mut(active.workspace.as_mut().unwrap()).active = 3;
        assert!(active.validate().is_err());
        Ok(())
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
        bytes[4] = 3;
        assert!(
            decode_bytes(Format::Project, &bytes)
                .unwrap_err()
                .to_string()
                .contains("format version 3")
        );
        Ok(())
    }
}
