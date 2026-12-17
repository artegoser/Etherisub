mod transport;

use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_component::{Sizable, TITLE_BAR_HEIGHT, window_paddings};

use super::window_chrome::{client_frame, round_surface, window_corners};
use super::{
    Editor, FONT, IconLabel, audio_timeline, button_label, icon, icon_button, inspector,
    media_workflows, number_input, palette, pane_cursor, timeline,
};

const STATUS_HEIGHT: f32 = 25.0;
pub(super) const HEADER_HEIGHT: f32 = 36.0;
pub(super) const MIN_EDITOR_WIDTH: f32 = 510.0;
pub(super) const MIN_PROPERTIES_WIDTH: f32 = 300.0;
const TIMELINE_HEADER_HEIGHT: f32 =
    transport::HEIGHT + timeline::RULER_HEIGHT + audio_timeline::HEIGHT;
pub(super) const MIN_TIMELINE_HEIGHT: f32 = TIMELINE_HEADER_HEIGHT + 129.0;
pub(super) const MIN_PLAYER_HEIGHT: f32 = 165.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Timeline,
    Cues,
}

impl Editor {
    pub(super) fn show_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.finish_cue_list_edit(false, window, cx);
            self.finish_layer_edit(false, window, cx);
            self.resume_cue_follow();
            if tab != Tab::Cues {
                self.cue_tools.clear_selection();
            }
            self.tab = tab;
            cx.notify();
        }
    }

    fn workspace_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        div()
            .flex()
            .h(px(40.0))
            .flex_none()
            .items_center()
            .px(px(10.0))
            .gap(px(6.0))
            .bg(rgb(p.panel))
            .border_t_1()
            .border_color(rgb(p.line))
            .child(icon_button(
                "tab-timeline",
                "timeline",
                IconLabel::Text("Timeline"),
                self.tab == Tab::Timeline,
                cx.listener(|this, _, window, cx| {
                    this.show_tab(Tab::Timeline, window, cx);
                }),
                cx,
            ))
            .child(icon_button(
                "tab-cues",
                "list-details",
                IconLabel::Text("Cue list"),
                self.tab == Tab::Cues,
                cx.listener(|this, _, window, cx| {
                    this.show_tab(Tab::Cues, window, cx);
                }),
                cx,
            ))
            .when(self.tab == Tab::Timeline, |tabs| {
                tabs.when_some(self.cue(), |tabs, cue| {
                    tabs.child(div().w(px(1.)).h(px(18.)).mx(px(4.)).bg(rgb(p.line)))
                        .child(self.add_timeline_key(cue, cx))
                        .children(self.track_actions(cx))
                })
            })
            .child(div().flex_1())
            .when(self.tab == Tab::Cues, |tabs| {
                tabs.child(icon_button(
                    "follow-cue",
                    "focus-2",
                    IconLabel::Hint(if self.cue_list_follow.following() {
                        "Pause cue following"
                    } else {
                        "Follow the active cue"
                    }),
                    self.cue_list_follow.following(),
                    cx.listener(|this, _, _, cx| {
                        this.cue_list_follow.toggle();
                        cx.notify();
                    }),
                    cx,
                ))
            })
            .child(
                Button::new("add")
                    .small()
                    .primary()
                    .icon(icon("plus").text_color(rgb(p.on_accent)))
                    .child(button_label("Add cue", p.on_accent))
                    .on_click(cx.listener(|this, _, window, cx| this.add_cue(window, cx))),
            )
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.episodes.advance_sidebar(window);
        self.request_ass_preview(window, cx);
        let p = palette(cx);
        let client_title_bar = cfg!(target_os = "linux")
            && matches!(window.window_decorations(), Decorations::Client { .. });
        let corners = window_corners(window, cx);
        let border_uses_restore_size = client_title_bar
            && (window.is_maximized() || window.is_fullscreen())
            && window.window_bounds().get_bounds().size != window.viewport_size();
        let surface = round_surface(div().size_full().relative(), corners)
            .flex()
            .flex_col()
            .when(border_uses_restore_size, |content| {
                content.block_mouse_except_scroll()
            })
            .bg(rgb(p.base))
            .text_color(rgb(p.text))
            .text_size(px(13.0))
            .font_family(FONT);
        let surface = self
            .bind_editor_events(surface, cx)
            .on_drop(cx.listener(Self::drop_files))
            .child(self.window_bar(client_title_bar, corners, window, cx))
            .child(self.workspace(window, cx))
            .child(self.status_bar(corners));

        self.with_dialogs(surface, corners, cx)
            .children(client_frame(window, corners, cx))
            .child(number_input::capture(
                cx.entity().downgrade(),
                self.inspector.scrubbing(),
                Self::property_drag,
                Self::apply_property_scrub,
                Self::finish_property_scrub,
            ))
    }
}

