use std::path::PathBuf;

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    input::{Input, InputState},
    menu::DropdownMenu,
};

use crate::subtitle_tracks::{Container, SubtitleFormat, TrackMetadata};

use super::{
    Editor, Media, button, file_picker, icon_button,
    theme::palette,
    unsaved,
    window_chrome::{menu_item, selection_field},
};

#[derive(Clone)]
pub(super) enum TrackWrite {
    Subtitles(Option<SubtitleFormat>),
    Audio(PathBuf),
    Metadata(usize),
}

pub(super) struct TrackSettings {
    edit: TrackWrite,
    export: Option<Container>,
    title: Entity<InputState>,
    language: Entity<InputState>,
    default: bool,
    forced: bool,
    audio: bool,
    error: Option<String>,
}

impl Editor {
    pub(super) fn track_selectors(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let supported = self
            .project
            .media
            .as_deref()
            .and_then(Container::from_path)
            .is_some();
        let working = self.media_job.is_some();
        let Some(info) = self.info.as_ref() else {
            return div();
        };
        let target = cx.entity().downgrade();
        let mut bar = div().flex().min_w_0().items_center().gap(px(4.0));
        if supported {
            let committed = self.embedded.as_ref().map(|track| track.index);
            let name = info
                .subtitles
                .iter()
                .find(|track| Some(track.index) == committed)
                .map_or_else(
                    || "Subtitles".to_owned(),
                    |track| {
                        let name = if track.metadata.title.is_empty() {
                            track.index.to_string()
                        } else {
                            track.metadata.title.clone()
                        };
                        format!("CC {name}")
                    },
                );
            let width = px(if committed.is_none() || compact {
                98.0
            } else {
                136.0
            });
            let list = info.subtitles.clone();
            let count = list.len();
            let target = target.clone();
            let select = selection_field("subtitle-track-select", name, width - px(35.0), cx)
                .disabled(working || list.is_empty())
                .dropdown_menu(move |mut menu, _, _| {
                    menu = menu.scrollable(true).max_h(px(240.0));
                    for track in &list {
                        let track = track.clone();
                        let selected = Some(track.index) == committed;
                        menu = menu.item(
                            menu_item(&target, track.label(), move |editor, window, cx| {
                                editor.confirm_open_track(track.clone(), window, cx);
                            })
                            .checked(selected),
                        );
                    }
                    menu
                });
            bar = bar.child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(2.0))
                    .child(div().w(width).child(select))
                    .child(
                        icon_button(
                            "subtitle-track-settings",
                            "adjustments",
                            "Subtitle track settings",
                            false,
                            true,
                            cx.listener(|editor, _, window, cx| {
                                let track = editor
                                    .info
                                    .as_ref()
                                    .and_then(|info| {
                                        editor
                                            .embedded
                                            .as_ref()
                                            .and_then(|current| {
                                                info.subtitles
                                                    .iter()
                                                    .find(|track| track.index == current.index)
                                            })
                                            .or_else(|| info.subtitles.first())
                                    })
                                    .cloned();
                                if let Some(track) = track {
                                    editor.show_track_settings(
                                        TrackWrite::Metadata(track.index),
                                        None,
                                        track.metadata,
                                        false,
                                        window,
                                        cx,
                                    );
                                } else {
                                    editor.configure_subtitle_track(None, None, window, cx);
                                }
                            }),
                            cx,
                        )
                        .disabled(working || (count == 0 && self.project.cues.is_empty())),
                    ),
            );
        }
        if !info.audio_tracks.is_empty() {
            let current = info.selected_audio;
            let name = info
                .audio_tracks
                .iter()
                .find(|track| Some(track.index) == current)
                .map_or_else(
                    || "Audio".to_owned(),
                    |track| {
                        let name = if !track.metadata.title.is_empty() {
                            track.metadata.title.clone()
                        } else if !track.metadata.language.is_empty() {
                            track.metadata.language.clone()
                        } else {
                            track.index.to_string()
                        };
                        format!("Audio {name}")
                    },
                );
            let width = px(if compact { 98.0 } else { 136.0 });
            let list = info.audio_tracks.clone();
            let select = selection_field("audio-track-select", name, width - px(35.0), cx)
                .disabled(working)
                .dropdown_menu(move |mut menu, _, _| {
                    menu = menu.scrollable(true).max_h(px(240.0));
                    for track in &list {
                        let index = track.index;
                        menu = menu.item(
                            menu_item(&target, track.label(), move |editor, window, cx| {
                                if let Some(info) = &mut editor.info
                                    && info.selected_audio != Some(index)
                                    && info.audio_tracks.iter().any(|track| track.index == index)
                                {
                                    info.selected_audio = Some(index);
                                    editor.reload_media_after_track_change(window, cx);
                                }
                            })
                            .checked(Some(index) == current),
                        );
                    }
                    menu
                });
            bar = bar.child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(2.0))
                    .child(div().w(width).child(select))
                    .when(supported, |group| {
                        group.child(
                            icon_button(
                                "audio-track-settings",
                                "adjustments",
                                "Audio track settings",
                                false,
                                true,
                                cx.listener(|editor, _, window, cx| {
                                    let track = editor
                                        .info
                                        .as_ref()
                                        .and_then(|info| {
                                            info.audio_tracks.iter().find(|track| {
                                                Some(track.index) == info.selected_audio
                                            })
                                        })
                                        .cloned();
                                    if let Some(track) = track {
                                        editor.show_track_settings(
                                            TrackWrite::Metadata(track.index),
                                            None,
                                            track.metadata,
                                            true,
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                                cx,
                            )
                            .disabled(working),
                        )
                    }),
            );
        }
        bar
    }

    pub(super) fn reload_media_after_track_change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.project.media.clone() else {
            return;
        };
        let playing = self.clock.is_some();
        self.media = Some(Media::open(
            path,
            self.info.as_ref().and_then(|info| info.selected_audio),
        ));
        self.waveform = Default::default();
        self.audio_timeline.reset(window);
        self.auto_open_track = false;
        self.fit_on_open = false;
        self.loading = true;
        self.waiting_picture = self.info.as_ref().is_some_and(|info| info.video);
        self.seek(self.time, window, cx);
        if playing && self.clock.is_none() {
            self.toggle_play(window, cx);
        }
        cx.notify();
    }

    pub(super) fn configure_subtitle_track(
        &mut self,
        format: Option<SubtitleFormat>,
        export: Option<Container>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project.cues.is_empty() || self.project.media.is_none() || self.media_job.is_some()
        {
            return;
        }
        let title = self
            .path
            .as_deref()
            .and_then(std::path::Path::file_stem)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.show_track_settings(
            TrackWrite::Subtitles(format),
            export,
            TrackMetadata {
                title,
                ..Default::default()
            },
            false,
            window,
            cx,
        );
    }

    pub(super) fn choose_audio_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some()
            || self
                .project
                .media
                .as_deref()
                .and_then(Container::from_path)
                .is_none()
        {
            return;
        }
        let source = self.project.media.clone();
        self.pick_file(
            file_picker::Request {
                title: "Choose an audio file",
                directory: self.file_directory(true),
                subtitles_only: false,
                output: None,
            },
            window,
            cx,
            move |editor, audio, window, cx| {
                if editor.project.media == source
                    && let Some(audio) = audio
                {
                    let title = audio
                        .file_stem()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    editor.show_track_settings(
                        TrackWrite::Audio(audio),
                        None,
                        TrackMetadata {
                            title,
                            ..Default::default()
                        },
                        true,
                        window,
                        cx,
                    );
                }
            },
        );
    }

    fn show_track_settings(
        &mut self,
        edit: TrackWrite,
        export: Option<Container>,
        metadata: TrackMetadata,
        audio: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.focus.focus(window);
        self.track_settings = Some(TrackSettings {
            edit,
            export,
            title: cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder("Optional");
                input.set_value(metadata.title, window, cx);
                input
            }),
            language: cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder("eng, rus, jpn…");
                input.set_value(metadata.language, window, cx);
                input
            }),
            default: metadata.default,
            forced: metadata.forced,
            audio,
            error: None,
        });
        cx.notify();
    }

    fn commit_track_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = self.track_settings.as_mut() else {
            return;
        };
        let metadata = TrackMetadata {
            title: settings.title.read(cx).value().trim().to_owned(),
            language: settings.language.read(cx).value().trim().to_owned(),
            default: settings.default,
            forced: settings.forced,
        };
        if let Err(error) = metadata.validate() {
            settings.error = Some(error.to_string());
            cx.notify();
            return;
        }
        let Some(settings) = self.track_settings.take() else {
            return;
        };
        if let Some(container) = settings.export {
            self.choose_mux_destination(
                container,
                settings.edit,
                metadata,
                self.file_directory(true),
                window,
                cx,
            );
        } else {
            self.write_tracks(None, settings.edit, metadata, window, cx);
        }
        cx.notify();
    }

    pub(super) fn track_settings_dialog(
        &self,
        settings: &TrackSettings,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = palette(cx);
        let can_force = settings
            .export
            .or_else(|| self.project.media.as_deref().and_then(Container::from_path))
            .is_some_and(|container| matches!(container, Container::Matroska | Container::WebM));
        let title = match &settings.edit {
            TrackWrite::Metadata(_) if settings.audio => "Audio track settings",
            TrackWrite::Metadata(_) => "Subtitle track settings",
            TrackWrite::Audio(_) => "Add audio track",
            TrackWrite::Subtitles(_) if settings.export.is_some() => {
                "Export with embedded subtitles"
            }
            TrackWrite::Subtitles(_) => "Add subtitle track",
        };
        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(390.0, cx)
                .id("media-track-settings")
                .gap(px(12.0))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(title),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child("Title")
                        .child(Input::new(&settings.title).small()),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child("Language code")
                        .child(Input::new(&settings.language).small()),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(4.0))
                        .child(button(
                            "default-track",
                            "Default",
                            settings.default,
                            cx.listener(|editor, _, _, cx| {
                                if let Some(settings) = &mut editor.track_settings {
                                    settings.default = !settings.default;
                                }
                                cx.notify();
                            }),
                            cx,
                        ))
                        .when(!settings.audio && can_force, |row| {
                            row.child(button(
                                "forced-track",
                                "Forced",
                                settings.forced,
                                cx.listener(|editor, _, _, cx| {
                                    if let Some(settings) = &mut editor.track_settings {
                                        settings.forced = !settings.forced;
                                    }
                                    cx.notify();
                                }),
                                cx,
                            ))
                        }),
                )
                .when_some(settings.error.clone(), |dialog, error| {
                    dialog.child(div().text_color(rgb(p.danger)).child(error))
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(5.0))
                        .child(button(
                            "cancel-track-settings",
                            "Cancel",
                            false,
                            cx.listener(|editor, _, window, cx| {
                                editor.track_settings = None;
                                editor.focus.focus(window);
                                cx.notify();
                            }),
                            cx,
                        ))
                        .child(button(
                            "save-track-settings",
                            if matches!(settings.edit, TrackWrite::Metadata(_)) {
                                "Save"
                            } else if settings.export.is_some() {
                                "Choose destination…"
                            } else {
                                "Add track"
                            },
                            true,
                            cx.listener(|editor, _, window, cx| {
                                editor.commit_track_settings(window, cx)
                            }),
                            cx,
                        )),
                ),
        )
    }
}
