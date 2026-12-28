use gpui::{prelude::*, *};

use crate::debug_log;

use super::{Editor, FindCues, KEY_CONTEXT, Open, Redo, Save, Tab, TimelineDrag, Undo};
use super::{preview, selector, vector_preview};

impl Editor {
    pub(super) fn bind_editor_events(&self, surface: Div, cx: &mut Context<Self>) -> Div {
        surface
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Undo, window, cx| {
                this.restore_history(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Redo, window, cx| {
                this.restore_history(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindCues, window, cx| {
                if this.unsaved.is_none()
                    && !this.episodes.renaming()
                    && !this.style_popup_open()
                    && this.export_review.is_none()
                    && this.ass_source.is_none()
                    && this.file_picker.is_none()
                    && !this.render_settings_open
                    && this.video_render.is_none()
                    && !this.mux_settings_open
                    && this.track_settings.is_none()
                    && this.track_sync.is_none()
                    && !this.inspector.font.confirming()
                    && !this.recovery.open
                {
                    this.open_cue_find(window, cx);
                }
            }))
            .on_key_down(cx.listener(Self::shortcuts))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .capture_any_mouse_down(cx.listener(Self::pointer_down))
            .capture_any_mouse_up(cx.listener(Self::release_pointer))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release_pointer))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::release_pointer))
            .on_mouse_move(cx.listener(Self::pointer_move))
    }

    fn modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.vector_gesture.is_some() {
            self.move_vector(window.mouse_position(), event.modifiers, cx);
        } else if self
            .preview_drag
            .as_ref()
            .is_some_and(preview::Drag::is_translation)
        {
            self.move_preview(window.mouse_position(), window, cx);
        }
    }

    fn pointer_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.formatting_editor.drag.take().is_some() {
            self.finish_history();
        }
        self.wheel_scroll.cancel();
        self.finish_property_scrub(cx);
        self.cue_range = None;
        debug_log::event(
            "pointer.down",
            format_args!(
                "{:?} at {:?} first={} active={}",
                event.button,
                event.position,
                event.first_mouse,
                window.is_window_active()
            ),
        );
        if self.timeline_drag.is_some() {
            self.finish_timeline_drag(event.button, window, cx);
            if self.timeline_drag.is_none() {
                self.finish_history();
            }
        }
        if self.inline_edit.is_some()
            && self.color_sample.is_none()
            && !self.has_selected_text()
            && !self.inline_bounds.get().contains(&event.position)
        {
            self.finish_inline(false, window, cx);
            self.focus.focus(window);
        }
    }

    fn pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag_adjustment(event.position.x, window, cx) {
            return;
        }
        self.move_preview(event.position, window, cx);
        self.move_timeline(event, window, cx);
        self.move_audio_drag(event, window, cx);
        self.move_cue_range(event, cx);
    }

    fn release_pointer(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let button = event.button;
        debug_log::event(
            "pointer.up",
            format_args!("{button:?} at {:?}", event.position),
        );
        self.finish_preview_pan(button, cx);
        self.release_timeline_drag(event, window, cx);
        if button == MouseButton::Left {
            if self.formatting_editor.drag.take().is_some() {
                self.finish_history();
            }
            self.release_property_scrub(window, cx);
            self.finish_cue_range(event.position.x, window, cx);
            if self
                .preview_drag
                .as_ref()
                .is_some_and(preview::Drag::is_translation)
            {
                self.move_preview(event.position, window, cx);
            }
            self.finish_vector(false, window, cx);
            self.preview_drag = None;
            self.finish_audio_drag(window, cx);
            if !self.inspector.subtitle_input_focused(window, cx) && self.inline_edit.is_none() {
                self.finish_history();
            }
            cx.notify();
        }
    }

    fn shortcuts(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if selector::search_has_focus(window, cx) {
            return;
        }
        let key = &event.keystroke;
        if self.timing_shortcut(event, window, cx) || self.handle_local_shortcut(key, window, cx) {
            return;
        }
        if key.modifiers.control || key.modifiers.platform {
            if (self.inline_edit.is_some() && self.inline_input.read(cx).is_focused(window)
                || self.inspector.subtitle_input_focused(window, cx))
                && self.has_selected_text()
                && let Some(style) = match key.key.as_str() {
                    "b" => Some(crate::model::inline::Emphasis::Bold),
                    "i" => Some(crate::model::inline::Emphasis::Italic),
                    "u" => Some(crate::model::inline::Emphasis::Underline),
                    _ => None,
                }
            {
                self.toggle_selected_emphasis(style, cx);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            if self.tab == Tab::Timeline && self.focus.is_focused(window) && !event.is_held {
                let handled = match key.key.as_str() {
                    "c" => self.copy_keys(cx),
                    "v" => self.paste_keys(cx),
                    _ => false,
                };
                if handled {
                    cx.stop_propagation();
                    window.prevent_default();
                    return;
                }
            }
            match key.key.as_str() {
                "p" if !event.is_held => self.find_episode(window, cx),
                "t" if !event.is_held => self.new_episode(window, cx),
                "w" if !event.is_held => self.confirm_remove_episode(window, cx),
                "tab" => self.cycle_episode(key.modifiers.shift, window, cx),
                "n" => self.confirm_new_project(window, cx),
                "m" if key.modifiers.shift
                    && self.tab == Tab::Cues
                    && self.inline_edit.is_none()
                    && self.cue_list_edit.is_none()
                    && !self.inspector.has_focus(window, cx)
                    && !self.cue_tools.has_focus(window, cx) =>
                {
                    self.merge_selected_cues(window, cx)
                }
                "s" if key.modifiers.shift => self.save(Save::ProjectAs, window, cx),
                "s" => self.save(Save::Project, window, cx),
                "o" if key.modifiers.shift => self.open_dialog(Open::Media, window, cx),
                "o" => self.open_dialog(Open::Project, window, cx),
                "," => self.open_settings(window, cx),
                _ => return,
            }
        } else {
            if self.inline_edit.is_some()
                || self.cue_list_edit.is_some()
                || self.inspector.has_focus(window, cx)
                || self.cue_tools.has_focus(window, cx)
                || self.speakers.has_focus(window, cx)
            {
                return;
            }
            match key.key.as_str() {
                "d" | "в"
                    if !event.is_held && !key.modifiers.alt && self.focus.is_focused(window) =>
                {
                    self.quick_offset(window, cx)
                }
                "k" | "л" if !event.is_held && !key.modifiers.alt && self.tap_karaoke(cx) => {}
                "g" | "п"
                    if !event.is_held
                        && !key.modifiers.alt
                        && !key.modifiers.shift
                        && self.focus.is_focused(window)
                        && self.track_sync.is_none() =>
                {
                    self.toggle_skip_gaps(cx)
                }
                "space" if self.focus.is_focused(window) => self.toggle_play(window, cx),
                "home" | "end" => {
                    let time = if key.key == "home" {
                        0.0
                    } else {
                        self.duration()
                    };
                    self.seek(time, window, cx);
                    self.reveal_time();
                }
                "z" if key.modifiers.shift => self.toggle_timeline_fit(window, cx),
                "t" => {
                    use vector_preview::Tool;
                    let tool = if self.preview_tool == Tool::Text {
                        Tool::Select
                    } else {
                        Tool::Text
                    };
                    self.choose_preview_tool(tool, window, cx);
                }
                "v" => self.choose_preview_tool(vector_preview::Tool::Select, window, cx),
                "x" => self.choose_preview_tool(vector_preview::Tool::Split, window, cx),
                "h" => self.choose_preview_tool(vector_preview::Tool::Pan, window, cx),
                "escape"
                    if self.key.is_some()
                        || self.formatting_editor.inline_key.is_some()
                        || self.timeline_drag.is_some()
                        || !self.timeline_selection.clips.is_empty()
                        || !self.timeline_selection.keys.is_empty() =>
                {
                    if matches!(
                        self.timeline_drag,
                        Some(
                            TimelineDrag::Clip { .. }
                                | TimelineDrag::Layer { .. }
                                | TimelineDrag::Group(_)
                                | TimelineDrag::Marquee(_)
                        )
                    ) {
                        self.cancel_placement_drag();
                    } else {
                        self.finish_timeline_drag(MouseButton::Left, window, cx);
                        self.finish_timeline_drag(MouseButton::Middle, window, cx);
                    }
                    self.timeline_selection = Default::default();
                    self.clear_key_selection();
                    self.finish_history();
                    cx.notify();
                }
                "left" | "right" if key.modifiers.alt => {
                    self.adjacent_key(key.key == "right", window, cx);
                }
                "left" | "right" => self.step_frame(key.key == "right", window, cx),
                "up" | "down" if key.modifiers.alt => {
                    self.nudge_layer(key.key == "down", key.modifiers.shift, window, cx);
                }
                "up" => self.adjacent_cue(false, window, cx),
                "down" => self.adjacent_cue(true, window, cx),
                "delete" | "backspace" if self.delete_key_selection(cx) => {}
                "delete" => self.delete_cue(window, cx),
                _ => return,
            }
        }
        cx.stop_propagation();
        window.prevent_default();
    }

    // Dialogs and active edits get the key before workspace shortcuts.
    fn handle_local_shortcut(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.video_render.is_some() {
            if key.key == "escape" {
                self.dismiss_render(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
            return true;
        }
        if self.ass_source.is_some() {
            if key.key == "escape" {
                self.close_ass_source(window, cx);
                cx.stop_propagation();
            }
            return true;
        }
        if self.inspector.font.confirming() {
            if key.key == "escape" {
                self.finish_font_confirmation(false, window, cx);
                cx.stop_propagation();
            }
            return true;
        }
        if key.key == "escape"
            || (key.key == "o" && (key.modifiers.control || key.modifiers.platform))
        {
            debug_log::event(
                "shortcut.file",
                format_args!("key={} shift={}", key.key, key.modifiers.shift),
            );
        }
        if key.key == "escape" && self.speakers.cancel(window, cx) {
            self.focus.focus(window);
            cx.stop_propagation();
            window.prevent_default();
            cx.notify();
            return true;
        }
        if key.key == "escape" && self.cancel_file_picker(window, cx) {
            cx.stop_propagation();
            return true;
        }
        if key.key == "escape" && self.cancel_rotation(window, cx) {
            cx.stop_propagation();
            return true;
        }
        if key.key == "escape" && self.color_sample.take().is_some() {
            cx.notify();
            cx.stop_propagation();
            return true;
        }
        if self.recovery.open {
            if key.key == "escape" {
                self.dismiss_recovery(window, cx);
            }
            cx.stop_propagation();
            return true;
        }
        if self.unsaved.is_some() {
            self.unsaved_shortcut(key, window, cx);
            return true;
        }
        if self.export_review.is_some() {
            match key.key.as_str() {
                "escape" => self.finish_export(false, window, cx),
                "enter" if self.unsaved_focus.is_focused(window) => {
                    self.finish_export(true, window, cx)
                }
                _ => return true,
            }
            cx.stop_propagation();
            return true;
        }
        if self.render_settings_open || self.mux_settings_open || self.track_settings.is_some() {
            if key.key == "escape" {
                self.render_settings_open = false;
                self.mux_settings_open = false;
                self.track_settings = None;
                self.focus.focus(window);
                cx.notify();
            }
            return true;
        }
        if key.key == "escape" && self.subtitle_settings_open {
            if self.cue_tools.cancel_library_edit() {
                self.focus.focus(window);
                cx.notify();
            } else {
                self.finish_style_edit(window, cx);
            }
            cx.stop_propagation();
            return true;
        }
        if self.style_popup_open() || self.episode_input(key, window, cx) {
            return true;
        }
        if key.key == "escape" && self.karaoke_open() {
            self.close_karaoke();
            self.focus.focus(window);
            cx.notify();
            cx.stop_propagation();
            return true;
        }
        if self.layer_edit.is_some() {
            if key.key == "escape" {
                self.finish_layer_edit(true, window, cx);
                cx.stop_propagation();
                window.prevent_default();
            }
            return true;
        }
        if self.cue_list_edit.is_some()
            && (key.key == "escape"
                || (key.key == "enter" && (key.modifiers.control || key.modifiers.platform)))
        {
            self.finish_cue_list_edit(key.key == "escape", window, cx);
            cx.stop_propagation();
            window.prevent_default();
            return true;
        }
        if key.key == "escape" && self.tab == Tab::Cues && self.cue_tools.search.open {
            self.close_cue_find(window, cx);
            cx.stop_propagation();
            window.prevent_default();
            return true;
        }
        if !self.inspector.has_focus(window, cx)
            && ((key.key == "enter" && self.close_polygon(window, cx))
                || (key.key == "backspace" && self.remove_polygon_point(cx)))
        {
            cx.stop_propagation();
            window.prevent_default();
            return true;
        }
        if key.key == "escape"
            && (self.preview_tool.draws()
                || self.preview_tool == vector_preview::Tool::EditMask
                || self.preview_tool == vector_preview::Tool::EditPath
                || self.preview_tool == vector_preview::Tool::Split
                || self.vector_gesture.is_some())
        {
            self.finish_vector(true, window, cx);
            self.preview_tool = vector_preview::Tool::Select;
            cx.notify();
            cx.stop_propagation();
            return true;
        }
        if key.key == "escape"
            && (self.inline_edit.is_some() || self.preview_tool == vector_preview::Tool::Text)
        {
            self.finish_inline(true, window, cx);
            self.preview_tool = vector_preview::Tool::Select;
            self.focus.focus(window);
            cx.notify();
            cx.stop_propagation();
            return true;
        }
        if self.inline_edit.is_some()
            && key.key == "enter"
            && (key.modifiers.control || key.modifiers.platform)
        {
            if key.modifiers.shift {
                let id = self.inline_edit.as_ref().unwrap().id;
                let caret = self.inline_input.read(cx).split_index();
                self.split_cue(id, Some(caret), window, cx);
            } else {
                self.finish_inline(false, window, cx);
            }
            self.focus.focus(window);
            cx.stop_propagation();
            return true;
        }
        if key.key == "escape" && self.inspector.scrubbing() {
            self.finish_property_scrub(cx);
            cx.stop_propagation();
            return true;
        }
        if key.key == "escape" && self.cue_range.take().is_some() {
            cx.notify();
            cx.stop_propagation();
            return true;
        }
        false
    }
}
