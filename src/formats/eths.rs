use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::model::{Cue, Project, formatting::RenderSettings, track_tools::CueStyle};

const MAGIC: &[u8; 4] = b"ETHS";
const VERSION: u16 = 1;

/// The subtitle document uses the same editable cues and visual resources as
/// the project. Its envelope contains only the data of the subtitle track.
#[derive(Serialize, Deserialize)]
struct Subtitles<Cues> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    canvas: Option<[u32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fps: Option<f64>,
    cues: Cues,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    layers: BTreeMap<i32, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    speakers: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    styles: BTreeMap<String, CueStyle>,
    #[serde(default, skip_serializing_if = "RenderSettings::is_default")]
    rendering: Arc<RenderSettings>,
}

pub(super) fn write(project: &Project, out: &mut impl Write) -> Result<Vec<&'static str>> {
    let (project, warnings) = super::native::project(project);
    write_native(project.into_owned(), out)?;
    Ok(warnings)
}

pub(super) fn write_native(mut project: Project, out: &mut impl Write) -> Result<()> {
    project.encode_track_percentages();
    let subtitles = Subtitles {
        canvas: None,
        fps: None,
        cues: &project.cues,
        layers: project.layers.clone(),
        speakers: project.speakers.clone(),
        styles: project.styles.clone(),
        rendering: project.rendering.clone(),
    };
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    ciborium::into_writer(&subtitles, out).context("Encode Etherisub subtitles")?;
    Ok(())
}

