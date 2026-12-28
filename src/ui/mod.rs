mod ass_render;
mod ass_source;
mod audio_timeline;
mod color_input;
mod controls;
mod cue_editing;
mod cue_list;
mod cue_tools;
mod document;
mod drawing;
mod editor_input;
mod episodes;
mod file_picker;
mod formatting;
mod inline_text;
mod inspector;
mod inspector_font;
mod key_tools;
mod keyframes;
mod layers;
mod mcp;
mod media_workflows;
mod number_input;
mod pane_cursor;
mod playback;
mod preview;
mod recovery;
mod scrolling;
mod selector;
mod session;
mod settings;
pub(crate) use settings::config_dir;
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
mod workspace;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{prelude::*, *};
use gpui_component::Root;

use crate::debug_log;
use crate::formats::Format;
use crate::model::Property;

use controls::{IconLabel, button, button_base, button_label, icon_button};
use cue_editing::CuePopup;
use document::{Open, Save};
use inspector::Inspector;
use theme::palette;
use timeline::{TimelineDrag, View};
use window_chrome::icon;
use workspace::Tab;

const APP_ID: &str = "com.artegoser.Etherisub";
const FONT: &str = "Inter";
const MONO: &str = "monospace";

actions!(etherisub, [Undo, Redo, FindCues]);
const KEY_CONTEXT: &str = "Etherisub";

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
                            cx.set_global(mcp::Session::default());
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

struct Editor {
    focus: FocusHandle,
    document: document::Document,
    episodes: episodes::Episodes,
    playback: playback::Playback,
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
    export_review: Option<document::review::Review>,
    unsaved: Option<unsaved::Confirmation>,
    unsaved_focus: FocusHandle,
    recovery: recovery::Recovery,
    session: session::Session,
    reopen_after_recovery: bool,
    selected: Option<u64>,
    selected_layer: Option<i32>,
    layer_edit: Option<layers::LayerEdit>,
    property: Property,
    key: Option<usize>,
    copied_keys: Vec<key_tools::CopiedKey>,
    copied_canvas: [u32; 2],
    copied_inline: bool,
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
    main_menu: Option<window_chrome::MainMenu>,
    cue_popup: Option<CuePopup>,
    graph_range: Option<timeline::Range>,
    graph_channel: timeline::Channel,
    preview_drag: Option<preview::Drag>,
    color_sample: Option<formatting::ColorSample>,
    vector_gesture: Option<vector_preview::Gesture>,
    camera: preview::Camera,
    preview_pan: Option<preview::Pan>,
    ass_preview: Rc<RefCell<ass_render::Renderer>>,
    ass_source: Option<ass_source::SourceEditor>,
    inspector: Inspector,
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
                        if let Some(cue) = editor.document.project.cue_mut(id)
                            && cue.text != value
                        {
                            cue.replace_text(value);
                            editor.note_change(cx);
                            editor.sync_inspector(editor.playback.time, true, window, cx);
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
            document: Default::default(),
            episodes: Default::default(),
            playback: Default::default(),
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
            export_review: None,
            unsaved: None,
            unsaved_focus: cx.focus_handle(),
            recovery,
            session,
            reopen_after_recovery: false,
            selected: None,
            selected_layer: None,
            layer_edit: None,
            property: Property::X,
            key: None,
            copied_keys: Vec::new(),
            copied_canvas: crate::model::DEFAULT_CANVAS,
            copied_inline: false,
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
            main_menu: None,
            cue_popup: None,
            graph_range: None,
            graph_channel: Default::default(),
            preview_drag: None,
            color_sample: None,
            vector_gesture: None,
            camera: Default::default(),
            preview_pan: None,
            ass_preview: Rc::new(RefCell::new(ass_render::Renderer::new())),
            ass_source: None,
            inspector: Inspector::new(window, cx),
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
        editor.watch_mcp(window, cx);
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |editor, cx| editor.close_with_recovery(window, cx))
                .unwrap_or(true)
        });
        cx.on_focus_lost(window, |editor, window, cx| {
            if editor.unsaved.is_some() || editor.recovery.open || editor.export_review.is_some() {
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

    fn report(&mut self, error: impl std::fmt::Display, cx: &mut Context<Self>) {
        self.status = Some((error.to_string(), true));
        cx.notify();
    }

    fn status(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.status = Some((message.into(), false));
        cx.notify();
    }
}
