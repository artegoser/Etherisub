use std::collections::VecDeque;
use std::path::Path;

use crate::model::{FrameGrid, Project};

const LIMIT: usize = 100;

pub struct History {
    present: Project,
    saved: Option<Project>,
    undo: VecDeque<Project>,
    redo: Vec<Project>,
}

impl Default for History {
    fn default() -> Self {
        let present = Project::default();
        Self {
            saved: Some(present.clone()),
            present,
            undo: VecDeque::new(),
            redo: Vec::new(),
        }
    }
}

impl History {
    pub fn reset(&mut self, project: &Project, saved: bool) {
        self.present = project.clone();
        self.saved = saved.then(|| project.clone());
        self.undo.clear();
        self.redo.clear();
    }

    pub fn record(&mut self, project: &Project) {
        if self.present == *project {
            return;
        }
        if self.undo.len() == LIMIT {
            self.undo.pop_front();
        }
        self.undo
            .push_back(std::mem::replace(&mut self.present, project.clone()));
        self.redo.clear();
    }

    pub fn update_frame_grid(&mut self, project: &mut Project, frames: FrameGrid) -> bool {
        for state in std::iter::once(&mut self.present)
            .chain(&mut self.undo)
            .chain(&mut self.redo)
            .chain(&mut self.saved)
            .filter(|state| state.media == project.media)
        {
            state.apply_frame_grid(frames.clone());
        }
        project.apply_frame_grid(frames)
    }

    pub fn update_media_info(&mut self, project: &Project, fit_canvas: bool) {
        for state in std::iter::once(&mut self.present)
            .chain(&mut self.undo)
            .chain(&mut self.redo)
            .chain(&mut self.saved)
            .filter(|state| state.media == project.media)
        {
            state.fps = project.fps;
            if fit_canvas && state.cues.is_empty() && state.rendering.reference_size.is_none() {
                (state.width, state.height) = (project.width, project.height);
            }
        }
    }

    pub fn relink_media(&mut self, source: &Path, destination: &Path, saved: bool) {
        let checkpoint = self.saved.as_mut().filter(|_| saved);
        for project in std::iter::once(&mut self.present)
            .chain(&mut self.undo)
            .chain(&mut self.redo)
            .chain(checkpoint)
        {
            if project.media.as_deref() == Some(source) {
                project.media = Some(destination.to_owned());
            }
        }
    }

    pub fn saved(&mut self, project: &Project) {
        let mut saved = project.clone();
        if saved.frames.starts().is_empty()
            && saved.media == self.present.media
            && !self.present.frames.starts().is_empty()
        {
            saved.apply_frame_grid(self.present.frames.clone());
        }
        self.saved = Some(saved);
    }

    pub fn dirty(&self, project: &Project) -> bool {
        self.saved.as_ref() != Some(project)
    }

    pub fn has_saved_media(&self, project: &Project) -> bool {
        self.saved
            .as_ref()
            .is_some_and(|saved| saved.media == project.media)
    }

    pub fn subtitles_dirty(&self, project: &Project) -> bool {
        self.saved.as_ref().map_or_else(
            || {
                !project.cues.is_empty()
                    || !project.layers.is_empty()
                    || project.ass.is_some()
                    || !project.rendering.is_default()
                    || !project.speakers.is_empty()
                    || !project.styles.is_empty()
            },
            |saved| {
                saved.cues != project.cues
                    || saved.layers != project.layers
                    || saved.ass != project.ass
                    || saved.rendering != project.rendering
                    || saved.speakers != project.speakers
                    || saved.styles != project.styles
            },
        )
    }

    pub fn restore(&mut self, current: &Project, forward: bool) -> Option<Project> {
        self.record(current);
        if forward {
            let next = self.redo.pop()?;
            self.undo
                .push_back(std::mem::replace(&mut self.present, next));
        } else {
            let previous = self.undo.pop_back()?;
            self.redo
                .push(std::mem::replace(&mut self.present, previous));
        }
        Some(self.present.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_and_redo_keep_the_writable_media_copy() {
        let source = Path::new("source.mkv");
        let destination = Path::new("copy.mkv");
        let mut project = Project {
            media: Some(source.into()),
            ..Project::default()
        };
        let mut history = History::default();
        history.reset(&project, true);
        project.add(0.0, 2.0, "New cue");
        history.record(&project);
        project = history.restore(&project, false).unwrap();
        history.relink_media(source, destination, true);
        project.media = Some(destination.into());

        assert!(!history.dirty(&project));
        let edited = history.restore(&project, true).unwrap();
        assert_eq!(edited.media.as_deref(), Some(destination));
        assert_eq!(edited.cues[0].text, "New cue");
        assert_eq!(history.restore(&edited, false), Some(project));
    }

    #[test]
    fn undo_redo_restore_a_whole_edit_and_saved_state() {
        let mut history = History::default();
        let mut project = Project::default();
        project.add(0.0, 2.0, "Hello");
        history.record(&project);
        history.saved(&project);
        project.cues[0].start = 0.2;
        project.cues[0].end = 4.0;
        let edited = project.clone();
        let restored = history.restore(&project, false).unwrap();
        assert_eq!((restored.cues[0].start, restored.cues[0].end), (0.0, 2.0));
        assert!(!history.dirty(&restored));
        assert_eq!(history.restore(&restored, true), Some(edited));
    }

    #[test]
    fn new_edit_discards_redo() {
        let mut history = History::default();
        let mut project = Project::default();
        project.add(1.0, 3.0, "A");
        history.record(&project);
        let mut restored = history.restore(&project, false).unwrap();
        restored.add(2.0, 5.0, "B");
        assert!(history.restore(&restored, true).is_none());
    }

    #[test]
    fn late_frame_index_aligns_saved_and_undo_states_without_an_edit() {
        let mut project = Project {
            media: Some("video.mkv".into()),
            ..Project::default()
        };
        project.add(0.028, 0.164, "Original");
        let mut history = History::default();
        history.reset(&project, true);
        let saved_before_indexing = project.clone();
        project.cues[0].text = "Changed".into();
        history.record(&project);
        project = history.restore(&project, false).unwrap();
        let frames = FrameGrid::new(vec![0.0, 0.031, 0.082, 0.160], 0.22, 24.0);

        assert!(history.update_frame_grid(&mut project, frames));
        history.saved(&saved_before_indexing);
        assert!(!history.dirty(&project));
        assert_eq!((project.cues[0].start, project.cues[0].end), (0.031, 0.160));
        let changed = history.restore(&project, true).unwrap();
        assert_eq!(changed.cues[0].text, "Changed");
        assert_eq!((changed.cues[0].start, changed.cues[0].end), (0.031, 0.160));
        assert_eq!(history.restore(&changed, false), Some(project.clone()));
        assert!(history.restore(&project, false).is_none());
    }

    #[test]
    fn media_changes_do_not_trigger_the_subtitle_warning() {
        let mut history = History::default();
        let mut project = Project {
            media: Some("video.mkv".into()),
            fps: 25.0,
            ..Project::default()
        };
        assert!(history.dirty(&project));
        assert!(!history.subtitles_dirty(&project));

        project.add(0.0, 2.0, "Hello");
        assert!(history.subtitles_dirty(&project));
        history.saved(&project);
        project.cues.clear();
        assert!(history.subtitles_dirty(&project));
    }
}