impl Editor {
    fn workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Workspace {
        let layout = WorkspaceLayout::new(window, self.tab, self.episodes.dock_width(window));
        let header = div()
            .flex()
            .flex_none()
            .h(px(HEADER_HEIGHT))
            .overflow_hidden()
            .child(self.sidebar_header(cx))
            .child(self.episode_bar(cx));
        let navigator = self.episode_navigator(window, cx);
        let preview = self.preview(window, cx).into_any_element();
        let tracks = self
            .tracks_panel(layout.compact, window, cx)
            .into_any_element();
        let preview_width = self.preview_area.get().size.width;
        self.inspector.compact = if preview_width > px(0.) {
            px(layout.width - layout.sidebar) - preview_width < px(358.)
        } else {
            layout.properties_width < 358.
        };
        let properties = div()
            .relative()
            .size_full()
            .child(self.inspector_view(cx))
            .when(self.track_sync.is_some(), |panel| {
                panel.child(div().absolute().inset_0().occlude().bg(rgba(0x00000042)))
            })
            .into_any_element();
        Workspace {
            layout,
            header,
            navigator,
            preview,
            tracks,
            properties,
            cursor_limits: pane_cursor::limits(self.preview_area.clone()).into_any_element(),
        }
    }

    fn tracks_panel(&mut self, compact: bool, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let tab = if self.track_sync.is_some() {
            Tab::Timeline
        } else {
            self.tab
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(self.transport(compact, cx))
            .child(self.time_ruler(cx))
            .child(self.waveform_view(cx))
            .child(div().h(px(1.0)).flex_none().bg(rgb(p.line)))
            .child(match tab {
                Tab::Timeline => self.timeline(cx).into_any_element(),
                Tab::Cues => self.cue_list(window, cx).into_any_element(),
            })
            .when(self.track_sync.is_none(), |panel| {
                panel.child(self.workspace_tabs(cx))
            })
            .when_some(
                self.track_sync.as_ref().filter(|s| !s.analyzing()),
                |panel, sync| panel.child(self.offset_popup(sync, cx)),
            )
    }

    fn status_bar(&self, corners: Corners<Pixels>) -> StatusBar {
        let status = self
            .status
            .clone()
            .filter(|(message, _)| !message.is_empty());
        let job_caption = self
            .media_job
            .as_ref()
            .filter(|_| self.video_render.is_none())
            .map(media_workflows::MediaJob::caption);
        let chooser_caption = self
            .file_picker
            .as_ref()
            .map(|_| "Waiting for the system file chooser…".into());
        let audio_caption = self
            .playback
            .media
            .as_ref()
            .filter(|media| media.audio_reconnecting())
            .map(|_| "Reconnecting audio output…".into());
        let media = self
            .document
            .project
            .media
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        StatusBar {
            corners,
            error: status.as_ref().is_some_and(|(_, error)| *error),
            message: chooser_caption
                .or(job_caption)
                .or_else(|| status.map(|(message, _)| message))
                .or(audio_caption)
                .or(media)
                .unwrap_or_else(|| "No media loaded".into()),
            cue_count: self.document.project.cues.len(),
        }
    }

    fn with_dialogs(&self, surface: Div, corners: Corners<Pixels>, cx: &mut Context<Self>) -> Div {
        surface
            .when_some(
                self.track_sync.as_ref().filter(|s| s.analyzing()),
                |editor, sync| editor.child(self.auto_sync_dialog(sync, corners, cx)),
            )
            .when_some(self.track_settings.as_ref(), |editor, settings| {
                editor.child(self.track_settings_dialog(settings, corners, cx))
            })
            .children(self.style_dialog(corners, cx))
            .children(self.font_confirmation(corners, cx))
            .when(self.mux_settings_open, |editor| {
                editor.child(self.mux_options(corners, cx))
            })
            .when(self.render_settings_open, |editor| {
                editor.child(self.render_options(corners, cx))
            })
            .when_some(self.video_render.as_ref(), |editor, render| {
                editor.child(self.render_progress_dialog(render, corners, cx))
            })
            .when_some(self.cue_popup.as_ref(), |editor, popup| {
                editor.child(popup.element())
            })
            .when(self.recovery.open, |editor| {
                editor.child(self.recovery_dialog(corners, cx))
            })
            .when_some(self.export_review.as_ref(), |editor, review| {
                editor.child(self.export_review_dialog(review, corners, cx))
            })
            .when_some(self.unsaved.as_ref(), |editor, confirmation| {
                editor.child(self.unsaved_dialog(confirmation, corners, cx))
            })
            .when(self.ass_source.is_some(), |editor| {
                editor.child(self.ass_source_dialog(corners, cx))
            })
    }
}

struct WorkspaceLayout {
    width: f32,
    sidebar: f32,
    height: f32,
    properties_width: f32,
    player_height: f32,
    min_tracks_height: f32,
    splitter: &'static str,
    compact: bool,
}

impl WorkspaceLayout {
    fn new(window: &Window, tab: Tab, sidebar: f32) -> Self {
        let paddings = window_paddings(window);
        let viewport = window.viewport_size();
        let width = f32::from(viewport.width - paddings.left - paddings.right);
        let height = f32::from(viewport.height - paddings.top - paddings.bottom - TITLE_BAR_HEIGHT)
            - STATUS_HEIGHT
            - HEADER_HEIGHT;
        let properties_width = (width * 0.30).clamp(
            MIN_PROPERTIES_WIDTH,
            (width - sidebar - MIN_EDITOR_WIDTH).clamp(MIN_PROPERTIES_WIDTH, inspector::MAX_WIDTH),
        );
        let (splitter, preferred_player_height, min_tracks_height) = match tab {
            Tab::Cues => (
                "workspace-cue-list",
                height * 0.49,
                TIMELINE_HEADER_HEIGHT + 220.0,
            ),
            Tab::Timeline => (
                "workspace-timeline",
                height * 0.81 - TIMELINE_HEADER_HEIGHT,
                MIN_TIMELINE_HEIGHT,
            ),
        };
        Self {
            width,
            sidebar,
            height,
            properties_width,
            player_height: preferred_player_height.clamp(
                MIN_PLAYER_HEIGHT,
                (height - min_tracks_height).max(MIN_PLAYER_HEIGHT),
            ),
            min_tracks_height,
            splitter,
            compact: width - sidebar < 1050.0,
        }
    }
}

#[derive(IntoElement)]
struct Workspace {
    layout: WorkspaceLayout,
    header: Div,
    navigator: Option<Div>,
    preview: AnyElement,
    tracks: AnyElement,
    properties: AnyElement,
    cursor_limits: AnyElement,
}

impl RenderOnce for Workspace {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let layout = self.layout;
        let player_and_tracks = v_resizable(layout.splitter)
            .child(
                resizable_panel()
                    .size(px(layout.player_height))
                    .size_range(px(MIN_PLAYER_HEIGHT)..Pixels::MAX)
                    .child(self.preview),
            )
            .child(
                resizable_panel()
                    .size(px(layout.height - layout.player_height))
                    .size_range(px(layout.min_tracks_height)..Pixels::MAX)
                    .child(self.tracks),
            );
        let editor = div().relative().flex().flex_1().min_h_0().overflow_hidden();
        let player = div().flex_1().min_w_0().h_full().child(player_and_tracks);
        let editor = if layout.sidebar > 0. {
            editor.children(self.navigator).child(player)
        } else {
            editor.child(player).children(self.navigator)
        };
        let columns = h_resizable("workspace-columns")
            .child(
                resizable_panel()
                    .size(px(layout.width - layout.properties_width))
                    .size_range(px(MIN_EDITOR_WIDTH + layout.sidebar)..Pixels::MAX)
                    .child(
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(self.header)
                            .child(editor),
                    ),
            )
            .child(
                resizable_panel()
                    .size(px(layout.properties_width))
                    .size_range(px(MIN_PROPERTIES_WIDTH)..px(inspector::MAX_WIDTH))
                    .child(self.properties),
            );
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .relative()
            .child(columns)
            .child(self.cursor_limits)
    }
}

#[derive(IntoElement)]
struct StatusBar {
    corners: Corners<Pixels>,
    message: String,
    cue_count: usize,
    error: bool,
}

impl RenderOnce for StatusBar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = palette(cx);
        div()
            .flex()
            .items_center()
            .gap(px(16.0))
            .px(px(13.0))
            .h(px(STATUS_HEIGHT))
            .flex_none()
            .rounded_bl(self.corners.bottom_left)
            .rounded_br(self.corners.bottom_right)
            .bg(rgb(p.panel))
            .border_t_1()
            .border_color(rgb(p.line))
            .text_size(px(11.0))
            .text_color(rgb(p.muted))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_color(rgb(if self.error { p.danger } else { p.muted }))
                    .child(self.message),
            )
            .child(match self.cue_count {
                1 => "1 cue".into(),
                count => format!("{count} cues"),
            })
    }
}
