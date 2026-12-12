use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::model::{
    Project, document::StoredCue, formatting::RenderSettings, track_tools::CueStyle,
};

const MAGIC: &[u8; 4] = b"ETHS";
const VERSION: u16 = 1;

/// The subtitle document uses the same editable cues and visual resources as
/// the project. Its envelope contains only the data of the subtitle track.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Subtitles {
    cues: Vec<StoredCue>,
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
    let mut project = project.clone();
    project.retain_used_styles();
    let speakers: BTreeSet<_> = project.cues.iter().map(|cue| &cue.layout.actor).collect();
    project.speakers.retain(|name| speakers.contains(name));
    let layers: BTreeSet<_> = project.cues.iter().map(|cue| cue.layer).collect();
    project.layers.retain(|layer, _| layers.contains(layer));
    write_track(project, out)
}

pub(super) fn write_track(mut project: Project, out: &mut impl Write) -> Result<Vec<&'static str>> {
    project.validate()?;
    project.normalize_track();
    let subtitles = Subtitles {
        cues: project
            .cues
            .into_iter()
            .map(|mut cue| {
                cue.original_placement = None;
                StoredCue::store(cue, &project.styles)
            })
            .collect(),
        layers: project.layers,
        speakers: project.speakers,
        styles: project.styles,
        rendering: project.rendering,
    };
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    ciborium::into_writer(&subtitles, out).context("Encode Etherisub subtitles")?;
    Ok(Vec::new())
}

pub(super) fn read(bytes: &[u8]) -> Result<Project> {
    read_at(bytes, crate::model::DEFAULT_CANVAS)
}

