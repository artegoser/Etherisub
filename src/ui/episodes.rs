mod navigator;

use std::{cmp::Ordering, collections::BTreeMap, path::Path, sync::Arc};

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};

use super::{
    Editor, View, document::Document, file_picker, icon, palette, playback::Playback,
    preview::Camera, unsaved,
};
use crate::model::{Project, StyleLibrary, Workspace};
use navigator::Navigator;

pub(super) const HEIGHT: f32 = 36.;

// Compare digit runs by magnitude so "Episode 10" follows "Episode 2".
fn video_order(a: &Path, b: &Path) -> Ordering {
    fn parts(path: &Path) -> impl Iterator<Item = (usize, &[u8])> {
        path.file_name()
            .unwrap_or_default()
            .as_encoded_bytes()
            .chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit())
            .map(|part| {
                if part[0].is_ascii_digit() {
                    let zeros = part.iter().take_while(|&&b| b == b'0').count();
                    (part.len() - zeros, &part[zeros..])
                } else {
                    (0, part)
                }
            })
    }
    parts(a).cmp(parts(b)).then_with(|| a.cmp(b))
}

#[derive(Default)]
struct Episode {
    document: Document,
    playback: Playback,
    selected: Option<u64>,
    layer: Option<i32>,
    view: View,
    camera: Camera,
    timeline_y: Pixels,
    fresh_media: bool,
}

impl Episode {
    fn from_project(mut project: Project) -> Self {
        let mut tab = Self::default();
        tab.playback.time = project.playhead.take().unwrap_or_default();
        tab.view.fit(project.duration().max(tab.playback.time));
        if let Some(cue) = project
            .cues
            .iter()
            .filter(|cue| cue.contains(tab.playback.time))
            .max_by_key(|cue| (cue.render_layer(), cue.id))
        {
            tab.selected = Some(cue.id);
            tab.layer = Some(cue.layer);
        }
        *tab.document.project = project;
        tab.document.reset_history(true);
        tab
    }
}

#[derive(Default)]
pub(super) struct Episodes {
    active: usize,
    others: Vec<Episode>,
    changed: bool,
    cached: std::cell::OnceCell<Arc<Workspace>>,
    pub library: StyleLibrary,
    groups: BTreeMap<usize, String>,
    navigator: Option<Navigator>,
}

impl Episodes {
    pub fn from_project(project: &mut Project) -> Self {
        let Some(workspace) = project.workspace.take() else {
            return Self::default();
        };
        let Workspace {
            active,
            others,
            groups,
            library,
        } = Arc::unwrap_or_clone(workspace);
        Self {
            active,
            groups,
            others: others.into_iter().map(Episode::from_project).collect(),
            library,
            ..Self::default()
        }
    }

    pub fn multiple(&self) -> bool {
        !self.others.is_empty()
    }

    pub fn is_workspace(&self) -> bool {
        self.multiple()
            || self.changed
            || !self.groups.is_empty()
            || self.library != StyleLibrary::default()
    }

    fn dirty(&self) -> bool {
        self.changed || self.others.iter().any(|tab| tab.document.dirty)
    }

    pub fn changed(&mut self) {
        self.cached.take();
        self.changed = true;
    }

    fn snapshot(&self) -> Option<Arc<Workspace>> {
        if !self.multiple() && self.groups.is_empty() && self.library == StyleLibrary::default() {
            return None;
        }
        Some(
            self.cached
                .get_or_init(|| {
                    Arc::new(Workspace {
                        active: self.active,
                        others: self
                            .others
                            .iter()
                            .map(|tab| {
                                let mut project = tab.document.project.clone();
                                project.playhead = Some(tab.playback.time);
                                project
                            })
                            .collect(),
                        library: self.library.clone(),
                        groups: self.groups.clone(),
                    })
                })
                .clone(),
        )
    }

    pub fn mark_saved(&mut self, snapshot: &mut Project) {
        // The editor blocks tab changes during a write. Library edits can still occur.
        self.cached.take();
        let saved = snapshot
            .workspace
            .take()
            .map(Arc::unwrap_or_clone)
            .unwrap_or_default();
        self.changed = self.library != saved.library || self.groups != saved.groups;
        for (tab, mut project) in self.others.iter_mut().zip(saved.others) {
            project.playhead = None;
            tab.document.mark_saved(&project);
        }
    }

    fn inactive_index(&self, index: usize) -> usize {
        index - usize::from(index > self.active)
    }

    fn exchange(&mut self, index: usize, mut outgoing: Episode) -> Episode {
        self.cached.take();
        let path = outgoing.document.path.take();
        self.others.insert(self.active, outgoing);
        let mut incoming = self.others.remove(index);
        incoming.document.path = path;
        // Keep only the last decoder warm. A season can contain dozens of videos.
        let previous = self.active - usize::from(index < self.active);
        for (slot, tab) in self.others.iter_mut().enumerate() {
            if slot != previous {
                tab.playback.media = None;
            }
        }
        self.active = index;
        incoming
    }
}

impl Editor {
    pub(super) fn project_dirty(&self) -> bool {
        self.document.dirty || self.episodes.dirty()
    }

