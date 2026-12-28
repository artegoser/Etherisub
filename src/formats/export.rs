mod comparison;
use super::{Format, Project, encode_report, is_project_json};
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
    reasons: BTreeMap<(u64, &'static str), String>,
}

impl Report {
    pub fn explain(&mut self, id: u64, message: &'static str, reason: String) {
        self.reasons.insert((id, message), reason);
    }

    pub fn issue(&mut self, id: u64, message: &'static str) {
        self.issues.entry(message).or_default().push(id);
    }
}

pub(crate) struct Diagnostic {
    pub message: String,
    pub cue: Option<u64>,
    pub warning: bool,
}

/// The file being reviewed is the one that will be installed. Dropping it
/// cancels the export and leaves any existing destination untouched.
pub(crate) struct PreparedExport {
    file: tempfile::NamedTempFile,
    pub path: PathBuf,
    pub summary: String,
    pub details: Vec<Diagnostic>,
    pub comparison: Option<Result<comparison::Comparison, String>>,
    pub format: Format,
    warnings: Vec<&'static str>,
}

pub(super) fn temporary_file(path: &Path) -> Result<tempfile::NamedTempFile> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(tempfile::NamedTempFile::new_in(parent)?)
}

impl PreparedExport {
    pub fn new(project: &Project, path: &Path, review: bool) -> Result<Self> {
        let format = Format::from_path(path)?;
        let mut file = temporary_file(path)?;
        let mut report = Report::default();
        let warnings;
        {
            let mut out = BufWriter::new(file.as_file_mut());
            warnings = if is_project_json(path) {
                project.validate()?;
                serde_json::to_writer_pretty(&mut out, project.with_storage_canvas().as_ref())?;
                writeln!(out)?;
                Vec::new()
            } else {
                encode_report(project, format, &mut out, review.then_some(&mut report))?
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
                details.push(Diagnostic {
                    message: format!("{single} cues fit in a single event each."),
                    cue: None,
                    warning: false,
                });
                for &(id, count) in &report.groups {
                    if count > 1 {
                        details.push(Diagnostic {
                            message: format!("#{id} · {count} output events"),
                            cue: Some(id),
                            warning: false,
                        });
                    }
                }
            }
            for &warning in &warnings {
                if let Some(ids) = report.issues.get(warning) {
                    for &id in ids {
                        let reason = report
                            .reasons
                            .get(&(id, warning))
                            .map(|s| format!(" · {s}"))
                            .unwrap_or_default();
                        details.push(Diagnostic {
                            message: format!("#{id} · {warning}{reason}"),
                            cue: Some(id),
                            warning: true,
                        });
                    }
                } else {
                    details.push(Diagnostic {
                        message: warning.to_owned(),
                        cue: None,
                        warning: true,
                    });
                }
            }
            details.sort_by_key(|d| !d.warning);
        }
        let comparison = (review && !project.cues.is_empty()).then(|| {
            comparison::compare(project, format, file.path()).map_err(|e| format!("{e:#}"))
        });
        Ok(Self {
            file,
            path: path.to_owned(),
            summary,
            details,
            comparison,
            format,
            warnings,
        })
    }

    pub fn save(self) -> Result<Vec<&'static str>> {
        self.save_to_destination(true)
    }

    pub fn save_to_destination(self, overwrite: bool) -> Result<Vec<&'static str>> {
        if overwrite {
            self.file.persist(&self.path)
        } else {
            self.file.persist_noclobber(&self.path)
        }
        .with_context(|| format!("Save {}", self.path.display()))?;
        Ok(self.warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Property, Value};
    #[test]
    fn sampling_reports_only_the_rejected_track() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = Project::default();
        p.add(0., 1., "A");
        for (property, start, end) in [(Property::Size, 25., 35.), (Property::X, 0.1, 0.5)] {
            let t = p.cues[0].track_mut(property);
            t.set_key(0., Value::Scalar(start));
            t.set_key(1., Value::Scalar(end));
        }
        p.cues[0].track_mut(Property::X).keys[0].curve.hold = true;
        let pending = PreparedExport::new(&p, &dir.path().join("test.ass"), true)?;
        let d = pending
            .details
            .iter()
            .find(|d| d.message.contains("sampled"))
            .unwrap();
        assert_eq!(d.cue, Some(1));
        assert!(
            d.message
                .ends_with(&format!("{} (hold interpolation)", Property::X.label())),
            "{}",
            d.message
        );
        assert!(!d.message.contains(Property::Size.label()));
        Ok(())
    }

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
        assert!(
            !pending
                .details
                .iter()
                .any(|d| d.message.contains("sampled"))
        );
        let comparison = pending
            .comparison
            .as_ref()
            .unwrap()
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        assert_eq!(comparison.panels.len(), 3);
        assert!(comparison.panels[0].iter().any(|b| *b != 0));
        assert!(comparison.panels[1].iter().any(|b| *b != 0));
        drop(pending);
        assert_eq!(std::fs::read_to_string(&path)?, "previous");
        let path = path.with_extension("srt");
        let pending = PreparedExport::new(&p, &path, true)?;
        assert!(
            pending
                .details
                .iter()
                .any(|d| d.message.contains("#1") && d.cue == Some(1) && d.warning)
        );
        let summary = pending.summary.clone();
        pending.save()?;
        assert!(summary.contains(&format!("{} bytes", std::fs::metadata(path)?.len())));
        Ok(())
    }
}
