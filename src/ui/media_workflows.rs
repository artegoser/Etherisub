use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use gpui::{prelude::*, *};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::DropdownMenu;

use crate::matroska::{self, SubtitleFormat, Track};
use crate::video_export;

use super::{Editor, LINE, MUTED, PANEL, TEXT, button, icon};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Embedded {
    pub path: PathBuf,
    pub index: usize,
    pub format: SubtitleFormat,
}

pub(super) struct MediaJob {
    description: &'static str,
    render_progress: Option<Arc<AtomicU8>>,
    last: u8,
}

impl MediaJob {
    fn new(description: &'static str) -> Self {
        Self {
            description,
            render_progress: None,
            last: 0,
        }
    }

    pub fn caption(&self) -> String {
        self.render_progress.as_ref().map_or_else(
            || self.description.to_owned(),
            |progress| {
                format!(
                    "{} · {}%",
                    self.description,
                    progress.load(Ordering::Relaxed)
                )
            },
        )
    }

    pub fn changed(&mut self) -> bool {
        let now = self
            .render_progress
            .as_ref()
            .map_or(0, |progress| progress.load(Ordering::Relaxed));
        std::mem::replace(&mut self.last, now) != now
    }
}

#[derive(Clone, Copy)]
pub(super) struct RenderPrefs {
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
    pub(super) fn tracks_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tracks = self.info.as_ref()?.subtitles.clone();
        if tracks.is_empty() {
            return None;
        }
        let selected = self.embedded.as_ref().map(|track| track.index);
        let target = cx.entity().downgrade();
        Some(
            Button::new("tracks")
                .icon(icon("list-details"))
                .label("Tracks")
                .small()
                .ghost()
                .dropdown_menu(move |mut menu, _, _| {
                    for track in &tracks {
                        let target = target.clone();
                        let track = track.clone();
                        let glyph = if selected == Some(track.index) {
                            "check"
                        } else {
                            "file-text"
                        };
                        menu = menu.item(
                            super::PopupMenuItem::new(track.label())
                                .icon(icon(glyph))
                                .on_click(move |_, window, cx| {
                                    let track = track.clone();
                                    let _ = target.update(cx, |editor, cx| {
                                        editor.confirm_open_track(track, window, cx)
                                    });
                                }),
                        );
                    }
                    menu
                })
                .into_any_element(),
        )
    }

    fn confirm_open_track(&mut self, track: Track, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .embedded
            .as_ref()
            .is_some_and(|embedded| embedded.index == track.index)
        {
            return;
        }
        if !self.dirty || self.project.cues.is_empty() {
            self.open_track(track, window, cx);
            return;
        }
        let discard = window.prompt(
            PromptLevel::Warning,
            "Discard unsaved subtitle changes?",
            Some("Save your changes before switching tracks."),
            &["Keep editing", "Discard"],
            cx,
        );
        cx.spawn_in(window, async move |editor, cx| {
            if discard.await.ok() == Some(1) {
                let _ = editor.update_in(cx, |editor, window, cx| {
                    editor.open_track(track, window, cx)
                });
            }
        })
        .detach();
    }

    pub(super) fn open_track(&mut self, track: Track, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.project.media.clone() else {
            return;
        };
        if self.media_job.is_some() {
            return;
        }
        self.media_job = Some(MediaJob::new("Opening subtitle track…"));
        cx.notify();
        let path = source.clone();
        let task = cx.background_spawn(async move { matroska::extract(&path, track.index) });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.media_job = None;
                cx.notify();
                if editor.project.media.as_ref() != Some(&source) {
                    return;
                }
                match result {
                    Ok((mut project, warnings)) => {
                        editor.finish_inline(false, window, cx);
                        if let Some(info) = &editor.info {
                            project.fps = info.fps;
                            if track.format != SubtitleFormat::Ass && info.video {
                                project.width = info.width;
                                project.height = info.height;
                            }
                        }
                        editor.path = None;
                        editor.project = project;
                        editor.embedded = Some(Embedded {
                            path: source,
                            index: track.index,
                            format: track.format,
                        });
                        editor.history.reset(&editor.project, true);
                        editor.dirty = false;
                        editor.clock = None;
                        editor.deselect(cx);
                        if let Some(id) = editor.project.sorted().first().map(|cue| cue.id) {
                            editor.select(id, true, window, cx);
                        } else {
                            editor.seek(0.0, window, cx);
                        }
                        let mut status = format!("Editing {}", track.label());
                        if !warnings.is_empty() {
                            status.push_str(&format!(" · {}", warnings.join(" · ")));
                        }
                        editor.status(status, cx);
                    }
                    Err(error) => editor.report(format!("{error:#}"), cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn save_track(
        &mut self,
        format: Option<SubtitleFormat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(track) = self.embedded.clone() else {
            return;
        };
        if self.media_job.is_some() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_history();
        self.media_job = Some(MediaJob::new("Saving subtitles into MKV…"));
        cx.notify();
        let project = self.project.clone();
        let snapshot = project.clone();
        let chosen = format.unwrap_or(track.format);
        let source = track.clone();
        let task = cx.background_spawn(async move {
            matroska::replace(&source.path, source.index, &project, Some(chosen))
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, _, cx| {
                editor.media_job = None;
                match result {
                    Ok(warnings) => {
                        if editor.embedded.as_ref() == Some(&track) {
                            if let Some(current) = &mut editor.embedded {
                                current.format = chosen;
                            }
                            if let Some(info) = &mut editor.info
                                && let Some(embedded) = info
                                    .subtitles
                                    .iter_mut()
                                    .find(|item| item.index == track.index)
                            {
                                embedded.format = chosen;
                            }
                            editor.history.saved(&snapshot);
                            editor.dirty = editor.history.dirty(&editor.project);
                        }
                        let mut status = format!(
                            "Saved {} subtitles into {}",
                            chosen.label(),
                            track
                                .path
                                .file_name()
                                .unwrap_or(track.path.as_os_str())
                                .to_string_lossy()
                        );
                        if !warnings.is_empty() {
                            status.push_str(&format!(" · {}", warnings.join(" · ")));
                        }
                        editor.status(status, cx);
                    }
                    Err(error) => editor.report(format!("{error:#}"), cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn render_options(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let prefs = self.render_prefs;
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x0a1019bb))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(400.0))
                    .p(px(18.0))
                    .flex()
                    .flex_col()
                    .gap(px(13.0))
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgb(LINE))
                    .rounded(px(9.0))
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
                        [
                            button(
                                "render-mp4",
                                "MP4",
                                prefs.mp4,
                                cx.listener(|this, _, _, cx| {
                                    this.render_prefs.mp4 = true;
                                    cx.notify();
                                }),
                            ),
                            button(
                                "render-mkv",
                                "MKV",
                                !prefs.mp4,
                                cx.listener(|this, _, _, cx| {
                                    this.render_prefs.mp4 = false;
                                    cx.notify();
                                }),
                            ),
                        ],
                    ))
                    .child(setting_row(
                        "Height",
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
                            )
                        }),
                    ))
                    .child(setting_row(
                        "Quality",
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
                            )
                        }),
                    ))
                    .child(setting_row(
                        "Audio",
                        [button(
                            "render-audio",
                            if prefs.settings.audio {
                                "Keep all tracks"
                            } else {
                                "Muted"
                            },
                            prefs.settings.audio,
                            cx.listener(|this, _, _, cx| {
                                this.render_prefs.settings.audio =
                                    !this.render_prefs.settings.audio;
                                cx.notify();
                            }),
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
                            ))
                            .child(button(
                                "render-choose",
                                "Choose file",
                                true,
                                cx.listener(|this, _, window, cx| {
                                    this.choose_render_file(window, cx);
                                }),
                            )),
                    ),
            )
    }

    fn choose_render_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.project.media.clone() else {
            return;
        };
        let prefs = self.render_prefs;
        let extension = if prefs.mp4 { "mp4" } else { "mkv" };
        let base = source
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("Video");
        let directory = source.parent().unwrap_or_else(|| std::path::Path::new("."));
        let picker =
            cx.prompt_for_new_path(directory, Some(&format!("{base}-subtitled.{extension}")));
        let project = self.project.clone();
        self.render_settings_open = false;
        cx.notify();
        cx.spawn_in(window, async move |editor, cx| {
            let result = picker
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = editor.update_in(cx, |editor, window, cx| match result {
                Ok(Some(mut destination)) => {
                    if destination.extension().is_none() {
                        destination.set_extension(extension);
                    }
                    editor.export_video(project, source, destination, prefs.settings, window, cx);
                }
                Ok(None) => {}
                Err(error) => editor.report(format!("Choose output file: {error}"), cx),
            });
        })
        .detach();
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
        let progress = Arc::new(AtomicU8::new(0));
        self.media_job = Some(MediaJob {
            description: "Rendering video",
            render_progress: Some(progress.clone()),
            last: 0,
        });
        self.ensure_task(window, cx);
        cx.notify();
        let output = destination.clone();
        let task = cx.background_spawn(async move {
            video_export::render(&project, &source, &output, settings, |fraction| {
                progress.store((fraction * 100.0).round() as u8, Ordering::Relaxed);
            })
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, _, cx| {
                editor.media_job = None;
                match result {
                    Ok(()) => editor.status(format!("Rendered {}", destination.display()), cx),
                    Err(error) => editor.report(format!("{error:#}"), cx),
                }
            });
        })
        .detach();
    }
}

fn setting_row(label: &'static str, choices: impl IntoIterator<Item = Stateful<Div>>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .text_color(rgb(TEXT))
        .child(div().w(px(75.0)).text_color(rgb(MUTED)).child(label))
        .children(choices)
}