    pub(super) fn project_snapshot(&self) -> Project {
        let mut snapshot = self.document.project.clone();
        snapshot.workspace = self.episodes.snapshot();
        snapshot.playhead = Some(self.playback.time);
        snapshot
    }

    fn can_change_episode(&self) -> bool {
        self.media_job.is_none()
            && self.file_picker.is_none()
            && self.track_sync.is_none()
            && self.video_render.is_none()
            && self.unsaved.is_none()
            && self.vector_gesture.is_none()
            && self.preview_drag.is_none()
            && self.timeline_drag.is_none()
            && !self.audio_timeline.editing()
    }

    fn add_videos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_episode() {
            return;
        }
        self.pick_files(
            file_picker::Request {
                title: "Add videos to project",
                directory: self.file_directory(true),
                filter: file_picker::Filter::Any,
                output: None,
            },
            true,
            window,
            cx,
            |editor, mut paths, window, cx| {
                if paths.is_empty() || !editor.can_change_episode() {
                    return;
                }
                paths.sort_by(|a, b| video_order(a, b));
                let reuse = !editor.episodes.multiple()
                    && editor.document.path.is_none()
                    && *editor.document.project == Project::default()
                    && !editor.document.dirty;
                let first = reuse.then(|| paths.remove(0));
                let next = editor.episodes.others.len() + 1;
                for path in paths {
                    let mut tab = Episode::from_project(Project {
                        media: Some(path),
                        ..Project::default()
                    });
                    tab.fresh_media = true;
                    editor.episodes.others.push(tab);
                    editor.episodes.changed();
                }
                if let Some(path) = first {
                    editor.load_media(path, true, window, cx);
                } else {
                    editor.switch_episode(next, window, cx);
                }
            },
        );
    }

    pub(super) fn new_episode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_episode() {
            return;
        }
        self.episodes.others.push(Episode::default());
        self.episodes.changed();
        self.switch_episode(self.episodes.others.len(), window, cx);
    }

    pub(super) fn cycle_episode(
        &mut self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.episodes.others.len() + 1;
        let next = (self.episodes.active + if reverse { count - 1 } else { 1 }) % count;
        self.switch_episode(next, window, cx);
    }

    pub(super) fn confirm_remove_episode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.episodes.multiple() && self.can_change_episode() {
            self.confirm_unsaved(unsaved::Target::RemoveEpisode, window, cx);
        }
    }

    pub(super) fn remove_episode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.episodes.active;
        let next = if index == self.episodes.others.len() {
            index - 1
        } else {
            index + 1
        };
        self.switch_episode(next, window, cx);
        if self.episodes.active == next {
            self.episodes
                .others
                .remove(self.episodes.inactive_index(index));
            self.episodes.active = index.min(self.episodes.others.len());
            self.episodes.remove_membership(index);
            self.episodes.changed();
        }
    }

    fn switch_episode(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_episode()
            || index == self.episodes.active
            || index > self.episodes.others.len()
        {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_layer_edit(false, window, cx);
        self.finish_property_scrub(cx);
        self.inspector.close_colors(window, cx);
        let keep_styles = self.subtitle_settings_open
            && self.cue_tools.managing_styles
            && self.cue_tools.editing_from.is_none();
        self.close_subtitle_settings(window, cx);
        self.focus.focus(window);
        self.finish_history();
        self.document.finish_caption_edit();
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.clear_picture(window);
        self.audio_timeline.reset(window);
        let incoming = self.episodes.exchange(
            index,
            Episode {
                document: std::mem::take(&mut self.document),
                playback: std::mem::take(&mut self.playback),
                selected: self.selected,
                layer: self.selected_layer,
                view: self.view,
                camera: self.camera,
                timeline_y: self.timeline_y,
                fresh_media: false,
            },
        );
        self.deselect(cx);
        self.cue_tools.reset_episode(window, cx);
        self.subtitle_settings_open = keep_styles;
        self.cue_tools.managing_styles = keep_styles;
        self.cue_list_rows.clear();
        self.cue_list_scroll = UniformListScrollHandle::new();
        self.cue_popup = None;
        self.cue_range = None;
        self.preview_pan = None;
        self.preview_tool = Default::default();
        self.timeline_motion = Default::default();
        self.timeline_before_fit = None;
        self.view_transition = None;
        self.document = incoming.document;
        self.playback = incoming.playback;
        self.view = incoming.view;
        self.camera = incoming.camera;
        self.timeline_y = incoming.timeline_y;
        self.status = None;
        let info = self.playback.info.as_ref();
        self.ass_preview.borrow_mut().use_video_assets(
            info.map(|info| info.fonts.clone()).unwrap_or_default(),
            info.and_then(|info| info.color_matrix),
            window,
        );
        if self.playback.media.is_none()
            && let Some(path) = self.document.project.media.clone()
        {
            if self.playback.info.is_some() {
                self.reload_media_after_track_change(window, cx);
            } else {
                self.load_media(path, incoming.fresh_media, window, cx);
                self.playback.clamp_restored_playhead = !incoming.fresh_media;
            }
        } else {
            self.set_time(self.playback.time, crate::media::Seek::Position, window, cx);
        }
        self.selected = incoming.selected;
        self.selected_layer = incoming.layer;
        self.sync_inspector(self.playback.time, true, window, cx);
        cx.notify();
    }

    pub(super) fn episode_bar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let active = self.episodes.active;
        let count = self.episodes.others.len() + 1;
        let enabled = self.can_change_episode();
        let available = f32::from(window.viewport_size().width) - 312.;
        let visible = ((available / 158.) as usize).clamp(1, count);
        let start = active.saturating_sub(visible / 2).min(count - visible);
        let width = (available / visible as f32).min(222.);
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(HEIGHT))
            .px(px(8.))
            .gap(px(4.))
            .border_b_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.panel));
        let bar = bar.child(
            super::icon_button(
                "episode-list",
                "layout-sidebar",
                super::IconLabel::Hint("Toggle video sidebar"),
                self.episodes.sidebar_open(),
                cx.listener(|editor, _, window, cx| editor.toggle_navigator(window, cx)),
                cx,
            )
            .w(px(28.))
            .h(px(28.))
            .disabled(!enabled),
        );
        bar.children((start..start + visible).map(|i| {
            let current = active == i;
            let color = if current { p.accent_text() } else { p.muted };
            let label = self.episode_title(i);
            div()
                .id(("episode", i))
                .flex()
                .items_center()
                .w(px(width - 4.))
                .h(px(28.))
                .rounded(px(6.))
                .when(current, |row| row.bg(rgb(p.selected())))
                .when(!current && enabled, |row| row.hover(|s| s.bg(rgb(p.field))))
                .child(
                    div()
                        .id(("episode-title", i))
                        .flex()
                        .h_full()
                        .items_center()
                        .justify_center()
                        .px(px(6.))
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(color))
                        .child(div().min_w_0().truncate().child(label))
                        .when(enabled, |row| {
                            row.cursor_pointer().on_click(cx.listener(
                                move |editor, _, window, cx| editor.switch_episode(i, window, cx),
                            ))
                        }),
                )
                .when(current && count > 1, |row| {
                    row.child(
                        Button::new("remove-episode")
                            .small()
                            .ghost()
                            .icon(icon("x"))
                            .tooltip("Remove tab from project")
                            .disabled(!enabled)
                            .on_click(cx.listener(|editor, _, window, cx| {
                                editor.confirm_remove_episode(window, cx)
                            })),
                    )
                })
        }))
        .child(
            Button::new("new-episode")
                .small()
                .ghost()
                .icon(icon("plus"))
                .tooltip("New empty tab")
                .disabled(!enabled)
                .on_click(cx.listener(|editor, _, window, cx| editor.new_episode(window, cx))),
        )
        .child(div().flex_1())
        .child(
            super::controls::form_button("styles-library", "squares", "Styles")
                .disabled(!enabled)
                .on_click(cx.listener(|editor, _, window, cx| editor.open_styles(window, cx))),
        )
        .child(
            super::controls::form_button("add-videos", "video", "Add videos")
                .disabled(!enabled)
                .on_click(cx.listener(|editor, _, window, cx| editor.add_videos(window, cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Episode, Episodes, Project, video_order};

    #[test]
    fn season_import_orders_numbered_files_naturally() {
        let mut files = ["S1E10.mkv", "S2E01.mkv", "S1E2.mkv", "S1E01.mkv"];
        files.sort_by(|a, b| video_order((*a).as_ref(), (*b).as_ref()));
        assert_eq!(files, ["S1E01.mkv", "S1E2.mkv", "S1E10.mkv", "S2E01.mkv"]);
    }

    #[test]
    fn switching_preserves_order_history_playheads_and_one_save_target() {
        let mut tabs = Episodes::default();
        tabs.others.extend([Episode::default(), Episode::default()]);
        let mut first = Episode::default();
        first.document.path = Some("season.ether".into());
        first.document.project.add(1., 2., "First");
        first.document.commit_edit();
        first.playback.time = 1.5;
        let mut third = tabs.exchange(2, first);
        assert!(tabs.dirty());
        third.document.project.add(3., 4., "Third");
        third.document.commit_edit();
        third.playback.time = 3.5;
        let second = tabs.exchange(1, third);
        assert_eq!(
            second.document.path.as_deref(),
            Some(std::path::Path::new("season.ether"))
        );
        let mut snapshot = Project {
            workspace: tabs.snapshot(),
            ..Project::default()
        };
        let saved = snapshot.workspace.as_ref().unwrap();
        assert_eq!(saved.active, 1);
        assert_eq!(saved.others[0].playhead, Some(1.5));
        assert_eq!(saved.others[1].playhead, Some(3.5));
        tabs.mark_saved(&mut snapshot);
        assert!(!tabs.dirty());
        let mut first = tabs.exchange(0, second);
        assert!(first.document.restore(false).is_some());
        assert!(first.document.project.cues.is_empty());
        let third = tabs.exchange(2, first);
        assert_eq!(third.document.project.cues[0].text, "Third");
        assert!(tabs.dirty());
    }
}
