pub(super) mod search;

use std::{sync::Arc, time::Instant};

use gpui::{prelude::*, *};
use gpui_component::{
    Sizable, Size as ControlSize, StyleSized,
    input::{Enter, Escape, Input, InputEvent, InputState},
};
use unicode_segmentation::UnicodeSegmentation;

use super::scrolling::THUMB_TARGET;
use super::text_input::{split_on_input_click, unicode_word_selection};
use super::theme::{Palette, palette, radii};
use super::{Editor, MONO, Tab, icon};
use crate::model::Project;
use crate::model::cue_tools::{READING_LIMIT, READING_TARGET, character_count};
use crate::subtitle_tracks;

const CUE_ROW_HEIGHT: f32 = 31.0;
pub(super) const KEY_CONTEXT: &str = "CueRowEditor";

struct CueRow {
    id: u64,
    duration: f64,
    readable_chars: usize,
    speaker: SharedString,
    layer: i32,
    searchable: bool,
    search_text: SharedString,
    text: SharedString,
    issues: Option<SharedString>,
}

#[derive(Default)]
pub(super) struct CueRows {
    rows: Arc<[CueRow]>,
    revision: u64,
    published: Option<u64>,
    layout_pending: bool,
    task: Option<Task<()>>,
    review_pending: bool,
}

impl CueRows {
    pub fn invalidate(&mut self) {
        self.revision += 1;
    }

    pub fn clear(&mut self) {
        self.invalidate();
        self.rows = Arc::default();
        self.review_pending = false;
    }

    fn ready(&self) -> bool {
        self.published == Some(self.revision)
    }
}

#[derive(Default)]
pub(super) struct CueFollow {
    disabled: bool,
    detached: bool,
    preserve: Option<u64>,
    revealed: Option<(u64, usize, Pixels)>,
    animation: Option<(Instant, Pixels, Pixels)>,
}

impl CueFollow {
    pub(super) fn following(&self) -> bool {
        !self.disabled && !self.detached
    }

    pub(super) fn toggle(&mut self) {
        self.disabled = self.following();
        self.resume();
    }

    pub(super) fn preserve_scroll(&mut self, selected: Option<u64>) {
        self.preserve = selected;
    }

    fn resume(&mut self) {
        self.preserve = None;
        self.detached = false;
        self.revealed = None;
        self.animation = None;
    }

    pub fn pause(&mut self) {
        self.detached = true;
        self.animation = None;
    }
}

pub(super) struct CueListEdit {
    id: u64,
    input: Entity<InputState>,
    _blur: Subscription,
}

impl Editor {
    pub(super) fn resume_cue_follow(&mut self) {
        self.cue_list_follow.resume();
    }

    fn follow_cue_in_list(&mut self, selected: Option<(u64, usize)>, window: &Window) {
        // The scroll bounds still belong to the previous rows on the first frame.
        if std::mem::take(&mut self.cue_list_rows.layout_pending) && selected.is_some() {
            window.request_animation_frame();
            return;
        }
        let follow = &mut self.cue_list_follow;
        if selected.is_none() {
            follow.revealed = None;
            follow.animation = None;
        }
        if !follow.following() {
            return;
        }
        let handle = self.cue_list_scroll.0.borrow().base_handle.clone();
        let now = Instant::now();
        let height = handle.bounds().size.height;
        let selected = selected.map(|(id, index)| (id, index, height));
        // A refresh may move the selected row even though the user did not navigate.
        if let Some(id) = follow.preserve {
            if self.selected == Some(id) {
                follow.revealed = selected;
            }
            if self.cue_list_rows.ready() || self.selected != Some(id) {
                follow.preserve = None;
            }
        }
        if selected != follow.revealed
            && let Some((_, index, _)) = selected
        {
            if height <= px(0.0) {
                window.request_animation_frame();
                return;
            }
            follow.revealed = selected;
            let start = -handle.offset().y;
            let center = px(CUE_ROW_HEIGHT) * (index as f32 + 0.5);
            let target = (center - height / 2.0).clamp(px(0.0), handle.max_offset().height);
            follow.animation = (target != start).then_some((now, start, target));
        }
        if let Some((started, from, target)) = follow.animation {
            let progress = ((now - started).as_secs_f32() / 0.22).clamp(0.0, 1.0);
            let offset = target + (from - target) * (1.0 - progress).powi(3);
            handle.set_offset(point(handle.offset().x, -offset));
            if progress >= 1.0 {
                follow.animation = None;
            } else {
                window.request_animation_frame();
            }
        }
    }

