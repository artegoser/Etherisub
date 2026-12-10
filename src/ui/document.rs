use std::path::{Path, PathBuf};

use crate::media;
use crate::model::{FrameGrid, Project};

use super::{history, media_workflows};

#[derive(Default)]
pub(super) struct Document {
    pub(super) project: Project,
    history: history::History,
    pub(super) path: Option<PathBuf>,
    pub(super) embedded: Option<media_workflows::Embedded>,
    pub(super) dirty: bool,
}

impl Document {
    pub(super) fn commit_edit(&mut self) -> bool {
        let timings_changed = self.project.normalize_frame_timings();
        self.history.record(&self.project);
        self.refresh_dirty();
        timings_changed
    }

    pub(super) fn record_caption_edit(&mut self, index: usize) {
        self.dirty = true;
        self.history.record_caption_edit(&self.project, index);
    }

    pub(super) fn finish_caption_edit(&mut self) {
        self.history.finish_caption_edit();
    }

    pub(super) fn restore(&mut self, forward: bool) -> Option<bool> {
        let mut previous = self.history.restore(&self.project, forward)?;
        let media_changed = previous.media != self.project.media;
        if !media_changed {
            previous.frames = self.project.frames.clone();
        }
        self.project = previous;
        self.refresh_dirty();
        Some(media_changed)
    }

    pub(super) fn reset_history(&mut self, saved: bool) {
        self.history.reset(&self.project, saved);
        self.dirty = !saved;
    }

    pub(super) fn mark_saved(&mut self, snapshot: &Project) {
        self.history.saved(snapshot);
        self.refresh_dirty();
    }

    pub(super) fn refresh_dirty(&mut self) {
        self.dirty = self.history.dirty(&self.project);
    }

    pub(super) fn subtitles_dirty(&self) -> bool {
        self.history.subtitles_dirty(&self.project)
    }

    pub(super) fn has_saved_media(&self) -> bool {
        self.history.has_saved_media(&self.project)
    }

    pub(super) fn update_video_info(&mut self, info: &media::Info, update_fps: bool) {
        self.project.fit_video_canvas([info.width, info.height]);
        if update_fps {
            self.project.fps = info.fps;
        }
        self.history.update_media_info(&self.project, update_fps);
        self.refresh_dirty();
    }

    pub(super) fn update_frame_grid(&mut self, frames: FrameGrid) -> bool {
        let timings_changed = self.history.update_frame_grid(&mut self.project, frames);
        self.refresh_dirty();
        timings_changed
    }

    pub(super) fn relink_media(&mut self, source: &Path, path: &Path) {
        self.project.media = Some(path.to_owned());
        self.history.relink_media(source, path, self.path.is_none());
        if let Some(track) = &mut self.embedded {
            track.path = path.to_owned();
        }
    }
}
