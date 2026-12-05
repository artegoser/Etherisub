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
    canvas: [u32; 2],
    fps: f64,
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
    let subtitles = Subtitles {
        canvas: [project.width, project.height],
        fps: project.fps,
        cues: &project.cues,
        layers: project.layers.clone(),
        speakers: project.speakers.clone(),
        styles: project.styles.clone(),
        rendering: project.rendering.clone(),
    };
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    ciborium::into_writer(&subtitles, out).context("Encode Etherisub subtitles")?;
    Ok(warnings)
}

pub(super) fn read(bytes: &[u8]) -> Result<Project> {
    let payload = bytes
        .strip_prefix(MAGIC)
        .context("Invalid ETHS signature")?;
    let (version, mut payload) = payload
        .split_first_chunk::<2>()
        .context("Truncated ETHS header")?;
    let version = u16::from_le_bytes(*version);
    ensure!(version == VERSION, "Unsupported ETHS version {version}");
    let subtitles: Subtitles<Vec<Cue>> =
        ciborium::from_reader(&mut payload).context("Decode Etherisub subtitles")?;
    ensure!(payload.is_empty(), "Trailing data in ETHS file");
    let [width, height] = subtitles.canvas;
    let project = Project {
        width,
        height,
        fps: subtitles.fps,
        cues: subtitles.cues,
        layers: subtitles.layers,
        speakers: subtitles.speakers,
        styles: subtitles.styles,
        rendering: subtitles.rendering,
        ..Project::default()
    };
    project.validate()?;
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Property, Value};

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
        let track = cue.track_mut(Property::X);
        track.set_key(0.0, Value::Scalar(0.2));
        track.set_key(2.0, Value::Scalar(0.9));
        track.keys[0].curve.tangents = Some([0.13, -0.02]);
        cue.remember_placement();
        let mut bytes = Vec::new();
        write(&project, &mut bytes).unwrap();
        assert_eq!(&bytes[..6], b"ETHS\x01\x00");
        assert!(
            !bytes
                .windows(media.len())
                .any(|window| window == media.as_bytes())
        );
        let reopened = read(&bytes).unwrap();
        assert!(reopened.media.is_none());
        assert_eq!(reopened.cues, project.cues);
        assert_eq!([reopened.width, reopened.height], [720, 480]);
        assert_eq!(reopened.fps, 23.976);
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
    fn named_fields_allow_reordering_and_compatible_additions() {
        use ciborium::Value::{self as Cbor, Integer, Text};

        fn fields(value: &mut Cbor) -> &mut Vec<(Cbor, Cbor)> {
            match value {
                Cbor::Map(fields) => fields,
                _ => panic!("ETHS records must use CBOR maps"),
            }
        }

        let mut project = Project::default();
        project.add(1.0, 3.0, "Text");
        let mut bytes = Vec::new();
        write(&project, &mut bytes).unwrap();
        let mut payload: Cbor = ciborium::from_reader(&bytes[6..]).unwrap();
        let root = fields(&mut payload);
        let Some((_, Cbor::Array(cues))) = root
            .iter_mut()
            .find(|(key, _)| key.as_text() == Some("cues"))
        else {
            panic!("missing cues");
        };
        let cue = fields(&mut cues[0]);
        cue.retain(|(key, _)| !matches!(key.as_text(), Some("layer" | "appearance")));
        cue.push((
            Text("future_note".into()),
            Text("A new optional field".into()),
        ));
        cue.reverse();
        root.push((Text("future_flag".into()), Integer(1.into())));
        root.reverse();
        bytes.truncate(6);
        ciborium::into_writer(&payload, &mut bytes).unwrap();
        let restored = read(&bytes).unwrap();
        assert_eq!(restored, project);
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
            "Comment: 0,0:00:00.00,0:00:04.00,Styled,Author,0,0,0,,Editorial note\n",
            "Dialogue: 0,0:00:00.00,0:00:04.00,Styled,Author,0,0,0,,{\\pos(75,90)\\p2\\1c&H32E9F9&\\t(0,1000,\\frz18)}m 0 0 l 220 0 220 160 0 160\n",
            "Dialogue: 1,0:00:00.00,0:00:04.00,Styled,,0,0,0,,{\\pos(200,225)\\clip(2,m 200 200 l 1200 200 1200 600 200 600)}Text {\\fs+2\\i1\\kf30}styles{\\i0}\\nMore\\htext\n",
            "\n[Aegisub Project Garbage]\nVideo File: local-episode.mkv\n"
        );
        let (project, _) = crate::formats::ass::decode(source).unwrap();
        let mut bytes = Vec::new();
        write(&project, &mut bytes).unwrap();
        for raw in [
            b"[V4+ Styles]".as_slice(),
            b"Dialogue: ",
            b"local-episode.mkv",
            b"m 0 0 l 220",
            b"reference",
        ] {
            assert!(!bytes.windows(raw.len()).any(|window| window == raw));
        }
        let restored = read(&bytes).unwrap();
        assert_eq!(restored.cues[0].shape, project.cues[0].shape);
        assert!(restored.cues[0].text.is_empty());
        assert!(restored.cues[1].layout.ass_overrides.is_empty());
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
        assert_eq!(read.styles, project.styles);
        assert_eq!(read.cues[0].layout.actor, "Narrator");
        assert_eq!(read.cues[0].style.as_deref(), Some("Dialogue"));
    }
}