    fn edit_cue_in_list(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_cue_list_edit(false, window, cx);
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.select(id, true, window, cx);
        let Some(cue) = self.cue() else {
            return;
        };
        if cue.is_drawing() {
            self.inspector.show_shape(window, cx);
            cx.notify();
            return;
        }
        let text = cue.text.clone();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).auto_grow(1, 5);
            input.set_value(text, window, cx);
            input
        });
        let blur = cx.subscribe_in(&input, window, |editor, _, event, window, cx| {
            if matches!(event, InputEvent::Blur) {
                editor.finish_cue_list_edit(false, window, cx);
            }
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        self.cue_list_edit = Some(CueListEdit {
            id,
            input,
            _blur: blur,
        });
        cx.notify();
    }

    pub(super) fn finish_cue_list_edit(
        &mut self,
        cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(edit) = self.cue_list_edit.take() {
            if !cancel && let Some(cue) = self.document.project.cue_mut(edit.id) {
                let value = edit.input.read(cx).value();
                if cue.text != value.as_ref() {
                    cue.replace_text(&value);
                    self.note_change(cx);
                    self.sync_inspector(self.playback.time, true, window, cx);
                }
            }
            if edit.input.read(cx).focus_handle(cx).is_focused(window) {
                self.focus.focus(window);
            }
            cx.notify();
        }
    }

    fn request_cue_rows(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.cue_list_rows.ready() || self.cue_list_rows.task.is_some() {
            return;
        }
        let revision = self.cue_list_rows.revision;
        let project = self.document.project.clone();
        let fonts = cx.text_system().clone();
        let dimensions = self.preview_dimensions();
        let attached_fonts = self
            .playback
            .info
            .as_ref()
            .map(|info| info.fonts.clone())
            .unwrap_or_default();
        let task = cx.background_spawn(async move {
            build_cue_rows(&project, dimensions, &fonts, &attached_fonts)
        });
        self.cue_list_rows.task = Some(cx.spawn_in(window, async move |editor, cx| {
            let rows = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                let cache = &mut editor.cue_list_rows;
                cache.task = None;
                if cache.revision == revision {
                    cache.rows = rows.into();
                    cache.published = Some(revision);
                    cache.layout_pending = true;
                    editor.select_first_issue(window, cx);
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn start_cue_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cue_list_rows.review_pending = true;
        if self.cue_list_rows.ready() {
            self.select_first_issue(window, cx);
        } else {
            self.request_cue_rows(window, cx);
        }
    }

    fn select_first_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.cue_list_rows.review_pending)
            || self.tab != Tab::Cues
            || !self.cue_tools.issues_only
        {
            return;
        }
        let mut issues = self
            .cue_list_rows
            .rows
            .iter()
            .filter(|row| row.issues.is_some());
        let first = issues.next().map(|row| row.id);
        let count = usize::from(first.is_some()) + issues.count();
        if let Some(id) = first {
            self.select(id, true, window, cx);
        }
        self.status(format!("{count} cues to review"), cx);
    }

    pub(super) fn cue_list(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.request_cue_rows(window, cx);
        self.request_cue_matches(window, cx);
        let rows = self.cue_list_rows.rows.clone();
        let checking = !self.cue_list_rows.ready() && !self.document.project.cues.is_empty();
        let matches_only = self.cue_tools.search.matches_only;
        let matches = self
            .cue_tools
            .search
            .found()
            .map(|(matches, active)| (matches.clone(), active));
        let indexes: std::rc::Rc<[usize]> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                (!matches_only
                    || matches
                        .as_ref()
                        .is_none_or(|(matches, _)| matches.by_cue.contains_key(&row.id)))
                    && self
                        .cue_tools
                        .speaker
                        .as_deref()
                        .is_none_or(|name| name == row.speaker.as_ref())
                    && self.cue_tools.layer.is_none_or(|layer| layer == row.layer)
                    && (!self.cue_tools.issues_only || row.issues.is_some())
            })
            .map(|(index, _)| index)
            .collect();
        self.cue_tools.visible = indexes.iter().map(|&index| rows[index].id).collect();
        if self.cue_list_rows.ready() && !self.cue_tools.selected.is_empty() {
            let ids: std::collections::BTreeSet<_> = rows.iter().map(|row| row.id).collect();
            self.cue_tools.selected.retain(|id| ids.contains(id));
        }
        let multi = self.cue_tools.selected.clone();
        let p = palette(cx);
        let corner = radii(cx).compact;
        let selected = self.selected;
        let selected_row = selected.and_then(|id| {
            self.cue_tools
                .visible
                .iter()
                .position(|&cue| cue == id)
                .map(|index| (id, index))
        });
        self.follow_cue_in_list(selected_row, window);
        let editing = self
            .cue_list_edit
            .as_ref()
            .map(|edit| (edit.id, edit.input.clone()));
        let compact = self.preview_area.get().size.width < px(680.0);
        let cue_width = px(if compact { 32.0 } else { 42.0 });
        let speaker_width = px(if compact { 62.0 } else { 96.0 });
        let columns = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(28.0))
            .pl(px(12.0))
            .pr(px(THUMB_TARGET + 4.0))
            .gap(px(8.0))
            .bg(rgb(p.panel))
            .border_b_1()
            .border_color(rgb(p.line))
            .text_color(rgb(p.muted))
            .text_size(px(11.0))
            .child(div().w(cue_width).flex_none().child("Cue"))
            .child(div().w(speaker_width).flex_none().child("Speaker"))
            .child(div().w(px(47.0)).flex_none().text_center().child("CPS"))
            .child(div().flex_1().child("Subtitle"))
            .child(div().w(px(42.0)).flex_none().text_center().child("Issues"));
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when(indexes.is_empty(), |element| {
                element.child(
                    div()
                        .p(px(13.0))
                        .text_color(rgb(p.muted))
                        .child(if checking {
                            "Checking subtitles…"
                        } else if rows.is_empty() {
                            "No subtitle cues"
                        } else if self.cue_tools.issues_only {
                            "No matching issues"
                        } else {
                            "No matching cues"
                        }),
                )
            })
            .when(!indexes.is_empty(), |element| {
                let split = self.preview_tool == super::vector_preview::Tool::Split;
                let editor = cx.entity().downgrade();
                let scrolling = editor.clone();
                let manual_scroll = move |cx: &mut App| {
                    let _ = scrolling.update(cx, |editor, cx| {
                        if editor.cue_list_follow.following() {
                            editor.cue_list_follow.pause();
                            cx.notify();
                        }
                    });
                };
                let list = uniform_list("cues", indexes.len(), move |range, _, _| {
                    range
                        .map(|i| {
                            let CueRow {
                                id,
                                duration,
                                readable_chars,
                                speaker,
                                text,
                                issues,
                                search_text,
                                ..
                            } = &rows[indexes[i]];
                            let id = *id;
                            let selected = if multi.is_empty() {
                                Some(id) == selected
                            } else {
                                multi.contains(&id)
                            };
                            let edit = editing.as_ref().filter(|(active, _)| *active == id);
                            let color = if selected {
                                p.selected()
                            } else if i % 2 == 0 {
                                p.base
                            } else {
                                p.panel
                            };
                            let editor = editor.clone();
                            let menu_editor = editor.clone();
                            let text_editor = editor.clone();
                            div()
                                .id(("cue", id))
                                .w_full()
                                .h(px(CUE_ROW_HEIGHT))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .pl(px(12.0))
                                .pr(px(THUMB_TARGET + 4.0))
                                .border_b_1()
                                .border_color(rgb(p.line))
                                .bg(rgb(color))
                                .when(edit.is_none(), |row| row.cursor_pointer())
                                .hover(move |s| {
                                    s.bg(rgb(if selected {
                                        p.selected_hover()
                                    } else {
                                        p.field
                                    }))
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                                    let _ = menu_editor.update(cx, |editor, cx| {
                                        editor.open_cue_menu(id, event.position, window, cx);
                                    });
                                })
                                .when(edit.is_none() && !split, |row| {
                                    row.on_click(move |event, window, cx| {
                                        let _ = editor.update(cx, |editor, cx| {
                                            if event.click_count() > 1
                                                && event.modifiers() == Modifiers::default()
                                            {
                                                editor.edit_cue_in_list(id, window, cx);
                                            } else {
                                                editor.click_cue_row(id, event, window, cx);
                                            }
                                        });
                                    })
                                })
                                .child(
                                    div()
                                        .w(cue_width)
                                        .flex_none()
                                        .font_family(MONO)
                                        .text_color(rgb(p.muted))
                                        .child(id.to_string()),
                                )
                                .child(
                                    div()
                                        .w(speaker_width)
                                        .flex_none()
                                        .truncate()
                                        .text_color(rgb(p.muted))
                                        .child(speaker.clone()),
                                )
                                .child(reading_speed_cell(
                                    id,
                                    *readable_chars,
                                    *duration,
                                    p,
                                    corner,
                                ))
                                .child(div().flex_1().min_w_0().map(|cell| {
                                    if let Some((_, input)) = edit {
                                        cell.child(cue_edit_field(
                                            input.clone(),
                                            text_editor,
                                            p,
                                            split.then_some(id),
                                        ))
                                    } else if split
                                        && *readable_chars > 1
                                        && text.as_ref() == search_text.replace('\n', " ")
                                    {
                                        split_text_cell(cell, id, text.clone(), text_editor)
                                    } else {
                                        let highlights = matches.as_ref().filter(|(matches, _)| {
                                            matches.by_cue.contains_key(&id)
                                                && text.as_ref() == search_text.replace('\n', " ")
                                        });
                                        if let Some((matches, active)) = highlights {
                                            cell.truncate().child(
                                                StyledText::new(text.clone()).with_highlights(
                                                    matches.highlight(
                                                        id,
                                                        *active,
                                                        p.accent,
                                                        p.on_accent,
                                                    ),
                                                ),
                                            )
                                        } else {
                                            cell.truncate().child(text.clone())
                                        }
                                    }
                                }))
                                .child(issue_cell(id, issues.clone(), p))
                        })
                        .collect()
                })
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::FitList)
                .track_scroll(self.cue_list_scroll.clone())
                .w_full()
                .flex_1()
                .min_h_0();
                element.child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(self.wheel_scroll.scrollable(
                            self.cue_list_scroll.0.borrow().base_handle.clone(),
                            cx.entity_id(),
                            manual_scroll.clone(),
                        ))
                        .child(list)
                        .child(self.cue_list_thumb.vertical(
                            self.cue_list_scroll.0.borrow().base_handle.clone(),
                            cx.entity_id(),
                            manual_scroll,
                        )),
                )
            })
            .when(self.cue_tools.search.open, |list| {
                list.child(self.cue_find_panel(cx))
            });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(p.base))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus.focus(window);
                    this.clear_cue_selection(cx);
                }),
            )
            .child(self.cue_tools_bar(cx))
            .child(columns)
            .child(body)
    }
}

