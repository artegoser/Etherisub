use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use crate::model::{Project, StyleLibrary, Workspace};

const MAGIC: &[u8; 4] = b"ETHP";
const SINGLE: u16 = 1;
const WORKSPACE: u16 = 2;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceFile {
    active: usize,
    tabs: Vec<ProjectFile>,
    library: StyleLibrary,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    groups: BTreeMap<usize, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    titles: BTreeMap<usize, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    folders: BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    subtitles: ByteBuf,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    placements: BTreeMap<u64, crate::model::Placement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    media: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    playhead: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    markers: Vec<f64>,
    fps: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    canvas: Option<[u32; 2]>,
}

pub(super) fn write(project: &Project, out: &mut impl Write) -> Result<Vec<&'static str>> {
    out.write_all(MAGIC)?;
    if let Some(workspace) = &project.workspace {
        workspace.validate()?;
        let mut tabs = workspace
            .others
            .iter()
            .map(encode_tab)
            .collect::<Result<Vec<_>>>()?;
        tabs.insert(workspace.active, encode_tab(project)?);
        let file = WorkspaceFile {
            active: workspace.active,
            tabs,
            library: workspace.library.clone(),
            groups: workspace.groups.clone(),
            titles: workspace.titles.clone(),
            folders: workspace.folders.clone(),
        };
        out.write_all(&WORKSPACE.to_le_bytes())?;
        ciborium::into_writer(&file, out).context("Encode project tabs")?;
    } else {
        out.write_all(&SINGLE.to_le_bytes())?;
        ciborium::into_writer(&encode_tab(project)?, out).context("Encode Etherisub project")?;
    }
    Ok(Vec::new())
}

fn encode_tab(project: &Project) -> Result<ProjectFile> {
    let mut subtitles = Vec::new();
    let mut track = project.clone();
    track.workspace = None;
    super::eths::write_track(track, &mut subtitles)?;
    Ok(ProjectFile {
        subtitles: ByteBuf::from(subtitles),
        placements: project
            .cues
            .iter()
            .filter_map(|c| c.original_placement.clone().map(|reset| (c.id, reset)))
            .collect(),
        media: project.media.clone(),
        playhead: project.playhead,
        markers: project.markers.clone(),
        fps: project.fps,
        canvas: (!project.canvas_from_video
            && (project.fixed_canvas || project.canvas_size() != crate::model::DEFAULT_CANVAS))
            .then(|| project.canvas_size()),
    })
}

pub(super) fn read(bytes: &[u8]) -> Result<Project> {
    let payload = bytes
        .strip_prefix(MAGIC)
        .context("Invalid Etherisub project signature")?;
    let (version, mut payload) = payload
        .split_first_chunk::<2>()
        .context("Truncated Etherisub project header")?;
    let version = u16::from_le_bytes(*version);
    let project = match version {
        SINGLE => {
            decode_tab(ciborium::from_reader(&mut payload).context("Decode Etherisub project")?)?
        }
        WORKSPACE => {
            let WorkspaceFile {
                active,
                mut tabs,
                groups,
                titles,
                folders,
                library,
            } = ciborium::from_reader(&mut payload).context("Decode project tabs")?;
            ensure!(active < tabs.len(), "Invalid active tab");

            let mut project = decode_tab(tabs.remove(active))?;
            let others = tabs.into_iter().map(decode_tab).collect::<Result<_>>()?;
            project.workspace = Some(
                Workspace {
                    active,
                    others,
                    groups,
                    titles,
                    folders,
                    library,
                }
                .into(),
            );
            project.validate()?;
            project
        }
        _ => anyhow::bail!("Unsupported Etherisub project format version {version}"),
    };
    ensure!(payload.is_empty(), "Trailing data in Etherisub project");
    Ok(project)
}

fn decode_tab(mut file: ProjectFile) -> Result<Project> {
    let mut project = super::eths::read_at(
        &file.subtitles,
        file.canvas.unwrap_or(crate::model::DEFAULT_CANVAS),
    )
    .context("Decode project subtitles")?;
    for cue in &mut project.cues {
        if let Some(reset) = file.placements.remove(&cue.id) {
            cue.original_placement = Some(reset);
        }
    }
    ensure!(file.placements.is_empty(), "Placement for an unknown cue");
    project.fixed_canvas = file.canvas.is_some();
    project.media = file.media;
    project.playhead = file.playhead;
    project.markers = file.markers;
    project.fps = file.fps;
    project.validate()?;
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Property;
    use std::sync::Arc;

    #[test]
    fn project_metadata_wraps_a_portable_subtitle_track() -> Result<()> {
        let mut project = Project {
            width: 640,
            height: 360,
            fps: 25.0,
            media: Some("video.mkv".into()),
            playhead: Some(1.5),
            markers: vec![1.5],
            ..Project::default()
        };
        let rendering = Arc::make_mut(&mut project.rendering);
        rendering.reference_size = Some([640, 360]);
        rendering.scale_outline_and_shadow = Some(false);
        project.add(1.0, 3.0, "Caption");
        project.cues[0].set_value(Property::Size, 1.0, 24.0);
        project.cues[0].remember_placement();
        let mut bytes = Vec::new();
        write(&project, &mut bytes)?;

        assert_eq!(&bytes[..6], b"ETHP\x01\x00");
        let file: ProjectFile = ciborium::from_reader(&bytes[6..])?;
        assert_eq!(&file.subtitles[..6], b"ETHS\x01\x00");
        let mut standalone = Vec::new();
        super::super::eths::write(&project, &mut standalone)?;
        assert_eq!(&file.subtitles[..], standalone);
        let mut track = super::super::eths::read(&file.subtitles)?;
        assert_eq!(track.rendering, project.rendering);
        assert_eq!(track.canvas_size(), crate::model::DEFAULT_CANVAS);
        assert!(track.media.is_none() && track.playhead.is_none());
        assert_eq!(track.fps, Project::default().fps);
        track.fit_video_canvas([1280, 720]);
        assert_eq!(track.cues[0].sample(Property::Size, 1.0), 48.0);

        let restored = read(&bytes)?;
        assert_eq!(
            restored.cues[0].original_placement,
            project.cues[0].original_placement
        );
        assert_eq!(restored.media, project.media);
        assert_eq!(restored.playhead, project.playhead);
        assert_eq!(restored.markers, project.markers);
        assert!(track.markers.is_empty());
        assert_eq!(restored.fps, project.fps);
        assert_eq!(restored.canvas_size(), project.canvas_size());
        assert_eq!(restored.rendering, project.rendering);
        assert_eq!(restored.cues[0].sample(Property::Size, 1.0), 24.0);
        Ok(())
    }
}
