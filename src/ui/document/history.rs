use std::collections::VecDeque;
use std::path::Path;

use crate::model::{FrameGrid, Project};

const LIMIT: usize = 100;

/// A cue patch only carries the canvas and media context required to resize it
/// when video metadata arrives late. Structural edits keep a full snapshot.
struct Entry {
    state: Project,
    slots: Option<Vec<usize>>,
}

impl Entry {
    fn full(project: Project) -> Self {
        Self {
            state: project,
            slots: None,
        }
    }

    fn patch(present: &mut Project, project: &Project, slots: Vec<usize>) -> Self {
        let cues = slots
            .iter()
            .map(|&i| std::mem::replace(&mut present.cues[i], project.cues[i].clone()))
            .collect();
        Self {
            state: Project {
                width: present.width,
                height: present.height,
                media: present.media.clone(),
                rendering: present.rendering.clone(),
                canvas_from_video: present.canvas_from_video,
                cues,
                ..Project::default()
            },
            slots: Some(slots),
        }
    }

    fn swap(mut self, present: &mut Project) -> Self {
        if let Some(slots) = &self.slots {
            for (&index, cue) in slots.iter().zip(&mut self.state.cues) {
                debug_assert_eq!(cue.id, present.cues[index].id);
                std::mem::swap(&mut present.cues[index], cue);
            }
        } else {
            std::mem::swap(present, &mut self.state);
        }
        self
    }

    fn matches(&self, present: &Project) -> bool {
        match &self.slots {
            None => self.state == *present,
            Some(slots) => slots
                .iter()
                .zip(&self.state.cues)
                .all(|(&index, cue)| present.cues.get(index) == Some(cue)),
        }
    }
}

pub struct History {
    present: Project,
    saved: Option<Project>,
    undo: VecDeque<Entry>,
    redo: Vec<Entry>,
    caption_edit: Option<u64>,
}

impl Default for History {
    fn default() -> Self {
        let present = Project::default();
        Self {
            saved: Some(present.clone()),
            present,
            undo: VecDeque::new(),
            redo: Vec::new(),
            caption_edit: None,
        }
    }
}

impl History {
    pub fn reset(&mut self, project: &Project, saved: bool) {
        self.present = project.clone();
        self.saved = saved.then(|| project.clone());
        self.undo.clear();
        self.redo.clear();
        self.caption_edit = None;
    }

    pub fn record(&mut self, project: &Project) {
        self.finish_caption_edit();
        let p = &mut self.present;
        let same_context = p.version == project.version
            && p.width == project.width
            && p.height == project.height
            && p.canvas_from_video == project.canvas_from_video
            && p.fps == project.fps
            && p.media == project.media
            && p.playhead == project.playhead
            && p.markers == project.markers
            && p.layers == project.layers
            && p.speakers == project.speakers
            && p.styles == project.styles
            && p.ass == project.ass
            && p.rendering == project.rendering;
        let slots: Option<Vec<_>> = if same_context && p.cues.len() == project.cues.len() {
            p.cues
                .iter()
                .zip(&project.cues)
                .enumerate()
                .filter(|(_, (a, b))| a != b)
                .map(|(i, (a, b))| (a.id == b.id).then_some(i))
                .collect()
        } else {
            None
        };
        let entry = match slots {
            Some(slots) if slots.is_empty() => return,
            Some(slots) => Entry::patch(p, project, slots),
            None => Entry::full(std::mem::replace(p, project.clone())),
        };
        self.undo.push_back(entry);
        self.commit_edit();
    }

    pub fn record_caption_edit(&mut self, project: &Project, index: usize) {
        let cue = &project.cues[index];
        if self.present.cues.len() != project.cues.len() || self.present.cues[index].id != cue.id {
            self.record(project);
            return;
        }
        if self.caption_edit == Some(cue.id) {
            self.present.cues[index].clone_from(cue);
        } else {
            self.finish_caption_edit();
            if self.present.cues[index] != *cue {
                self.undo
                    .push_back(Entry::patch(&mut self.present, project, vec![index]));
                self.caption_edit = Some(cue.id);
            }
        }
    }

    pub fn finish_caption_edit(&mut self) {
        if self.caption_edit.take().is_none() {
            return;
        }
        if self
            .undo
            .back()
            .is_some_and(|entry| entry.matches(&self.present))
        {
            self.undo.pop_back();
        } else {
            self.commit_edit();
        }
    }

    fn commit_edit(&mut self) {
        if self.undo.len() > LIMIT {
            self.undo.pop_front();
        }
        self.redo.clear();
    }