fn build_cue_rows(
    project: &Project,
    dimensions: (u32, u32),
    fonts: &Arc<TextSystem>,
    attached_fonts: &[subtitle_tracks::Font],
) -> Vec<CueRow> {
    let mut check =
        super::subtitle_layout::CueCheck::new(project, dimensions, fonts, attached_fonts);
    let mut issues = project.cue_issues(|cue, text| check.long_line(cue, text));
    let mut overlaps = check.overlaps(project);
    project
        .sorted()
        .into_iter()
        .map(|cue| {
            let mut details = issues.remove(&cue.id).unwrap_or_default().join("\n");
            if let Some(other_cues) = overlaps.remove(&cue.id) {
                if !details.is_empty() {
                    details.push('\n');
                }
                let ids = other_cues
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let label = if other_cues.len() == 1 { "cue" } else { "cues" };
                details.push_str(&format!("On-screen text overlaps {label} {ids}"));
            }
            let text = cue.display_text();
            let searchable = !cue.is_drawing();
            let readable_chars = if !searchable {
                0
            } else {
                character_count(&text)
            };
            CueRow {
                id: cue.id,
                duration: cue.end - cue.start,
                readable_chars,
                speaker: cue.layout.actor.clone().into(),
                layer: cue.layer,
                searchable,
                search_text: if cue.shape.is_none() {
                    cue.text.clone().into()
                } else {
                    "".into()
                },
                text: text.replace('\n', " ").into(),
                issues: (!details.is_empty()).then(|| details.into()),
            }
        })
        .collect()
}