pub(super) fn read_at(bytes: &[u8], [width, height]: [u32; 2]) -> Result<Project> {
    let payload = bytes
        .strip_prefix(MAGIC)
        .context("Invalid ETHS signature")?;
    let (version, mut payload) = payload
        .split_first_chunk::<2>()
        .context("Truncated ETHS header")?;
    let version = u16::from_le_bytes(*version);
    ensure!(version == VERSION, "Unsupported ETHS version {version}");
    let subtitles: Subtitles =
        ciborium::from_reader(&mut payload).context("Decode Etherisub subtitles")?;
    ensure!(payload.is_empty(), "Trailing data in ETHS file");
    let mut project = Project {
        width,
        height,
        cues: subtitles
            .cues
            .into_iter()
            .map(|cue| cue.resolve(&subtitles.styles))
            .collect::<Result<_>>()?,
        layers: subtitles.layers,
        speakers: subtitles.speakers,
        styles: subtitles.styles,
        rendering: subtitles.rendering,
        ..Project::default()
    };
    project.expand_track();
    project.validate()?;
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cue, Property, Value};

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
        cue.set_value(Property::Size, cue.start, 24.0);
        cue.set_value(Property::Blur, cue.start, 4.8);
        let track = cue.track_mut(Property::X);
        track.set_key(0.0, Value::Scalar(0.2));
        track.set_key(2.0, Value::Scalar(0.9));
        track.keys[0].curve.tangents = Some([0.13, -0.02]);
        cue.remember_placement();
        let mut bytes = Vec::new();
        write(&project, &mut bytes).unwrap();
        assert_eq!(&bytes[..6], b"ETHS\x01\x00");
        let payload: Subtitles = ciborium::from_reader(&bytes[6..]).unwrap();
        assert_eq!(
            payload.cues[0].tracks[&Property::X].keys[0].value,
            Value::Scalar(0.2)
        );
        close(payload.cues[0].tracks[&Property::Size].value.scalar(), 0.05);
        close(payload.cues[0].tracks[&Property::Blur].value.scalar(), 0.01);
        let mut reopened = read(&bytes).unwrap();
        assert!(reopened.media.is_none());
        assert_eq!(reopened.canvas_size(), crate::model::DEFAULT_CANVAS);
        assert_eq!(reopened.rendering, project.rendering);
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
        assert!(cue.original_placement.is_none());
        assert!(!bytes.windows(15).any(|s| s == b"reset_placement"));
        assert!(read(&bytes[..bytes.len() - 1]).is_err());
        bytes.push(0);
        assert!(
            read(&bytes)
                .unwrap_err()
                .to_string()
                .contains("Trailing data")
        );
        bytes[4] = 2;
        assert!(read(&bytes).unwrap_err().to_string().contains("version 2"));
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
        assert!(restored.cues[1].masks().next().is_some());
        assert!(restored.styles.contains_key("Styled"));
        let exported = crate::formats::ass_source(&restored).unwrap().text;
        for value in [
            "Style: Styled,",
            "\\fs33.6",
            "\\kf30",
            "\\nMore\\htext",
            "\\clip(m 100 100",
        ] {
            assert!(exported.contains(value), "{value} missing in {exported}");
        }
        let Ok(mut renderer) = crate::libass::Renderer::new(&[]) else {
            return;
        };
        for time in [0.0, 0.5, 1.5] {
            renderer
                .render_ass(source.as_bytes(), time, (640, 360))
                .unwrap();
            let original = renderer.overlay().unwrap().bgra.clone();
            renderer.render(&restored, time, (640, 360)).unwrap();
            assert!(
                original == renderer.overlay().unwrap().bgra,
                "visual change at {time}"
            );
        }
    }

    #[test]
    fn one_track_scales_motion_typography_and_geometry_to_each_frame() -> Result<()> {
        use crate::model::{
            formatting::{Change, FormatChange},
            vector::{Geometry, Mask},
        };
        let mut project = Project::default();
        project.add(0., 2., "Title");
        let cue = &mut project.cues[0];
        cue.layout.margins = Some([48., 96., 54.]);
        cue.set_value(Property::Outline, 0., 3.);
        cue.set_value(Property::Blur, 0., 6.);
        cue.set_value(Property::ShadowX, 0., 12.);
        let track = cue.track_mut(Property::Size);
        track.set_key(0., Value::Scalar(54.));
        track.set_key(2., Value::Scalar(108.));
        track.keys[0].curve.tangents = Some([27., -27.]);
        let path = |x| Geometry::polygon(&[[x, 270.], [1440., 270.], [1440., 810.]]);
        let mut mask = Mask::new(path(480.).into(), false);
        mask.add_key(0.);
        mask.edit_path(1., path(960.));
        cue.layout.formatting.push(FormatChange {
            character: 0,
            changes: vec![Change::Mask(mask)],
        });
        let mut bytes = Vec::new();
        write(&project, &mut bytes)?;
        assert!(!bytes.windows(6).any(|s| s == b"canvas"));
        for [width, height] in [[1280, 720], [1920, 1080], [3840, 2160], [1080, 1920]] {
            let mut playback = read(&bytes)?;
            playback.fit_video_canvas([width, height]);
            let (w, h) = (f64::from(width), f64::from(height));
            let cue = &playback.cues[0];
            close(cue.sample(Property::Size, 0.), h * 0.05);
            close(cue.sample(Property::Outline, 0.), h / 360.);
            close(cue.sample(Property::OutlineX, 0.), h / 360.);
            assert!(!cue.tracks.contains_key(&Property::OutlineX));
            close(cue.sample(Property::ShadowX, 0.), w / 160.);
            close(cue.sample(Property::Blur, 0.), h / 180.);
            close(
                cue.tracks[&Property::Size].keys[0].curve.tangents.unwrap()[0],
                h * 0.025,
            );
            let [l, r, v] = cue.layout.margins.unwrap();
            close(l, w * 0.025);
            close(r, w * 0.05);
            close(v, h * 0.05);
            let mask = cue.masks().next().unwrap();
            for (i, x) in [0.25, 0.5].into_iter().enumerate() {
                let [left, top] = mask.keys[i].path.points().next().unwrap();
                close(left, w * x);
                close(top, h * 0.25);
            }
        }
        Ok(())
    }

    #[test]
    fn direct_playback_and_video_resize_agree_on_default_sizes_and_explicit_axes() -> Result<()> {
        let mut project = Project::default();
        project.add(0., 2., "Default");
        project.add(2., 4., "Wide outline");
        project.cues[1].set_value(Property::OutlineX, 2., 12.);
        let mut bytes = Vec::new();
        write(&project, &mut bytes)?;
        let mut resized = read(&bytes)?;
        let portrait = [1080, 1920];
        resized.fit_video_canvas(portrait);
        let direct = read_at(&bytes, portrait)?;
        for mut p in [direct, resized] {
            p.add(4., 6., "New");
            close(p.cues[2].sample(Property::Size, 4.), 96.);
            close(p.cues[2].sample(Property::OutlineX, 4.), 1920. / 360.);
            close(p.cues[0].sample(Property::Size, 0.), 96.);
            close(p.cues[0].sample(Property::OutlineX, 0.), 1920. / 360.);
            close(
                p.cues[1].sample(Property::OutlineX, 2.),
                12. * 1080. / 1920.,
            );
            close(p.cues[1].sample(Property::OutlineY, 2.), 1920. / 360.);
        }
        Ok(())
    }

    #[test]
    fn separate_color_timings_survive_storage_split_and_export() -> Result<()> {
        use crate::model::{Value, channels::Composite};
        let mut p = Project::default();
        p.add(0., 2., "RGB");
        let colour = Property::FillColor;
        let t = p.cues[0].track_mut(colour);
        t.set_key(0., Value::Rgb([0.; 3]));
        t.set_key(2., Value::Rgb([200.; 3]));
        t.keys[1].set_channel(1, 1., Default::default());
        let mut bytes = Vec::new();
        write(&p, &mut bytes)?;
        let q = read(&bytes)?;
        let t = &q.cues[0].tracks[&colour];
        assert_eq!(t.sample(1.).rgb(), [100, 200, 100]);
        let (left, right) = crate::model::cue_tools::split_track(t, 0.5, colour)?;
        for i in 0..=20 {
            let at = i as f64 / 10.;
            let actual = if at < 0.5 {
                left.sample(at)
            } else {
                right.sample(at - 0.5)
            };
            assert_eq!(t.sample(at).rgb(), actual.rgb());
        }
        let mut ass = Vec::new();
        let warnings = crate::formats::encode(&q, crate::formats::Format::Ass, &mut ass)?;
        assert!(!warnings.iter().any(|w| w.contains("sampled")));
        assert_eq!(std::str::from_utf8(&ass)?.matches("Dialogue:").count(), 1);
        Ok(())
    }

    #[test]
    fn valid_pixel_values_can_exceed_editor_ranges_after_conversion() -> Result<()> {
        for (size, property, value) in [
            ([1280, 720], Property::Blur, 150.),
            ([3840, 2160], Property::Size, 1.),
            ([640, 360], Property::ShadowX, 200.),
        ] {
            let mut project = Project::default();
            project.fit_video_canvas(size);
            project.add(0., 2., "A");
            project.cues[0].set_value(property, 0., value);
            project.save_style(1, "Test", 0.);
            let mut bytes = Vec::new();
            write(&project, &mut bytes)?;
            let mut p = read(&bytes)?;
            let axis = property.pixel_axis().unwrap();
            close(
                p.cues[0].sample(property, 0.),
                value * f64::from(p.canvas_size()[axis]) / f64::from(size[axis]),
            );
            p.fit_video_canvas(size);
            close(p.cues[0].sample(property, 0.), value);
            p.validate()?;
        }
        Ok(())
    }

    #[test]
    fn shared_styles_and_speakers_round_trip() {
        let mut project = Project::default();
        let cue = project.add(1.0, 3.0, "Dialogue");
        project.set_speaker(&BTreeSet::from([cue]), "Narrator");
        project.set_speaker(&BTreeSet::new(), "Guest");
        project.layers.insert(50, "Empty".into());
        project.save_style(cue, "Dialogue", 1.0);
        let mut bytes = Vec::new();
        write(&project, &mut bytes).unwrap();
        let read = read(&bytes).unwrap();
        assert_eq!(read.speakers, BTreeSet::from(["Narrator".into()]));
        assert!(read.layers.is_empty());
        assert!(project.speakers.contains("Guest"));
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
