use super::{Format, Project, ass, encode, is_project_json, native, timed_text};
use anyhow::{Context, Result};
use std::{
    collections::BTreeMap,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Report {
    pub groups: Vec<(u64, usize)>,
    issues: BTreeMap<&'static str, Vec<u64>>,
}

impl Report {
    pub fn issue(&mut self, id: u64, message: &'static str) {
        self.issues.entry(message).or_default().push(id);
    }
}

/// The file being reviewed is the one that will be installed. Dropping it
/// cancels the export and leaves any existing destination untouched.
pub(crate) struct PreparedExport {
    file: tempfile::NamedTempFile,
    pub path: PathBuf,
    pub summary: String,
    pub details: Vec<String>,
    warnings: Vec<&'static str>,
}

impl PreparedExport {
    pub fn new(project: &Project, path: &Path, review: bool) -> Result<Self> {
        let format = Format::from_path(path)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        let mut report = Report::default();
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
            } else if review
                && matches!(
                    format,
                    Format::Ass | Format::Ssa | Format::Srt | Format::Vtt
                )
            {
                project.validate()?;
                match format {
                    Format::Ass | Format::Ssa => ass::encode_mapped(
                        project,
                        &mut out,
                        if format == Format::Ssa {
                            ass::Mode::Ssa
                        } else {
                            ass::Mode::Ass
                        },
                        Some(&mut report),
                    )?,
                    _ => timed_text::write(project, format, &mut out, Some(&mut report))?,
                }
            } else {
                encode(project, format, &mut out)?
            };
            out.flush()?;
        }
        file.as_file().sync_all()?;
        let mut summary = String::new();
        let mut details = Vec::new();
        if review {
            let bytes = file.as_file().metadata()?.len();
            let count = project.cues.len();
            let events = if report.groups.is_empty() {
                count
            } else {
                report.groups.iter().map(|(_, n)| n).sum()
            };
            summary = format!("{count} cues  ·  {events} output events  ·  {bytes} bytes");
            if matches!(format, Format::Ass | Format::Ssa) {
                let single = report.groups.iter().filter(|(_, n)| *n == 1).count();
                details.push(format!("{single} cues fit in a single event each."));
                let mut split: Vec<_> = report.groups.iter().filter(|(_, n)| *n > 1).collect();
                split.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
                if !split.is_empty() {
                    let examples = split
                        .iter()
                        .take(6)
                        .map(|(id, n)| format!("#{id} ({n})"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    details.push(format!(
                        "{} cues use multiple events, including {examples}.",
                        split.len()
                    ));
                }
            }
            for &warning in &warnings {
                let mut detail = warning.to_string();
                if let Some(ids) = report.issues.get(warning) {
                    let examples = ids
                        .iter()
                        .take(10)
                        .map(|id| format!("#{id}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    detail.push_str(&format!(" · {examples}"));
                    if ids.len() > 10 {
                        detail.push_str(&format!(" and {} more", ids.len() - 10));
                    }
                }
                details.push(detail);
            }
        }
        Ok(Self {
            file,
            path: path.to_owned(),
            summary,
            details,
            warnings,
        })
    }

    pub fn save(self) -> Result<Vec<&'static str>> {
        self.file
            .persist(&self.path)
            .with_context(|| format!("Save {}", self.path.display()))?;
        Ok(self.warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Property, Value};
    #[test]
    fn reviewing_an_export_reports_actual_events_and_cancel_keeps_destination() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = Project::default();
        p.add(0., 2., "A");
        let t = p.cues[0].track_mut(Property::X);
        for (at, x) in [(0., 0.2), (1., 0.4), (2., 0.2)] {
            t.set_key(at, Value::Scalar(x));
        }
        let path = dir.path().join("test.ass");
        std::fs::write(&path, "previous")?;
        let pending = PreparedExport::new(&p, &path, true)?;
        assert!(pending.summary.contains("2 output events"));
        drop(pending);
        assert_eq!(std::fs::read_to_string(&path)?, "previous");
        let path = path.with_extension("srt");
        let pending = PreparedExport::new(&p, &path, true)?;
        assert!(pending.details.iter().any(|d| d.contains("#1")));
        let summary = pending.summary.clone();
        pending.save()?;
        assert!(summary.contains(&format!("{} bytes", std::fs::metadata(path)?.len())));
        Ok(())
    }
}
