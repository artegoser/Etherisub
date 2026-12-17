use std::collections::{BTreeMap, BTreeSet};

use super::{
    Project,
    track_tools::{CueStyle, valid_style_name},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

/// Only project file snapshots carry this data. Each live editor document and
/// its undo history contain exactly one track.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Workspace {
    /// Position of the main project among the other tabs, in display order.
    pub active: usize,
    pub others: Vec<Project>,
    pub library: StyleLibrary,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<usize, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub titles: BTreeMap<usize, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub folders: BTreeSet<String>,
}

impl Workspace {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.active <= self.others.len(), "Invalid active tab");
        for (&index, name) in self.groups.iter().chain(&self.titles) {
            ensure!(
                index <= self.others.len()
                    && !name.trim().is_empty()
                    && !name.chars().any(char::is_control),
                "Invalid tab or group name"
            );
        }
        for name in &self.folders {
            ensure!(
                !name.trim().is_empty() && !name.chars().any(char::is_control),
                "Invalid video folder"
            );
        }
        for tab in &self.others {
            ensure!(tab.workspace.is_none(), "Nested project tabs");
            tab.validate()?;
        }
        self.library.validate()
    }
}

/// Styles use the same normalized units as clipboard transfers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StyleLibrary {
    pub styles: BTreeMap<String, CueStyle>,
    pub folders: BTreeMap<String, StyleLibrary>,
}

impl StyleLibrary {
    pub fn validate(&self) -> Result<()> {
        for (name, style) in &self.styles {
            ensure!(
                valid_style_name(name) && style.valid(),
                "Invalid library style {name}"
            );
        }
        for (name, folder) in &self.folders {
            ensure!(
                !name.trim().is_empty() && !name.chars().any(char::is_control),
                "Invalid folder name"
            );
            folder.validate()?;
        }
        Ok(())
    }
}

impl StyleLibrary {
    pub fn folder(&self, path: &[String]) -> Option<&Self> {
        path.iter()
            .try_fold(self, |folder, name| folder.folders.get(name))
    }

    pub fn folder_mut(&mut self, path: &[String]) -> Option<&mut Self> {
        path.iter()
            .try_fold(self, |folder, name| folder.folders.get_mut(name))
    }

    pub fn paths(&self) -> Vec<Vec<String>> {
        fn visit(folder: &StyleLibrary, path: &mut Vec<String>, paths: &mut Vec<Vec<String>>) {
            paths.push(path.clone());
            for (name, child) in &folder.folders {
                path.push(name.clone());
                visit(child, path, paths);
                path.pop();
            }
        }
        let mut paths = Vec::new();
        visit(self, &mut Vec::new(), &mut paths);
        paths
    }

    pub fn insert(&mut self, name: &str, style: CueStyle) -> String {
        let name = super::track_tools::unique_style_name(&self.styles, name);
        self.styles.insert(name.clone(), style);
        name
    }

    pub fn move_style(&mut self, from: &[String], name: &str, to: &[String]) -> Option<String> {
        self.folder(to)?;
        let style = self.folder_mut(from)?.styles.remove(name)?;
        Some(self.folder_mut(to)?.insert(name, style))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copying_between_libraries_and_moving_preserve_both_versions() {
        let mut video = Project::default();
        let id = video.add(0., 1., "Hello");
        video.save_style(id, "Dialogue", 0.);
        let original = video.portable_style(&video.styles["Dialogue"]);
        let mut global = StyleLibrary::default();
        global.insert("Dialogue", original.clone());
        let mut project = StyleLibrary::default();
        project
            .folders
            .entry("Cast".into())
            .or_default()
            .folders
            .entry("Leads".into())
            .or_default();
        let path = vec!["Cast".into(), "Leads".into()];
        let nested = project.folder_mut(&path).unwrap();
        nested.insert("Dialogue", global.styles["Dialogue"].clone());
        nested.styles.get_mut("Dialogue").unwrap().font = "Inter".into();
        assert_eq!(global.styles["Dialogue"], original);
        project.insert("Dialogue", original.clone());
        assert_eq!(
            project.move_style(&path, "Dialogue", &[]).as_deref(),
            Some("Dialogue 2")
        );
        assert!(project.folder(&path).unwrap().styles.is_empty());
        assert_eq!(project.styles["Dialogue"], original);
        assert!(
            project
                .move_style(&[], "Dialogue 2", &["Missing".into()])
                .is_none()
        );
        let name = global.insert("Dialogue", project.styles["Dialogue 2"].clone());
        assert_eq!(global.styles[&name].font, "Inter");
        assert_eq!(global.styles["Dialogue"], original);
    }
}
