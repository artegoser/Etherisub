mod catalog;
mod content;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use self::catalog::Catalog;
use self::content::Part;
use super::ass::EVENT_FIELDS;
use crate::model::track_tools::CueStyle;
use crate::model::{AssEvent, Cue, Layout, Placement, Project, Property, Track, timecode};

const MAGIC: &[u8; 4] = b"ETHS";
const VERSION: u16 = 2;

// The CBOR payload uses named maps. Optional additions use defaults, while
// incompatible changes to existing fields require a new version.
#[derive(Serialize, Deserialize)]
struct Subtitles {
    canvas: [u32; 2],
    fps: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog: Option<Catalog>,
    cues: Vec<Subtitle>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    layers: BTreeMap<i32, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    speakers: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    shared_styles: BTreeMap<String, CueStyle>,
}

#[derive(Serialize, Deserialize)]
struct Subtitle {
    id: u64,
    interval: [f64; 2],
    #[serde(default)]
    layer: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_layer: Option<i32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    effect: String,
    content: Vec<Part>,
    #[serde(default)]
    appearance: Appearance,
    #[serde(skip_serializing_if = "Option::is_none")]
    reset_placement: Option<Placement>,
    #[serde(skip_serializing_if = "Option::is_none")]
    style: Option<StyleBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shared_style: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Appearance {
    font: String,
    emphasis: [bool; 4],
    alignment: u8,
    wrapping: u8,
    border_style: u8,
    inverse_clip: bool,
    tracks: BTreeMap<Property, Track>,
}

#[derive(Serialize, Deserialize)]
struct StyleBinding {
    name: String,
    #[serde(default)]
    margins: [i32; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    reference: Option<Appearance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attributes: Vec<(String, String)>,
}

impl Default for Appearance {
    fn default() -> Self {
        let layout = Layout::default();
        Self {
            font: String::new(),
            emphasis: [false; 4],
            alignment: layout.alignment,
            wrapping: layout.wrap,
            border_style: layout.border_style,
            inverse_clip: layout.inverse_clip,
            tracks: BTreeMap::new(),
        }
    }
}

impl Appearance {
    fn from_cue(cue: &Cue) -> Self {
        Self {
            font: cue.font.clone(),
            emphasis: [cue.bold, cue.italic, cue.underline, cue.strike],
            alignment: cue.layout.alignment,
            wrapping: cue.layout.wrap,
            border_style: cue.layout.border_style,
            inverse_clip: cue.layout.inverse_clip,
            tracks: cue.tracks.clone(),
        }
    }

    fn apply(self, cue: &mut Cue) {
        cue.font = self.font;
        [cue.bold, cue.italic, cue.underline, cue.strike] = self.emphasis;
        cue.layout.alignment = self.alignment;
        cue.layout.wrap = self.wrapping;
        cue.layout.border_style = self.border_style;
        cue.layout.inverse_clip = self.inverse_clip;
        cue.tracks = self.tracks;
    }
}

impl Subtitle {
    fn from_cue(cue: &Cue) -> Self {
        let appearance = Appearance::from_cue(cue);
        let style = cue.ass_event.as_ref().map(|event| {
            let fields = event.format.iter().zip(&event.values);
            let get = |key| {
                fields
                    .clone()
                    .find_map(|(name, value)| (name == key).then_some(value.as_str()))
                    .unwrap_or("")
            };
            let original = Appearance::from_cue(&event.baseline);
            StyleBinding {
                name: get("Style").trim().to_owned(),
                margins: ["MarginL", "MarginR", "MarginV"]
                    .map(|name| get(name).trim().parse().unwrap_or_default()),
                reference: (appearance != original).then_some(original),
                attributes: fields
                    .filter(|(name, _)| !EVENT_FIELDS.contains(&name.as_str()))
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect(),
            }
        });
        Self {
            id: cue.id,
            interval: [cue.start, cue.end],
            layer: cue.layer,
            source_layer: cue.source_layer,
            author: cue.layout.actor.clone(),
            effect: cue.layout.effect.clone(),
            content: content::from_cue(cue),
            appearance,
            reset_placement: cue.original_placement.clone(),
            style,
            shared_style: cue.style.clone(),
        }
    }

