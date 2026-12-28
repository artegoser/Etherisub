mod files;
mod history;
pub(super) mod review;
mod working;

use std::path::{Path, PathBuf};

use gpui::{Context, Window};

use crate::formats::Format;
use crate::media;
use crate::model::{FrameGrid, Project};
use crate::subtitle_tracks::SubtitleFormat;

use super::{Editor, vector_preview};
use history::History;
use working::WorkingProject;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Embedded {
    pub path: PathBuf,
    pub index: usize,
    pub format: SubtitleFormat,
}

#[derive(Default)]
pub(super) struct Document {
    pub(super) project: WorkingProject,
    history: History,
    pub(super) path: Option<PathBuf>,
    pub(super) embedded: Option<Embedded>,
    pub(super) dirty: bool,
}

impl Document {
    pub(super) fn identity(&self) -> u64 {
        self.history.identity
    }
    pub(super) fn revision(&self) -> u64 {
        self.history.revision
    }

    pub(super) fn switch_track(&mut self, mut project: Project, embedded: Option<Embedded>) {
        project.apply_frame_grid(self.project.frames.clone());
        *self.project = project;
        self.path = None;
        self.embedded = embedded;
        self.reset_history(true);
    }

    pub(super) fn new_track(&mut self) {
        let project = Project {
            media: self.project.media.clone(),
            width: self.project.width,
            height: self.project.height,
            canvas_from_video: self.project.canvas_from_video,
            fixed_canvas: self.project.fixed_canvas,
            fps: self.project.fps,
            markers: std::mem::take(&mut self.project.markers),
            ..Project::default()
        };
        self.switch_track(project, None);
    }

    pub(super) fn commit_edit(&mut self) {
        if let Some(slots) = self.project.take_edits() {
            self.history.record_slots(&self.project, slots);
        } else {
            self.history.record(&self.project);
        }
        self.dirty = self.history.committed_dirty();
    }

    pub(super) fn record_caption_edit(&mut self, index: usize) {
        match self.project.take_edits() {
            Some(slots) if slots.iter().all(|&i| i == index) => {
                self.history.record_caption_edit(&self.project, index);
            }
            Some(slots) => self.history.record_slots(&self.project, slots),
            None => self.history.record(&self.project),
        }
        self.dirty = self.history.committed_dirty();
    }

    pub(super) fn finish_caption_edit(&mut self) {
        self.history.finish_caption_edit();
    }

    pub(super) fn restore(&mut self, forward: bool) -> Option<bool> {
        self.commit_edit();
        let media_changed = self.history.restore_into(&mut self.project, forward)?;
        self.dirty = self.history.committed_dirty();
        Some(media_changed)
    }

    pub(super) fn reset_history(&mut self, saved: bool) {
        self.project.take_edits();
        self.history.reset(&self.project, saved);
        self.dirty = !saved;
    }

    pub(super) fn mark_saved(&mut self, snapshot: &Project) {
        self.history.saved(snapshot);
        self.refresh_dirty();
    }

    pub(super) fn refresh_dirty(&mut self) {
        self.dirty = if self.project.has_pending_edits() {
            self.history.dirty(&self.project)
        } else {
            self.history.committed_dirty()
        };
    }

    pub(super) fn subtitles_dirty(&self) -> bool {
        self.history.subtitles_dirty(&self.project)
    }

    pub(super) fn has_saved_media(&self) -> bool {
        self.history.has_saved_media(&self.project)
    }

    pub(super) fn update_video_info(&mut self, info: &media::Info, update_fps: bool) {
        if !self.project.fixed_canvas {
            self.project
                .data
                .fit_video_canvas([info.width, info.height]);
        }
        if update_fps {
            self.project.data.fps = info.fps;
        }
        self.history.update_media_info(&self.project, update_fps);
        self.refresh_dirty();
    }

    pub(super) fn update_frame_grid(&mut self, frames: FrameGrid) {
        self.history
            .update_frame_grid(&mut self.project.data, frames);
    }

