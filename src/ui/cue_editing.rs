use gpui::{prelude::*, *};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

use crate::media;
use crate::model::Cue;

use super::{Editor, Tab, icon};

#[derive(Clone, Copy)]
enum CueAction {
    Edit,
    AutoSplit,
    Duplicate,
    MoveUp,
    MoveDown,
    Delete,
}

pub(super) struct CuePopup {
    position: Point<Pixels>,
    view: Entity<PopupMenu>,
    _dismiss: Subscription,
}

impl CuePopup {
    pub(super) fn element(&self) -> impl IntoElement {
        deferred(
            anchored().child(
                div().size_full().occlude().child(
                    anchored()
                        .position(self.position)
                        .snap_to_window_with_margin(px(8.0))
                        .child(self.view.clone()),
                ),
            ),
        )
        .with_priority(1)
    }
}

impl Editor {
    pub(super) fn cue(&self) -> Option<&Cue> {
        self.document.project.cue(self.selected?)
    }

    pub(super) fn cue_mut(&mut self) -> Option<&mut Cue> {
        self.document.project.cue_mut(self.selected?)
    }

    pub(super) fn deselect(&mut self, cx: &mut Context<Self>) {
        self.leave_vector_edit();
        self.color_sample = None;
        self.close_karaoke();
        self.selected = None;
        self.inspector.clear_selection();
        self.timeline_selection = Default::default();
        self.cue_tools.clear_selection();
        self.selected_layer = None;
        self.playback.loop_cue = false;
        self.clear_key_selection();
        self.graph_range = None;
        cx.notify();
    }

    pub(super) fn clear_cue_selection(&mut self, cx: &mut Context<Self>) {
        self.playback.skipped_playback_cue = self.playback.clock.and_then(|_| self.playback_cue());
        self.deselect(cx);
    }

    pub(super) fn select(
        &mut self,
        id: u64,
        seek: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.playback.skipped_playback_cue = None;
        self.timeline_selection.clips.clear();
        if self.selected != Some(id) {
            self.document.finish_caption_edit();
            self.timeline_selection.keys.clear();
            self.color_sample = None;
            self.leave_vector_edit();
            self.finish_property_scrub(cx);
            self.inspector.close_colors(window, cx);
            self.finish_inline(false, window, cx);
            self.inspector.clear_selection();
            self.close_karaoke();
            self.selected = Some(id);
            self.set_font_picker_open(false, window, cx);
            self.clear_key_selection();
            self.graph_range = None;
        }
        self.selected_layer = self.cue().map(|cue| cue.layer);
        if seek && let Some(time) = self.cue().map(|cue| cue.start) {
            self.resume_cue_follow();
            self.playback.clamp_restored_playhead = false;
            self.set_time(time, media::Seek::CueStart, window, cx);
            self.reveal_time();
        }
        self.sync_inspector(self.playback.time, true, window, cx);
        cx.notify();
    }

    pub(super) fn add_empty_cue(
        &mut self,
        start: f64,
        end: f64,
        layer: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.finish_inline(false, window, cx);
        self.document.project.add_layer_cue(start, end, "", layer)
    }

