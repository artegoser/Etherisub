use std::path::PathBuf;

use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::{Disableable, Sizable};

use crate::matroska::Track;

use super::{Editor, LINE, MUTED, PANEL, Save, TEXT, icon};

pub(super) enum Target {
    OpenProject(PathBuf),
    OpenTrack(Track),
}

pub(super) struct Confirmation {
    target: Target,
    saving: bool,
    error: Option<String>,
}

impl Editor {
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
        let Some(confirmation) = self.unsaved.as_mut() else {
            return;
        };
        if !std::mem::take(&mut confirmation.saving) {
            return;
        }
        if !self.dirty {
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
        let Some(confirmation) = self.unsaved.as_mut() else {
            return;
        };
        if confirmation.saving || (self.embedded.is_some() && self.media_job.is_some()) {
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
                Target::OpenProject(path) => self.open_subtitle_path(path, window, cx),
                Target::OpenTrack(track) => self.open_track(track, window, cx),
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
        cx: &mut Context<Self>,
    ) -> Div {
        let description = match confirmation.target {
            Target::OpenProject(_) => "Save your changes before opening another subtitle file.",
            Target::OpenTrack(_) => "Save your changes before switching subtitle tracks.",
        };
        let saving = confirmation.saving;
        let busy = self.embedded.is_some() && self.media_job.is_some();
        modal_backdrop().child(
            modal_panel(416.0)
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
                                .rounded(px(8.0))
                                .bg(rgb(0x352d24))
                                .text_color(rgb(0xffcb85))
                                .child(icon("file-text")),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_color(rgb(TEXT))
                                        .text_size(px(16.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Save subtitle changes?"),
                                )
                                .child(
                                    div()
                                        .text_color(rgb(MUTED))
                                        .line_height(px(19.0))
                                        .child(description),
                                )
                                .when_some(confirmation.error.clone(), |body, message| {
                                    body.child(div().text_color(rgb(0xffadad)).child(message))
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
                                .label("Discard")
                                .small()
                                .custom(
                                    ButtonCustomVariant::new(cx)
                                        .foreground(rgb(0xffadad).into())
                                        .border(rgb(0x6b4449).into())
                                        .hover(rgb(0x412a30).into())
                                        .active(rgb(0x51323a).into()),
                                )
                                .disabled(saving)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.resolve_unsaved(true, window, cx);
                                })),
                        )
                        .child(
                            Button::new("save-and-continue")
                                .label(if saving {
                                    "Saving…"
                                } else {
                                    "Save and continue"
                                })
                                .small()
                                .primary()
                                .disabled(saving || busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save_then_continue(window, cx);
                                })),
                        ),
                ),
        )
    }
}

pub(super) fn modal_backdrop() -> Div {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .bg(rgba(0x0b0f16b0))
        .flex()
        .items_center()
        .justify_center()
}

pub(super) fn modal_panel(width: f32) -> Div {
    div()
        .w(px(width))
        .max_w(relative(0.94))
        .p(px(18.0))
        .flex()
        .flex_col()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .rounded(px(12.0))
}
