mod ass_render;
mod ass_source;
mod audio_timeline;
mod color_input;
mod cue_list;
mod cue_tools;
mod drawing;
mod file_picker;
mod formatting;
mod history;
mod inline_text;
mod inspector;
mod inspector_font;
mod layers;
mod media_workflows;
mod number_input;
mod pane_cursor;
mod preview;
mod recovery;
mod scrolling;
mod selector;
mod session;
mod settings;
mod speakers;
mod subtitle_layout;
mod subtitle_settings;
mod text_input;
mod theme;
mod timeline;
mod track_controls;
mod track_sync;
mod unsaved;
mod value_field;
mod vector_preview;
mod waveform;
mod window_chrome;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_component::{Disableable, Root, Sizable, TITLE_BAR_HEIGHT, window_paddings};
use theme::palette;
use window_chrome::{client_frame, icon, round_surface, window_corners};

use crate::debug_log;
use crate::formats::{self, Format};
use crate::media::{self, Media};
use crate::model::{Cue, FrameGrid, Project, Property, Value, timecode};
use inspector::Inspector;
use timeline::{TimelineDrag, View};

const APP_ID: &str = "com.artegoser.Etherisub";
const FONT: &str = "Inter";
const MONO: &str = "monospace";

actions!(etherisub, [Undo, Redo, FindCues]);
const KEY_CONTEXT: &str = "Etherisub";
const TRANSPORT_HEIGHT: f32 = 42.0;
const STATUS_HEIGHT: f32 = 25.0;
const MIN_EDITOR_WIDTH: f32 = 510.0;
const MIN_PROPERTIES_WIDTH: f32 = 300.0;
const TIMELINE_HEADER_HEIGHT: f32 =
    TRANSPORT_HEIGHT + timeline::RULER_HEIGHT + audio_timeline::HEIGHT;
const MIN_TIMELINE_HEIGHT: f32 = TIMELINE_HEADER_HEIGHT + 129.0;
const MIN_PLAYER_HEIGHT: f32 = 165.0;

pub fn run(path: Option<PathBuf>) {
    let path = path.map(|path| {
        if Format::from_path(&path).is_err() {
            path.canonicalize().unwrap_or(path)
        } else {
            path
        }
    });
    let debug = debug_log::start();
    let settings = settings::load();
    let session = session::Session::load();
    let (recovery, recovery_worker) = recovery::Recovery::new();
    debug_log::event(
        "app.started",
        format_args!(
            "version={} startup_file={}",
            env!("CARGO_PKG_VERSION"),
            path.is_some()
        ),
    );
    Application::new()
        .with_assets(window_chrome::Icons)
        .run(move |cx| {
            debug_log::event("ui.started", format_args!(""));
            #[cfg(target_os = "linux")]
            debug_log::event("ui.backend", format_args!("{}", gpui::guess_compositor()));
            if debug {
                debug_log::pulse();
                cx.spawn(async move |cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        debug_log::pulse();
                    }
                })
                .detach();
            }
            gpui_component::init(cx);
            inspector::init(cx);
            use gpui_component::input::{MoveToEnd, MoveToStart, SelectToEnd, SelectToStart};
            cx.bind_keys([
                KeyBinding::new("ctrl-home", MoveToStart, Some("Input")),
                KeyBinding::new("ctrl-end", MoveToEnd, Some("Input")),
                KeyBinding::new("ctrl-shift-home", SelectToStart, Some("Input")),
                KeyBinding::new("ctrl-shift-end", SelectToEnd, Some("Input")),
            ]);
            cx.bind_keys([KeyBinding::new(
                "shift-enter",
                gpui_component::input::Enter { secondary: false },
                Some(cue_list::KEY_CONTEXT),
            )]);
            let find_key = if cfg!(target_os = "macos") {
                "cmd-f"
            } else {
                "ctrl-f"
            };
            cx.bind_keys([
                KeyBinding::new(find_key, FindCues, Some(KEY_CONTEXT)),
                KeyBinding::new(find_key, FindCues, Some("Etherisub > Input")),
                KeyBinding::new(
                    "shift-enter",
                    gpui_component::input::Enter { secondary: true },
                    Some("CueFind > Input"),
                ),
            ]);
            for context in [KEY_CONTEXT, "Input"] {
                cx.bind_keys([
                    KeyBinding::new("ctrl-z", Undo, Some(context)),
                    KeyBinding::new("ctrl-shift-z", Redo, Some(context)),
                    KeyBinding::new("ctrl-y", Redo, Some(context)),
                    #[cfg(target_os = "macos")]
                    KeyBinding::new("cmd-z", Undo, Some(context)),
                    #[cfg(target_os = "macos")]
                    KeyBinding::new("cmd-shift-z", Redo, Some(context)),
                ]);
            }

            ass_source::init(cx);
            settings::init(settings, cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Etherisub".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1360.0), px(880.0)),
                    cx,
                ))),
                window_min_size: Some(size(px(880.0), px(620.0))),
                app_id: Some(APP_ID.into()),
                // GNOME Wayland relies on clients to provide window decorations.
                window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
                ..Default::default()
            };
            let result = cx.open_window(options, move |window, cx| {
                window.set_rem_size(px(13.0));
                let editor = cx.new(|cx| Editor::new(path, recovery, session, window, cx));
                cx.new(|cx| Root::new(editor, window, cx))
            });
            match result {
                Ok(main_window) => {
                    cx.on_window_closed(move |cx| {
                        if !cx.windows().contains(&main_window.into()) {
                            // X11 still holds its client state during the close callback.
                            cx.spawn(async |cx| {
                                let _ = cx.update(|cx| cx.quit());
                            })
                            .detach();
                        }
                    })
                    .detach();
                    cx.activate(true);
                }
                Err(error) => {
                    eprintln!("Open Etherisub: {error:#}");
                    cx.quit();
                }
            }
        });
    let _ = recovery_worker.join();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Timeline,
    Cues,
}

#[derive(Clone, Copy, Debug)]
enum Open {
    Project,
    Subtitles,
    Media,
}

impl Open {
    fn label(self) -> &'static str {
        match self {
            Self::Project => "Open project",
            Self::Subtitles => "Open subtitles",
            Self::Media => "Open media",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Project => "folder-open",
            Self::Subtitles => "file-text",
            Self::Media => "video",
        }
    }
}

#[derive(Clone, Copy)]
enum Save {
    Project,
    ProjectAs,
    Export(Format),
}

impl Save {
    fn format(self) -> Format {
        match self {
            Self::Project | Self::ProjectAs => Format::Project,
            Self::Export(format) => format,
        }
    }

    fn is_project(self) -> bool {
        matches!(self, Self::Project | Self::ProjectAs)
    }
}

#[derive(Clone, Copy)]
enum CueAction {
    Edit,
    AutoSplit,
    Duplicate,
    MoveUp,
    MoveDown,
    Delete,
}

struct CuePopup {
    position: Point<Pixels>,
    view: Entity<PopupMenu>,
    _dismiss: Subscription,
}

struct Editor {
    focus: FocusHandle,
    project: Project,
    history: history::History,
    path: Option<PathBuf>,
    embedded: Option<media_workflows::Embedded>,
    auto_open_track: bool,
    media_job: Option<media_workflows::MediaJob>,
    render_prefs: media_workflows::RenderPrefs,
    render_settings_open: bool,
    video_render: Option<media_workflows::VideoRender>,
    mux_settings_open: bool,
    track_settings: Option<track_controls::TrackSettings>,
    track_sync: Option<track_sync::TrackSync>,
    formatting_editor: formatting::FormattingEditor,
    subtitle_settings_open: bool,
    subtitle_settings_scroll: ScrollHandle,
    settings_window: Option<WindowHandle<Root>>,
    file_picker: Option<Task<()>>,
    #[cfg(target_os = "linux")]
    portal_parent: Option<file_picker::PortalParent>,
    unsaved: Option<unsaved::Confirmation>,
    unsaved_focus: FocusHandle,
    dirty: bool,
    recovery: recovery::Recovery,
    session: session::Session,
    reopen_after_recovery: bool,
    selected: Option<u64>,
    selected_layer: Option<i32>,
    layer_edit: Option<layers::LayerEdit>,
    skipped_playback_cue: Option<u64>,
    loop_cue: bool,
    property: Property,
    key: Option<usize>,
    auto_key: bool,
    tab: Tab,
    wheel_scroll: scrolling::WheelScroll,
    cue_list_scroll: UniformListScrollHandle,
    cue_list_thumb: scrolling::ScrollThumb,
    cue_list_rows: cue_list::CueRows,
    cue_list_follow: cue_list::CueFollow,
    cue_list_edit: Option<cue_list::CueListEdit>,
    cue_tools: cue_tools::CueTools,
    speakers: speakers::Speakers,
    view: View,
    view_transition: Option<(Instant, View, View)>,
    timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    timeline_viewport: Rc<Cell<Bounds<Pixels>>>,
    timeline_y: Pixels,
    timeline_time_thumb: scrolling::ScrollThumb,
    timeline_tracks_thumb: scrolling::ScrollThumb,
    cue_lanes: Cell<usize>,
    timeline_track_scale: f32,
    timeline_before_fit: Option<View>,
    ruler_bounds: Rc<Cell<Bounds<Pixels>>>,
    audio_timeline: audio_timeline::AudioTimeline,
    preview_bounds: Rc<Cell<Bounds<Pixels>>>,
    preview_area: Rc<Cell<Bounds<Pixels>>>,
    inline_bounds: Rc<Cell<Bounds<Pixels>>>,
    inline_ink: Rc<RefCell<Option<preview::CaptionInk>>>,
    inline_input: Entity<inline_text::InlineInput>,
    _inline_subscription: Subscription,
    inline_edit: Option<preview::InlineEdit>,
    preview_tool: vector_preview::Tool,
    timeline_drag: Option<TimelineDrag>,
    timeline_selection: timeline::Selection,
    timeline_motion: timeline::DragMotion,
    cue_range: Option<timeline::CueRangeDrag>,
    cue_popup: Option<CuePopup>,
    graph_range: Option<timeline::Range>,
    preview_drag: Option<preview::Drag>,
    color_sample: Option<formatting::ColorSample>,
    vector_gesture: Option<vector_preview::Gesture>,
    camera: preview::Camera,
    preview_pan: Option<preview::Pan>,
    ass_preview: Rc<RefCell<ass_render::Renderer>>,
    ass_source: Option<ass_source::SourceEditor>,
    inspector: Inspector,
    time: f64,
    clock: Option<(Instant, f64)>,
    media: Option<Media>,
    info: Option<media::Info>,
    waveform: media::Waveform,
    picture: Option<media::PreviewFrame>,
    pending_preview: preview::PendingPreview,
    media_epoch: u64,
    loading: bool,
    indexing_frames: bool,
    pending_frame_grid: Option<FrameGrid>,
    waiting_picture: bool,
    upcoming_pictures: Vec<media::PreviewFrame>,
    clamp_restored_playhead: bool,
    fit_on_open: bool,
    status: Option<(String, bool)>,
    task: Option<Task<()>>,
}