fn issue_cell(id: u64, issues: Option<SharedString>, p: Palette) -> Div {
    div()
        .w(px(42.0))
        .flex_none()
        .flex()
        .justify_center()
        .when_some(issues, |cell, details| {
            cell.child(
                div()
                    .id(("cue-issue", id))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0))
                    .child(icon("alert-triangle").xsmall().text_color(rgb(p.playhead)))
                    .tooltip(move |_, cx| {
                        let details = details.clone();
                        cx.new(|_| gpui_component::tooltip::Tooltip::new(details))
                            .into()
                    }),
            )
        })
}

fn cue_edit_field(
    input: Entity<InputState>,
    editor: WeakEntity<Editor>,
    p: Palette,
    split: Option<u64>,
) -> impl IntoElement {
    let commit = editor.clone();
    canvas(
        move |cell, window, cx| {
            let viewport = window.content_mask().bounds;
            if cell.intersect(&viewport).is_empty() {
                return;
            }
            let mut field = unicode_word_selection(div(), &input)
                .when_some(split, |field, cue| {
                    split_on_input_click(field, &input, editor.clone(), cue)
                })
                .w(cell.size.width)
                .max_h(viewport.size.height)
                .flex()
                .flex_col()
                .occlude()
                .key_context(KEY_CONTEXT)
                .capture_action(move |_: &Enter, window, cx| {
                    if !window.modifiers().shift {
                        let _ = commit.update(cx, |editor, cx| {
                            editor.finish_cue_list_edit(false, window, cx)
                        });
                        cx.stop_propagation();
                    }
                })
                .capture_action(move |_: &Escape, window, cx| {
                    let _ = editor.update(cx, |editor, cx| {
                        editor.finish_cue_list_edit(true, window, cx)
                    });
                    cx.stop_propagation();
                })
                .child(
                    Input::new(&input)
                        // The component's large size uses a full-height caret.
                        .large()
                        .input_px(ControlSize::Small)
                        .input_py(ControlSize::Small)
                        .input_text_size(ControlSize::Small)
                        .w_full()
                        .max_h(viewport.size.height)
                        .min_h(px(25.0).min(viewport.size.height))
                        .bg(rgb(p.base)),
                )
                .into_any_element();
            let size = field.layout_as_root(
                size(
                    AvailableSpace::Definite(cell.size.width),
                    AvailableSpace::MinContent,
                ),
                window,
                cx,
            );
            // The input can expand over neighboring rows without changing the list's row height.
            let y = (cell.top() + px(2.0)).clamp(
                viewport.top(),
                (viewport.bottom() - size.height).max(viewport.top()),
            );
            window.defer_draw(field, point(cell.left(), y), 0);
        },
        |_, _, _, _| {},
    )
    .w_full()
    .h(px(CUE_ROW_HEIGHT - 1.0))
}

