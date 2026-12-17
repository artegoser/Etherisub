use std::sync::Arc;

use gpui::{Context, RenderImage, Window, px};

use crate::model::Project;
use crate::ui::Editor;
use crate::ui::ass_render::{self, Sync, TextGeometry};

use crate::ui::vector_preview::Tool;

use super::{fit, video_raster};

#[derive(Default)]
pub(in crate::ui) struct PendingPreview(Option<(Arc<RenderImage>, f64)>);

impl PendingPreview {
    pub(super) fn target(
        &mut self,
        decoded: Option<(&Arc<RenderImage>, f64)>,
    ) -> Option<(Arc<RenderImage>, f64)> {
        if self.0.is_none() {
            self.0 = decoded.map(|(image, time)| (image.clone(), time));
        }
        self.0.clone()
    }

    pub(super) fn finish(&mut self) -> Option<Arc<RenderImage>> {
        self.0.take().map(|(image, _)| image)
    }
}

impl Editor {
    pub(in crate::ui) fn preview_dimensions(&self) -> (u32, u32) {
        self.playback
            .info
            .as_ref()
            .filter(|info| info.video)
            .map_or(
                (self.document.project.width, self.document.project.height),
                |info| (info.width, info.height),
            )
    }

    pub(super) fn preview_ratio(&self) -> f32 {
        let (width, height) = self.preview_dimensions();
        width as f32 / height as f32
    }

    pub(in crate::ui) fn has_video_preview(&self) -> bool {
        self.playback.info.as_ref().is_some_and(|info| info.video)
    }

    pub(in crate::ui) fn preview_sync(&self) -> Sync {
        if !self.has_video_preview() {
            Sync::Canvas
        } else if self.playback.clock.is_some() || self.scrubbing() {
            Sync::Video
        } else {
            Sync::PausedVideo
        }
    }

    pub(super) fn picture_at_playhead(&self) -> Option<&crate::media::PreviewFrame> {
        self.playback
            .picture
            .iter()
            .chain(&self.playback.upcoming_pictures)
            .find(|frame| frame.timing.contains(self.playback.time))
    }

    pub(in crate::ui) fn request_ass_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ass_preview.borrow().holding() {
            if self.playback.loading {
                return;
            }
            if !self.has_video_preview()
                || (!self.playback.waiting_picture && self.playback.picture.is_none())
            {
                self.ass_preview.borrow_mut().finish_hold(false, window);
            }
        }
        let scrubbing = self.scrubbing();
        let timed = self.has_video_preview() && (scrubbing || self.playback.clock.is_some());
        let latest = if timed {
            let picture = if scrubbing {
                self.playback.picture.as_ref()
            } else {
                self.picture_at_playhead().or_else(|| {
                    self.playback
                        .picture
                        .as_ref()
                        .filter(|frame| frame.timing.start <= self.playback.time)
                })
            };
            picture
                .filter(|_| !self.playback.waiting_picture)
                .map(|frame| (frame.image.clone(), frame.timing.start))
        } else {
            None
        };
        let (picture, time) = if timed {
            // Let the sampled frame finish even if the pointer or playback
            // clock advances while the subtitle worker is rendering it.
            self.playback
                .pending_preview
                .target(latest.as_ref().map(|(image, time)| (image, *time)))
                .map_or((None, self.playback.time), |(image, time)| {
                    (Some(image), time)
                })
        } else {
            self.playback.pending_preview = Default::default();
            let picture = self.picture_at_playhead();
            let time = picture.map_or(self.playback.time, |frame| frame.timing.start);
            (picture.map(|frame| frame.image.clone()), time)
        };
        if timed && picture.is_none() {
            return;
        }
        let snapshot = ass_render::snapshot(self.timeline_preview_project(), time);
        let area = self.preview_area.get();
        let dimensions = if area.size.width > px(0.0) && area.size.height > px(0.0) {
            video_raster(
                self.camera.frame(fit(area, self.preview_ratio())),
                window.scale_factor(),
            )
            .1
        } else {
            self.preview_dimensions()
        };
        let upcoming = if scrubbing {
            Vec::new()
        } else {
            self.upcoming_ass_scenes(time)
        };
        let sync = self.preview_sync();
        let (busy, dropped, completed_preview) = {
            let mut renderer = self.ass_preview.borrow_mut();
            let pick = self.playback.clock.is_none()
                && !scrubbing
                && self.preview_drag.is_none()
                && self.vector_gesture.is_none();
            let geometry = if pick && self.preview_tool == Tool::Split {
                TextGeometry::All
            } else if pick && self.preview_tool == Tool::Select {
                self.inline_edit
                    .as_ref()
                    .map(|edit| edit.id)
                    .filter(|id| {
                        snapshot
                            .cues
                            .iter()
                            .any(|cue| cue.id == *id && !cue.text.is_empty())
                    })
                    .map_or(TextGeometry::None, TextGeometry::Cue)
            } else {
                TextGeometry::None
            };
            renderer.request(
                snapshot,
                time,
                dimensions,
                pick,
                geometry,
                self.inline_edit.is_some(),
            );
            renderer.prefetch(upcoming, dimensions);
            let completed_preview = timed && renderer.video_ready(sync);
            let dropped =
                picture.and_then(|image| renderer.present_video(image, time, sync, window));
            renderer.finish_hold(true, window);
            (renderer.busy(), dropped, completed_preview)
        };
        if completed_preview
            && let Some(finished) = self.playback.pending_preview.finish()
            && latest.is_some_and(|(image, _)| image.id != finished.id)
        {
            window.request_animation_frame();
        }
        if let Some(image) = dropped
            && !self.has_cached_picture(&image)
        {
            let _ = window.drop_image(image);
        }
        if busy {
            self.ensure_task(window, cx);
        }
    }

    fn upcoming_ass_scenes(&self, time: f64) -> Vec<(Project, f64)> {
        if self.playback.clock.is_none() || !self.has_video_preview() {
            return Vec::new();
        }
        let project = self.timeline_preview_project();
        let limit = time + 0.4;
        let mut boundaries: Vec<_> = project
            .cues
            .iter()
            .flat_map(|cue| [cue.start, cue.end])
            .filter(|&boundary| time < boundary && boundary <= limit)
            .collect();
        boundaries.sort_unstable_by(f64::total_cmp);

        let mut previous = time;
        let mut scenes = Vec::new();
        for start in self
            .playback
            .upcoming_pictures
            .iter()
            .map(|frame| frame.timing.start)
        {
            if start <= self.playback.time {
                continue;
            }
            if boundaries
                .iter()
                .any(|&boundary| previous < boundary && boundary <= start)
                || project
                    .cues
                    .iter()
                    .any(|cue| cue.contains(start) && ass_render::changes_over_time(cue))
            {
                scenes.push((ass_render::snapshot(project, start), start));
            }
            previous = start;
        }
        // A static overlay can be ready before decoding reaches its cue boundary.
        // Animation is sampled only at actual video timestamps.
        if let Some(&next) = boundaries.iter().find(|&&boundary| boundary > previous)
            && !project
                .cues
                .iter()
                .any(|cue| cue.contains(next) && ass_render::changes_over_time(cue))
        {
            scenes.push((ass_render::snapshot(project, next), next));
        }
        scenes
    }
}
