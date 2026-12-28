use std::collections::{BTreeSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::WorkingProject;
use crate::model::{FrameGrid, Project};

const LIMIT: usize = 100;

// Distinguish even identical content reached through different undo stacks.
fn next_revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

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
                fixed_canvas: present.fixed_canvas,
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
    pub(super) revision: u64,
    pub(super) identity: u64,
    present: Project,
    saved: Option<Project>,
    undo: VecDeque<Entry>,
    redo: Vec<Entry>,
    caption_edit: Option<u64>,
    // None means the checkpoint differs outside the cues, or there is no checkpoint.
    changed_since_save: Option<BTreeSet<usize>>,
    #[cfg(test)]
    full_records: usize,
}

impl Default for History {
    fn default() -> Self {
        let present = Project::default();
        Self {
            revision: next_revision(),
            identity: next_revision(),
            saved: Some(present.clone()),
            present,
            undo: VecDeque::new(),
            redo: Vec::new(),
            caption_edit: None,
            changed_since_save: Some(BTreeSet::new()),
            #[cfg(test)]
            full_records: 0,
        }
    }
}

impl History {
    pub fn reset(&mut self, project: &Project, saved: bool) {
        self.revision = next_revision();
        self.identity = self.revision;
        self.present = project.clone();
        self.saved = saved.then(|| project.clone());
        self.changed_since_save = saved.then(BTreeSet::new);
        self.undo.clear();
        self.redo.clear();
        self.caption_edit = None;
    }

    fn same_context(p: &Project, project: &Project) -> bool {
        p.version == project.version
            && p.width == project.width
            && p.height == project.height
            && p.canvas_from_video == project.canvas_from_video
            && p.fixed_canvas == project.fixed_canvas
            && p.fps == project.fps
            && p.media == project.media
            && p.playhead == project.playhead
            && p.markers == project.markers
            && p.layers == project.layers
            && p.speakers == project.speakers
            && p.styles == project.styles
            && p.rendering == project.rendering
            && p.cues.len() == project.cues.len()
    }

    fn rebuild_checkpoint(&mut self) {
        self.changed_since_save = self
            .saved
            .as_ref()
            .filter(|saved| Self::same_context(saved, &self.present))
            .map(|saved| {
                saved
                    .cues
                    .iter()
                    .zip(&self.present.cues)
                    .enumerate()
                    .filter_map(|(i, (a, b))| (a != b).then_some(i))
                    .collect()
            });
    }

    fn update_checkpoint(&mut self, index: usize, project: &Project) {
        if let (Some(saved), Some(changed)) = (&self.saved, &mut self.changed_since_save) {
            if saved.cues[index] == project.cues[index] {
                changed.remove(&index);
            } else {
                changed.insert(index);
            }
        }
    }

    pub fn committed_dirty(&self) -> bool {
        self.changed_since_save
            .as_ref()
            .is_none_or(|slots| !slots.is_empty())
    }

    pub fn record(&mut self, project: &Project) {
        #[cfg(test)]
        {
            self.full_records += 1;
        }
        if Self::same_context(&self.present, project) {
            self.record_slots(project, 0..project.cues.len());
        } else {
            self.record_full(project);
        }
    }

    fn record_full(&mut self, project: &Project) {
        self.finish_caption_edit();
        let previous = std::mem::replace(&mut self.present, project.clone());
        self.undo.push_back(Entry::full(previous));
        self.rebuild_checkpoint();
        self.commit_edit();
    }

    pub fn record_slots(&mut self, project: &Project, touched: impl IntoIterator<Item = usize>) {
        self.finish_caption_edit();
        let mut slots = Vec::new();
        for index in touched {
            let cue = &project.cues[index];
            let prior = &self.present.cues[index];
            if prior.id != cue.id {
                self.record_full(project);
                return;
            }
            if prior != cue {
                slots.push(index);
            }
        }
        if slots.is_empty() {
            return;
        }
        for &index in &slots {
            self.update_checkpoint(index, project);
        }
        self.undo
            .push_back(Entry::patch(&mut self.present, project, slots));
        self.commit_edit();
    }

