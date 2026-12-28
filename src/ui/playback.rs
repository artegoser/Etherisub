use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{Context, RenderImage, Window};

use crate::debug_log;
use crate::media::{self, Media};
use crate::model::{Cue, FrameGrid};

use super::{Editor, TimelineDrag, View, media_workflows, preview};

#[derive(Default)]
pub(super) struct Playback {
    pub(super) time: f64,
    pub(super) speed: Option<f64>,
    pub(super) range: Option<(f64, f64, bool)>,
    pub(super) clock: Option<(Instant, f64)>,
    pub(super) media: Option<Media>,
    pub(super) info: Option<media::Info>,
    pub(super) waveform: media::Waveform,
    pub(super) picture: Option<media::PreviewFrame>,
    pub(super) pending_preview: preview::PendingPreview,
    media_epoch: u64,
    pub(super) loading: bool,
    indexing_frames: bool,
    pending_frame_grid: Option<FrameGrid>,
    pub(super) waiting_picture: bool,
    pub(super) upcoming_pictures: Vec<media::PreviewFrame>,
    pub(super) clamp_restored_playhead: bool,
    pub(super) fit_on_open: bool,
    pub(super) keep_canvas: bool,
    pub(super) skipped_playback_cue: Option<u64>,
    pub(super) loop_cue: bool,
    pub(super) skip_gaps: bool,
    pub(super) detached_view: bool,
    pub(super) auto_open_track: bool,
}

const GAP_CONTEXT: f64 = 1.5;

fn gap_target(cues: &[Cue], time: f64, duration: f64) -> Option<f64> {
    if cues.is_empty() || time >= duration {
        return None;
    }
    let mut previous: f64 = 0.;
    let mut next = duration;
    let mut has_next = false;
    for cue in cues {
        if cue.start <= time {
            if time < cue.end + GAP_CONTEXT {
                return None;
            }
            previous = previous.max(cue.end);
        } else {
            next = next.min(cue.start);
            has_next = true;
        }
    }
    let target = if has_next {
        next - GAP_CONTEXT
    } else {
        duration
    };
    (next - previous > 2. * GAP_CONTEXT && time < target).then_some(target)
}

impl Editor {
    pub(super) fn duration(&self) -> f64 {
        self.playback
            .info
            .as_ref()
            .map_or(0.0, |info| info.duration)
            .max(
                self.timing_preview_project()
                    .unwrap_or(&self.document.project)
                    .duration(),
            )
    }

    pub(super) fn range_end(&self) -> f64 {
        self.duration()
            .max(10.0)
            .max(self.playback.time)
            .max(self.view.end())
    }

    pub(super) fn set_time(
        &mut self,
        time: f64,
        seek: media::Seek,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let time = time.clamp(0.0, self.range_end());
        let previous = self.playback.time;
        self.playback.time = time;
        let explicit = seek.explicit();
        if explicit {
            self.playback.detached_view = false;
            self.playback.pending_preview = Default::default();
        }
        if explicit && self.playback.clock.is_some() {
            self.playback.clock = Some((Instant::now(), time));
        }
        if let Some(media) = &self.playback.media {
            let playing = self.playback.clock.is_some() && !self.scrubbing();
            let epoch = media.request(time, playing, seek);
            if self.playback.media_epoch != epoch
                && self.playback.info.as_ref().is_none_or(|info| info.video)
            {
                self.playback.waiting_picture = true;
            }
            self.playback.media_epoch = epoch;
            self.ensure_task(window, cx);
        }
        if !explicit
            && self.playback.clock.is_some()
            && !self.document.project.frames.starts().is_empty()
        {
            let frame = self.document.project.frame(time);
            if frame != self.document.project.frame(previous) {
                self.sync_inspector(self.document.project.frame_time(frame), false, window, cx);
            }
        } else {
            self.sync_inspector(time, false, window, cx);
        }
        cx.notify();
    }

