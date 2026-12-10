use std::{path::Path, sync::Arc};

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};

use crate::subtitle_tracks::{
    Container,
    sync::{self, Estimate, Plan},
};

use super::{
    Editor, file_picker,
    media_workflows::MediaJob,
    selector::{Choice, Selector},
    theme::palette,
    unsaved,
};

pub(super) struct TrackSync {
    focus: FocusHandle,
    reference: usize,
    plan: Option<Arc<Plan>>,
    error: Option<String>,
}

impl Editor {
    pub(super) fn open_track_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() || self.track_sync.is_some() {
            return;
        }
        let Some(reference) = self
            .playback
            .info
            .as_ref()
            .and_then(|info| info.selected_audio)
        else {
            return;
        };
        self.finish_inline(false, window, cx);
        let focus = cx.focus_handle();
        focus.focus(window);
        self.track_sync = Some(TrackSync {
            focus,
            reference,
            plan: None,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn close_track_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_none()
            && self.file_picker.is_none()
            && self.track_sync.take().is_some()
        {
            self.focus.focus(window);
            cx.notify();
        }
    }

    fn analyze_tracks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(source), Some(dialog)) = (
            self.document.project.media.clone(),
            self.track_sync.as_mut(),
        ) else {
            return;
        };
        if self.media_job.is_some() {
            return;
        }
        dialog.plan = None;
        dialog.error = None;
        let reference = dialog.reference;
        self.media_job = Some(MediaJob::new("Analyzing track timing…"));
        cx.notify();
        let work = cx.background_spawn(async move { sync::analyze(&source, reference) });
        cx.spawn_in(window, async move |target, cx| {
            let result = work.await;
            let _ = target.update_in(cx, |editor, _, cx| {
                editor.media_job = None;
                if let Some(dialog) = &mut editor.track_sync {
                    match result {
                        Ok(plan) => dialog.plan = Some(Arc::new(plan)),
                        Err(error) => dialog.error = Some(format!("{error:#}")),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_synced_tracks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = self.track_sync.as_ref().and_then(|sync| sync.plan.clone()) else {
            return;
        };
        let Some(source) = self.document.project.media.as_ref() else {
            return;
        };
        let Some(container) = Container::from_path(source) else {
            return;
        };
        let extension = container.extension();
        let name = source
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("Media");
        let directory = source.parent().unwrap_or_else(|| Path::new(".")).to_owned();
        self.pick_file(
            file_picker::Request {
                title: "Save synced media copy",
                directory,
                filter: file_picker::Filter::Any,
                output: Some(file_picker::Output {
                    name: format!("{name}-synced.{extension}"),
                    extension,
                }),
            },
            window,
            cx,
            move |editor, destination, window, cx| {
                let Some(destination) = destination else {
                    return;
                };
                editor.media_job = Some(MediaJob::new("Writing synced media…"));
                if let Some(dialog) = &mut editor.track_sync {
                    dialog.error = None;
                }
                cx.notify();
                let task = cx.background_spawn(async move {
                    sync::export(&plan, &destination)?;
                    Ok::<_, anyhow::Error>(destination)
                });
                cx.spawn_in(window, async move |target, cx| {
                    let result = task.await;
                    let _ = target.update_in(cx, |editor, window, cx| {
                        editor.media_job = None;
                        match result {
                            Ok(path) => {
                                editor.close_track_sync(window, cx);
                                editor.status(
                                    format!("Saved synced media to {}", path.display()),
                                    cx,
                                );
                            }
                            Err(error) => {
                                if let Some(dialog) = editor.track_sync.as_mut() {
                                    dialog.error = Some(format!("{error:#}"));
                                }
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            },
        );
    }

    pub(super) fn track_sync_dialog(
        &self,
        dialog: &TrackSync,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = palette(cx);
        let working = self.media_job.is_some() || self.file_picker.is_some();
        let choices = self
            .playback
            .info
            .iter()
            .flat_map(|info| &info.audio_tracks)
            .map(|track| Choice::new(track.index, track.label()))
            .collect();
        let reference = Selector::new(
            "sync-reference",
            "Reference audio",
            cx.entity().downgrade(),
            |reference, editor, _, cx| {
                if let Some(dialog) = editor.track_sync.as_mut() {
                    dialog.reference = reference;
                    dialog.plan = None;
                    dialog.error = None;
                }
                cx.notify();
            },
        )
        .group("", choices)
        .selected(Some(dialog.reference))
        .width(px(420.0))
        .disabled(working);

        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(460.0, cx)
                .id("track-sync-dialog")
                .track_focus(&dialog.focus)
                .tab_group()
                .gap(px(12.0))
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Sync audio and subtitles"),
                )
                .child(div().text_color(rgb(p.muted)).child(
                    "Find timing offsets for the tracks in this media file and save a synced copy.",
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child("Reference audio")
                        .child(reference),
                )
                .when_some(dialog.error.as_ref(), |panel, error| {
                    panel.child(div().text_color(rgb(p.danger)).child(error.clone()))
                })
                .when_some(self.media_job.as_ref(), |panel, job| {
                    panel.child(div().text_color(rgb(p.muted)).child(job.caption()))
                })
                .when_some(dialog.plan.as_ref(), |panel, plan| {
                    panel.child(
                        div()
                            .id("sync-track-results")
                            .max_h(px(240.0))
                            .overflow_y_scroll()
                            .children(plan.tracks.iter().map(|track| {
                                let time = match &track.estimate {
                                    Estimate::Reference => "Reference".to_owned(),
                                    Estimate::Offset(0) => "Aligned".to_owned(),
                                    Estimate::Offset(ms) => {
                                        format!("{:+.2} s", f64::from(*ms) / 1000.0)
                                    }
                                    Estimate::Uncertain => "No reliable match".to_owned(),
                                    Estimate::Unsupported => "Unsupported format".to_owned(),
                                    Estimate::Failed(error) => error.clone(),
                                };
                                div()
                                    .flex()
                                    .items_start()
                                    .justify_between()
                                    .gap(px(10.0))
                                    .py(px(4.0))
                                    .child(div().flex_1().min_w_0().child(track.label.clone()))
                                    .child(
                                        div()
                                            .max_w(px(170.0))
                                            .text_right()
                                            .text_color(rgb(p.muted))
                                            .child(time),
                                    )
                            })),
                    )
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            Button::new("close-sync-tracks")
                                .label("Close")
                                .small()
                                .outline()
                                .disabled(working)
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.close_track_sync(window, cx)
                                })),
                        )
                        .child(
                            Button::new("analyze-tracks")
                                .label("Analyze")
                                .small()
                                .outline()
                                .disabled(working)
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.analyze_tracks(window, cx)
                                })),
                        )
                        .child(
                            Button::new("save-sync-tracks")
                                .label("Save synced copy…")
                                .small()
                                .primary()
                                .disabled(
                                    working
                                        || dialog
                                            .plan
                                            .as_ref()
                                            .is_none_or(|plan| plan.changes() == 0),
                                )
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.save_synced_tracks(window, cx)
                                })),
                        ),
                ),
        )
    }
}
