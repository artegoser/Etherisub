use super::*;

/// A disposable scene. Only timestamps change during a drag. Always derive
/// them from the initial times, including when a section boundary is crossed.
pub(super) struct TimingPreview {
    project: Project,
    stream: Option<usize>,
    times: Vec<(f64, f64)>,
}

impl TimingPreview {
    fn new(project: Project, stream: Option<usize>) -> Self {
        let times = project
            .cues
            .iter()
            .map(|cue| (cue.start, cue.end))
            .collect();
        Self {
            project,
            stream,
            times,
        }
    }

    fn shift(&mut self, offset: impl Fn(&Cue) -> f64) {
        for (cue, &(start, end)) in self.project.cues.iter_mut().zip(&self.times) {
            cue.start = start;
            cue.end = end;
            let seconds = offset(cue);
            cue.start += seconds;
            cue.end += seconds;
        }
    }
}

impl Editor {
    pub(in crate::ui) fn timing_preview_project(&self) -> Option<&Project> {
        self.track_sync
            .as_ref()?
            .preview
            .as_ref()
            .map(|p| &p.project)
    }

    fn monitored_offset(&self, cx: &App) -> i32 {
        let Some(sync) = self.track_sync.as_ref().filter(|s| s.media) else {
            return 0;
        };
        let audio = self.playback.info.as_ref().and_then(|i| i.selected_audio);
        sync.rows
            .iter()
            .find(|r| Some(r.index) == audio)
            .and_then(|r| read_ms(&r.offset, cx).ok())
            .unwrap_or_default()
    }

    pub(in crate::ui) fn sync_audio_seconds(&self, cx: &App) -> f64 {
        f64::from(self.monitored_offset(cx)) / 1000.
    }

    pub(in crate::ui) fn update_preview_audio(&self, cx: &App) {
        if let Some(media) = &self.playback.media {
            media.preview_audio_offset(self.monitored_offset(cx));
        }
    }

    pub(super) fn refresh_timing_preview(&mut self, cx: &mut Context<Self>) {
        let Some(sync) = &mut self.track_sync else {
            return;
        };
        let mut scene = sync.preview.take();
        if sync.media {
            if let Some(preview) = &mut scene
                && let Some(index) = preview.stream
            {
                let ms = sync
                    .rows
                    .iter()
                    .find(|r| r.index == index)
                    .and_then(|r| read_ms(&r.offset, cx).ok())
                    .unwrap_or_default();
                preview.shift(|_| f64::from(ms) / 1000.);
            }
        } else {
            let ms = read_ms(&sync.offset, cx).unwrap_or_default();
            if ms == 0 && !sync.refine {
                scene = None;
            } else {
                scene
                    .get_or_insert_with(|| TimingPreview::new(self.document.project.clone(), None))
                    .shift(|cue| {
                        if sync.includes(cue) {
                            sync.cue_delta(cue, ms)
                        } else {
                            0.
                        }
                    });
            }
        }
        sync.preview = scene;
        self.update_preview_audio(cx);
        cx.notify();
    }

    pub(super) fn monitor_audio(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(info) = &mut self.playback.info
            && info.selected_audio != Some(index)
            && info.audio_tracks.iter().any(|a| a.index == index)
        {
            info.selected_audio = Some(index);
            self.reload_media_after_track_change(window, cx);
        }
    }

    pub(super) fn switch_timing_target(
        &mut self,
        media: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sync) = &mut self.track_sync else {
            return;
        };
        if sync.media == media {
            return;
        }
        sync.media = media;
        sync.preview = None;
        sync.loading = None;
        sync.error = None;
        sync.drag = None;
        sync.scroll.set_offset(Point::default());
        self.focus.focus(window);
        if media && let Some(index) = sync.active {
            self.preview_stream(index, window, cx);
        } else {
            if let Some(index) = sync.original_audio {
                self.monitor_audio(index, window, cx);
            }
            self.refresh_timing_preview(cx);
        }
    }

    pub(super) fn preview_stream(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sync) = self.track_sync.as_mut().filter(|s| s.media) else {
            return;
        };
        let Some(row) = sync.rows.iter().find(|r| r.index == index) else {
            return;
        };
        sync.active = Some(index);
        sync.error = None;
        self.focus.focus(window);
        if row.audio {
            self.monitor_audio(index, window, cx);
            self.refresh_timing_preview(cx);
            return;
        }
        if sync
            .preview
            .as_ref()
            .is_some_and(|p| p.stream == Some(index))
            || sync.loading == Some(index)
        {
            cx.notify();
            return;
        }
        let Some(path) = self.document.project.media.clone() else {
            return;
        };
        // Read the copy on disk. Unsaved cue edits do not participate in a remux.
        let session = sync.offset.entity_id();
        sync.loading = Some(index);
        sync.preview = None;
        self.update_preview_audio(cx);
        cx.notify();
        let task = cx.background_spawn(async move {
            let (project, warnings) = crate::subtitle_tracks::extract(&path, index)?;
            let (mut project, _) = crate::formats::for_editing(project, warnings);
            project.separate_layer_overlaps();
            Ok::<_, anyhow::Error>(project)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update(cx, |editor, cx| {
                let Some(sync) = editor
                    .track_sync
                    .as_mut()
                    .filter(|s| s.offset.entity_id() == session && s.loading == Some(index))
                else {
                    return;
                };
                sync.loading = None;
                match result {
                    Ok(mut project) => {
                        if let Some(info) = &editor.playback.info {
                            project.fps = info.fps;
                            if info.video {
                                project.fit_video_canvas([info.width, info.height]);
                            }
                        }
                        project.apply_frame_grid(editor.document.project.frames.clone());
                        sync.preview = Some(TimingPreview::new(project, Some(index)));
                    }
                    Err(error) => {
                        sync.error = Some(format!("Cannot preview subtitles · {error:#}"))
                    }
                }
                editor.refresh_timing_preview(cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Project, TimingPreview};
    #[test]
    fn preview_recomputes_selected_intervals_without_accumulating_drag_deltas() {
        let mut project = Project::default();
        project.add(1., 2., "First");
        project.add(4., 6., "Second");
        let mut scene = TimingPreview::new(project.clone(), None);
        for ms in [253, -120, 1005, 0] {
            let shift = f64::from(ms) / 1000.;
            scene.shift(|cue| if cue.start < 2. { shift } else { 0. });
            assert_eq!(scene.project.cues[0].start, 1. + shift);
            assert_eq!(scene.project.cues[0].end, 2. + shift);
            assert_eq!(scene.project.cues[1].start, 4.);
            assert_eq!(project.cues[0].start, 1.);
        }
    }
}
