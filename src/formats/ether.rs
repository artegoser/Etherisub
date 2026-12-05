use std::io::Write;

use anyhow::{Context, Result, ensure};

use crate::model::Project;

const MAGIC: &[u8; 4] = b"ETHR";
const VERSION: u16 = 2;

pub(super) fn write(project: &Project, out: &mut impl Write) -> Result<()> {
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    ciborium::into_writer(project, out).context("Encode Etherisub project")
}

pub(super) fn read(bytes: &[u8]) -> Result<Project> {
    let project = if let Some(payload) = bytes.strip_prefix(MAGIC) {
        let (version, mut payload) = payload
            .split_first_chunk::<2>()
            .context("Truncated Etherisub project header")?;
        let version = u16::from_le_bytes(*version);
        ensure!(
            matches!(version, 1 | VERSION),
            "Unsupported Etherisub project format version {version}"
        );
        let project = ciborium::from_reader(&mut payload).context("Decode Etherisub project")?;
        ensure!(payload.is_empty(), "Trailing data in Etherisub project");
        project
    } else {
        let text = std::str::from_utf8(bytes)?.trim_start_matches('\u{feff}');
        let mut project: Project = serde_json::from_str(text).context("Decode JSON project")?;
        for cue in &mut project.cues {
            super::ass_drawing::promote_project_cue(cue);
        }
        project
    };
    project.validate()?;
    Ok(project)
}
