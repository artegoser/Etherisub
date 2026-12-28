use std::path::PathBuf;

use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::{Disableable, Sizable};

use crate::formats::Format;
use crate::model::Project;
use crate::subtitle_tracks::Track;

use super::theme::{palette, radii};
use super::{Editor, Save, icon};

pub(super) enum Target {
    NewProject,
    RemoveEpisodes(std::collections::BTreeSet<usize>),
    OpenProject(PathBuf),
    OpenTrack(Track),
    NewTrack,
    Recover,
    Close,
}

pub(super) struct Confirmation {
    target: Target,
    saving: bool,
    error: Option<String>,
}

impl Editor {
    pub(super) fn confirm_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_layer_edit(false, window, cx);
        self.finish_history();
        if self.project_dirty() {
            self.confirm_unsaved(Target::NewProject, window, cx);
        } else {
            self.new_project(window, cx);
        }
    }

    pub(super) fn new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_vector(true, window, cx);
        self.preview_tool = super::vector_preview::Tool::Select;
        self.preview_drag = None;
        self.preview_pan = None;
        self.camera = Default::default();
        self.remember_playhead();
        self.discard_current_recovery(cx);
        self.install_project(Project::default(), None, false, Vec::new(), window, cx);
        self.status = None;
        self.focus.focus(window);
    }

    pub(super) fn confirm_unsaved(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.unsaved = Some(Confirmation {
            target,
            saving: false,
            error: None,
        });
        self.unsaved_focus.focus(window);
        cx.notify();
    }

    pub(super) fn finish_confirmed_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = self.project_dirty();
        let Some(confirmation) = self.unsaved.as_mut() else {
            return;
        };
        if !std::mem::take(&mut confirmation.saving) {
            return;
        }
        if !dirty {
            self.resolve_unsaved(true, window, cx);
        } else {
            confirmation.error = self
                .status
                .as_ref()
                .filter(|(_, is_error)| *is_error)
                .map(|(message, _)| message.clone());
            cx.notify();
        }
    }

    fn save_then_continue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = self.project_dirty();
        let Some(confirmation) = self.unsaved.as_mut() else {
            return;
        };
        if matches!(confirmation.target, Target::RemoveEpisodes(_)) && !dirty {
            return;
        }
        if confirmation.saving || self.media_job.is_some() {
            return;
        }
        confirmation.saving = true;
        confirmation.error = None;
        self.status = None;
        cx.notify();
        self.save(Save::Project, window, cx);
    }

    fn resolve_unsaved(&mut self, proceed: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .unsaved
            .as_ref()
            .is_some_and(|confirmation| confirmation.saving)
        {
            return;
        }
        let Some(confirmation) = self.unsaved.take() else {
            return;
        };
        self.focus.focus(window);
        cx.notify();
        if proceed {
            match confirmation.target {
                Target::RemoveEpisodes(tabs) => self.remove_episodes(tabs, window, cx),
                Target::NewProject => self.new_project(window, cx),
                Target::OpenProject(path) => self.open_subtitle_path(path, window, cx),
                Target::OpenTrack(track) => self.open_track(track, window, cx),
                Target::NewTrack => self.new_track(window, cx),
                Target::Recover => self.restore_recovery(window, cx),
                Target::Close => {
                    self.remember_playhead();
                    self.document.dirty = false;
                    self.discard_current_recovery(cx);
                    window.remove_window();
                }
            }
        }
    }

    pub(super) fn unsaved_shortcut(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key.key.as_str() {
            "escape" => self.resolve_unsaved(false, window, cx),
            "enter" if self.unsaved_focus.is_focused(window) => self.save_then_continue(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn unsaved_dialog(
        &self,
        confirmation: &Confirmation,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = palette(cx);
        let description = match &confirmation.target {
            Target::RemoveEpisodes(_) => "The source files stay on disk.",
            Target::NewProject => "Save your changes before starting a new project.",
            Target::OpenProject(path) if Format::from_path(path).ok() == Some(Format::Project) => {
                "Save your changes before opening another project."
            }
            Target::OpenProject(_) => "Save your changes before opening another subtitle file.",
            Target::OpenTrack(_) => "Save your changes before switching subtitle tracks.",
            Target::NewTrack => "Save your changes before starting a new subtitle track.",
            Target::Recover => "Save your changes before opening the recovered project.",
            Target::Close => "Save your changes before closing the editor.",
        };
        let removing = matches!(confirmation.target, Target::RemoveEpisodes(_));
        let saving = confirmation.saving;
        let busy = self.media_job.is_some();
        modal_backdrop(corners).child(
            modal_panel(416.0, cx)
                .id("unsaved")
                .track_focus(&self.unsaved_focus)
                .tab_group()
                .tab_index(0)
                .tab_stop(false)
                .child(
                    div()
                        .flex()
                        .gap(px(12.0))
                        .items_start()
                        .child(
                            div()
                                .size(px(34.0))
                                .flex_none()
                                .flex()
                                .justify_center()
                                .items_center()
                                .rounded(radii(cx).control)
                                .bg(rgb(p.warning_bg()))
                                .text_color(rgb(p.playhead))
                                .child(icon("file-text")),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_color(rgb(p.text))
                                        .text_size(px(16.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(match &confirmation.target {
                                            Target::RemoveEpisodes(tabs) if tabs.len() > 1 => {
                                                format!("Remove {} tabs?", tabs.len())
                                            }
                                            Target::RemoveEpisodes(_) => {
                                                "Remove this tab?".to_owned()
                                            }
                                            _ => "Save project changes?".to_owned(),
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(rgb(p.muted))
                                        .line_height(px(19.0))
                                        .child(description),
                                )
                                .when_some(confirmation.error.clone(), |body, message| {
                                    body.child(div().text_color(rgb(p.danger)).child(message))
                                }),
                        ),
                )
                .child(
                    div()
                        .mt(px(20.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            Button::new("keep-editing")
                                .label("Keep editing")
                                .small()
                                .ghost()
                                .disabled(saving)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.resolve_unsaved(false, window, cx);
                                })),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("discard-subtitle-changes")
                                .label(if removing { "Remove" } else { "Discard" })
                                .small()
                                .custom(
                                    ButtonCustomVariant::new(cx)
                                        .foreground(rgb(p.danger).into())
                                        .border(rgb(p.line).into())
                                        .hover(rgb(p.danger_bg()).into())
                                        .active(rgb(p.danger_bg()).into()),
                                )
                                .disabled(saving)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.resolve_unsaved(true, window, cx);
                                })),
                        )
                        .when(!removing || self.project_dirty(), |row| {
                            row.child(
                                Button::new("save-and-continue")
                                    .label(if saving {
                                        "Saving…"
                                    } else if removing {
                                        "Save then remove"
                                    } else {
                                        "Save and continue"
                                    })
                                    .small()
                                    .primary()
                                    .disabled(saving || busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_then_continue(window, cx);
                                    })),
                            )
                        }),
                ),
        )
    }
}

pub(super) fn modal_backdrop(corners: Corners<Pixels>) -> Div {
    super::window_chrome::round_surface(div(), corners)
        .absolute()
        .inset_0()
        .occlude()
        .bg(rgba(0x0b0f16b0))
        .flex()
        .items_center()
        .justify_center()
}

pub(super) fn modal_panel(width: f32, cx: &App) -> Div {
    let p = palette(cx);
    div()
        .w(px(width))
        .max_w(relative(0.94))
        .p(px(18.0))
        .flex()
        .flex_col()
        .bg(rgb(p.panel))
        .border_1()
        .border_color(rgb(p.line))
        .rounded(radii(cx).containing(px(19.0)))
}
