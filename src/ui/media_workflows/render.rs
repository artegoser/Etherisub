use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{prelude::*, *};
use gpui_component::button::Button;
use gpui_component::{Disableable, Sizable};

use crate::ui::theme::{palette, radii};
use crate::ui::{Editor, button, file_picker, icon, unsaved};
use crate::video_export;

use super::MediaJob;

enum RenderOutcome {
    Saved,
    Cancelled,
    Failed(String),
}

pub(in crate::ui) struct VideoRender {
    destination: PathBuf,
    progress: Arc<Mutex<RenderProgress>>,
    cancel: Arc<AtomicBool>,
    outcome: Option<RenderOutcome>,
    last_progress: RenderProgress,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct RenderProgress {
    percent: u8,
    encoder: Option<video_export::Backend>,
}

impl VideoRender {
    pub fn running(&self) -> bool {
        self.outcome.is_none()
    }

    pub fn changed(&mut self) -> bool {
        let progress = *self.progress.lock().unwrap();
        std::mem::replace(&mut self.last_progress, progress) != progress
    }
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct RenderPrefs {
    settings: video_export::Settings,
    mp4: bool,
}

impl Default for RenderPrefs {
    fn default() -> Self {
        Self {
            settings: video_export::Settings::default(),
            mp4: true,
        }
    }
}

impl Editor {
    pub(in crate::ui) fn render_options(
        &self,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let prefs = self.render_prefs;
        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(400.0, cx)
                .gap(px(13.0))
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .items_center()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(icon("video").small())
                        .child("Render subtitles into video"),
                )
                .child(setting_row(
                    "Container",
                    cx,
                    [
                        button(
                            "render-mp4",
                            "MP4",
                            prefs.mp4,
                            cx.listener(|this, _, _, cx| {
                                this.render_prefs.mp4 = true;
                                cx.notify();
                            }),
                            cx,
                        ),
                        button(
                            "render-mkv",
                            "MKV",
                            !prefs.mp4,
                            cx.listener(|this, _, _, cx| {
                                this.render_prefs.mp4 = false;
                                cx.notify();
                            }),
                            cx,
                        ),
                    ],
                ))
                .child(setting_row(
                    "Height",
                    cx,
                    [
                        ("render-height-source", "Source", None),
                        ("render-height-1080", "1080p", Some(1080)),
                        ("render-height-720", "720p", Some(720)),
                        ("render-height-540", "540p", Some(540)),
                    ]
                    .map(|(id, label, choice)| {
                        button(
                            id,
                            label,
                            prefs.settings.height == choice,
                            cx.listener(move |this, _, _, cx| {
                                this.render_prefs.settings.height = choice;
                                cx.notify();
                            }),
                            cx,
                        )
                    }),
                ))
                .child(setting_row(
                    "Encoder",
                    cx,
                    [
                        ("render-encoder-auto", "GPU when available", true),
                        ("render-encoder-cpu", "CPU", false),
                    ]
                    .map(|(id, label, use_gpu)| {
                        button(
                            id,
                            label,
                            prefs.settings.use_gpu == use_gpu,
                            cx.listener(move |editor, _, _, cx| {
                                editor.render_prefs.settings.use_gpu = use_gpu;
                                cx.notify();
                            }),
                            cx,
                        )
                    }),
                ))
                .child(setting_row(
                    "Quality",
                    cx,
                    [
                        ("render-quality-high", "High", 2),
                        ("render-quality-std", "Standard", 4),
                        ("render-quality-small", "Compact", 8),
                    ]
                    .map(|(id, label, choice)| {
                        button(
                            id,
                            label,
                            prefs.settings.quality == choice,
                            cx.listener(move |this, _, _, cx| {
                                this.render_prefs.settings.quality = choice;
                                cx.notify();
                            }),
                            cx,
                        )
                    }),
                ))
                .child(setting_row(
                    "Audio",
                    cx,
                    [button(
                        "render-audio",
                        if prefs.settings.audio {
                            "Keep all tracks"
                        } else {
                            "Muted"
                        },
                        prefs.settings.audio,
                        cx.listener(|this, _, _, cx| {
                            this.render_prefs.settings.audio = !this.render_prefs.settings.audio;
                            cx.notify();
                        }),
                        cx,
                    )],
                ))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(6.0))
                        .child(button(
                            "render-cancel",
                            "Cancel",
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.render_settings_open = false;
                                cx.notify();
                            }),
                            cx,
                        ))
                        .child(button(
                            "render-choose",
                            "Choose file",
                            true,
                            cx.listener(|this, _, window, cx| {
                                this.choose_render_file(window, cx);
                            }),
                            cx,
                        )),
                ),
        )
    }

    fn choose_render_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.document.project.media.clone() else {
            return;
        };
        let prefs = self.render_prefs;
        let extension = if prefs.mp4 { "mp4" } else { "mkv" };
        let base = source
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("Video");
        let directory = self.file_directory(true);
        let name = format!("{base}-subtitled.{extension}");
        let project = self.document.project.clone();
        self.render_settings_open = false;
        self.pick_file(
            file_picker::Request {
                title: "Save rendered video",
                directory,
                filter: file_picker::Filter::Any,
                output: Some(file_picker::Output { name, extension }),
            },
            window,
            cx,
            move |editor, destination, window, cx| {
                if let Some(destination) = destination {
                    editor.export_video(project, source, destination, prefs.settings, window, cx);
                } else {
                    editor.render_settings_open = true;
                    cx.notify();
                }
            },
        );
    }

    pub(in crate::ui) fn render_progress_dialog(
        &self,
        render: &VideoRender,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = palette(cx);
        let progress = *render.progress.lock().unwrap();
        let percent = progress.percent;
        let stopping = render.cancel.load(Ordering::Relaxed);
        let (title, glyph, color) = match &render.outcome {
            None if stopping => ("Canceling render…", "video", p.muted),
            None => ("Rendering video", "video", p.accent_text()),
            Some(RenderOutcome::Saved) => ("Video rendered", "check", p.accent_text()),
            Some(RenderOutcome::Cancelled) => ("Render canceled", "video", p.muted),
            Some(RenderOutcome::Failed(_)) => ("Couldn’t render video", "alert-triangle", p.danger),
        };
        let error = match &render.outcome {
            Some(RenderOutcome::Failed(error)) => Some(error.clone()),
            _ => None,
        };
        let file = render
            .destination
            .file_name()
            .unwrap_or(render.destination.as_os_str())
            .to_string_lossy()
            .into_owned();
        let directory = render
            .destination
            .parent()
            .map(|path| path.display().to_string());

        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(460.0, cx)
                .id("render-progress")
                .track_focus(&self.unsaved_focus)
                .tab_group()
                .tab_index(0)
                .gap(px(16.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(icon(glyph).text_color(rgb(color)))
                        .child(title),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(div().truncate().child(file))
                        .when_some(directory, |panel, directory| {
                            panel.child(div().truncate().text_color(rgb(p.muted)).child(directory))
                        })
                        .when_some(progress.encoder, |panel, encoder| {
                            panel.child(div().text_color(rgb(p.muted)).child(encoder.label()))
                        }),
                )
                .when(render.running(), |panel| {
                    panel.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(6.0))
                                    .rounded(radii(cx).control)
                                    .overflow_hidden()
                                    .bg(rgb(p.field))
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(f32::from(percent) / 100.0))
                                            .bg(rgb(p.accent)),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(40.0))
                                    .text_right()
                                    .text_color(rgb(p.muted))
                                    .child(format!("{percent}%")),
                            ),
                    )
                })
                .when_some(error, |panel, error| {
                    panel.child(div().text_color(rgb(p.danger)).child(error))
                })
                .child(
                    div().flex().justify_end().child(
                        button(
                            "render-progress-action",
                            if render.running() {
                                "Cancel render"
                            } else {
                                "Done"
                            },
                            !render.running(),
                            cx.listener(|this, _, window, cx| this.dismiss_render(window, cx)),
                            cx,
                        )
                        .disabled(render.running() && stopping),
                    ),
                ),
        )
    }

    pub(in crate::ui) fn dismiss_render(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(render) = &self.video_render {
            if render.running() {
                render.cancel.store(true, Ordering::Relaxed);
            } else {
                self.video_render = None;
                self.focus.focus(window);
            }
            cx.notify();
        }
    }

    fn export_video(
        &mut self,
        project: crate::model::Project,
        source: PathBuf,
        destination: PathBuf,
        settings: video_export::Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some() {
            return;
        }
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.autosave(cx);
        let progress = Arc::new(Mutex::new(RenderProgress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        self.video_render = Some(VideoRender {
            destination: destination.clone(),
            progress: progress.clone(),
            cancel: cancel.clone(),
            outcome: None,
            last_progress: RenderProgress::default(),
        });
        self.media_job = Some(MediaJob::new("Rendering video"));
        self.unsaved_focus.focus(window);
        self.ensure_task(window, cx);
        cx.notify();
        let output = destination.clone();
        let task = cx.background_spawn(async move {
            video_export::render(
                &project,
                &source,
                &output,
                settings,
                Some(&cancel),
                |update| {
                    let mut progress = progress.lock().unwrap();
                    match update {
                        video_export::Update::Encoder(backend) => {
                            *progress = RenderProgress {
                                percent: 0,
                                encoder: Some(backend),
                            };
                        }
                        video_export::Update::Progress(fraction) => {
                            progress.percent = (fraction * 100.0).round() as u8;
                        }
                    }
                },
            )
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, _, cx| {
                editor.media_job = None;
                let outcome = match result {
                    Ok(()) => {
                        editor.status(format!("Rendered {}", destination.display()), cx);
                        RenderOutcome::Saved
                    }
                    Err(error) if error.is::<video_export::Cancelled>() => {
                        editor.status("Render canceled", cx);
                        RenderOutcome::Cancelled
                    }
                    Err(error) => RenderOutcome::Failed(format!("{error:#}")),
                };
                if let Some(render) = &mut editor.video_render {
                    render.outcome = Some(outcome);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn setting_row(label: &'static str, cx: &App, choices: impl IntoIterator<Item = Button>) -> Div {
    let p = palette(cx);
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .text_color(rgb(p.text))
        .child(div().w(px(75.0)).text_color(rgb(p.muted)).child(label))
        .children(choices)
}