    pub(super) fn seek(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.playback.range = None;
        self.playback.clamp_restored_playhead = false;
        self.set_time(
            self.timeline_position(time),
            media::Seek::Position,
            window,
            cx,
        );
    }

    pub(super) fn timeline_position(&self, time: f64) -> f64 {
        if self.has_video_preview() && !self.document.project.frames.starts().is_empty() {
            self.document
                .project
                .frame_time(self.document.project.frame(time))
        } else {
            time
        }
    }

    pub(super) fn step_frame(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_key_selection();
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        if self.playback.info.as_ref().is_some_and(|info| info.video)
            && let Some(media) = &self.playback.media
        {
            self.playback.media_epoch = media.step_video(forward);
            self.playback.clamp_restored_playhead = false;
            self.playback.waiting_picture = true;
            self.ensure_task(window, cx);
            cx.notify();
        } else {
            let frame = self.document.project.frame(self.playback.time);
            let frame = if forward {
                frame.saturating_add(1)
            } else {
                frame.saturating_sub(1)
            };
            self.seek(self.document.project.frame_time(frame), window, cx);
        }
    }

    pub(super) fn scrubbing(&self) -> bool {
        matches!(self.timeline_drag, Some(TimelineDrag::Scrub(_)))
    }

    pub(super) fn start_scrub(&mut self, at: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        self.seek(at, window, cx);
        self.ensure_task(window, cx);
    }

    pub(super) fn scrub_to(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        let time = self.timeline_position(time.clamp(0.0, self.range_end()));
        if time == self.playback.time {
            return;
        }
        self.playback.time = time;
        if let Some(media) = &self.playback.media {
            self.playback.media_epoch = media.request(time, false, media::Seek::Continue);
            self.ensure_task(window, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.color_sample = None;
        self.finish_inline(false, window, cx);
        if self.playback.clock.take().is_none() {
            let end = self.duration();
            if end <= 0.0 {
                return;
            }
            if let Some((start, finish)) = self.loop_bounds() {
                if !(start..finish).contains(&self.playback.time) {
                    self.playback.time = start;
                }
            } else if self.playback.time >= end {
                self.playback.time = 0.0;
            }
            self.resume_cue_follow();
            self.leave_vector_edit();
            self.playback.clock = Some((Instant::now(), self.playback.time));
        } else {
            self.playback.range = None;
        }
        self.set_time(self.playback.time, media::Seek::Position, window, cx);
        self.ensure_task(window, cx);
    }

    fn loop_bounds(&self) -> Option<(f64, f64)> {
        if !self.playback.loop_cue {
            return None;
        }
        let cue = match self.timing_preview_project() {
            Some(project) => {
                let id = self.selected?;
                project.cues.iter().find(|cue| cue.id == id)
            }
            None => self.cue(),
        };
        cue.filter(|cue| cue.start >= 0. && cue.start < cue.end)
            .map(|cue| (cue.start, cue.end))
    }

    pub(super) fn toggle_skip_gaps(&mut self, cx: &mut Context<Self>) {
        self.playback.skip_gaps = !self.playback.skip_gaps;
        cx.notify();
    }

    pub(super) fn toggle_cue_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cue().is_none() {
            return;
        }
        self.playback.range = None;
        self.playback.loop_cue = !self.playback.loop_cue;
        if let Some((start, end)) = self.loop_bounds()
            && !(start..end).contains(&self.playback.time)
        {
            self.seek(start, window, cx);
            self.reveal_time();
        }
        cx.notify();
    }

    pub(super) fn playback_cue(&self) -> Option<u64> {
        self.document
            .project
            .cues
            .iter()
            .filter(|cue| cue.contains(self.playback.time))
            .max_by_key(|cue| (cue.render_layer(), cue.id))
            .map(|cue| cue.id)
    }

    pub(super) fn follow_playback_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.track_sync.is_some()
            || self.inspector.has_focus(window, cx)
            || self.cue_list_edit.is_some()
            || self.inline_edit.is_some()
            || self.preview_drag.is_some()
            || self.vector_gesture.is_some()
            || self.timeline_drag.is_some()
            || self.audio_timeline.editing()
            || self
                .cue()
                .is_some_and(|cue| cue.contains(self.playback.time))
        {
            return;
        }
        let cue = self.playback_cue();
        if cue == self.playback.skipped_playback_cue {
            return;
        }
        self.playback.skipped_playback_cue = None;
        if let Some(id) = cue {
            self.select(id, false, window, cx);
        }
    }

