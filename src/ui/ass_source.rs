use gpui::{prelude::*, *};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};

use super::theme::palette;
use super::unsaved::{modal_backdrop, modal_panel};
use super::{Editor, MONO};
use crate::formats;

pub(super) fn init(cx: &mut App) {
    use gpui_component::input::{Redo, Undo};
    let context = Some("AssSource > Input");
    cx.bind_keys([
        KeyBinding::new("ctrl-z", Undo, context),
        KeyBinding::new("ctrl-shift-z", Redo, context),
        KeyBinding::new("ctrl-y", Redo, context),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-z", Undo, context),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-shift-z", Redo, context),
    ]);
}

pub(super) struct SourceEditor {
    input: Entity<InputState>,
    initial: formats::AssSource,
    error: Option<String>,
}

impl Editor {
    pub(super) fn open_ass_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.set_font_picker_open(false, window, cx);
        self.inspector.close_colors(window, cx);
        let source = match formats::ass_source(&self.project) {
            Ok(source) => source,
            Err(error) => {
                self.report(error, cx);
                return;
            }
        };
        if self.clock.is_some() {
            self.toggle_play(window, cx);
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .soft_wrap(false)
                .rows(20)
                .default_value(source.text.clone())
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.ass_source = Some(SourceEditor {
            input,
            initial: source,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn close_ass_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ass_source = None;
        self.focus.focus(window);
        cx.notify();
    }

    fn apply_ass_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.ass_source.as_mut() else {
            return;
        };
        let source = editor.input.read(cx).value();
        if source.as_str() == editor.initial.text {
            self.close_ass_source(window, cx);
            return;
        }
        let (mut project, warnings) = match editor.initial.apply(&source, &self.project) {
            Ok(result) => result,
            Err(error) => {
                editor.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        project.fps = self.project.fps;
        project.media.clone_from(&self.project.media);
        project.layers.clone_from(&self.project.layers);
        project.separate_layer_overlaps();
        self.project = project;
        self.close_ass_source(window, cx);
        if let Some(id) = self
            .project
            .cues
            .iter()
            .find(|cue| cue.contains(self.time))
            .map(|cue| cue.id)
        {
            self.select(id, false, window, cx);
        } else {
            self.deselect(cx);
        }
        self.key = None;
        self.graph_range = None;
        self.clamp_time_scroll();
        self.note_change(cx);
        self.status(warnings.join(" · "), cx);
    }

    pub(super) fn ass_source_dialog(
        &self,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let editor = self.ass_source.as_ref().expect("open ASS source editor");
        let p = palette(cx);
        modal_backdrop(corners).child(
            modal_panel(1000.0, cx)
                .h(relative(0.82))
                .gap(px(12.0))
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("ASS source"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .key_context("AssSource")
                        .child(Input::new(&editor.input).h_full().font_family(MONO)),
                )
                .when_some(editor.error.clone(), |panel, error| {
                    panel.child(div().text_color(rgb(p.danger)).child(error))
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            Button::new("cancel-ass-source")
                                .small()
                                .ghost()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_ass_source(window, cx)
                                })),
                        )
                        .child(
                            Button::new("apply-ass-source")
                                .small()
                                .primary()
                                .label("Apply changes")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.apply_ass_source(window, cx)
                                })),
                        ),
                ),
        )
    }
}