    pub(super) fn relink_media(&mut self, source: &Path, path: &Path) {
        self.project.data.media = Some(path.to_owned());
        self.history.relink_media(source, path, self.path.is_none());
        if let Some(track) = &mut self.embedded {
            track.path = path.to_owned();
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Open {
    Project,
    Subtitles,
    Media,
}

impl Open {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Project => "Open project",
            Self::Subtitles => "Open subtitles",
            Self::Media => "Open media",
        }
    }

    pub(super) fn icon(self) -> &'static str {
        match self {
            Self::Project => "folder-open",
            Self::Subtitles => "file-text",
            Self::Media => "video",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Save {
    Project,
    ProjectAs,
    Export(Format),
}

impl Save {
    pub(super) fn format(self) -> Format {
        match self {
            Self::Project | Self::ProjectAs => Format::Project,
            Self::Export(format) => format,
        }
    }

    pub(super) fn is_project(self) -> bool {
        matches!(self, Self::Project | Self::ProjectAs)
    }
}

impl Editor {
    pub(super) fn note_change(&mut self, cx: &mut Context<Self>) {
        self.invalidate_edit(cx);
        self.document.dirty = true;
        if self.preview_drag.is_none()
            && self.vector_gesture.is_none()
            && self.timeline_drag.is_none()
            && !self.audio_timeline.editing()
            && !self.inspector.scrubbing()
            && !self.inspector.dragging_color(cx)
            && self.formatting_editor.drag.is_none()
            && !self.formatting_editor.dragging_color
            && self.inline_edit.is_none()
        {
            self.finish_history();
        }
    }

    pub(super) fn note_change_preserving_keys(&mut self, cx: &mut Context<Self>) {
        let selection = std::mem::take(&mut self.timeline_selection.keys);
        self.note_change(cx);
        self.timeline_selection.keys = selection;
    }

    pub(super) fn note_caption_edit(&mut self, index: usize, cx: &mut Context<Self>) {
        self.invalidate_edit(cx);
        self.document.record_caption_edit(index);
    }

    fn invalidate_edit(&mut self, cx: &mut Context<Self>) {
        self.timeline_selection.keys.clear();
        if self.preview_tool == vector_preview::Tool::EditMask && !self.can_edit_mask() {
            self.leave_mask_edit();
        }
        self.cue_list_rows.invalidate();
        cx.notify();
    }

    pub(super) fn finish_history(&mut self) {
        self.document.commit_edit();
    }

    pub(super) fn restore_history(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.unsaved.is_some()
            || self.episodes.renaming()
            || self.export_review.is_some()
            || self.ass_source.is_some()
            || self.video_render.is_some()
            || self.track_sync.is_some()
            || self.inspector.font.confirming()
        {
            return false;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_property_scrub(cx);
        window.focus(&self.focus);
        self.preview_drag = None;
        self.vector_gesture = None;
        self.timeline_drag = None;
        self.timeline_selection = Default::default();
        self.timeline_motion = Default::default();
        self.cue_range = None;
        self.audio_timeline.cancel_drag();
        let Some(media_changed) = self.document.restore(forward) else {
            return false;
        };
        if self.preview_tool == vector_preview::Tool::EditMask && !self.can_edit_mask() {
            self.leave_mask_edit();
        }
        self.selected_layer = self.cue().map(|cue| cue.layer);
        self.cue_list_rows.invalidate();
        if media_changed {
            if let Some(media) = self.document.project.media.clone() {
                self.load_media(media, false, window, cx);
            } else {
                self.audio_timeline.reset(window);
                self.unload_media(window);
            }
        }
        if self.cue().is_none() {
            self.deselect(cx);
        }
        self.clear_key_selection();
        self.graph_range = None;
        self.sync_inspector(self.playback.time, true, window, cx);
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_subtitle_tracks_keeps_style_and_speaker_names_local() {
        let mut document = Document::default();
        let track = |font: &str, extra: &str| {
            let mut project = Project {
                media: Some("video.mkv".into()),
                fps: 25.,
                ..Project::default()
            };
            let id = project.add(0., 1., "Caption");
            project.cues[0].font = font.to_owned();
            project.speakers.insert(extra.to_owned());
            assert!(project.save_style(id, extra, 0.));
            assert!(project.save_style(id, "Subtitle", 0.));
            project
        };
        let first = track("One", "English");
        let second = track("Two", "Russian");
        for (index, expected) in [(3, &first), (5, &second), (3, &first)] {
            document.switch_track(
                expected.clone(),
                Some(Embedded {
                    path: expected.media.clone().unwrap(),
                    index,
                    format: SubtitleFormat::Ass,
                }),
            );
            assert_eq!(document.project.styles, expected.styles);
            assert_eq!(document.project.speakers, expected.speakers);
            assert!(!document.subtitles_dirty());
        }
        document.new_track();
        assert!(document.project.styles.is_empty());
        assert!(document.project.speakers.is_empty());
        assert!(document.project.cues.is_empty());
        assert_eq!(document.project.media, first.media);
        assert_eq!(document.project.fps, first.fps);
        assert_eq!(document.restore(false), None);
    }
}