    pub(super) fn add_cue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.document.project.snap(self.playback.time);
        let end = start + 2.0;
        let id = self.add_empty_cue(start, end, self.selected_layer.unwrap_or(0), window, cx);
        self.select(id, true, window, cx);
        if let Some(layer) = self.selected_layer {
            self.reveal_layer(layer);
        }
        self.note_change(cx);
        self.inspector.focus_text(window, cx);
    }

    pub(super) fn delete_cue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected.take() {
            self.document.project.cues.retain(|cue| cue.id != id);
            self.clear_key_selection();
            let next = self
                .document
                .project
                .sorted()
                .into_iter()
                .min_by(|a, b| {
                    (a.start - self.playback.time)
                        .abs()
                        .total_cmp(&(b.start - self.playback.time).abs())
                })
                .map(|cue| cue.id);
            if let Some(next) = next {
                self.select(next, false, window, cx);
            } else {
                self.playback.loop_cue = false;
            }
            self.note_change(cx);
        }
    }

    pub(super) fn open_cue_menu(
        &mut self,
        id: u64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let merge = self.tab == Tab::Cues
            && self.cue_tools.selected.len() > 1
            && self.cue_tools.selected.contains(&id);
        self.open_context_menu(position, window, cx, move |menu, editor, _, _| {
            Self::cue_menu(menu, editor, id, merge)
        });
    }

    pub(super) fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(
            PopupMenu,
            WeakEntity<Self>,
            &mut Window,
            &mut Context<PopupMenu>,
        ) -> PopupMenu,
    ) {
        let editor = cx.entity().downgrade();
        let focus = self.focus.clone();
        let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
            build(menu.action_context(focus), editor, window, cx)
        });
        let dismiss = cx.subscribe_in(&menu, window, |editor, _, _: &DismissEvent, _, cx| {
            editor.cue_popup = None;
            cx.notify();
        });
        menu.focus_handle(cx).focus(window);
        self.cue_popup = Some(CuePopup {
            position,
            view: menu,
            _dismiss: dismiss,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn cue_menu(mut menu: PopupMenu, editor: WeakEntity<Self>, id: u64, merge: bool) -> PopupMenu {
        if merge {
            let editor = editor.clone();
            let shortcut = if cfg!(target_os = "macos") {
                "Cmd+Shift+M"
            } else {
                "Ctrl+Shift+M"
            };
            menu = menu.item(
                PopupMenuItem::new(format!("Merge selected cues · {shortcut}"))
                    .icon(icon("timeline"))
                    .on_click(move |_, window, cx| {
                        let _ =
                            editor.update(cx, |editor, cx| editor.merge_selected_cues(window, cx));
                    }),
            );
        }
        for (name, glyph, action) in [
            ("Edit properties", "adjustments", CueAction::Edit),
            ("Auto split", "timeline", CueAction::AutoSplit),
            ("Duplicate cue", "copy", CueAction::Duplicate),
            (
                "Move clip up · Alt+↑",
                "layout-align-top",
                CueAction::MoveUp,
            ),
            (
                "Move clip down · Alt+↓",
                "layout-align-bottom",
                CueAction::MoveDown,
            ),
            ("Delete cue", "trash", CueAction::Delete),
        ] {
            let editor = editor.clone();
            menu = menu.item(PopupMenuItem::new(name).icon(icon(glyph)).on_click(
                move |_, window, cx| {
                    let _ = editor.update(cx, |editor, cx| {
                        if !editor.document.project.cues.iter().any(|cue| cue.id == id) {
                            return;
                        }
                        editor.select(id, matches!(action, CueAction::Edit), window, cx);
                        match action {
                            CueAction::Edit => {}
                            CueAction::AutoSplit => editor.split_cue(id, None, window, cx),
                            CueAction::Delete => editor.delete_cue(window, cx),
                            CueAction::MoveUp | CueAction::MoveDown => editor.nudge_layer(
                                matches!(action, CueAction::MoveDown),
                                false,
                                window,
                                cx,
                            ),
                            CueAction::Duplicate => {
                                editor.finish_inline(false, window, cx);
                                let Some(mut cue) = editor.cue().cloned() else {
                                    return;
                                };
                                let id = editor.add_empty_cue(
                                    cue.start,
                                    cue.end,
                                    cue.layer.saturating_add(1),
                                    window,
                                    cx,
                                );
                                let layer = editor.document.project.cues.last().unwrap().layer;
                                cue.id = id;
                                cue.layer = layer;
                                cue.compositing_order = None;
                                *editor.document.project.cues.last_mut().unwrap() = cue;
                                editor.select(id, false, window, cx);
                                editor.note_change(cx);
                            }
                        }
                    });
                },
            ));
        }
        menu
    }

    pub(super) fn split_cue(
        &mut self,
        id: u64,
        caret: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_cue_list_edit(false, window, cx);
        self.finish_inline(false, window, cx);
        match self.document.project.split_cue(id, caret) {
            Ok(new_id) => {
                self.select(new_id, true, window, cx);
                self.note_change(cx);
            }
            Err(error) => self.report(error, cx),
        }
    }

    pub(super) fn split_at_caret(
        &mut self,
        id: u64,
        caret: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use unicode_segmentation::UnicodeSegmentation;
        self.finish_cue_list_edit(false, window, cx);
        let Some(cue) = self.document.project.cues.iter().find(|cue| cue.id == id) else {
            return;
        };
        let boundary = cue
            .text
            .grapheme_indices(true)
            .map(|(byte, _)| byte)
            .chain(std::iter::once(cue.text.len()))
            .min_by_key(|&byte| byte.abs_diff(caret))
            .unwrap_or(0);
        self.split_cue(id, Some(boundary), window, cx);
    }

    pub(super) fn adjacent_cue(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.track_sync.is_some() {
            let time = self.playback.time;
            let cues = self.timeline_preview_project().sorted();
            let at = if forward {
                cues.iter().find(|c| c.start > time + 0.001)
            } else {
                cues.iter().rev().find(|c| c.start < time - 0.001)
            }
            .map(|cue| cue.start);
            if let Some(at) = at {
                self.playback.clamp_restored_playhead = false;
                self.set_time(at, media::Seek::CueStart, window, cx);
                self.reveal_time();
            }
            return;
        }
        let cues = self.document.project.sorted();
        let selected = cues.iter().position(|cue| Some(cue.id) == self.selected);
        let next = if forward {
            selected.and_then(|i| cues.get(i + 1).copied()).or_else(|| {
                if selected.is_some() {
                    None
                } else {
                    cues.iter()
                        .copied()
                        .find(|c| c.start > self.playback.time)
                        .or_else(|| cues.first().copied())
                }
            })
        } else if let Some(index) = selected {
            index.checked_sub(1).and_then(|i| cues.get(i).copied())
        } else {
            cues.into_iter()
                .rev()
                .find(|cue| cue.start <= self.playback.time)
        };
        if let Some(id) = next.map(|cue| cue.id) {
            self.select(id, true, window, cx);
        }
    }
}
