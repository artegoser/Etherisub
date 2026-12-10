use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::PopupMenuItem;

use super::theme::Palette;
use super::{Editor, Tab, icon};

pub(super) struct LayerEdit {
    pub(super) layer: i32,
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl LayerEdit {
    pub(super) fn field(&self, p: Palette, font_size: Pixels, line_height: Pixels) -> AnyElement {
        div()
            .size_full()
            .overflow_hidden()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                Input::new(&self.input)
                    .appearance(false)
                    .size_full()
                    .p_0()
                    .font_family(super::FONT)
                    .text_size(font_size)
                    .line_height(line_height)
                    .text_color(rgb(p.accent_text())),
            )
            .into_any_element()
    }
}

impl Editor {
    pub(super) fn select_layer(&mut self, layer: i32, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.deselect(cx);
        self.selected_layer = Some(layer);
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn place_selected_cue(
        &mut self,
        layer: i32,
        start: f64,
        end: f64,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.selected else { return };
        match self.document.project.place_cue(id, layer, start, end) {
            Ok(true) => {
                if self.selected_layer != Some(layer) {
                    self.selected_layer = Some(layer);
                    self.reveal_layer(layer);
                }
                self.note_change(cx);
            }
            Ok(false) => {}
            Err(error) => self.report(error, cx),
        }
    }

    pub(super) fn adjacent_layer(&self, layer: i32, down: bool) -> Option<i32> {
        let ids = self.document.project.layer_ids();
        let row = ids.iter().position(|&id| id == layer)?;
        let row = if down { row + 1 } else { row.checked_sub(1)? };
        ids.get(row).copied()
    }

    pub(super) fn nudge_layer(
        &mut self,
        down: bool,
        whole_layer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layer) = self
            .selected_layer
            .or_else(|| self.cue().map(|cue| cue.layer))
        else {
            return;
        };
        let Some(target) = self.adjacent_layer(layer, down) else {
            return;
        };
        if whole_layer {
            self.reorder_timeline_layer(layer, target, window, cx);
        } else if let Some(cue) = self.cue() {
            self.place_selected_cue(target, cue.start, cue.end, cx);
            if self.selected_layer == Some(target) {
                self.inspector
                    .sync(self.cue(), self.playback.time, true, window, cx);
            }
        }
    }

    pub(super) fn reorder_timeline_layer(
        &mut self,
        from: i32,
        to: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.document.project.move_layer(from, to) {
            self.selected_layer = Some(to);
            self.reveal_layer(to);
            self.inspector
                .sync(self.cue(), self.playback.time, true, window, cx);
            self.note_change(cx);
        }
    }

    pub(super) fn can_remove_layer(&self, layer: i32) -> bool {
        self.document.project.layers.contains_key(&layer)
            && self.document.project.layer_is_empty(layer)
    }

    pub(super) fn remove_empty_layer(&mut self, layer: i32, cx: &mut Context<Self>) {
        if self.can_remove_layer(layer) {
            self.document.project.layers.remove(&layer);
            if self.selected_layer == Some(layer) {
                self.selected_layer = None;
            }
            self.note_change(cx);
        }
    }

    pub(super) fn open_layer_menu(
        &mut self,
        layer: i32,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remove = self.can_remove_layer(layer);
        let up = self.adjacent_layer(layer, false);
        let down = self.adjacent_layer(layer, true);
        self.open_timeline_menu(position, window, cx, move |menu, editor| {
            let rename = editor.clone();
            let delete = editor.clone();
            let mut menu = menu.item(PopupMenuItem::new("Rename layer").on_click(
                move |_, window, cx| {
                    let _ = rename.update(cx, |editor, cx| {
                        editor.rename_layer(layer, window, cx);
                    });
                },
            ));
            for (label, glyph, target) in [
                ("Move layer up · Alt+Shift+↑", "layout-align-top", up),
                ("Move layer down · Alt+Shift+↓", "layout-align-bottom", down),
            ] {
                let editor = editor.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .icon(icon(glyph))
                        .disabled(target.is_none())
                        .on_click(move |_, window, cx| {
                            if let Some(to) = target {
                                let _ = editor.update(cx, |editor, cx| {
                                    editor.reorder_timeline_layer(layer, to, window, cx);
                                });
                            }
                        }),
                );
            }
            menu.item(
                PopupMenuItem::new("Delete empty layer")
                    .icon(icon("trash"))
                    .disabled(!remove)
                    .on_click(move |_, _, cx| {
                        let _ = delete.update(cx, |editor, cx| {
                            editor.remove_empty_layer(layer, cx);
                        });
                    }),
            )
        });
    }

    pub(super) fn rename_layer(&mut self, layer: i32, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_layer_edit(false, window, cx);
        self.tab = Tab::Timeline;
        self.select_layer(layer, window, cx);
        self.reveal_layer(layer);
        let name = self
            .document
            .project
            .layers
            .get(&layer)
            .cloned()
            .unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let subscription = cx.subscribe_in(&input, window, |editor, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                editor.finish_layer_edit(false, window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.layer_edit = Some(LayerEdit {
            layer,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn finish_layer_edit(
        &mut self,
        cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.layer_edit.take() else {
            return;
        };
        if !cancel {
            let value = edit.input.read(cx).value();
            let name = value.trim();
            let current = self
                .document
                .project
                .layers
                .get(&edit.layer)
                .map_or("", String::as_str);
            if name != current {
                self.document
                    .project
                    .layers
                    .insert(edit.layer, name.to_owned());
                self.note_change(cx);
            }
        }
        if edit.input.read(cx).focus_handle(cx).is_focused(window) {
            self.focus.focus(window);
        }
        cx.notify();
    }
}
