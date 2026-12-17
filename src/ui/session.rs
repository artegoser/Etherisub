use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use super::{Editor, settings};
use crate::formats::Format;

const RECENT_PROJECT_LIMIT: usize = 10;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Session {
    #[serde(skip_serializing)]
    project: Option<RecentProject>,
    recent_projects: Vec<RecentProject>,
    directory: Option<PathBuf>,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub(super) struct RecentProject {
    pub path: PathBuf,
    pub playhead: Option<f64>,
}

pub(super) enum Update {
    Project(RecentProject),
    Playhead(RecentProject),
    ForgetProject(PathBuf),
    Directory(PathBuf),
}

impl Session {
    pub fn load() -> Self {
        let mut session = state_dir()
            .map(|dir| Self::read(&dir.join("session.json")))
            .unwrap_or_default();
        session.directory = session
            .directory
            .filter(|path| path.is_absolute() && path.is_dir());
        session
    }

    fn read(path: &Path) -> Self {
        let mut session: Self = File::open(path)
            .ok()
            .and_then(|file| serde_json::from_reader(file).ok())
            .unwrap_or_default();
        if let Some(project) = session.project.take() {
            session.apply(&Update::Project(project));
        }
        session.recent_projects.retain(RecentProject::valid_path);
        session.recent_projects.truncate(RECENT_PROJECT_LIMIT);
        session
    }

    pub fn recent_projects(&self) -> &[RecentProject] {
        &self.recent_projects
    }

    pub fn playhead(&self, path: &Path) -> Option<f64> {
        self.recent_projects
            .iter()
            .find(|project| project.path == path)?
            .playhead
            .filter(|time| time.is_finite() && *time >= 0.0)
    }

    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }

    fn apply(&mut self, update: &Update) -> bool {
        match update {
            Update::Project(project)
                if project.valid_path() && self.recent_projects.first() != Some(project) =>
            {
                self.recent_projects
                    .retain(|entry| entry.path != project.path);
                self.recent_projects.insert(0, project.clone());
                self.recent_projects.truncate(RECENT_PROJECT_LIMIT);
            }
            Update::Playhead(project) => {
                let Some(entry) = self
                    .recent_projects
                    .iter_mut()
                    .find(|entry| entry.path == project.path && entry.playhead != project.playhead)
                else {
                    return false;
                };
                entry.playhead = project.playhead;
            }
            Update::ForgetProject(path) => {
                let len = self.recent_projects.len();
                self.recent_projects.retain(|entry| entry.path != *path);
                return self.recent_projects.len() != len;
            }
            Update::Directory(directory) if self.directory.as_ref() != Some(directory) => {
                self.directory = Some(directory.clone());
            }
            _ => return false,
        }
        true
    }
}

impl RecentProject {
    fn valid_path(&self) -> bool {
        self.path.is_absolute() && Format::from_path(&self.path).ok() == Some(Format::Project)
    }
}

fn state_dir() -> Option<PathBuf> {
    Some(settings::config_dir()?.join("etherisub"))
}

impl Update {
    pub fn persist(&self) -> Result<()> {
        let directory = state_dir().context("Find Etherisub configuration directory")?;
        fs::create_dir_all(&directory)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join("session.lock"))?;
        lock.lock()?;
        let path = directory.join("session.json");
        let mut session = Session::read(&path);
        if session.apply(self) {
            let mut file = tempfile::NamedTempFile::new_in(&directory)?;
            serde_json::to_writer(&mut file, &session)?;
            file.persist(path)?;
        }
        Ok(())
    }
}

impl Editor {
    pub(super) fn update_session(&mut self, update: Update) {
        if self.session.apply(&update) || matches!(update, Update::Project(_)) {
            self.recovery.persist_session(update);
        }
    }

    pub(super) fn remember_project(&mut self, playhead: Option<f64>) {
        if let Some(path) = self.document.path.clone() {
            self.update_session(Update::Project(RecentProject { path, playhead }));
        }
    }

    pub(super) fn remember_playhead(&mut self) {
        if !self.episodes.multiple()
            && self.document.has_saved_media()
            && let Some(path) = self.document.path.clone()
        {
            self.update_session(Update::Playhead(RecentProject {
                path,
                playhead: Some(self.playback.time),
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_session_keeps_the_reopen_path_and_playhead() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("episode.ether");
        let session_path = directory.path().join("session.json");
        fs::write(
            &session_path,
            serde_json::to_vec(&serde_json::json!({
                "project": { "path": path, "playhead": 12.5 }
            }))?,
        )?;
        let session = Session::read(&session_path);
        assert_eq!(session.recent_projects()[0].path, path);
        assert_eq!(session.playhead(&path), Some(12.5));
        fs::write(&session_path, serde_json::to_vec(&session)?)?;
        assert_eq!(Session::read(&session_path).playhead(&path), Some(12.5));
        Ok(())
    }

    #[test]
    fn recent_projects_are_bounded_and_resume_updates_keep_order() {
        let mut session = Session::default();
        let directory = std::env::temp_dir();
        let entry = |index| RecentProject {
            path: directory.join(format!("{index}.ether")),
            playhead: None,
        };
        for index in 0..=RECENT_PROJECT_LIMIT {
            assert!(session.apply(&Update::Project(entry(index))));
        }
        assert_eq!(session.recent_projects().len(), RECENT_PROJECT_LIMIT);
        assert!(!session.recent_projects().contains(&entry(0)));

        assert!(session.apply(&Update::Playhead(RecentProject {
            playhead: Some(5.0),
            ..entry(1)
        })));
        assert_eq!(
            session.recent_projects().last().unwrap().path,
            entry(1).path
        );
        assert_eq!(session.playhead(&entry(1).path), Some(5.0));

        assert!(session.apply(&Update::Project(entry(2))));
        assert_eq!(session.recent_projects()[0].path, entry(2).path);
        assert_eq!(session.recent_projects().len(), RECENT_PROJECT_LIMIT);
        assert!(session.apply(&Update::ForgetProject(entry(1).path)));
        assert_eq!(session.recent_projects()[0].path, entry(2).path);
        assert_eq!(session.recent_projects().len(), RECENT_PROJECT_LIMIT - 1);
    }
}
