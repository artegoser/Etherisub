use std::io::Write;

use anyhow::{Context, Result, ensure};

use crate::model::Project;

const MAGIC: &[u8; 4] = b"ETHP";
const VERSION: u16 = 2;

pub(super) fn write(project: &Project, out: &mut impl Write) -> Result<Vec<&'static str>> {
    let (project, warnings) = super::native::project(project);
    let project = project.with_storage_canvas();
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    ciborium::into_writer(project.as_ref(), out).context("Encode Etherisub project")?;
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
        matches!(version, 1 | VERSION),
        "Unsupported Etherisub project format version {version}"
    );
    let project: Project =
        ciborium::from_reader(&mut payload).context("Decode Etherisub project")?;
    ensure!(payload.is_empty(), "Trailing data in Etherisub project");
    project.validate()?;
    Ok(project)
}