    fn into_cue(self) -> Cue {
        let [start, end] = self.interval;
        let mut cue = Cue::new(self.id, start, end, "");
        cue.layer = self.layer;
        cue.source_layer = self.source_layer;
        cue.layout.actor = self.author;
        cue.style = self.shared_style;
        cue.layout.effect = self.effect;
        cue.original_placement = self.reset_placement;
        self.appearance.apply(&mut cue);
        let body = content::to_cue(&self.content, &mut cue);
        super::ass_drawing::promote(&mut cue);
        super::ass_drawing::promote_masks(&mut cue);
        if let Some(style) = self.style {
            style.compile(&mut cue, body);
        } else if self
            .content
            .iter()
            .any(|part| matches!(part, Part::SoftBreak | Part::HardSpace))
        {
            // Spacing escapes are useful even for cues with no style binding.
            StyleBinding {
                name: "Default".into(),
                margins: [0; 3],
                reference: None,
                attributes: Vec::new(),
            }
            .compile(&mut cue, body);
        }
        cue
    }
}

impl StyleBinding {
    fn compile(self, cue: &mut Cue, body: String) {
        let mut baseline = cue.clone();
        if let Some(reference) = self.reference {
            reference.apply(&mut baseline);
        }
        let mut format: Vec<_> = EVENT_FIELDS[..EVENT_FIELDS.len() - 1]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let mut values = vec![
            cue.render_layer().to_string(),
            timecode(cue.start, '.', 2),
            timecode(
                cue.end.max((cue.start * 100.0).round() / 100.0 + 0.01),
                '.',
                2,
            ),
            self.name,
            cue.layout.actor.replace([',', '\n', '\r'], ""),
            self.margins[0].to_string(),
            self.margins[1].to_string(),
            self.margins[2].to_string(),
            cue.layout.effect.replace([',', '\n', '\r'], ""),
        ];
        for (name, value) in self.attributes {
            if !EVENT_FIELDS.contains(&name.as_str()) && !name.contains([',', '\n', '\r']) {
                format.push(name);
                values.push(value.replace([',', '\n', '\r'], ""));
            }
        }
        format.push("Text".into());
        values.push(body);
        let line = format!("Dialogue: {}", values.join(","));
        cue.ass_event = Some(Arc::new(AssEvent {
            line,
            format,
            values,
            baseline: Box::new(baseline),
        }));
    }
}

pub(super) fn write(project: &Project, out: &mut impl Write) -> Result<()> {
    let subtitles = Subtitles {
        canvas: [project.width, project.height],
        fps: project.fps,
        catalog: project.ass.as_deref().map(Catalog::from_document),
        cues: project.cues.iter().map(Subtitle::from_cue).collect(),
        layers: project.layers.clone(),
        speakers: project.speakers.clone(),
        shared_styles: project.styles.clone(),
    };
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    ciborium::into_writer(&subtitles, out).context("Encode ETHS subtitles")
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
        version != 1,
        "ETHS version 1 uses the previous encoding. Convert it to .ether with an earlier version of Etherisub to migrate it."
    );
    ensure!(version == VERSION, "Unsupported ETHS version {version}");
    let subtitles: Subtitles =
        ciborium::from_reader(&mut payload).context("Decode ETHS subtitles")?;
    ensure!(payload.is_empty(), "Trailing data in ETHS file");
    let [width, height] = subtitles.canvas;
    let cues: Vec<_> = subtitles.cues.into_iter().map(Subtitle::into_cue).collect();
    let events: HashMap<_, _> = cues
        .iter()
        .filter_map(|cue| Some((cue.id, &cue.ass_event.as_ref()?.format)))
        .collect();
    let ass = subtitles.catalog.map(|catalog| {
        Arc::new(catalog.compile(|id| events.get(&id).map(|fields| (*fields).clone())))
    });
    let project = Project {
        width,
        height,
        fps: subtitles.fps,
        cues,
        layers: subtitles.layers,
        speakers: subtitles.speakers,
        styles: subtitles.shared_styles,
        ass,
        ..Project::default()
    };
    project.validate()?;
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Value;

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
        assert_eq!(&bytes[..6], b"ETHS\x02\x00");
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
        bytes[4] = 3;
        assert!(read(&bytes).unwrap_err().to_string().contains("version 3"));
        assert!(
            read(b"ETHS\x01\x00")
                .unwrap_err()
                .to_string()
                .contains("migrate")
        );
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
        assert!(bytes.len() < serde_json::to_vec(&project).unwrap().len());
        for raw in [
            b"[V4+ Styles]".as_slice(),
            b"Dialogue: ",
            b"local-episode.mkv",
            b"m 0 0 l 220",
        ] {
            assert!(!bytes.windows(raw.len()).any(|window| window == raw));
        }
        let restored = read(&bytes).unwrap();
        assert_eq!(restored.cues[0].shape, project.cues[0].shape);
        assert!(restored.cues[0].text.is_empty());
        assert_eq!(
            restored.cues[1].layout.ass_overrides,
            project.cues[1].layout.ass_overrides
        );
        let exported = crate::formats::ass_source(&restored).unwrap().text;
        for value in [
            "Style: Styled,",
            "Editorial note",
            "\\fs+2",
            "\\kf30",
            "\\nMore\\htext",
            "\\clip(2,m 200 200",
        ] {
            assert!(exported.contains(value), "{value} missing in {exported}");
        }
        assert_eq!(project.cues[0].tracks, restored.cues[0].tracks);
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
