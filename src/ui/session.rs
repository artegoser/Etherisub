use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use super::{Editor, settings};
use crate::formats::Format;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Session {
    project: Option<RecentProject>,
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
        File::open(path)
            .ok()
            .and_then(|file| serde_json::from_reader(file).ok())
            .unwrap_or_default()
    }

    pub fn recent_project(&self) -> Option<RecentProject> {
        let project = self.project.as_ref()?;
        (project.path.is_absolute()
            && Format::from_path(&project.path).ok() == Some(Format::Project))
        .then(|| project.clone())
    }

    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }

    fn apply(&mut self, update: &Update) -> bool {
        match update {
            Update::Project(project) if self.project.as_ref() != Some(project) => {
                self.project = Some(project.clone());
            }
            Update::Playhead(project)
                if self.project.as_ref().is_some_and(|last| {
                    last.path == project.path && last.playhead != project.playhead
                }) =>
            {
                self.project = Some(project.clone());
            }
            Update::ForgetProject(path)
                if self
                    .project
                    .as_ref()
                    .is_some_and(|project| project.path == *path) =>
            {
                self.project = None;
            }
            Update::Directory(directory) if self.directory.as_ref() != Some(directory) => {
                self.directory = Some(directory.clone());
            }
            _ => return false,
        }
        true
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
        if let Some(path) = self.path.clone() {
            self.update_session(Update::Project(RecentProject { path, playhead }));
        }
    }

    pub(super) fn remember_playhead(&mut self) {
        if self.history.has_saved_media(&self.project)
            && let Some(path) = self.path.clone()
        {
            self.update_session(Update::Playhead(RecentProject {
                path,
                playhead: Some(self.time),
            }));
        }
    }
}