    pub(super) fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some((started, from, to)) = self.view_transition {
            let fraction = (started.elapsed().as_secs_f64() / 0.14).min(1.0);
            let ease = 1.0 - (1.0 - fraction).powi(3);
            self.view = View {
                start: from.start + (to.start - from.start) * ease,
                span: from.span + (to.span - from.span) * ease,
            };
            if fraction == 1.0 {
                self.view = to;
                self.view_transition = None;
            }
            cx.notify();
        }
        if !self.scrubbing()
            && let Some((start, from)) = self.playback.clock
        {
            let time = from + start.elapsed().as_secs_f64() * self.playback.speed.unwrap_or(1.);
            if let Some((start, end, repeat)) = self.playback.range {
                if time < end {
                    self.set_time(time, media::Seek::Continue, window, cx);
                } else if repeat {
                    self.set_time(
                        start + (time - start) % (end - start),
                        media::Seek::Position,
                        window,
                        cx,
                    );
                } else {
                    self.playback.range = None;
                    self.playback.clock = None;
                    self.set_time(end, media::Seek::Position, window, cx);
                }
            } else if let Some((start, end)) = self.loop_bounds() {
                if (start..end).contains(&time) {
                    self.set_time(time, media::Seek::Continue, window, cx);
                } else {
                    let wrapped = start + (time - start).max(0.0) % (end - start);
                    self.seek(wrapped, window, cx);
                }
            } else {
                let end = self.duration();
                let skip = if self.playback.skip_gaps && self.track_sync.is_none() {
                    gap_target(&self.document.project.cues, time, end)
                } else {
                    None
                };
                let time = skip.unwrap_or(time);
                if time >= end {
                    self.playback.clock = None;
                }
                let seek = if skip.is_some() {
                    media::Seek::Position
                } else {
                    media::Seek::Continue
                };
                self.set_time(time.min(end), seek, window, cx);
                if self.playback.clock.is_some() {
                    self.follow_playback_selection(window, cx);
                }
            }
            if !self.playback.detached_view
                && !matches!(self.timeline_drag, Some(TimelineDrag::Pan { .. }))
                && !self.timeline_time_thumb.dragging()
                && !self.timeline_tracks_thumb.dragging()
            {
                self.view.follow_playhead(self.playback.time);
                self.clamp_time_scroll();
            }
        }
        if self.scrubbing() {
            self.sync_inspector(self.playback.time, false, window, cx);
        }
        let events: Vec<_> = self.playback.media.iter().flat_map(Media::poll).collect();
        let mut frame = None;
        for event in events {
            match event {
                media::Event::Opened(info) => {
                    if let Some(previous) = &self.playback.info
                        && previous.waveform_key() != info.waveform_key()
                    {
                        self.playback.waveform = Default::default();
                    }
                    debug_log::event(
                        "media.opened",
                        format_args!(
                            "video={} audio={} audio_track={:?} duration={:.3} tracks={} fonts={}",
                            info.video,
                            info.audio,
                            info.selected_audio,
                            info.duration,
                            info.subtitles.len(),
                            info.fonts.len()
                        ),
                    );
                    self.playback.loading = false;
                    self.playback.indexing_frames &= info.video;
                    self.playback.waiting_picture &= info.video;
                    if info.video && !self.playback.keep_canvas {
                        self.document
                            .update_video_info(&info, self.playback.fit_on_open);
                        self.sync_inspector(self.playback.time, false, window, cx);
                    }
                    self.ass_preview.borrow_mut().use_video_assets(
                        info.fonts.clone(),
                        info.color_matrix,
                        window,
                    );
                    let preferred = if std::mem::take(&mut self.playback.auto_open_track) {
                        info.subtitles.first().cloned()
                    } else {
                        None
                    };
                    self.playback.info = Some(info);
                    self.cue_list_rows.invalidate();
                    if let Some(track) = preferred {
                        self.open_track(track, window, cx);
                    }
                    if std::mem::take(&mut self.playback.clamp_restored_playhead) {
                        let duration = self.duration();
                        self.view.fit(duration);
                        if duration > 0.0 && self.playback.time > duration {
                            self.seek(duration, window, cx);
                            self.deselect(cx);
                        }
                    } else if self.playback.fit_on_open {
                        self.view.fit(self.duration());
                    }
                }
                media::Event::Frame {
                    epoch,
                    current,
                    upcoming,
                    step_time,
                } if epoch == self.playback.media_epoch => {
                    if let Some(time) = step_time {
                        self.playback.time = time;
                        self.reveal_time();
                        self.sync_inspector(time, false, window, cx);
                    }
                    frame = Some((current, upcoming));
                }
                media::Event::Frame { .. } => {}
                media::Event::FrameGrid(frames) => {
                    self.playback.indexing_frames = false;
                    self.playback.pending_frame_grid = frames;
                }
                media::Event::Waveform(waveform) => {
                    if waveform.complete {
                        debug_log::event(
                            "media.waveform.ready",
                            format_args!("bins={}", waveform.peaks.len()),
                        );
                    }
                    self.playback.waveform = waveform;
                }
                media::Event::Warning(warning) => {
                    if warning.starts_with("Waveform") {
                        self.playback.waveform.complete = true;
                    }
                    self.report(warning, cx);
                }
                media::Event::Failed(error) => {
                    debug_log::event("media.failed", format_args!("{error}"));
                    self.playback.loading = false;
                    self.playback.indexing_frames = false;
                    self.playback.pending_frame_grid = None;
                    self.playback.waiting_picture = false;
                    self.playback.waveform.complete = true;
                    self.report(error, cx);
                }
            }
            cx.notify();
        }
        if let Some((current, upcoming)) = frame {
            if self.playback.picture.is_none() {
                let size = current.image.size(0);
                debug_log::event(
                    "media.first_frame",
                    format_args!("{}x{}", size.width.0, size.height.0),
                );
            }
            self.playback.waiting_picture = false;
            self.replace_pictures(Some(current), upcoming, window);
            cx.notify();
        }
        if self.timeline_drag.is_none()
            && self.cue_range.is_none()
            && self.preview_drag.is_none()
            && self.vector_gesture.is_none()
            && !self.audio_timeline.editing()
            && !self.inspector.scrubbing()
            && let Some(frames) = self.playback.pending_frame_grid.take()
        {
            self.install_frame_grid(frames, window, cx);
        }
        if self
            .video_render
            .as_mut()
            .is_some_and(media_workflows::VideoRender::changed)
        {
            cx.notify();
        }
        if self
            .ass_preview
            .borrow_mut()
            .poll(window, self.preview_sync())
        {
            cx.notify();
        }
        self.ass_preview.borrow().busy()
            || self.playback.clock.is_some()
            || self.scrubbing()
            || self.media_job.is_some()
            || self.view_transition.is_some()
            || self.playback.loading
            || self.playback.indexing_frames
            || self.playback.pending_frame_grid.is_some()
            || self.playback.waiting_picture
            || self
                .playback
                .info
                .as_ref()
                .is_some_and(|info| info.audio && !self.playback.waveform.complete)
    }

    fn install_frame_grid(
        &mut self,
        frames: FrameGrid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        debug_log::event(
            "media.frame_grid.ready",
            format_args!("frames={}", frames.starts().len()),
        );
        self.document.update_frame_grid(frames);
        self.sync_inspector(self.playback.time, false, window, cx);
        cx.notify();
    }

    pub(super) fn clear_picture(&mut self, window: &mut Window) {
        self.playback.pending_preview = Default::default();
        if let Some(image) = self.ass_preview.borrow_mut().clear_video(window)
            && !self.has_cached_picture(&image)
        {
            let _ = window.drop_image(image);
        }
        self.replace_pictures(None, Vec::new(), window);
    }

    pub(super) fn has_cached_picture(&self, image: &RenderImage) -> bool {
        self.playback
            .picture
            .iter()
            .chain(&self.playback.upcoming_pictures)
            .any(|frame| frame.image.id == image.id)
    }

    fn replace_pictures(
        &mut self,
        current: Option<media::PreviewFrame>,
        upcoming: Vec<media::PreviewFrame>,
        window: &mut Window,
    ) {
        let old_current = std::mem::replace(&mut self.playback.picture, current);
        let old_upcoming = std::mem::replace(&mut self.playback.upcoming_pictures, upcoming);
        for frame in old_current.into_iter().chain(old_upcoming) {
            if !self.has_cached_picture(&frame.image)
                && !self.ass_preview.borrow().retains_image(&frame.image)
            {
                let _ = window.drop_image(frame.image);
            }
        }
    }

    pub(super) fn reload_media_after_track_change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.playback.waveform = Default::default();
        self.reopen_media(window, cx);
    }

    pub(super) fn reopen_media(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.document.project.media.clone() else {
            return;
        };
        let playing = self.playback.clock.is_some();
        self.playback.indexing_frames = self.document.project.frames.starts().is_empty();
        let info = self.playback.info.as_ref();
        let waveform = &self.playback.waveform;
        let cached = info
            .filter(|_| waveform.complete && !waveform.peaks.is_empty())
            .and_then(media::Info::waveform_key);
        if cached.is_none() {
            self.playback.waveform = Default::default();
        }
        self.playback.media = Some(Media::open(
            path,
            info.and_then(|info| info.selected_audio),
            info.and_then(|info| info.selected_video),
            self.playback.indexing_frames,
            cached,
        ));
        if let Some(media) = &self.playback.media {
            media.set_speed(self.playback.speed.unwrap_or(1.));
        }
        self.update_preview_audio(cx);
        self.audio_timeline.reset(window);
        self.playback.auto_open_track = false;
        self.playback.fit_on_open = false;
        self.playback.loading = true;
        self.playback.waiting_picture = self.playback.info.as_ref().is_some_and(|info| info.video);
        self.seek(self.playback.time, window, cx);
        if playing && self.playback.clock.is_none() {
            self.toggle_play(window, cx);
        }
        cx.notify();
    }

    pub(super) fn unload_media(&mut self, window: &mut Window) {
        self.ass_preview.borrow_mut().finish_hold(false, window);
        self.track_sync = None;
        self.playback.clock = None;
        self.playback.range = None;
        self.playback.speed = None;
        self.playback.media = None;
        self.playback.info = None;
        self.playback.waveform = Default::default();
        self.clear_picture(window);
        self.playback.loading = false;
        self.playback.indexing_frames = false;
        self.playback.pending_frame_grid = None;
        self.playback.waiting_picture = false;
    }

    pub(super) fn load_media(
        &mut self,
        path: PathBuf,
        edited: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.track_sync = None;
        self.color_sample = None;
        self.finish_inline(false, window, cx);
        self.camera = preview::Camera::default();
        self.preview_pan = None;
        debug_log::event("media.open.start", format_args!("path={path:?}"));
        if self
            .document
            .embedded
            .as_ref()
            .is_some_and(|track| track.path != path)
        {
            self.document.embedded = None;
        }
        self.playback.keep_canvas = false;
        self.playback.auto_open_track = edited && self.document.project.cues.is_empty();
        if self.document.project.media.as_ref() != Some(&path) {
            self.document.project.canvas_from_video = false;
        }
        self.document.project.media = Some(path.clone());
        self.document.project.frames = Default::default();
        self.playback.pending_frame_grid = None;
        self.status = None;
        self.playback.clock = None;
        self.playback.loop_cue = false;
        self.playback.info = None;
        self.playback.waveform = Default::default();
        self.audio_timeline.reset(window);
        self.clear_picture(window);
        self.playback.speed = None;
        self.playback.media = Some(Media::open(path, None, None, true, None));
        self.playback.loading = true;
        self.playback.indexing_frames = true;
        self.playback.waiting_picture = true;
        // A season can be saved before an added video has been opened even once.
        self.playback.fit_on_open = (edited || self.episodes.multiple())
            && self.document.project.cues.is_empty()
            || self.document.path.is_none();
        self.seek(if edited { 0.0 } else { self.playback.time }, window, cx);
        if edited {
            self.note_change(cx);
        }
    }

    pub(super) fn reveal_time(&mut self) {
        if self.playback.time < self.view.start || self.playback.time > self.view.end() {
            self.view_transition = None;
            self.view.start = (self.playback.time - self.view.span * 0.15).max(0.0);
            self.clamp_time_scroll();
        }
    }

    pub(super) fn ensure_task(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.task.is_some() {
            return;
        }
        self.task = Some(cx.spawn_in(window, async move |editor, cx| {
            let interval = Duration::from_nanos(16_666_667);
            let mut deadline = Instant::now() + interval;
            loop {
                cx.background_executor()
                    .timer(deadline.saturating_duration_since(Instant::now()))
                    .await;
                let keep = editor
                    .update_in(cx, |editor, window, cx| editor.tick(window, cx))
                    .unwrap_or(false);
                if !keep {
                    break;
                }
                deadline += interval;
                let now = Instant::now();
                if deadline < now {
                    deadline = now + interval;
                }
            }
            let _ = editor.update_in(cx, |editor, _, _| {
                editor.task.take();
            });
        }));
    }

    pub(super) fn animate_view(&mut self, to: View, window: &Window, cx: &mut Context<Self>) {
        self.view_transition = Some((Instant::now(), self.view, to));
        self.ensure_task(window, cx);
        cx.notify();
    }

    pub(super) fn zoom_view(&mut self, factor: f64, window: &Window, cx: &mut Context<Self>) {
        let mut to = self.view_transition.map_or(self.view, |(_, _, to)| to);
        to.zoom(factor, self.playback.time);
        to.start = to
            .start
            .min(((self.duration() * 1.02).max(10.0) - to.span).max(0.0));
        self.animate_view(to, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Project;

    #[test]
    fn short_gaps_and_overlapping_layers_play_normally() {
        let mut p = Project::default();
        p.add(8., 11., "later");
        p.add(1., 5., "first");
        assert_eq!(gap_target(&p.cues, 6.5, 20.), None);
        p.add_layer_cue(3., 7., "overlap", 1);
        for t in [3., 5., 6.6, 7.8, 8.] {
            assert_eq!(gap_target(&p.cues, t, 20.), None);
        }
    }

    #[test]
    fn long_gaps_preserve_both_buffers_and_do_not_seek_twice() {
        let mut p = Project::default();
        assert_eq!(gap_target(&p.cues, 0., 30.), None);
        p.add(15., 18., "later");
        p.add(6., 8., "first");
        for (time, target) in [
            (0., Some(4.5)),
            (4.5, None),
            (9.499, None),
            (9.5, Some(13.5)),
            (13.5, None),
            (19.49, None),
            (19.5, Some(30.)),
            (30., None),
        ] {
            assert_eq!(gap_target(&p.cues, time, 30.), target, "at {time}");
        }
    }
}
