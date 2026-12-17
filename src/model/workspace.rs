use std::collections::BTreeMap;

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
}

impl Workspace {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.active <= self.others.len(), "Invalid active tab");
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
