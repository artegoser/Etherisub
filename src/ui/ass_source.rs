use std::sync::Arc;

use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::{Disableable, Sizable};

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
    initial: Arc<formats::AssSource>,
    error: Option<String>,
    applying: bool,
}

impl Editor {
    pub(super) fn open_ass_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.set_font_picker_open(false, window, cx);
        self.inspector.close_colors(window, cx);
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.media_job = Some(super::media_workflows::MediaJob::new(
            "Preparing ASS source…",
        ));
        let project = self.document.project.clone();
        let task = cx.background_spawn(async move {
            let source = formats::ass_source(&project);
            (project, source)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let (project, source) = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.media_job = None;
                cx.notify();
                if *editor.document.project != project {
                    editor.open_ass_source(window, cx);
                } else {
                    match source {
                        Ok(source) => editor.show_ass_source(source, window, cx),
                        Err(error) => editor.report(error, cx),
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn show_ass_source(
        &mut self,
        source: formats::AssSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            initial: Arc::new(source),
            error: None,
            applying: false,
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
        if editor.applying {
            return;
        }
        let source = editor.input.read(cx).value();
        if source.as_str() == editor.initial.text {
            self.close_ass_source(window, cx);
            return;
        }
        editor.applying = true;
        editor.error = None;
        let input = editor.input.clone();
        let initial = editor.initial.clone();
        let previous = self.document.project.clone();
        let task = cx.background_spawn(async move {
            let (project, warnings) = initial.apply(&source, &previous)?;
            let (mut project, warnings) = crate::formats::for_editing(project, warnings);
            project.fps = previous.fps;
            project.media = previous.media;
            project.layers = previous.layers;
            project.separate_layer_overlaps();
            Ok::<_, anyhow::Error>((project, warnings))
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                let Some(source) = editor
                    .ass_source
                    .as_mut()
                    .filter(|source| source.input == input)
                else {
                    return;
                };
                source.applying = false;
                match result {
                    Ok((project, warnings)) => {
                        editor.install_ass_source(project, warnings, window, cx)
                    }
                    Err(error) => {
                        source.error = Some(error.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn install_ass_source(
        &mut self,
        mut project: crate::model::Project,
        warnings: Vec<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.document.project.canvas_from_video {
            project.fit_video_canvas(self.document.project.canvas_size());
        }
        project.apply_frame_grid(self.document.project.frames.clone());
        *self.document.project = project;
        self.close_ass_source(window, cx);
        if let Some(id) = self
            .document
            .project
            .cues
            .iter()
            .find(|cue| cue.contains(self.playback.time))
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
                    div().flex_1().min_h_0().key_context("AssSource").child(
                        Input::new(&editor.input)
                            .disabled(editor.applying)
                            .h_full()
                            .font_family(MONO),
                    ),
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
                                .label(if editor.applying {
                                    "Applying…"
                                } else {
                                    "Apply changes"
                                })
                                .disabled(editor.applying)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.apply_ass_source(window, cx)
                                })),
                        ),
                ),
        )
    }
}
