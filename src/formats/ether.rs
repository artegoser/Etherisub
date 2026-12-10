use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use crate::model::{DEFAULT_CANVAS, Project};

const MAGIC: &[u8; 4] = b"ETHP";
const VERSION: u16 = 1;

#[derive(Serialize, Deserialize)]
struct ProjectFile {
    subtitles: ByteBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    media: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    playhead: Option<f64>,
    fps: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    canvas: Option<[u32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reference_size: Option<[u32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scale_outline_and_shadow: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    scale_blur_with_canvas: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedProject {
    WithSubtitles(ProjectFile),
    Legacy(Project),
}

pub(super) fn write(project: &Project, out: &mut impl Write) -> Result<Vec<&'static str>> {
    let (project, warnings) = super::native::project(project);
    let mut project = project.into_owned();
    let canvas = project.canvas_size();
    let canvas = (canvas != DEFAULT_CANVAS
        && !(project.canvas_from_video && project.media.is_some()))
    .then_some(canvas);
    let mut file = ProjectFile {
        subtitles: ByteBuf::new(),
        media: project.media.take(),
        playhead: project.playhead.take(),
        fps: project.fps,
        canvas,
        reference_size: project.rendering.reference_size,
        scale_outline_and_shadow: project.rendering.scale_outline_and_shadow,
        scale_blur_with_canvas: project.rendering.scale_blur_with_canvas,
    };
    project.resize_canvas(DEFAULT_CANVAS);
    if project.rendering.reference_size.is_some() {
        Arc::make_mut(&mut project.rendering).reference_size = None;
    }
    let mut subtitles = Vec::new();
    super::eths::write_native(project, &mut subtitles)?;
    file.subtitles = ByteBuf::from(subtitles);
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    ciborium::into_writer(&file, out).context("Encode Etherisub project")?;
    Ok(warnings)
}

pub(super) fn read(bytes: &[u8]) -> Result<Project> {
    let payload = bytes
        .strip_prefix(MAGIC)
        .context("Invalid Etherisub project signature")?;
    let (version, mut payload) = payload
        .split_first_chunk::<2>()
        .context("Truncated Etherisub project header")?;
    let version = u16::from_le_bytes(*version);
    ensure!(
        matches!(version, VERSION | 2),
        "Unsupported Etherisub project format version {version}"
    );
    let saved: SavedProject =
        ciborium::from_reader(&mut payload).context("Decode Etherisub project")?;
    ensure!(payload.is_empty(), "Trailing data in Etherisub project");
    let project = match saved {
        SavedProject::WithSubtitles(file) => {
            let mut project =
                super::eths::read(&file.subtitles).context("Decode project subtitles")?;
            project.media = file.media;
            project.playhead = file.playhead;
            project.fps = file.fps;
            let rendering = Arc::make_mut(&mut project.rendering);
            rendering.reference_size = file.reference_size;
            rendering.scale_outline_and_shadow = file.scale_outline_and_shadow;
            rendering.scale_blur_with_canvas = file.scale_blur_with_canvas;
            if let Some(canvas) = file.canvas {
                ensure!(
                    canvas
                        .into_iter()
                        .all(|length| (1..=32768).contains(&length)),
                    "Invalid canvas size"
                );
                project.resize_canvas(canvas);
            }
            project
        }
        SavedProject::Legacy(project) => project,
    };
    project.validate()?;
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Property;

    #[test]
    fn project_metadata_wraps_a_portable_subtitle_track() -> Result<()> {
        let mut project = Project {
            width: 640,
            height: 360,
            fps: 25.0,
            media: Some("video.mkv".into()),
            playhead: Some(1.5),
            ..Project::default()
        };
        let rendering = Arc::make_mut(&mut project.rendering);
        rendering.reference_size = Some([640, 360]);
        rendering.scale_outline_and_shadow = Some(false);
        project.add(1.0, 3.0, "Caption");
        project.cues[0].set_value(Property::Size, 1.0, 24.0, false);
        let mut bytes = Vec::new();
        write(&project, &mut bytes)?;

        assert_eq!(&bytes[..6], b"ETHP\x01\x00");
        let file: ProjectFile = ciborium::from_reader(&bytes[6..])?;
        assert_eq!(&file.subtitles[..6], b"ETHS\x01\x00");
        let mut track = super::super::eths::read(&file.subtitles)?;
        assert!(track.media.is_none() && track.playhead.is_none());
        assert_eq!(track.fps, Project::default().fps);
        track.fit_video_canvas([1280, 720]);
        assert_eq!(track.cues[0].sample(Property::Size, 1.0), 48.0);

        let restored = read(&bytes)?;
        assert_eq!(restored.media, project.media);
        assert_eq!(restored.playhead, project.playhead);
        assert_eq!(restored.fps, project.fps);
        assert_eq!(restored.canvas_size(), project.canvas_size());
        assert_eq!(restored.rendering, project.rendering);
        assert_eq!(restored.cues[0].sample(Property::Size, 1.0), 24.0);
        Ok(())
    }
}