pub(super) fn read(bytes: &[u8]) -> Result<Project> {
    let payload = bytes
        .strip_prefix(MAGIC)
        .context("Invalid ETHS signature")?;
    let (version, mut payload) = payload
        .split_first_chunk::<2>()
        .context("Truncated ETHS header")?;
    let version = u16::from_le_bytes(*version);
    ensure!(
        matches!(version, VERSION | 2),
        "Unsupported ETHS version {version}"
    );
    let subtitles: Subtitles<Vec<Cue>> =
        ciborium::from_reader(&mut payload).context("Decode Etherisub subtitles")?;
    ensure!(payload.is_empty(), "Trailing data in ETHS file");
    let mut project = Project {
        cues: subtitles.cues,
        layers: subtitles.layers,
        speakers: subtitles.speakers,
        styles: subtitles.styles,
        rendering: subtitles.rendering,
        ..Project::default()
    };
    match (subtitles.canvas, subtitles.fps) {
        (Some(canvas), Some(fps)) => {
            [project.width, project.height] = canvas;
            project.fps = fps;
        }
        (None, None) => project.restore_track_percentages(),
        _ => anyhow::bail!("Incomplete legacy ETHS canvas and frame rate"),
    }
    project.validate()?;
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DEFAULT_CANVAS, Property, Value};

    fn close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}");
    }

    #[test]
    fn native_track_round_trip_keeps_animation_and_excludes_project_media() {
        let media = "/private/media/video-for-editing.mkv";
        let mut project = Project {
            media: Some(media.into()),
            width: 720,
            height: 480,
            fps: 23.976,
            ..Project::default()
        };
        project.add(1.012, 3.247, "Hello {second line}\nWorld");
        let cue = &mut project.cues[0];
        cue.set_value(Property::Size, cue.start, 24.0, false);
        cue.set_value(Property::Blur, cue.start, 4.8, false);
        let track = cue.track_mut(Property::X);
        track.set_key(0.0, Value::Scalar(0.2));
        track.set_key(2.0, Value::Scalar(0.9));
        track.keys[0].curve.tangents = Some([0.13, -0.02]);
        cue.remember_placement();
        let mut bytes = Vec::new();
        write(&project, &mut bytes).unwrap();
        assert_eq!(&bytes[..6], b"ETHS\x01\x00");
        let payload: Subtitles<Vec<Cue>> = ciborium::from_reader(&bytes[6..]).unwrap();
        assert_eq!((payload.canvas, payload.fps), (None, None));
        assert_eq!(
            payload.cues[0].tracks[&Property::X].keys[0].value,
            Value::Scalar(20.0)
        );
        close(payload.cues[0].tracks[&Property::Size].value.scalar(), 5.0);
        close(payload.cues[0].tracks[&Property::Blur].value.scalar(), 1.0);
        let mut reopened = read(&bytes).unwrap();
        assert!(reopened.media.is_none());
        assert_eq!(reopened.canvas_size(), DEFAULT_CANVAS);
        assert_eq!(reopened.fps, Project::default().fps);
        reopened.fit_video_canvas([1440, 960]);
        let cue = &reopened.cues[0];
        assert_eq!(
            (cue.start, cue.end, &cue.text),
            (
                project.cues[0].start,
                project.cues[0].end,
                &project.cues[0].text
            )
        );
        close(cue.sample(Property::Size, cue.start), 48.0);
        close(cue.sample(Property::Blur, cue.start), 9.6);
        let track = &cue.tracks[&Property::X];
        assert_eq!(track.keys[1].at, 2.0);
        close(track.keys[1].value.scalar(), 0.9);
        close(track.keys[0].curve.tangents.unwrap()[0], 0.13);
        let mut cue = cue.clone();
        cue.tracks.remove(&Property::X);
        cue.reset_placement();
        close(cue.tracks[&Property::X].keys[1].value.scalar(), 0.9);
        assert!(read(&bytes[..bytes.len() - 1]).is_err());
        bytes.push(0);
        assert!(
            read(&bytes)
                .unwrap_err()
                .to_string()
                .contains("Trailing data")
        );
        bytes[4] = 4;
        assert!(read(&bytes).unwrap_err().to_string().contains("version 4"));
        assert!(read(b"ETHS\x01\x00").is_err());
    }

    #[test]
    fn editor_layers_preserve_original_ass_compositing_in_eths() {
        let source = concat!(
            "[Script Info]\nPlayResX: 640\nPlayResY: 360\n[Events]\n",
            "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            "Dialogue: 4,0:00:00.00,0:00:04.00,Default,,0,0,0,,First\n",
            "Dialogue: 4,0:00:01.00,0:00:05.00,Default,,0,0,0,,Second\n",
            "Dialogue: 5,0:00:01.00,0:00:05.00,Default,,0,0,0,,Third\n",
        );
        let (mut project, _) = crate::formats::ass::decode(source).unwrap();
        project.layers.insert(4, "Dialogue".into());
        project.separate_layer_overlaps();
        assert_eq!(project.layer_ids(), [6, 5, 4]);
        let mut bytes = Vec::new();
        write(&project, &mut bytes).unwrap();
        let restored = read(&bytes).unwrap();
        assert_eq!(restored.layer_ids(), project.layer_ids());
        assert_eq!(restored.layers, project.layers);
        assert_eq!(
            restored
                .cues
                .iter()
                .map(Cue::render_layer)
                .collect::<Vec<_>>(),
            [4, 4, 5]
        );
        let ass = crate::formats::ass_source(&restored).unwrap().text;
        let (exported, _) = crate::formats::ass::decode(&ass).unwrap();
        assert_eq!(
            exported
                .cues
                .iter()
                .map(|cue| cue.layer)
                .collect::<Vec<_>>(),
            [4, 4, 5]
        );
    }

    #[test]
    fn imported_styles_and_geometry_round_trip_through_independent_subtitles() {
        let source = concat!(
            "[Script Info]\nScriptType: v4.00+\nTitle: Example\nPlayResX: 640\nPlayResY: 360\n",
            "\n[V4+ Styles]\n",
            "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n",
            "Style: Styled,sans-serif,28,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,1,0,7,10,10,10,1\n",
            "\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            "Dialogue: 0,0:00:00.00,0:00:04.00,Styled,Author,0,0,0,,{\\pos(75,90)\\p2\\1c&H32E9F9&\\t(0,1000,\\frz18)}m 0 0 l 220 0 220 160 0 160\n",
            "Dialogue: 1,0:00:00.00,0:00:04.00,Styled,,0,0,0,,{\\pos(200,225)\\clip(2,m 200 200 l 1200 200 1200 600 200 600)}Text {\\fs+2\\i1\\kf30}styles{\\i0}\\nMore\\htext\n",
        );
        let (project, _) = crate::formats::ass::decode(source).unwrap();
        let mut bytes = Vec::new();
        write(&project, &mut bytes).unwrap();
        let mut restored = read(&bytes).unwrap();
        restored.fit_video_canvas(project.canvas_size());
        let before = project.cues[0].shape.as_ref().unwrap();
        let after = restored.cues[0].shape.as_ref().unwrap();
        assert_eq!(before.kind, after.kind);
        for (before, after) in before
            .path
            .points()
            .flatten()
            .zip(after.path.points().flatten())
        {
            close(before, after);
        }
        assert!(restored.cues[0].text.is_empty());
        assert!(
            crate::formats::ass::drawing::clip_drawings(&restored.cues[1])
                .next()
                .is_some()
        );
        assert!(restored.styles.contains_key("Styled"));
        let exported = crate::formats::ass_source(&restored).unwrap().text;
        for value in [
            "Style: Styled,",
            "\\fs+2",
            "\\kf30",
            "\\nMore\\htext",
            "\\clip(2,m 200 200",
        ] {
            assert!(exported.contains(value), "{value} missing in {exported}");
        }
        let Ok(mut renderer) = crate::libass::Renderer::new(&[]) else {
            return;
        };
        for time in [0.0, 0.5, 1.5] {
            renderer.render(&project, time, (640, 360)).unwrap();
            let original = renderer.overlay().unwrap().bgra.clone();
            renderer.render(&restored, time, (640, 360)).unwrap();
            assert!(
                original == renderer.overlay().unwrap().bgra,
                "visual change at {time}"
            );
        }
    }

    #[test]
    fn shared_styles_and_speakers_round_trip() {
        let mut project = Project::default();
        let cue = project.add(1.0, 3.0, "Dialogue");
        project.set_speaker(&BTreeSet::from([cue]), "Narrator");
        project.set_speaker(&BTreeSet::new(), "Guest");
        project.save_style(cue, "Dialogue", 1.0);
        let mut bytes = Vec::new();
        write(&project, &mut bytes).unwrap();
        let read = read(&bytes).unwrap();
        assert_eq!(read.speakers, project.speakers);
        let style = &read.styles["Dialogue"];
        for property in [
            Property::Size,
            Property::Outline,
            Property::OutlineX,
            Property::FillOpacity,
        ] {
            close(
                style.value(property).unwrap().scalar(),
                project.styles["Dialogue"].value(property).unwrap().scalar(),
            );
        }
        assert_eq!(read.cues[0].layout.actor, "Narrator");
        assert_eq!(read.cues[0].style.as_deref(), Some("Dialogue"));
    }
}