    pub fn update_frame_grid(&mut self, project: &mut Project, frames: FrameGrid) {
        for state in std::iter::once(&mut self.present)
            .chain(
                self.undo
                    .iter_mut()
                    .chain(&mut self.redo)
                    .map(|entry| &mut entry.state),
            )
            .chain(&mut self.saved)
            .filter(|state| state.media == project.media)
        {
            state.apply_frame_grid(frames.clone());
        }
        project.apply_frame_grid(frames)
    }

    pub fn update_media_info(&mut self, project: &Project, update_fps: bool) {
        for state in std::iter::once(&mut self.present)
            .chain(
                self.undo
                    .iter_mut()
                    .chain(&mut self.redo)
                    .map(|entry| &mut entry.state),
            )
            .chain(&mut self.saved)
            .filter(|state| state.media == project.media)
        {
            if project.canvas_from_video {
                state.fit_video_canvas(project.canvas_size());
            }
            if update_fps {
                state.fps = project.fps;
            }
        }
    }

    pub fn relink_media(&mut self, source: &Path, destination: &Path, saved: bool) {
        let checkpoint = self.saved.as_mut().filter(|_| saved);
        for project in std::iter::once(&mut self.present)
            .chain(
                self.undo
                    .iter_mut()
                    .chain(&mut self.redo)
                    .map(|entry| &mut entry.state),
            )
            .chain(checkpoint)
        {
            if project.media.as_deref() == Some(source) {
                project.media = Some(destination.to_owned());
            }
        }
    }

    pub fn saved(&mut self, project: &Project) {
        let mut saved = project.clone();
        if saved.media == self.present.media && self.present.canvas_from_video {
            saved.fit_video_canvas(self.present.canvas_size());
        }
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
            self.undo.push_back(next.swap(&mut self.present));
        } else {
            let previous = self.undo.pop_back()?;
            self.redo.push(previous.swap(&mut self.present));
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
    fn a_discrete_edit_splits_typing_into_separate_undo_steps() {
        let mut project = Project::default();
        project.add(0.0, 2.0, "");
        let mut history = History::default();
        history.reset(&project, true);
        for text in ["A", "A caption"] {
            project.cues[0].replace_text(text);
            history.record_caption_edit(&project, 0);
        }
        project.add(3.0, 5.0, "New cue");
        history.record(&project);
        project.cues[0].replace_text("A caption revised");
        history.record_caption_edit(&project, 0);

        let typed_again = project.clone();
        project = history.restore(&project, false).unwrap();
        assert_eq!(project.cues.len(), 2);
        assert_eq!(project.cues[0].text, "A caption");
        project = history.restore(&project, false).unwrap();
        assert_eq!(project.cues.len(), 1);
        assert_eq!(project.cues[0].text, "A caption");
        project = history.restore(&project, false).unwrap();
        assert!(project.cues[0].text.is_empty());
        assert!(!history.dirty(&project));
        for _ in 0..3 {
            project = history.restore(&project, true).unwrap();
        }
        assert_eq!(project, typed_again);
    }

    #[test]
    fn local_undo_keeps_only_changed_cues_and_follows_canvas_changes() {
        let mut p = Project::default();
        for i in 0..50 {
            p.add(i as f64, i as f64 + 1., "Caption");
        }
        let mut history = History::default();
        history.reset(&p, true);
        p.cues[27].set_value(crate::model::Property::Size, 27., 72.);
        history.record(&p);
        assert_eq!(history.undo.back().unwrap().state.cues.len(), 1);
        p.fit_video_canvas([1280, 720]);
        history.update_media_info(&p, false);
        let before = history.restore(&p, false).unwrap();
        assert_eq!(
            before.cues[27].sample(crate::model::Property::Size, 27.),
            36.
        );
        assert_eq!(history.restore(&before, true), Some(p));
    }

    #[test]
    fn reverting_a_typing_burst_keeps_redo() {
        let mut project = Project::default();
        project.add(0.0, 2.0, "Original");
        let mut history = History::default();
        history.reset(&project, true);
        project.cues[0].replace_text("First edit");
        history.record(&project);
        project = history.restore(&project, false).unwrap();
        for text in ["Temporary", "Original"] {
            project.cues[0].replace_text(text);
            history.record_caption_edit(&project, 0);
        }
        let redone = history.restore(&project, true).unwrap();
        assert_eq!(redone.cues[0].text, "First edit");
    }

    #[test]
    fn late_frame_index_preserves_saved_and_undo_times() {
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

        history.update_frame_grid(&mut project, frames);
        history.saved(&saved_before_indexing);
        assert!(!history.dirty(&project));
        assert_eq!((project.cues[0].start, project.cues[0].end), (0.028, 0.164));
        let changed = history.restore(&project, true).unwrap();
        assert_eq!(changed.cues[0].text, "Changed");
        assert_eq!((changed.cues[0].start, changed.cues[0].end), (0.028, 0.164));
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