impl Editor {
    fn new(
        path: Option<PathBuf>,
        recovery: recovery::Recovery,
        session: session::Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        let inline_input = cx.new(|cx| inline_text::InlineInput::new(window, cx));
        let inline_subscription = cx.subscribe_in(
            &inline_input,
            window,
            |editor, input, event, window, cx| match event {
                inline_text::Event::Changed => {
                    if let Some(edit) = &editor.inline_edit {
                        let id = edit.id;
                        let value = input.read(cx).value();
                        if let Some(cue) = editor.project.cues.iter_mut().find(|cue| cue.id == id)
                            && cue.text != value
                        {
                            cue.replace_text(value);
                            editor.note_change(cx);
                            editor
                                .inspector
                                .sync(editor.cue(), editor.time, true, window, cx);
                        }
                    }
                }
                inline_text::Event::SelectionChanged => {
                    editor.select_canvas_text(input.read(cx).selection(), window, cx);
                    cx.notify();
                }
                inline_text::Event::Zoom(delta, at) => editor.scroll_preview(*delta, *at, cx),
                inline_text::Event::Blurred if !editor.has_selected_text() => {
                    editor.finish_inline(false, window, cx);
                }
                inline_text::Event::Blurred => {}
            },
        );
        let mut editor = Self {
            focus,
            project: Project::default(),
            history: Default::default(),
            path: None,
            embedded: None,
            auto_open_track: false,
            media_job: None,
            render_prefs: Default::default(),
            render_settings_open: false,
            video_render: None,
            mux_settings_open: false,
            track_settings: None,
            track_sync: None,
            formatting_editor: Default::default(),
            subtitle_settings_open: false,
            subtitle_settings_scroll: ScrollHandle::new(),
            settings_window: None,
            file_picker: None,
            #[cfg(target_os = "linux")]
            portal_parent: None,
            unsaved: None,
            unsaved_focus: cx.focus_handle(),
            dirty: false,
            recovery,
            session,
            reopen_after_recovery: false,
            selected: None,
            selected_layer: None,
            layer_edit: None,
            skipped_playback_cue: None,
            loop_cue: false,
            property: Property::X,
            key: None,
            auto_key: false,
            tab: Tab::Timeline,
            wheel_scroll: Default::default(),
            cue_list_scroll: UniformListScrollHandle::new(),
            cue_list_thumb: Default::default(),
            cue_list_rows: Default::default(),
            cue_list_follow: Default::default(),
            cue_list_edit: None,
            cue_tools: cue_tools::CueTools::new(window, cx),
            speakers: speakers::Speakers::new(window, cx),
            view: View::default(),
            view_transition: None,
            timeline_bounds: Rc::default(),
            timeline_viewport: Rc::default(),
            timeline_y: px(0.0),
            timeline_time_thumb: Default::default(),
            timeline_tracks_thumb: Default::default(),
            cue_lanes: Cell::new(1),
            timeline_track_scale: 1.0,
            timeline_before_fit: None,
            ruler_bounds: Rc::default(),
            audio_timeline: Default::default(),
            preview_bounds: Rc::default(),
            preview_area: Rc::default(),
            inline_bounds: Rc::default(),
            inline_ink: Rc::default(),
            inline_input,
            _inline_subscription: inline_subscription,
            inline_edit: None,
            preview_tool: Default::default(),
            timeline_drag: None,
            timeline_selection: Default::default(),
            timeline_motion: Default::default(),
            cue_range: None,
            cue_popup: None,
            graph_range: None,
            preview_drag: None,
            color_sample: None,
            vector_gesture: None,
            camera: Default::default(),
            preview_pan: None,
            ass_preview: Rc::new(RefCell::new(ass_render::Renderer::new())),
            ass_source: None,
            inspector: Inspector::new(window, cx),
            time: 0.0,
            clock: None,
            media: None,
            info: None,
            waveform: Default::default(),
            picture: None,
            pending_preview: Default::default(),
            media_epoch: 0,
            loading: false,
            indexing_frames: false,
            pending_frame_grid: None,
            waiting_picture: false,
            upcoming_pictures: Vec::new(),
            clamp_restored_playhead: false,
            fit_on_open: false,
            status: None,
            task: None,
        };
        if let Some(path) = path {
            if Format::from_path(&path).is_ok() {
                editor.open_subtitle_path(path, window, cx);
            } else {
                editor.load_media(path, true, window, cx);
            }
        } else if editor.recovery.available() {
            editor.reopen_after_recovery = true;
            editor.show_recovery(window, cx);
        } else {
            editor.open_recent_project(window, cx);
        }
        editor.start_recovery_timer(cx);
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |editor, cx| editor.close_with_recovery(window, cx))
                .unwrap_or(true)
        });
        cx.on_focus_lost(window, |editor, window, cx| {
            if editor.unsaved.is_some() || editor.recovery.open {
                editor.unsaved_focus.focus(window);
            } else if !editor.speakers.has_focus(window, cx) {
                editor.focus.focus(window);
            }
        })
        .detach();
        cx.observe_window_activation(window, |editor, window, cx| {
            debug_log::event(
                "window.activation",
                format_args!("active={}", window.is_window_active()),
            );
            if !window.is_window_active() && editor.timeline_drag.is_some() {
                editor.finish_timeline_drag(MouseButton::Left, window, cx);
                editor.finish_timeline_drag(MouseButton::Middle, window, cx);
                editor.finish_history();
            }
            if !window.is_window_active() {
                editor.finish_property_scrub(cx);
                editor.inspector.close_colors(window, cx);
                editor.cue_range = None;
                editor.wheel_scroll.cancel();
                editor.cue_list_thumb.cancel();
                editor.timeline_time_thumb.cancel();
                editor.timeline_tracks_thumb.cancel();
                editor.inspector.cancel_scroll_drag();
                cx.notify();
            }
        })
        .detach();
        editor
    }

    fn cue(&self) -> Option<&Cue> {
        self.project
            .cues
            .iter()
            .find(|cue| Some(cue.id) == self.selected)
    }

    fn cue_mut(&mut self) -> Option<&mut Cue> {
        self.project
            .cues
            .iter_mut()
            .find(|cue| Some(cue.id) == self.selected)
    }

    fn note_change(&mut self, cx: &mut Context<Self>) {
        self.invalidate_edit(cx);
        self.dirty = true;
        if self.preview_drag.is_none()
            && self.vector_gesture.is_none()
            && self.timeline_drag.is_none()
            && !self.audio_timeline.editing()
            && !self.inspector.scrubbing()
            && !self.inspector.dragging_color(cx)
            && !self.formatting_editor.dragging_color
            && self.inline_edit.is_none()
        {
            self.finish_history();
        }
    }

    fn note_caption_edit(&mut self, index: usize, cx: &mut Context<Self>) {
        self.invalidate_edit(cx);
        self.dirty = true;
        self.history.record_caption_edit(&self.project, index);
    }

    fn invalidate_edit(&mut self, cx: &mut Context<Self>) {
        self.timeline_selection.keys.clear();
        if self.preview_tool == vector_preview::Tool::EditMask && !self.can_edit_mask() {
            self.leave_mask_edit();
        }
        self.cue_list_rows.invalidate();
        cx.notify();
    }

    fn finish_history(&mut self) {
        if self.project.normalize_frame_timings() {
            self.cue_list_rows.invalidate();
        }
        self.history.record(&self.project);
        self.dirty = self.history.dirty(&self.project);
    }

    fn restore_history(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.unsaved.is_some()
            || self.ass_source.is_some()
            || self.video_render.is_some()
            || self.track_sync.is_some()
            || self.inspector.font.confirming()
        {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_property_scrub(cx);
        window.focus(&self.focus);
        self.preview_drag = None;
        self.vector_gesture = None;
        self.timeline_drag = None;
        self.timeline_selection = Default::default();
        self.timeline_motion = Default::default();
        self.cue_range = None;
        self.audio_timeline.cancel_drag();
        let Some(mut previous) = self.history.restore(&self.project, forward) else {
            return;
        };
        let media_changed = previous.media != self.project.media;
        if !media_changed {
            previous.frames = self.project.frames.clone();
        }
        self.project = previous;
        if self.preview_tool == vector_preview::Tool::EditMask && !self.can_edit_mask() {
            self.leave_mask_edit();
        }
        self.selected_layer = self.cue().map(|cue| cue.layer);
        self.cue_list_rows.invalidate();
        self.dirty = self.history.dirty(&self.project);
        if media_changed {
            if let Some(media) = self.project.media.clone() {
                self.load_media(media, false, window, cx);
            } else {
                self.clock = None;
                self.media = None;
                self.info = None;
                self.waveform = Default::default();
                self.audio_timeline.reset(window);
                self.clear_picture(window);
                self.loading = false;
                self.indexing_frames = false;
                self.pending_frame_grid = None;
                self.waiting_picture = false;
            }
        }
        if self.cue().is_none() {
            self.deselect(cx);
        }
        self.key = None;
        self.graph_range = None;
        self.inspector.sync(self.cue(), self.time, true, window, cx);
        cx.notify();
    }

    fn deselect(&mut self, cx: &mut Context<Self>) {
        self.leave_vector_edit();
        self.color_sample = None;
        self.selected = None;
        self.inspector.clear_selection();
        self.timeline_selection = Default::default();
        self.cue_tools.clear_selection();
        self.selected_layer = None;
        self.loop_cue = false;
        self.key = None;
        self.graph_range = None;
        cx.notify();
    }

    fn clear_cue_selection(&mut self, cx: &mut Context<Self>) {
        self.skipped_playback_cue = self.clock.and_then(|_| self.playback_cue());
        self.deselect(cx);
    }

    fn report(&mut self, error: impl std::fmt::Display, cx: &mut Context<Self>) {
        self.status = Some((error.to_string(), true));
        cx.notify();
    }

    fn status(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.status = Some((message.into(), false));
        cx.notify();
    }

    fn duration(&self) -> f64 {
        self.info
            .as_ref()
            .map_or(0.0, |info| info.duration)
            .max(self.project.duration())
    }

    fn range_end(&self) -> f64 {
        self.duration()
            .max(10.0)
            .max(self.time)
            .max(self.view.end())
    }

    fn set_time(
        &mut self,
        time: f64,
        seek: media::Seek,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let time = time.clamp(0.0, self.range_end());
        let previous = self.time;
        self.time = time;
        let explicit = seek.explicit();
        if explicit {
            self.pending_preview = Default::default();
        }
        if explicit && self.clock.is_some() {
            self.clock = Some((Instant::now(), time));
        }
        if let Some(media) = &self.media {
            let playing = self.clock.is_some() && !self.scrubbing();
            let epoch = media.request(time, playing, seek);
            if self.media_epoch != epoch && self.info.as_ref().is_none_or(|info| info.video) {
                self.waiting_picture = true;
            }
            self.media_epoch = epoch;
            self.ensure_task(window, cx);
        }
        if !explicit && self.clock.is_some() && !self.project.frames.starts().is_empty() {
            let frame = self.project.frame(time);
            if frame != self.project.frame(previous) {
                self.inspector.sync(
                    self.cue(),
                    self.project.frame_time(frame),
                    false,
                    window,
                    cx,
                );
            }
        } else {
            self.inspector.sync(self.cue(), time, false, window, cx);
        }
        cx.notify();
    }

    fn seek(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.clamp_restored_playhead = false;
        self.set_time(
            self.timeline_position(time),
            media::Seek::Position,
            window,
            cx,
        );
    }

    fn timeline_position(&self, time: f64) -> f64 {
        if self.has_video_preview() && !self.project.frames.starts().is_empty() {
            self.project.frame_time(self.project.frame(time))
        } else {
            time
        }
    }

    fn step_frame(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.key = None;
        if self.clock.is_some() {
            self.toggle_play(window, cx);
        }
        if self.info.as_ref().is_some_and(|info| info.video)
            && let Some(media) = &self.media
        {
            self.media_epoch = media.step_video(forward);
            self.clamp_restored_playhead = false;
            self.waiting_picture = true;
            self.ensure_task(window, cx);
            cx.notify();
        } else {
            let frame = self.project.frame(self.time);
            let frame = if forward {
                frame.saturating_add(1)
            } else {
                frame.saturating_sub(1)
            };
            self.seek(self.project.frame_time(frame), window, cx);
        }
    }

    fn scrubbing(&self) -> bool {
        matches!(self.timeline_drag, Some(TimelineDrag::Scrub(_)))
    }

    fn start_scrub(&mut self, at: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        self.seek(at, window, cx);
        self.ensure_task(window, cx);
    }

    fn scrub_to(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        let time = self.timeline_position(time.clamp(0.0, self.range_end()));
        if time == self.time {
            return;
        }
        self.time = time;
        if let Some(media) = &self.media {
            self.media_epoch = media.request(time, false, media::Seek::Continue);
            self.ensure_task(window, cx);
        }
        cx.notify();
    }

    fn reveal_time(&mut self) {
        if self.time < self.view.start || self.time > self.view.end() {
            self.view_transition = None;
            self.view.start = (self.time - self.view.span * 0.15).max(0.0);
            self.clamp_time_scroll();
        }
    }

    fn select(&mut self, id: u64, seek: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.skipped_playback_cue = None;
        self.timeline_selection.clips.clear();
        if self.selected != Some(id) {
            self.history.finish_caption_edit();
            self.timeline_selection.keys.clear();
            self.color_sample = None;
            self.leave_vector_edit();
            self.finish_property_scrub(cx);
            self.inspector.close_colors(window, cx);
            self.finish_inline(false, window, cx);
            self.inspector.clear_selection();
            self.selected = Some(id);
            self.set_font_picker_open(false, window, cx);
            self.key = None;
            self.graph_range = None;
        }
        self.selected_layer = self.cue().map(|cue| cue.layer);
        if seek && let Some(time) = self.cue().map(|cue| cue.start) {
            self.resume_cue_follow();
            self.clamp_restored_playhead = false;
            self.set_time(time, media::Seek::CueStart, window, cx);
            self.reveal_time();
        }
        self.inspector.sync(self.cue(), self.time, true, window, cx);
        cx.notify();
    }

    fn add_empty_cue(
        &mut self,
        start: f64,
        end: f64,
        layer: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.finish_inline(false, window, cx);
        self.project.add_layer_cue(start, end, "", layer)
    }

    fn add_cue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.project.snap(self.time);
        let end = start + 2.0;
        let id = self.add_empty_cue(start, end, self.selected_layer.unwrap_or(0), window, cx);
        self.select(id, true, window, cx);
        if let Some(layer) = self.selected_layer {
            self.reveal_layer(layer);
        }
        self.note_change(cx);
        self.inspector.focus_text(window, cx);
    }

    fn delete_cue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected.take() {
            self.project.cues.retain(|cue| cue.id != id);
            self.key = None;
            let next = self
                .project
                .sorted()
                .into_iter()
                .min_by(|a, b| {
                    (a.start - self.time)
                        .abs()
                        .total_cmp(&(b.start - self.time).abs())
                })
                .map(|cue| cue.id);
            if let Some(next) = next {
                self.select(next, false, window, cx);
            } else {
                self.loop_cue = false;
            }
            self.note_change(cx);
        }
    }

    fn open_cue_menu(
        &mut self,
        id: u64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let merge = self.tab == Tab::Cues
            && self.cue_tools.selected.len() > 1
            && self.cue_tools.selected.contains(&id);
        self.open_timeline_menu(position, window, cx, move |menu, editor| {
            Self::cue_menu(menu, editor, id, merge)
        });
    }

    fn open_timeline_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(PopupMenu, WeakEntity<Self>) -> PopupMenu,
    ) {
        let editor = cx.entity().downgrade();
        let focus = self.focus.clone();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            build(menu.action_context(focus), editor)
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
                        if !editor.project.cues.iter().any(|cue| cue.id == id) {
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
                                let layer = editor.project.cues.last().unwrap().layer;
                                cue.id = id;
                                cue.layer = layer;
                                cue.source_layer = None;
                                *editor.project.cues.last_mut().unwrap() = cue;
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

    fn split_cue(
        &mut self,
        id: u64,
        caret: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_cue_list_edit(false, window, cx);
        self.finish_inline(false, window, cx);
        match self.project.split_cue(id, caret) {
            Ok(new_id) => {
                self.select(new_id, true, window, cx);
                self.note_change(cx);
            }
            Err(error) => self.report(error, cx),
        }
    }

    fn split_at_caret(
        &mut self,
        id: u64,
        caret: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use unicode_segmentation::UnicodeSegmentation;
        self.finish_cue_list_edit(false, window, cx);
        let Some(cue) = self.project.cues.iter().find(|cue| cue.id == id) else {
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

    fn adjacent_cue(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let cues = self.project.sorted();
        let selected = cues.iter().position(|cue| Some(cue.id) == self.selected);
        let next = if forward {
            selected.and_then(|i| cues.get(i + 1).copied()).or_else(|| {
                if selected.is_some() {
                    None
                } else {
                    cues.iter()
                        .copied()
                        .find(|c| c.start > self.time)
                        .or_else(|| cues.first().copied())
                }
            })
        } else if let Some(index) = selected {
            index.checked_sub(1).and_then(|i| cues.get(i).copied())
        } else {
            cues.into_iter().rev().find(|cue| cue.start <= self.time)
        };
        if let Some(id) = next.map(|cue| cue.id) {
            self.select(id, true, window, cx);
        }
    }

    fn choose_property(&mut self, property: Property, cx: &mut Context<Self>) {
        if self.property != property {
            self.graph_range = None;
        }
        self.property = property;
        self.key = None;
        cx.notify();
    }

    fn set_value(&mut self, property: Property, value: f64, cx: &mut Context<Self>) {
        let time = self.property_edit_time(property);
        let auto_key = self.auto_key;
        let project_wrap = self.project.rendering.wrapping;
        let value = property.clamp(value);
        if let Some(cue) = self.cue_mut()
            && ((cue.sample(property, time) - value).abs() > f64::EPSILON || auto_key)
        {
            if matches!(property, Property::X | Property::Y)
                && crate::formats::automatic_placement(cue)
            {
                cue.layout.automatic_placement = Some(false);
            }
            if property == Property::Width {
                cue.resize_wrap(time, value, cue.wrap_center(time), auto_key, project_wrap);
            } else {
                cue.set_value(property, time, value, auto_key);
            }
            self.note_change(cx);
        }
    }

    fn toggle_key(&mut self, property: Property, cx: &mut Context<Self>) {
        self.toggle_key_at(property, self.time, cx);
    }

    fn toggle_key_at(&mut self, property: Property, time: f64, cx: &mut Context<Self>) {
        let existing = self.key_at_frame(property, time);
        if let Some(cue) = self.cue_mut() {
            if existing.is_none() && !(cue.start..=cue.end).contains(&time) {
                return;
            }
            let local = cue.local(time);
            let value = if property.is_color() {
                cue.value(property, time)
            } else {
                Value::Scalar(cue.sample(property, time))
            };
            let track = cue.track_mut(property);
            self.key = if let Some(index) = existing.or_else(|| track.key_at(local)) {
                track.remove_key(index);
                debug_log::event(
                    "keyframe.remove",
                    format_args!("{property:?} time={time:.6}"),
                );
                None
            } else {
                debug_log::event("keyframe.add", format_args!("{property:?} time={time:.6}"));
                Some(track.set_key(local, track.translate(value, true)))
            };
            if self.property != property {
                self.graph_range = None;
            }
            self.property = property;
            self.note_change(cx);
        }
    }

    fn key_at_frame(&self, property: Property, time: f64) -> Option<usize> {
        let cue = self.cue()?;
        let frame = self.project.frame(time);
        let keys = &cue.tracks.get(&property)?.keys;
        keys.iter()
            .enumerate()
            .filter(|(_, key)| {
                key.at <= cue.end - cue.start && self.project.frame(cue.start + key.at) == frame
            })
            .min_by(|(_, a), (_, b)| {
                (cue.start + a.at - time)
                    .abs()
                    .total_cmp(&(cue.start + b.at - time).abs())
            })
            .map(|(index, _)| index)
    }

    fn property_key_time(&self, property: Property, index: usize) -> Option<f64> {
        let cue = self.cue()?;
        Some(cue.start + cue.tracks.get(&property)?.keys.get(index)?.at)
    }

    fn property_edit_time(&self, property: Property) -> f64 {
        self.key_at_frame(property, self.time)
            .and_then(|index| self.property_key_time(property, index))
            .unwrap_or(self.time)
    }

    fn select_property_key(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(time) = self.property_key_time(self.property, index) {
            if self.clock.is_some() {
                self.toggle_play(window, cx);
            }
            self.key = Some(index);
            self.seek(time, window, cx);
        }
    }

    fn show_playhead_keys(&self) -> bool {
        self.clock.is_none() || self.scrubbing()
    }

    fn graph_key(&self, include_playhead: bool) -> Option<usize> {
        self.key.or_else(|| {
            if include_playhead
                && !matches!(
                    self.timeline_drag,
                    Some(TimelineDrag::Key { .. } | TimelineDrag::Handle { .. })
                )
            {
                self.key_at_frame(self.property, self.time)
            } else {
                None
            }
        })
    }

    fn adjacent_key_target(&self, property: Property, forward: bool) -> Option<(usize, f64)> {
        self.cue().and_then(|cue| {
            let track = cue.tracks.get(&property)?;
            let selected = if property == self.property {
                self.graph_key(true)
            } else {
                self.key_at_frame(property, self.time)
            };
            let anchor = selected
                .and_then(|index| track.keys.get(index))
                .map_or(self.time, |key| cue.start + key.at);
            let mut keys = track
                .keys
                .iter()
                .enumerate()
                .filter(|(_, key)| key.at <= cue.end - cue.start)
                .map(|(index, key)| (index, cue.start + key.at));
            if forward {
                keys.find(|(_, time)| *time > anchor + 0.00001)
            } else {
                keys.rfind(|(_, time)| *time < anchor - 0.00001)
            }
        })
    }

    fn adjacent_key(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((index, time)) = self.adjacent_key_target(self.property, forward) {
            debug_log::event(
                "keyframe.navigate",
                format_args!(
                    "{:?} forward={forward} index={index} time={time:.6}",
                    self.property
                ),
            );
            self.key = Some(index);
            self.seek(time, window, cx);
            self.reveal_time();
            self.reveal_key(index);
        }
    }

    fn remove_selected_key(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.graph_key(true) else {
            return;
        };
        self.key = None;
        if matches!(
            self.timeline_drag,
            Some(TimelineDrag::Key { .. } | TimelineDrag::Handle { .. })
        ) {
            self.timeline_drag = None;
        }
        let property = self.property;
        if let Some(track) = self.cue_mut().and_then(|cue| cue.tracks.get_mut(&property))
            && index < track.keys.len()
        {
            track.remove_key(index);
            self.note_change(cx);
        }
        cx.notify();
    }

    fn toggle_play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.color_sample = None;
        self.finish_inline(false, window, cx);
        if self.clock.take().is_none() {
            let end = self.duration();
            if end <= 0.0 {
                return;
            }
            if let Some((start, finish)) = self.loop_bounds() {
                if !(start..finish).contains(&self.time) {
                    self.time = start;
                }
            } else if self.time >= end {
                self.time = 0.0;
            }
            self.resume_cue_follow();
            self.leave_vector_edit();
            self.clock = Some((Instant::now(), self.time));
        }
        self.set_time(self.time, media::Seek::Position, window, cx);
        self.ensure_task(window, cx);
    }

    fn loop_bounds(&self) -> Option<(f64, f64)> {
        self.cue()
            .filter(|cue| self.loop_cue && cue.start < cue.end)
            .map(|cue| (cue.start, cue.end))
    }

    fn toggle_cue_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cue().is_none() {
            return;
        }
        self.loop_cue = !self.loop_cue;
        if let Some((start, end)) = self.loop_bounds()
            && !(start..end).contains(&self.time)
        {
            self.seek(start, window, cx);
            self.reveal_time();
        }
        cx.notify();
    }

    fn playback_cue(&self) -> Option<u64> {
        self.project
            .cues
            .iter()
            .filter(|cue| cue.contains(self.time))
            .max_by_key(|cue| (cue.render_layer(), cue.id))
            .map(|cue| cue.id)
    }

    fn follow_playback_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inspector.has_focus(window, cx)
            || self.cue_list_edit.is_some()
            || self.inline_edit.is_some()
            || self.preview_drag.is_some()
            || self.vector_gesture.is_some()
            || self.timeline_drag.is_some()
            || self.audio_timeline.editing()
            || self.cue().is_some_and(|cue| cue.contains(self.time))
        {
            return;
        }
        let cue = self.playback_cue();
        if cue == self.skipped_playback_cue {
            return;
        }
        self.skipped_playback_cue = None;
        if let Some(id) = cue {
            self.select(id, false, window, cx);
        }
    }

    fn ensure_task(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.task.is_some() {
            return;
        }
        self.task = Some(cx.spawn_in(window, async move |editor, cx| {
            let interval = Duration::from_nanos(16_666_667);
            let mut deadline = Instant::now() + interval;
            loop {
                cx.background_executor()
                    .timer(deadline.saturating_duration_since(Instant::now()))
                    .await;
                let keep = editor
                    .update_in(cx, |editor, window, cx| editor.tick(window, cx))
                    .unwrap_or(false);
                if !keep {
                    break;
                }
                deadline += interval;
                let now = Instant::now();
                if deadline < now {
                    deadline = now + interval;
                }
            }
            let _ = editor.update_in(cx, |editor, _, _| {
                editor.task.take();
            });
        }));
    }

    fn animate_view(&mut self, to: View, window: &Window, cx: &mut Context<Self>) {
        self.view_transition = Some((Instant::now(), self.view, to));
        self.ensure_task(window, cx);
        cx.notify();
    }

    fn zoom_view(&mut self, factor: f64, window: &Window, cx: &mut Context<Self>) {
        let mut to = self.view_transition.map_or(self.view, |(_, _, to)| to);
        to.zoom(factor, self.time);
        to.start = to
            .start
            .min(((self.duration() * 1.02).max(10.0) - to.span).max(0.0));
        self.animate_view(to, window, cx);
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some((started, from, to)) = self.view_transition {
            let fraction = (started.elapsed().as_secs_f64() / 0.14).min(1.0);
            let ease = 1.0 - (1.0 - fraction).powi(3);
            self.view = View {
                start: from.start + (to.start - from.start) * ease,
                span: from.span + (to.span - from.span) * ease,
            };
            if fraction == 1.0 {
                self.view = to;
                self.view_transition = None;
            }
            cx.notify();
        }
        if !self.scrubbing()
            && let Some((start, from)) = self.clock
        {
            let time = from + start.elapsed().as_secs_f64();
            if let Some((start, end)) = self.loop_bounds() {
                if (start..end).contains(&time) {
                    self.set_time(time, media::Seek::Continue, window, cx);
                } else {
                    let wrapped = start + (time - start).max(0.0) % (end - start);
                    self.seek(wrapped, window, cx);
                }
            } else {
                let end = self.duration();
                if time >= end {
                    self.clock = None;
                }
                self.set_time(time.min(end), media::Seek::Continue, window, cx);
                if self.clock.is_some() {
                    self.follow_playback_selection(window, cx);
                }
            }
            if !matches!(self.timeline_drag, Some(TimelineDrag::Pan { .. }))
                && !self.timeline_time_thumb.dragging()
                && !self.timeline_tracks_thumb.dragging()
            {
                self.view.follow_playhead(self.time);
                self.clamp_time_scroll();
            }
        }
        if self.scrubbing() {
            self.inspector
                .sync(self.cue(), self.time, false, window, cx);
        }
        let events: Vec<_> = self.media.iter().flat_map(Media::poll).collect();
        let mut frame = None;
        for event in events {
            match event {
                media::Event::Opened(info) => {
                    debug_log::event(
                        "media.opened",
                        format_args!(
                            "video={} audio={} audio_track={:?} duration={:.3} tracks={} fonts={}",
                            info.video,
                            info.audio,
                            info.selected_audio,
                            info.duration,
                            info.subtitles.len(),
                            info.fonts.len()
                        ),
                    );
                    self.loading = false;
                    self.indexing_frames &= info.video;
                    self.waiting_picture &= info.video;
                    if info.video {
                        self.project.fit_video_canvas([info.width, info.height]);
                        if self.fit_on_open {
                            self.project.fps = info.fps;
                        }
                        self.history
                            .update_media_info(&self.project, self.fit_on_open);
                        self.dirty = self.history.dirty(&self.project);
                        self.inspector
                            .sync(self.cue(), self.time, false, window, cx);
                    }
                    self.ass_preview.borrow_mut().use_video_assets(
                        info.fonts.clone(),
                        info.color_matrix,
                        window,
                    );
                    let preferred = if std::mem::take(&mut self.auto_open_track) {
                        info.subtitles.first().cloned()
                    } else {
                        None
                    };
                    self.info = Some(info);
                    self.cue_list_rows.invalidate();
                    if let Some(track) = preferred {
                        self.open_track(track, window, cx);
                    }
                    if std::mem::take(&mut self.clamp_restored_playhead) {
                        let duration = self.duration();
                        self.view.fit(duration);
                        if duration > 0.0 && self.time > duration {
                            self.seek(duration, window, cx);
                            self.deselect(cx);
                        }
                    } else if self.fit_on_open {
                        self.view.fit(self.duration());
                    }
                }
                media::Event::Frame {
                    epoch,
                    current,
                    upcoming,
                    step_time,
                } if epoch == self.media_epoch => {
                    if let Some(time) = step_time {
                        self.time = time;
                        self.reveal_time();
                        self.inspector.sync(self.cue(), time, false, window, cx);
                    }
                    frame = Some((current, upcoming));
                }
                media::Event::Frame { .. } => {}
                media::Event::FrameGrid(frames) => {
                    self.indexing_frames = false;
                    self.pending_frame_grid = frames;
                }
                media::Event::Waveform(waveform) => {
                    if waveform.complete {
                        debug_log::event(
                            "media.waveform.ready",
                            format_args!("bins={}", waveform.peaks.len()),
                        );
                    }
                    self.waveform = waveform;
                }
                media::Event::Warning(warning) => {
                    if warning.starts_with("Waveform") {
                        self.waveform.complete = true;
                    }
                    self.report(warning, cx);
                }
                media::Event::Failed(error) => {
                    debug_log::event("media.failed", format_args!("{error}"));
                    self.loading = false;
                    self.indexing_frames = false;
                    self.pending_frame_grid = None;
                    self.waiting_picture = false;
                    self.waveform.complete = true;
                    self.report(error, cx);
                }
            }
            cx.notify();
        }
        if let Some((current, upcoming)) = frame {
            if self.picture.is_none() {
                let size = current.image.size(0);
                debug_log::event(
                    "media.first_frame",
                    format_args!("{}x{}", size.width.0, size.height.0),
                );
            }
            self.waiting_picture = false;
            self.replace_pictures(Some(current), upcoming, window);
            cx.notify();
        }
        if self.timeline_drag.is_none()
            && self.cue_range.is_none()
            && self.preview_drag.is_none()
            && self.vector_gesture.is_none()
            && !self.audio_timeline.editing()
            && !self.inspector.scrubbing()
            && let Some(frames) = self.pending_frame_grid.take()
        {
            self.install_frame_grid(frames, window, cx);
        }
        if self
            .video_render
            .as_mut()
            .is_some_and(media_workflows::VideoRender::changed)
        {
            cx.notify();
        }
        if self
            .ass_preview
            .borrow_mut()
            .poll(window, self.preview_sync())
        {
            cx.notify();
        }
        self.ass_preview.borrow().busy()
            || self.clock.is_some()
            || self.scrubbing()
            || self.media_job.is_some()
            || self.view_transition.is_some()
            || self.loading
            || self.indexing_frames
            || self.pending_frame_grid.is_some()
            || self.waiting_picture
            || self
                .info
                .as_ref()
                .is_some_and(|info| info.audio && !self.waveform.complete)
    }

    fn install_frame_grid(
        &mut self,
        frames: FrameGrid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        debug_log::event(
            "media.frame_grid.ready",
            format_args!("frames={}", frames.starts().len()),
        );
        let at_cue_start = self.clock.is_none()
            && self
                .cue()
                .is_some_and(|cue| (self.time - cue.start).abs() < 1e-6);
        if self.history.update_frame_grid(&mut self.project, frames) {
            self.cue_list_rows.invalidate();
            self.selected_layer = self.cue().map(|cue| cue.layer).or(self.selected_layer);
            self.key = None;
            self.timeline_selection.keys.clear();
            if at_cue_start && let Some(start) = self.cue().map(|cue| cue.start) {
                self.set_time(start, media::Seek::CueStart, window, cx);
            } else {
                self.inspector
                    .sync(self.cue(), self.time, false, window, cx);
            }
        }
        self.dirty = self.history.dirty(&self.project);
        cx.notify();
    }

    fn clear_picture(&mut self, window: &mut Window) {
        self.pending_preview = Default::default();
        if let Some(image) = self.ass_preview.borrow_mut().clear_video(window)
            && !self.has_cached_picture(&image)
        {
            let _ = window.drop_image(image);
        }
        self.replace_pictures(None, Vec::new(), window);
    }

    fn has_cached_picture(&self, image: &RenderImage) -> bool {
        self.picture
            .iter()
            .chain(&self.upcoming_pictures)
            .any(|frame| frame.image.id == image.id)
    }

    fn replace_pictures(
        &mut self,
        current: Option<media::PreviewFrame>,
        upcoming: Vec<media::PreviewFrame>,
        window: &mut Window,
    ) {
        let old_current = std::mem::replace(&mut self.picture, current);
        let old_upcoming = std::mem::replace(&mut self.upcoming_pictures, upcoming);
        for frame in old_current.into_iter().chain(old_upcoming) {
            if !self.has_cached_picture(&frame.image)
                && !self
                    .ass_preview
                    .borrow()
                    .presented_video()
                    .is_some_and(|video| video.image.id == frame.image.id)
            {
                let _ = window.drop_image(frame.image);
            }
        }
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
            self.finish_property_scrub(cx);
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

    fn load_media(
        &mut self,
        path: PathBuf,
        edited: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.color_sample = None;
        self.finish_inline(false, window, cx);
        self.camera = preview::Camera::default();
        self.preview_pan = None;
        debug_log::event("media.open.start", format_args!("path={path:?}"));
        if self
            .embedded
            .as_ref()
            .is_some_and(|track| track.path != path)
        {
            self.embedded = None;
        }
        self.auto_open_track = edited && self.project.cues.is_empty();
        if self.project.media.as_ref() != Some(&path) {
            self.project.canvas_from_video = false;
        }
        self.project.media = Some(path.clone());
        self.project.frames = Default::default();
        self.pending_frame_grid = None;
        self.status = None;
        self.clock = None;
        self.loop_cue = false;
        self.info = None;
        self.waveform = Default::default();
        self.audio_timeline.reset(window);
        self.clear_picture(window);
        self.media = Some(Media::open(path, None, true));
        self.loading = true;
        self.indexing_frames = true;
        self.waiting_picture = true;
        self.fit_on_open = edited && self.project.cues.is_empty() || self.path.is_none();
        self.seek(if edited { 0.0 } else { self.time }, window, cx);
        if edited {
            self.note_change(cx);
        }
    }

    fn install_project(
        &mut self,
        mut project: Project,
        path: Option<PathBuf>,
        importing: bool,
        warnings: Vec<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_vector_edit();
        let parent = path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or_else(|| Path::new("."))
            .to_owned();
        let playhead = project.playhead.take();
        self.color_sample = None;
        self.project = if importing {
            let mut project = project;
            project.media = self.project.media.clone();
            if let Some(info) = &self.info {
                project.fps = info.fps;
                if info.video {
                    project.fit_video_canvas([info.width, info.height]);
                }
            }
            project.apply_frame_grid(self.project.frames.clone());
            project
        } else {
            project
        };
        self.timeline_drag = None;
        self.timeline_selection = Default::default();
        self.timeline_motion = Default::default();
        self.timeline_y = px(0.0);
        self.cue_list_rows.clear();
        self.cue_tools.reset(window, cx);
        self.path = path.filter(|_| !importing);
        self.embedded = None;
        self.dirty = importing;
        self.selected = None;
        self.selected_layer = None;
        self.loop_cue = false;
        self.key = None;
        if !importing {
            self.clock = None;
            self.media = None;
            self.info = None;
            self.waveform = Default::default();
            self.clear_picture(window);
            self.loading = false;
            self.indexing_frames = false;
            self.pending_frame_grid = None;
            self.waiting_picture = false;
            self.ass_preview
                .borrow_mut()
                .use_video_assets(Vec::new(), None, window);
        } else {
            self.ass_preview.borrow_mut().reset(window);
        }
        self.clamp_restored_playhead = false;
        self.time = playhead.unwrap_or(0.0);
        if !importing && let Some(media) = self.project.media.clone() {
            self.load_media(parent.join(media), false, window, cx);
        }
        self.view.fit(self.duration().max(self.time));
        if playhead.is_some() {
            self.clamp_restored_playhead = self.loading;
            if let Some(id) = self.playback_cue() {
                self.select(id, false, window, cx);
            }
        } else if let Some(id) = self.project.sorted().first().map(|cue| cue.id) {
            self.select(id, true, window, cx);
        } else {
            self.seek(0.0, window, cx);
        }
        self.history.reset(&self.project, !importing);
        self.status(warnings.join(" · "), cx);
    }

    fn open_button(&self, id: &'static str, kind: Open, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let primary = matches!(kind, Open::Project);
        let foreground = if primary { p.on_accent } else { p.text };
        div()
            .flex_none()
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                debug_log::event(
                    "file.button.press",
                    format_args!("source={id} action={kind:?} at {:?}", event.position),
                );
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(
                Button::new(id)
                    .icon(icon(kind.icon()).text_color(rgb(foreground)))
                    .child(button_label(kind.label(), foreground))
                    .when(primary, Button::primary)
                    .disabled(self.media_job.is_some())
                    .on_click(cx.listener(move |editor, _, window, cx| {
                        debug_log::event(
                            "file.button.click",
                            format_args!("source={id} action={kind:?}"),
                        );
                        editor.open_dialog(kind, window, cx);
                    })),
            )
    }

    fn open_dialog(&mut self, kind: Open, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        debug_log::event(
            "file.open",
            format_args!(
                "action={kind:?} loading={} cues={}",
                self.loading,
                self.project.cues.len()
            ),
        );
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.choose_open_path(kind, window, cx);
    }

    fn choose_open_path(&mut self, kind: Open, window: &mut Window, cx: &mut Context<Self>) {
        use file_picker::Filter;

        let directory = self.file_directory(!matches!(kind, Open::Project));
        let (title, filter) = match kind {
            Open::Project => (kind.label(), Filter::Projects),
            Open::Subtitles => (kind.label(), Filter::Subtitles),
            Open::Media => ("Open video or audio", Filter::Any),
        };
        self.pick_file(
            file_picker::Request {
                title,
                directory,
                filter,
                output: None,
            },
            window,
            cx,
            move |editor, path, window, cx| {
                if let Some(path) = path {
                    match kind {
                        Open::Project | Open::Subtitles => {
                            let format = Format::from_path(&path);
                            let valid = match kind {
                                Open::Project => {
                                    format.is_ok_and(|format| format == Format::Project)
                                }
                                _ => format.is_ok_and(|format| format != Format::Project),
                            };
                            if !valid {
                                let message = match kind {
                                    Open::Project => {
                                        "Choose an Etherisub project (.ether or .json)."
                                    }
                                    _ => {
                                        "Choose a subtitle file (.ass, .ssa, .srt, .vtt, or .eths)."
                                    }
                                };
                                editor.report(message, cx);
                                return;
                            }
                            editor.confirm_open_path(path, window, cx);
                        }
                        Open::Media => editor.load_media(path, true, window, cx),
                    }
                }
            },
        );
    }

    fn open_recent_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.session.recent_projects().first() {
            self.open_subtitle_path(project.path.clone(), window, cx);
        }
    }

    fn confirm_open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_layer_edit(false, window, cx);
        self.finish_history();
        let dirty = if Format::from_path(&path).ok() == Some(Format::Project) {
            self.dirty
        } else {
            self.history.subtitles_dirty(&self.project)
        };
        if dirty {
            self.confirm_unsaved(unsaved::Target::OpenProject(path), window, cx);
        } else {
            self.open_subtitle_path(path, window, cx);
        }
    }

    fn open_subtitle_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_layer_edit(false, window, cx);
        let current = self.project.clone();
        debug_log::event("subtitles.import.start", format_args!("path={path:?}"));
        let caption = if Format::from_path(&path).ok() == Some(Format::Project) {
            "Opening project…"
        } else {
            "Opening subtitles…"
        };
        self.media_job = Some(media_workflows::MediaJob::new(caption));
        let task = cx.background_spawn(async move {
            let path = std::path::absolute(&path).unwrap_or(path);
            let result = Format::from_path(&path).and_then(|format| {
                let (project, warnings) = formats::read(&path)?;
                let (mut project, warnings) = formats::for_editing(project, warnings);
                project.separate_layer_overlaps();
                if format == Format::Project
                    && let Some(media) = &mut project.media
                {
                    let linked = path
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .join(&*media);
                    *media = linked
                        .canonicalize()
                        .or_else(|_| std::path::absolute(&linked))
                        .unwrap_or(linked);
                }
                Ok((project, format != Format::Project, warnings))
            });
            (path, result)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let (path, result) = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.media_job = None;
                cx.notify();
                match result {
                    Ok(_)
                        if editor.project != current
                            && editor.history.subtitles_dirty(&editor.project) =>
                    {
                        editor.confirm_unsaved(unsaved::Target::OpenProject(path), window, cx);
                    }
                    Ok((mut project, importing, warnings)) => {
                        if !importing && editor.path.as_ref() != Some(&path) {
                            editor.remember_playhead();
                        }
                        project.playhead = editor.session.playhead(&path).or(project.playhead);
                        let playhead = project.playhead;
                        editor.discard_current_recovery(cx);
                        editor.install_project(
                            project,
                            Some(path),
                            importing,
                            warnings,
                            window,
                            cx,
                        );
                        if !importing {
                            editor.remember_project(playhead);
                        }
                    }
                    Err(error) => {
                        editor.update_session(session::Update::ForgetProject(path));
                        debug_log::event("subtitles.import.failed", format_args!("{error:#}"));
                        editor.report(format!("{error:#}"), cx);
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn file_directory(&self, prefer_media: bool) -> PathBuf {
        if let Some(directory) = self.session.directory() {
            return directory.to_owned();
        }
        let project = self.path.as_deref();
        let media = self.project.media.as_deref();
        let path = if prefer_media {
            media.or(project)
        } else {
            project.or(media)
        };
        path.and_then(Path::parent)
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_owned)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn save(&mut self, kind: Save, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_job.is_some() {
            return;
        }
        self.finish_cue_list_edit(false, window, cx);
        if matches!(kind, Save::Project)
            && let Some(path) = self.path.clone()
        {
            self.write_project(path, kind, window, cx);
            return;
        }
        let directory = self.file_directory(false);
        let extension = match kind.format() {
            Format::Project => "ether",
            Format::Eths => "eths",
            Format::Srt => "srt",
            Format::Vtt => "vtt",
            Format::Ass => "ass",
        };
        let name = self
            .path
            .as_deref()
            .or_else(|| self.embedded.as_ref().map(|track| track.path.as_path()))
            .and_then(Path::file_stem)
            .and_then(|name| name.to_str())
            .unwrap_or("Untitled");
        let title = match kind {
            Save::Project => "Save project",
            Save::ProjectAs => "Save project as",
            Save::Export(_) => "Export subtitles",
        };
        self.pick_file(
            file_picker::Request {
                title,
                directory,
                filter: file_picker::Filter::Any,
                output: Some(file_picker::Output {
                    name: format!("{name}.{extension}"),
                    extension,
                }),
            },
            window,
            cx,
            move |editor, path, window, cx| {
                if let Some(path) = path {
                    editor.write_project(path, kind, window, cx);
                } else if kind.is_project() {
                    editor.finish_confirmed_save(window, cx);
                }
            },
        );
    }

    fn write_project(
        &mut self,
        path: PathBuf,
        kind: Save,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_job.is_some() {
            self.finish_confirmed_save(window, cx);
            return;
        }
        self.finish_inline(false, window, cx);
        self.finish_history();
        let format = kind.format();
        let saving_project = kind.is_project();
        let description = if saving_project {
            "Saving project…"
        } else {
            "Exporting subtitles…"
        };
        self.media_job = Some(media_workflows::MediaJob::new(description));
        let mut snapshot = self.project.clone();
        snapshot.playhead = saving_project.then_some(self.time);
        let task = cx.background_spawn(async move {
            let path = std::path::absolute(&path).unwrap_or(path);
            let result = Format::from_path(&path).and_then(|actual| {
                anyhow::ensure!(
                    actual == format,
                    "Choose the file extension for the selected format"
                );
                formats::write(&snapshot, &path)
            });
            let playhead = snapshot.playhead.take();
            (path, snapshot, playhead, result)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let (path, snapshot, playhead, result) = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.media_job = None;
                match result {
                    Ok(warnings) => {
                        if saving_project {
                            editor.path = Some(path.clone());
                            editor.remember_project(playhead);
                            editor.history.saved(&snapshot);
                            editor.dirty = editor.history.dirty(&editor.project);
                            if !editor.dirty {
                                editor.discard_current_recovery(cx);
                            }
                        }
                        let file = path
                            .file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy();
                        let verb = if saving_project { "Saved" } else { "Exported" };
                        let mut message = format!("{verb} {file}");
                        if !warnings.is_empty() {
                            message.push_str(&format!(" · {}", warnings.join(" · ")));
                        }
                        editor.status(message, cx);
                    }
                    Err(error) => editor.report(format!("{error:#}"), cx),
                }
                if saving_project {
                    editor.finish_confirmed_save(window, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn shortcuts(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if selector::search_has_focus(window, cx) {
            return;
        }
        let key = &event.keystroke;
        if self.video_render.is_some() {
            if key.key == "escape" {
                self.dismiss_render(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.ass_source.is_some() {
            if key.key == "escape" {
                self.close_ass_source(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.track_sync.is_some() {
            if key.key == "escape" {
                if !self.cancel_file_picker(window, cx) {
                    self.close_track_sync(window, cx);
                }
                cx.stop_propagation();
            }
            return;
        }
        if self.inspector.font.confirming() {
            if key.key == "escape" {
                self.finish_font_confirmation(false, window, cx);
                cx.stop_propagation();
            }
            return;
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
            return;
        }
        if key.key == "escape" && self.cancel_file_picker(window, cx) {
            cx.stop_propagation();
            return;
        }
        if key.key == "escape" && self.cancel_rotation(window, cx) {
            cx.stop_propagation();
            return;
        }
        if key.key == "escape" && self.color_sample.take().is_some() {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if key.key == "escape" && self.subtitle_settings_open {
            self.close_subtitle_settings(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.recovery.open {
            if key.key == "escape" {
                self.dismiss_recovery(window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.unsaved.is_some() {
            self.unsaved_shortcut(key, window, cx);
            return;
        }
        if self.render_settings_open || self.mux_settings_open || self.track_settings.is_some() {
            if key.key == "escape" {
                self.render_settings_open = false;
                self.mux_settings_open = false;
                self.track_settings = None;
                self.focus.focus(window);
                cx.notify();
            }
            return;
        }
        if self.layer_edit.is_some() {
            if key.key == "escape" {
                self.finish_layer_edit(true, window, cx);
                cx.stop_propagation();
                window.prevent_default();
            }
            return;
        }
        if self.cue_list_edit.is_some()
            && (key.key == "escape"
                || (key.key == "enter" && (key.modifiers.control || key.modifiers.platform)))
        {
            self.finish_cue_list_edit(key.key == "escape", window, cx);
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        if key.key == "escape" && self.tab == Tab::Cues && self.cue_tools.search.open {
            self.close_cue_find(window, cx);
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        if !self.inspector.has_focus(window, cx)
            && ((key.key == "enter" && self.close_polygon(window, cx))
                || (key.key == "backspace" && self.remove_polygon_point(cx)))
        {
            cx.stop_propagation();
            window.prevent_default();
            return;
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
            return;
        }
        if key.key == "escape"
            && (self.inline_edit.is_some() || self.preview_tool == vector_preview::Tool::Text)
        {
            self.finish_inline(true, window, cx);
            self.preview_tool = vector_preview::Tool::Select;
            self.focus.focus(window);
            cx.notify();
            cx.stop_propagation();
            return;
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
            return;
        }
        if key.key == "escape" && self.inspector.scrubbing() {
            self.finish_property_scrub(cx);
            cx.stop_propagation();
            return;
        }
        if key.key == "escape" && self.cue_range.take().is_some() {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if key.modifiers.control || key.modifiers.platform {
            if (self.inline_edit.is_some() && self.inline_input.read(cx).is_focused(window)
                || self.inspector.subtitle_input_focused(window, cx))
                && self.has_selected_text()
                && let Some(style) = match key.key.as_str() {
                    "b" => Some(formats::ass::inline::Emphasis::Bold),
                    "i" => Some(formats::ass::inline::Emphasis::Italic),
                    "u" => Some(formats::ass::inline::Emphasis::Underline),
                    _ => None,
                }
            {
                self.toggle_selected_emphasis(style, cx);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            match key.key.as_str() {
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
                    self.key = None;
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
                "delete" | "backspace" if self.graph_key(true).is_some() => {
                    self.remove_selected_key(cx)
                }
                "delete" => self.delete_cue(window, cx),
                _ => return,
            }
        }
        cx.stop_propagation();
        window.prevent_default();
    }

    fn transport(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let playing = self.clock.is_some();
        let time = self.timeline_position(self.time);
        let duration = self.duration();
        let clock_width = px(timecode(duration, '.', 3).len() as f32 * 7.5);
        let frame_digits = self.project.frame(duration).max(99_999).ilog10() + 1;
        let frame_width = px((frame_digits + 2) as f32 * 7.0);
        let width = self
            .info
            .as_ref()
            .filter(|_| !compact)
            .map(|info| format!("{} × {}  ·  {:.3} fps", info.width, info.height, info.fps));
        div()
            .flex()
            .items_center()
            .h(px(TRANSPORT_HEIGHT))
            .pr(px(12.0))
            .gap(px(6.0))
            .flex_none()
            .bg(rgb(p.panel))
            .border_y_1()
            .border_color(rgb(p.line))
            .child(
                timeline::gutter_controls()
                    .border_r_1()
                    .border_color(rgb(p.line))
                    .child(icon_button(
                        "previous",
                        "player-track-prev",
                        IconLabel::Hint("Prev cue"),
                        false,
                        cx.listener(|this, _, window, cx| this.adjacent_cue(false, window, cx)),
                        cx,
                    ))
                    .child(icon_button(
                        "play",
                        if playing {
                            "player-pause"
                        } else {
                            "player-play"
                        },
                        IconLabel::None,
                        true,
                        cx.listener(|this, _, window, cx| this.toggle_play(window, cx)),
                        cx,
                    ))
                    .child(icon_button(
                        "next",
                        "player-track-next",
                        IconLabel::Hint("Next cue"),
                        false,
                        cx.listener(|this, _, window, cx| this.adjacent_cue(true, window, cx)),
                        cx,
                    ))
                    .child(
                        icon_button(
                            "loop-cue",
                            "repeat",
                            IconLabel::Hint(if self.loop_cue {
                                "Stop looping cue"
                            } else {
                                "Loop selected cue"
                            }),
                            self.loop_cue,
                            cx.listener(|this, _, window, cx| this.toggle_cue_loop(window, cx)),
                            cx,
                        )
                        .disabled(self.cue().is_none())
                        .when(self.cue().is_none(), |button| button.opacity(0.55)),
                    ),
            )
            .child(
                div()
                    .w(clock_width)
                    .flex_none()
                    .truncate()
                    .font_family(MONO)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.playhead))
                    .child(timecode(time, '.', 3)),
            )
            .child(
                div()
                    .w(frame_width)
                    .flex_none()
                    .truncate()
                    .font_family(MONO)
                    .text_color(rgb(p.muted))
                    .text_size(px(11.0))
                    .child(format!("F {}", self.project.frame(time))),
            )
            .child(self.track_selectors(compact, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_size(px(11.0))
                    .text_color(rgb(p.muted))
                    .children(width),
            )
    }

    fn show_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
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
        self.request_ass_preview(window, cx);
        let p = palette(cx);
        let client_title_bar = cfg!(target_os = "linux")
            && matches!(window.window_decorations(), Decorations::Client { .. });
        let corners = window_corners(window, cx);
        let paddings = window_paddings(window);
        let viewport = window.viewport_size();
        let border_uses_restore_size = client_title_bar
            && (window.is_maximized() || window.is_fullscreen())
            && window.window_bounds().get_bounds().size != viewport;
        let width = f32::from(viewport.width - paddings.left - paddings.right);
        let compact = width < 1050.0;
        let workspace_height =
            f32::from(viewport.height - paddings.top - paddings.bottom - TITLE_BAR_HEIGHT)
                - STATUS_HEIGHT;
        let properties_width = (width * 0.30).clamp(
            MIN_PROPERTIES_WIDTH,
            (width - MIN_EDITOR_WIDTH).clamp(MIN_PROPERTIES_WIDTH, inspector::MAX_WIDTH),
        );
        let (splitter, preferred_player_height, min_workspace_panel) = if self.tab == Tab::Cues {
            (
                "workspace-cue-list",
                workspace_height * 0.49,
                TIMELINE_HEADER_HEIGHT + 220.0,
            )
        } else {
            (
                "workspace-timeline",
                workspace_height * 0.81 - TIMELINE_HEADER_HEIGHT,
                MIN_TIMELINE_HEIGHT,
            )
        };
        let player_height = preferred_player_height.clamp(
            MIN_PLAYER_HEIGHT,
            (workspace_height - min_workspace_panel).max(MIN_PLAYER_HEIGHT),
        );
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
            .media
            .as_ref()
            .filter(|media| media.audio_reconnecting())
            .map(|_| "Reconnecting audio output…".into());
        let media = self
            .project
            .media
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        round_surface(div().size_full().relative(), corners)
            .flex()
            .flex_col()
            .when(border_uses_restore_size, |content| {
                content.block_mouse_except_scroll()
            })
            .bg(rgb(p.base))
            .text_color(rgb(p.text))
            .text_size(px(13.0))
            .font_family(FONT)
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|this, _: &Undo, window, cx| this.restore_history(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &Redo, window, cx| this.restore_history(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &FindCues, window, cx| {
                if this.unsaved.is_none()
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
            .on_modifiers_changed(
                cx.listener(|this, event: &ModifiersChangedEvent, window, cx| {
                    if this.vector_gesture.is_some() {
                        this.move_vector(window.mouse_position(), event.modifiers, cx);
                    } else if this
                        .preview_drag
                        .as_ref()
                        .is_some_and(preview::Drag::is_translation)
                    {
                        this.move_preview(window.mouse_position(), window, cx);
                    }
                }),
            )
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                this.wheel_scroll.cancel();
                this.finish_property_scrub(cx);
                this.cue_range = None;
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
                if this.timeline_drag.is_some() {
                    this.finish_timeline_drag(event.button, window, cx);
                    if this.timeline_drag.is_none() {
                        this.finish_history();
                    }
                }
                if this.inline_edit.is_some()
                    && this.color_sample.is_none()
                    && !this.has_selected_text()
                    && !this.inline_bounds.get().contains(&event.position)
                {
                    this.finish_inline(false, window, cx);
                    this.focus.focus(window);
                }
            }))
            .capture_any_mouse_up(cx.listener(Self::release_pointer))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release_pointer))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::release_pointer))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.move_preview(event.position, window, cx);
                this.move_timeline(event, window, cx);
                this.move_audio_drag(event, window, cx);
                this.move_cue_range(event, cx);
            }))
            .child(self.window_bar(client_title_bar, corners, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(self.timeline_wheel_shortcuts(cx))
                    .child(
                        h_resizable("workspace-columns")
                            .child(
                                resizable_panel()
                                    .size(px(width - properties_width))
                                    .size_range(px(MIN_EDITOR_WIDTH)..Pixels::MAX)
                                    .child(
                                        v_resizable(splitter)
                                            .child(
                                                resizable_panel()
                                                    .size(px(player_height))
                                                    .size_range(px(MIN_PLAYER_HEIGHT)..Pixels::MAX)
                                                    .child(self.preview(window, cx)),
                                            )
                                            .child(
                                                resizable_panel()
                                                    .size(px(workspace_height - player_height))
                                                    .size_range(
                                                        px(min_workspace_panel)..Pixels::MAX,
                                                    )
                                                    .child(
                                                        div()
                                                            .size_full()
                                                            .flex()
                                                            .flex_col()
                                                            .child(self.transport(compact, cx))
                                                            .child(self.time_ruler(cx))
                                                            .child(self.waveform_view(cx))
                                                            .child(
                                                                div()
                                                                    .h(px(1.0))
                                                                    .flex_none()
                                                                    .bg(rgb(p.line)),
                                                            )
                                                            .child(match self.tab {
                                                                Tab::Timeline => self
                                                                    .timeline(cx)
                                                                    .into_any_element(),
                                                                Tab::Cues => self
                                                                    .cue_list(window, cx)
                                                                    .into_any_element(),
                                                            })
                                                            .child(self.workspace_tabs(cx)),
                                                    ),
                                            ),
                                    ),
                            )
                            .child(
                                resizable_panel()
                                    .size(px(properties_width))
                                    .size_range(px(MIN_PROPERTIES_WIDTH)..px(inspector::MAX_WIDTH))
                                    .child(self.inspector_view(cx)),
                            ),
                    )
                    .child(pane_cursor::limits(self.preview_area.clone())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .px(px(13.0))
                    .h(px(STATUS_HEIGHT))
                    .flex_none()
                    .rounded_bl(corners.bottom_left)
                    .rounded_br(corners.bottom_right)
                    .bg(rgb(p.panel))
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .text_size(px(11.0))
                    .text_color(rgb(p.muted))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(rgb(if status.as_ref().is_some_and(|(_, error)| *error) {
                                p.danger
                            } else {
                                p.muted
                            }))
                            .child(
                                chooser_caption
                                    .or(job_caption)
                                    .or_else(|| status.map(|(message, _)| message))
                                    .or(audio_caption)
                                    .or(media)
                                    .unwrap_or_else(|| "No media loaded".into()),
                            ),
                    )
                    .child(match self.project.cues.len() {
                        1 => "1 cue".into(),
                        count => format!("{count} cues"),
                    }),
            )
            .when_some(self.track_settings.as_ref(), |editor, settings| {
                editor.child(self.track_settings_dialog(settings, corners, cx))
            })
            .when_some(self.track_sync.as_ref(), |editor, sync| {
                editor.child(self.track_sync_dialog(sync, corners, cx))
            })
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
                editor.child(
                    deferred(
                        anchored().child(
                            div().size_full().occlude().child(
                                anchored()
                                    .position(popup.position)
                                    .snap_to_window_with_margin(px(8.0))
                                    .child(popup.view.clone()),
                            ),
                        ),
                    )
                    .with_priority(1),
                )
            })
            .when(self.recovery.open, |editor| {
                editor.child(self.recovery_dialog(corners, cx))
            })
            .when_some(self.unsaved.as_ref(), |editor, confirmation| {
                editor.child(self.unsaved_dialog(confirmation, corners, cx))
            })
            .when(self.ass_source.is_some(), |editor| {
                editor.child(self.ass_source_dialog(corners, cx))
            })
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

enum IconLabel {
    None,
    Text(&'static str),
    Hint(&'static str),
}

fn icon_button(
    id: &'static str,
    glyph: &str,
    label: IconLabel,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let p = palette(cx);
    let foreground = if active { p.accent_text() } else { p.text };
    let button = button_base(id, active, p, foreground, cx)
        .icon(icon(glyph).text_color(rgb(foreground)))
        .on_click(click);
    match label {
        IconLabel::None => button,
        IconLabel::Text(text) => button.child(button_label(text, foreground)),
        IconLabel::Hint(hint) => button.tooltip(hint),
    }
}

fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let p = palette(cx);
    let foreground = if active { p.accent_text() } else { p.text };
    button_base(id, active, p, foreground, cx)
        .child(button_label(label, foreground))
        .on_click(click)
}

// Pin content color across the component's hover styles.
fn button_label(label: impl Into<SharedString>, foreground: u32) -> Div {
    div()
        .flex_none()
        .text_color(rgb(foreground))
        .child(label.into())
}

fn button_base(
    id: impl Into<ElementId>,
    active: bool,
    p: theme::Palette,
    foreground: u32,
    cx: &App,
) -> Button {
    Button::new(id).small().custom(
        ButtonCustomVariant::new(cx)
            .color(if active {
                rgb(p.selected()).into()
            } else {
                transparent_black()
            })
            .foreground(rgb(foreground).into())
            .hover(rgb(if active { p.selected_hover() } else { p.field }).into())
            .active(rgb(p.selected_hover()).into()),
    )
}