    pub fn record_caption_edit(&mut self, project: &Project, index: usize) {
        let cue = &project.cues[index];
        if self.present.cues.len() != project.cues.len() || self.present.cues[index].id != cue.id {
            self.record(project);
            return;
        }
        if self.present.cues[index] != *cue {
            self.revision = next_revision();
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
        self.update_checkpoint(index, project);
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
        self.revision = next_revision();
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
        project.apply_frame_grid(frames);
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
        self.rebuild_checkpoint();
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
        self.rebuild_checkpoint();
    }

    pub fn saved(&mut self, project: &Project) {
        self.revision = next_revision();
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
        self.rebuild_checkpoint();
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
                    || !project.rendering.is_default()
                    || !project.speakers.is_empty()
                    || !project.styles.is_empty()
            },
            |saved| {
                saved.cues != project.cues
                    || saved.layers != project.layers
                    || saved.rendering != project.rendering
                    || saved.speakers != project.speakers
                    || saved.styles != project.styles
            },
        )
    }

    pub fn restore_into(&mut self, current: &mut WorkingProject, forward: bool) -> Option<bool> {
        let entry = if forward {
            self.redo.pop()?
        } else {
            self.undo.pop_back()?
        };
        let entry = entry.swap(&mut self.present);
        self.revision = next_revision();
        let media_changed = current.media != self.present.media;
        if let Some(slots) = &entry.slots {
            for &index in slots {
                current.data.cues[index].clone_from(&self.present.cues[index]);
                self.update_checkpoint(index, current);
            }
        } else {
            if !media_changed {
                self.present.frames = current.frames.clone();
            }
            current.invalidate_index();
            current.data.clone_from(&self.present);
            self.rebuild_checkpoint();
        }
        if forward {
            self.undo.push_back(entry);
        } else {
            self.redo.push(entry);
        }
        Some(media_changed)
    }

    #[cfg(test)]
    fn restore(&mut self, current: &Project, forward: bool) -> Option<Project> {
        self.record(current);
        let mut result = WorkingProject::default();
        result.data = current.clone();
        self.restore_into(&mut result, forward)?;
        assert_eq!(self.committed_dirty(), self.dirty(&result));
        Some(result.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revisions_cover_manual_edits_history_and_saves() {
        let mut doc = super::super::Document::default();
        doc.project.add(1., 2., "Caption");
        doc.reset_history(true);
        let original = doc.revision();
        doc.commit_edit();
        assert_eq!(doc.revision(), original);
        doc.project.markers.push(1.);
        doc.commit_edit();
        let marked = doc.revision();
        assert_ne!(marked, original);
        doc.project
            .at_mut(0)
            .set_value(crate::model::Property::Size, 1., 48.);
        doc.commit_edit();
        let styled = doc.revision();
        assert_ne!(styled, marked);
        doc.restore(false).unwrap();
        let undone = doc.revision();
        assert_ne!(undone, styled);
        assert_ne!(undone, marked);
        doc.restore(true).unwrap();
        let redone = doc.revision();
        assert_ne!(redone, undone);
        doc.mark_saved(&doc.project.clone());
        assert_ne!(doc.revision(), redone);
    }

    #[test]
    fn local_edits_and_restore_only_compare_touched_cues() {
        let mut doc = super::super::Document::default();
        for n in 0..512 {
            doc.project.add(n as f64, n as f64 + 0.75, "Caption");
        }
        doc.reset_history(true);
        let id = doc.project.cues[497].id;
        let original = doc.project.cue(id).unwrap().clone();
        for size in [25., 35., 45.] {
            doc.project
                .cue_mut(id)
                .unwrap()
                .set_value(crate::model::Property::Size, 497., size);
        }
        doc.commit_edit();
        doc.commit_edit();
        assert_eq!(doc.history.undo.len(), 1);
        assert_eq!(doc.history.undo[0].slots.as_deref(), Some(&[497][..]));
        assert!(doc.dirty);
        let snapshot = doc.project.clone();
        let other = doc.project.cues[0].id;
        for selected in [other, id] {
            doc.project.cue_mut(selected).unwrap().italic = true;
        }
        doc.commit_edit();
        doc.mark_saved(&snapshot);
        assert!(doc.dirty);
        assert_eq!(doc.history.undo[1].slots.as_deref(), Some(&[0, 497][..]));
        assert_eq!(doc.restore(false), Some(false));
        assert!(!doc.dirty);
        doc.restore(false).unwrap();
        assert_eq!(doc.project.cue(id), Some(&original));
        assert!(doc.dirty);
        doc.restore(true).unwrap();
        assert!(!doc.dirty);
        doc.project
            .place_cue(id, original.layer, 497.1, 497.7)
            .unwrap();
        doc.commit_edit();
        assert!(doc.dirty);
        doc.project
            .place_cue(id, original.layer, original.start, original.end)
            .unwrap();
        doc.commit_edit();
        assert!(!doc.dirty);
        assert_eq!(doc.history.full_records, 0);
    }

    #[test]
    fn timeline_drafts_keep_selection_edits_local_and_layer_changes_structural() {
        let mut doc = super::super::Document::default();
        let a = doc.project.add(0., 1., "One");
        let b = doc.project.add(2., 3., "Two");
        doc.reset_history(true);
        let mut draft = doc.project.clone();
        draft.cues[1]
            .track_mut(crate::model::Property::X)
            .set_key(0.5, crate::model::Value::Scalar(0.3));
        doc.project.apply_timeline_scene(draft, [b]);
        doc.commit_edit();
        assert_eq!(doc.history.undo[0].slots.as_deref(), Some(&[1][..]));
        assert_eq!(doc.history.full_records, 0);
        let saved = doc.project.clone();
        let mut draft = saved.clone();
        draft.place_cue(a, 2, 0., 1.).unwrap();
        doc.project.apply_timeline_scene(draft.clone(), [a]);
        doc.commit_edit();
        assert_eq!(*doc.project, draft);
        doc.restore(false).unwrap();
        assert_eq!(*doc.project, saved);
        doc.restore(false).unwrap();
        assert!(!doc.dirty);
    }

    #[test]
    fn structural_edits_invalidate_pending_slots_and_lookup_indices() {
        let mut doc = super::super::Document::default();
        let a = doc.project.add(0., 1., "One");
        let b = doc.project.add(1., 2., "Two");
        doc.reset_history(true);
        doc.project.cue_mut(b).unwrap().bold = true;
        doc.project.cues.remove(0);
        doc.project.markers.push(0.25);
        doc.commit_edit();
        assert_eq!(doc.project.index(b), Some(0));
        assert_eq!(doc.project.index(a), None);
        assert!(doc.dirty);
        doc.restore(false).unwrap();
        assert!(!doc.dirty);
        assert_eq!(doc.project.index(b), Some(1));
        assert!(!doc.project.cue(b).unwrap().bold);
        assert!(doc.project.markers.is_empty());
        doc.restore(true).unwrap();
        assert!(doc.project.cue(b).unwrap().bold);
        assert_eq!(doc.project.markers, [0.25]);
    }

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