fn split_text_cell(cell: Div, cue: u64, text: SharedString, editor: WeakEntity<Editor>) -> Div {
    let styled = StyledText::new(text.clone());
    let layout = styled.layout().clone();
    cell.truncate()
        .cursor(CursorStyle::Crosshair)
        .on_mouse_up(MouseButton::Left, move |event, window, cx| {
            if event.click_count != 1 || event.modifiers != Modifiers::default() {
                return;
            }
            let Ok(index) = layout.index_for_position(event.position) else {
                return;
            };
            let mut boundaries = text.grapheme_indices(true).map(|(byte, _)| byte);
            let Some(left) = boundaries.by_ref().take_while(|&byte| byte <= index).last() else {
                return;
            };
            let right = left + text[left..].graphemes(true).next().map_or(0, str::len);
            let Some(caret) = [left, right]
                .into_iter()
                .filter_map(|byte| layout.position_for_index(byte).map(|point| (byte, point)))
                .min_by_key(|(_, point)| (event.position.x - point.x).abs())
                .map(|(byte, _)| byte)
            else {
                return;
            };
            let _ = editor.update(cx, |editor, cx| {
                editor.split_at_caret(cue, caret, window, cx)
            });
            cx.stop_propagation();
        })
        .child(styled)
}

fn reading_speed_cell(
    id: u64,
    count: usize,
    duration: f64,
    p: Palette,
    radius: Pixels,
) -> Stateful<Div> {
    let cell = div()
        .id(("reading-speed", id))
        .w(px(47.0))
        .flex_none()
        .text_center()
        .font_family(MONO)
        .text_size(px(11.0));
    if count == 0 {
        return cell.text_color(rgb(p.muted)).child("—");
    }
    let cps = count as f64 / duration;
    let (foreground, background) = if cps > READING_LIMIT {
        (p.danger, p.danger_bg())
    } else if cps > READING_TARGET {
        (p.playhead, p.warning_bg())
    } else {
        (p.muted, 0)
    };
    cell.text_color(rgb(foreground))
        .when(background != 0, |cell| cell.bg(rgb(background)).rounded(radius))
        .child(format!("{cps:.1}"))
        .tooltip(move |_, cx| {
            let timing = count as f64 / READING_TARGET;
            cx.new(|_| gpui_component::tooltip::Tooltip::new(if cps > READING_TARGET {
                format!("{count} characters in {duration:.2}s. Allow {timing:.2}s at {READING_TARGET:.0} CPS, or shorten the text.")
            } else {
                format!("{count} characters in {duration:.2}s. Reading speed excludes whitespace.")
            })).into()
        })
}

#[cfg(test)]
mod tests {
    use super::CueFollow;

    #[test]
    fn manual_scroll_can_be_resumed_without_overriding_explicit_off() {
        let mut follow = CueFollow::default();
        follow.pause();
        assert!(!follow.following());
        follow.toggle();
        assert!(follow.following());

        follow.toggle();
        follow.resume();
        assert!(!follow.following());

        follow.toggle();
        assert!(follow.following());
    }
}
