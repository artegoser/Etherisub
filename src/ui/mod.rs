mod ass_render;
mod audio_timeline;
mod drawing;
mod inspector;
mod preview;
mod timeline;
mod window_chrome;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{
    Root, Sizable, TITLE_BAR_HEIGHT, Theme, ThemeMode, TitleBar, window_paddings,
};

use crate::formats::{self, Format};
use crate::media::{self, Media};
use crate::model::{Cue, Project, Property, Value, timecode};
use inspector::Inspector;
use timeline::{TimelineDrag, View};

const BASE: u32 = 0x16191d;
const PANEL: u32 = 0x1d2126;
const FIELD: u32 = 0x262c33;
const LINE: u32 = 0x343d46;
const TEXT: u32 = 0xecf1f5;
const MUTED: u32 = 0xa5b0bb;
const ACCENT: u32 = 0x8cc9ff;
const ACCENT_BG: u32 = 0x263e54;
const PLAYHEAD: u32 = 0xffcb85;
const WAVE: u32 = 0x91cbd8;
const FONT: &str = "Inter";
const MONO: &str = "monospace";

pub fn run(path: Option<PathBuf>) {
    Application::new()
        .with_assets(window_chrome::WindowIcons)
        .run(move |cx| {
            gpui_component::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            let theme = Theme::global_mut(cx);
            theme.font_family = FONT.into();
            theme.colors.background = rgb(PANEL).into();
            theme.colors.foreground = rgb(TEXT).into();
            theme.colors.border = rgb(LINE).into();
            theme.colors.input = rgb(LINE).into();
            theme.colors.primary = rgb(ACCENT).into();
            theme.colors.ring = rgb(ACCENT).into();
            theme.colors.selection = rgb(ACCENT_BG).into();
            theme.colors.title_bar = rgb(PANEL).into();
            theme.colors.title_bar_border = rgb(LINE).into();
            theme.colors.window_border = rgb(LINE).into();
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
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
                app_id: Some("com.artegoser.Etherisub".into()),
                // GNOME Wayland relies on clients to provide window decorations.
                window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
                ..Default::default()
            };
            let result = cx.open_window(options, move |window, cx| {
                window.set_rem_size(px(13.0));
                let editor = cx.new(|cx| Editor::new(path, window, cx));
                cx.new(|cx| Root::new(editor, window, cx))
            });
            if let Err(error) = result {
                eprintln!("Open Etherisub: {error:#}");
                cx.quit();
            } else {
                cx.activate(true);
            }
        });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Timeline,
    Cues,
}

#[derive(Clone, Copy)]
enum Open {
    Project,
    Media,
}

#[derive(Clone, Copy)]
enum Save {
    Project,
    Export(Format),
}

struct Editor {
    focus: FocusHandle,
    project: Project,
    path: Option<PathBuf>,
    dirty: bool,
    selected: Option<u64>,
    property: Property,
    key: Option<usize>,
    auto_key: bool,
    tab: Tab,
    view: View,
    view_transition: Option<(Instant, View, View)>,
    timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    audio_timeline: audio_timeline::AudioTimeline,
    preview_bounds: Rc<Cell<Bounds<Pixels>>>,
    preview_area: Rc<Cell<Bounds<Pixels>>>,
    inline_bounds: Rc<Cell<Bounds<Pixels>>>,
    inline_input: Entity<InputState>,
    _inline_subscription: Subscription,
    inline_edit: Option<preview::InlineEdit>,
    text_tool: bool,
    timeline_drag: Option<TimelineDrag>,
    graph_range: Option<timeline::Range>,
    preview_drag: Option<preview::Drag>,
    ass_preview: Rc<RefCell<Option<ass_render::Renderer>>>,
    inspector: Inspector,
    time: f64,
    clock: Option<(Instant, f64)>,
    media: Option<Media>,
    info: Option<media::Info>,
    waveform: media::Waveform,
    picture: Option<Arc<RenderImage>>,
    media_epoch: u64,
    loading: bool,
    waiting_picture: bool,
    fit_on_open: bool,
    status: Option<(String, bool)>,
    task: Option<Task<()>>,
}

impl Editor {
    fn new(path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        let inline_input = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .rows(2)
                .placeholder("Subtitle text")
        });
        let inline_subscription = cx.subscribe_in(
            &inline_input,
            window,
            |editor, input, event, window, cx| match event {
                InputEvent::Change => {
                    if let Some(edit) = &editor.inline_edit {
                        let id = edit.id;
                        let value = input.read(cx).value();
                        if let Some(cue) = editor.project.cues.iter_mut().find(|cue| cue.id == id)
                            && cue.text.as_str() != value.as_str()
                        {
                            cue.text = value.to_string();
                            editor.note_change(cx);
                            editor
                                .inspector
                                .sync(editor.cue(), editor.time, true, window, cx);
                        }
                    }
                }
                InputEvent::Blur => editor.finish_inline(false, window, cx),
                _ => {}
            },
        );
        let mut editor = Self {
            focus,
            project: Project::default(),
            path: None,
            dirty: false,
            selected: None,
            property: Property::X,
            key: None,
            auto_key: false,
            tab: Tab::Timeline,
            view: View::default(),
            view_transition: None,
            timeline_bounds: Rc::default(),
            audio_timeline: Default::default(),
            preview_bounds: Rc::default(),
            preview_area: Rc::default(),
            inline_bounds: Rc::default(),
            inline_input,
            _inline_subscription: inline_subscription,
            inline_edit: None,
            text_tool: false,
            timeline_drag: None,
            graph_range: None,
            preview_drag: None,
            ass_preview: Rc::new(RefCell::new(ass_render::Renderer::new().ok())),
            inspector: Inspector::new(window, cx),
            time: 0.0,
            clock: None,
            media: None,
            info: None,
            waveform: Default::default(),
            picture: None,
            media_epoch: 0,
            loading: false,
            waiting_picture: false,
            fit_on_open: false,
            status: None,
            task: None,
        };
        if let Some(path) = path {
            let result = if Format::from_path(&path).is_ok() {
                editor.load_project(path, window, cx)
            } else {
                editor.load_media(path, true, window, cx);
                Ok(())
            };
            if let Err(error) = result {
                editor.report(error, cx);
            }
        }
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
        self.dirty = true;
        cx.notify();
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

    fn set_time(&mut self, time: f64, explicit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let time = time.clamp(0.0, self.range_end());
        self.time = time;
        if explicit && self.clock.is_some() {
            self.clock = Some((Instant::now(), time));
        }
        if let Some(media) = &self.media {
            let epoch = media.request(time, self.clock.is_some(), explicit);
            if self.media_epoch != epoch && self.info.as_ref().is_none_or(|info| info.video) {
                self.waiting_picture = true;
            }
            self.media_epoch = epoch;
            self.ensure_task(window, cx);
        }
        self.inspector
            .sync(self.cue(), self.time, false, window, cx);
        cx.notify();
    }

    fn seek(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.set_time(time, true, window, cx);
    }

    fn reveal_time(&mut self) {
        if self.time < self.view.start || self.time > self.view.end() {
            self.view_transition = None;
            self.view.start = (self.time - self.view.span * 0.15).max(0.0);
        }
    }

    fn select(&mut self, id: u64, seek: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected != Some(id) {
            self.finish_inline(false, window, cx);
            self.selected = Some(id);
            self.key = None;
            self.graph_range = None;
        }
        if seek && let Some(time) = self.cue().map(|cue| cue.start) {
            self.seek(time, window, cx);
            self.reveal_time();
            self.audio_timeline.reveal(time);
        }
        self.inspector.sync(self.cue(), self.time, true, window, cx);
        cx.notify();
    }

    fn add_cue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.project.snap(self.time);
        let end = start + 2.0;
        let id = self.project.add(start, end, "");
        self.select(id, true, window, cx);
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
            }
            self.note_change(cx);
        }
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
        let time = self.time;
        let auto_key = self.auto_key;
        let value = property.clamp(value);
        if let Some(cue) = self.cue_mut()
            && ((cue.sample(property, time) - value).abs() > f64::EPSILON || auto_key)
        {
            cue.set_value(property, time, value, auto_key);
            self.note_change(cx);
        }
    }

    fn toggle_key(&mut self, property: Property, cx: &mut Context<Self>) {
        let time = self.time;
        if let Some(cue) = self.cue_mut() {
            let local = cue.local(time);
            let value = if property.is_color() {
                cue.value(property, time)
            } else {
                Value::Scalar(cue.sample(property, time))
            };
            let track = cue.track_mut(property);
            self.key = if let Some(index) = track.key_at(local) {
                track.remove_key(index);
                None
            } else {
                Some(track.set_key(local, track.translate(value, true)))
            };
            if self.property != property {
                self.graph_range = None;
            }
            self.property = property;
            self.note_change(cx);
        }
    }

    fn adjacent_key(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.cue().and_then(|cue| {
            let track = cue.tracks.get(&self.property)?;
            let keys = track
                .keys
                .iter()
                .enumerate()
                .filter(|(_, key)| key.at <= cue.end - cue.start);
            if forward {
                keys.filter(|(_, key)| cue.start + key.at > self.time + 0.00001)
                    .map(|(i, key)| (i, cue.start + key.at))
                    .next()
            } else {
                keys.filter(|(_, key)| cue.start + key.at < self.time - 0.00001)
                    .map(|(i, key)| (i, cue.start + key.at))
                    .next_back()
            }
        });
        if let Some((index, time)) = next {
            self.key = Some(index);
            self.seek(time, window, cx);
            self.reveal_time();
        }
    }

    fn toggle_play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        if self.clock.take().is_none() {
            let end = self.duration();
            if end <= 0.0 {
                return;
            }
            if self.time >= end {
                self.time = 0.0;
            }
            self.clock = Some((Instant::now(), self.time));
        }
        self.set_time(self.time, true, window, cx);
        self.ensure_task(window, cx);
    }

    fn ensure_task(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.task.is_some() {
            return;
        }
        self.task = Some(cx.spawn_in(window, async move |editor, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep = editor
                    .update_in(cx, |editor, window, cx| editor.tick(window, cx))
                    .unwrap_or(false);
                if !keep {
                    break;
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
                self.view_transition = None;
            }
            cx.notify();
        }
        if let Some((start, from)) = self.clock {
            let time = (from + start.elapsed().as_secs_f64()).min(self.duration());
            if time >= self.duration() {
                self.clock = None;
            }
            self.set_time(time, false, window, cx);
            self.reveal_time();
            self.audio_timeline.reveal(time);
        }
        let events: Vec<_> = self.media.iter().flat_map(Media::poll).collect();
        let mut frame = None;
        for event in events {
            match event {
                media::Event::Opened(info) => {
                    self.loading = false;
                    self.waiting_picture &= info.video;
                    if self.fit_on_open && info.video {
                        self.project.width = info.width;
                        self.project.height = info.height;
                        self.project.fps = info.fps;
                    }
                    self.info = Some(info);
                    if self.fit_on_open {
                        self.view.fit(self.duration());
                    }
                }
                media::Event::Frame(epoch, picture) if epoch == self.media_epoch => {
                    frame = Some(picture)
                }
                media::Event::Frame(..) => {}
                media::Event::Waveform(waveform) => self.waveform = waveform,
                media::Event::Warning(warning) => {
                    if warning.starts_with("Waveform") {
                        self.waveform.complete = true;
                    }
                    self.report(warning, cx);
                }
                media::Event::Failed(error) => {
                    self.loading = false;
                    self.waiting_picture = false;
                    self.waveform.complete = true;
                    self.report(error, cx);
                }
            }
            cx.notify();
        }
        if let Some(picture) = frame {
            self.waiting_picture = false;
            if let Some(buffer) =
                image::RgbaImage::from_raw(picture.width, picture.height, picture.bgra)
            {
                self.clear_picture(window);
                self.picture = Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])));
                cx.notify();
            }
        }
        self.clock.is_some()
            || self.view_transition.is_some()
            || self.loading
            || self.waiting_picture
            || self
                .info
                .as_ref()
                .is_some_and(|info| info.audio && !self.waveform.complete)
    }

    fn clear_picture(&mut self, window: &mut Window) {
        if let Some(picture) = self.picture.take() {
            let _ = window.drop_image(picture);
        }
    }

    fn load_media(
        &mut self,
        path: PathBuf,
        edited: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_inline(false, window, cx);
        let path = path.canonicalize().unwrap_or(path);
        self.project.media = Some(path.clone());
        self.status = None;
        self.clock = None;
        self.info = None;
        self.waveform = Default::default();
        self.audio_timeline.reset(window);
        self.clear_picture(window);
        self.media = Some(Media::open(path));
        self.loading = true;
        self.waiting_picture = true;
        self.fit_on_open = edited && self.project.cues.is_empty() || self.path.is_none();
        self.seek(if edited { 0.0 } else { self.time }, window, cx);
        if edited {
            self.note_change(cx);
        }
    }

    fn load_project(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.finish_inline(false, window, cx);
        let format = Format::from_path(&path)?;
        let (project, warnings) = formats::read(&path)?;
        let parent = path.parent().unwrap_or_else(|| Path::new(".")).to_owned();
        let importing = format != Format::Project;
        self.project = if importing {
            let mut project = project;
            project.media = self.project.media.clone();
            if let Some(info) = &self.info {
                project.fps = info.fps;
            }
            project
        } else {
            project
        };
        self.path = (!importing).then_some(path);
        self.dirty = importing;
        self.selected = None;
        self.key = None;
        if !importing {
            self.clock = None;
            self.media = None;
            self.info = None;
            self.waveform = Default::default();
            self.clear_picture(window);
            self.loading = false;
            self.waiting_picture = false;
        }
        self.time = 0.0;
        if !importing && let Some(media) = self.project.media.clone() {
            self.load_media(parent.join(media), false, window, cx);
        }
        self.view.fit(self.duration());
        if let Some(id) = self.project.sorted().first().map(|cue| cue.id) {
            self.select(id, true, window, cx);
        } else {
            self.seek(0.0, window, cx);
        }
        self.status(warnings.join(" · "), cx);
        Ok(())
    }

    fn open_dialog(&mut self, kind: Open, window: &mut Window, cx: &mut Context<Self>) {
        let discard = if matches!(kind, Open::Project) && self.dirty {
            Some(window.prompt(
                PromptLevel::Warning,
                "Discard unsaved subtitle changes?",
                Some("Save the project first to keep your edits."),
                &["Keep editing", "Discard"],
                cx,
            ))
        } else {
            None
        };
        cx.spawn_in(window, async move |editor, cx| {
            if let Some(discard) = discard
                && discard.await.ok() != Some(1)
            {
                return;
            }
            let Ok(receiver) = editor.update_in(cx, |_, _, cx| {
                cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(
                        match kind {
                            Open::Media => "Open video or audio",
                            Open::Project => "Open project or subtitles",
                        }
                        .into(),
                    ),
                })
            }) else {
                return;
            };
            let result = receiver
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = editor.update_in(cx, |editor, window, cx| match result {
                Ok(Some(paths)) => {
                    if let Some(path) = paths.into_iter().next() {
                        match kind {
                            Open::Project => {
                                if let Err(error) = editor.load_project(path, window, cx) {
                                    editor.report(format!("{error:#}"), cx);
                                }
                            }
                            Open::Media => editor.load_media(path, true, window, cx),
                        }
                    }
                }
                Ok(None) => {}
                Err(error) => editor.report(format!("Open file dialog: {error}"), cx),
            });
        })
        .detach();
    }

    fn save(&mut self, kind: Save, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(kind, Save::Project)
            && let Some(path) = self.path.clone()
        {
            self.write_project(path, kind, cx);
            return;
        }
        let directory = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let extension = match kind {
            Save::Project | Save::Export(Format::Project) => "ether",
            Save::Export(Format::Srt) => "srt",
            Save::Export(Format::Vtt) => "vtt",
            Save::Export(Format::Ass) => "ass",
        };
        let name = self
            .path
            .as_deref()
            .and_then(Path::file_stem)
            .and_then(|name| name.to_str())
            .unwrap_or("Untitled");
        let receiver = cx.prompt_for_new_path(&directory, Some(&format!("{name}.{extension}")));
        cx.spawn_in(window, async move |editor, cx| {
            let result = receiver
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = editor.update_in(cx, |editor, _, cx| match result {
                Ok(Some(mut path)) => {
                    if path.extension().is_none() {
                        path.set_extension(extension);
                    }
                    editor.write_project(path, kind, cx);
                }
                Ok(None) => {}
                Err(error) => editor.report(format!("Save file dialog: {error}"), cx),
            });
        })
        .detach();
    }

    fn write_project(&mut self, path: PathBuf, kind: Save, cx: &mut Context<Self>) {
        let format = match kind {
            Save::Project => Format::Project,
            Save::Export(format) => format,
        };
        let result = Format::from_path(&path).and_then(|actual| {
            if actual != format {
                return Err(anyhow!("Choose the file extension for the selected format"));
            }
            formats::write(&self.project, &path)
        });
        match result {
            Ok(warnings) => {
                if matches!(kind, Save::Project) {
                    self.path = Some(path.clone());
                    self.dirty = false;
                }
                let file = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                let mut message = format!(
                    "{} {file}",
                    if matches!(kind, Save::Project) {
                        "Saved"
                    } else {
                        "Exported"
                    }
                );
                if !warnings.is_empty() {
                    message.push_str(&format!(" · {}", warnings.join(" · ")));
                }
                self.status(message, cx);
            }
            Err(error) => self.report(format!("{error:#}"), cx),
        }
    }

    fn shortcuts(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.key == "escape" && (self.inline_edit.is_some() || self.text_tool) {
            self.finish_inline(true, window, cx);
            self.text_tool = false;
            self.focus.focus(window);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.inline_edit.is_some()
            && key.key == "enter"
            && (key.modifiers.control || key.modifiers.platform)
        {
            self.finish_inline(false, window, cx);
            self.focus.focus(window);
            cx.stop_propagation();
            return;
        }
        if key.modifiers.control || key.modifiers.platform {
            match key.key.as_str() {
                "s" => self.save(Save::Project, window, cx),
                "o" if key.modifiers.shift => self.open_dialog(Open::Media, window, cx),
                "o" => self.open_dialog(Open::Project, window, cx),
                _ => return,
            }
        } else {
            if self.inline_edit.is_some() || self.inspector.has_focus(window, cx) {
                return;
            }
            match key.key.as_str() {
                "space" => self.toggle_play(window, cx),
                "t" => {
                    self.text_tool = !self.text_tool;
                    cx.notify();
                }
                "left" => self.seek(
                    self.project.snap(self.time - 1.0 / self.project.fps),
                    window,
                    cx,
                ),
                "right" => self.seek(
                    self.project.snap(self.time + 1.0 / self.project.fps),
                    window,
                    cx,
                ),
                "up" => self.adjacent_cue(false, window, cx),
                "down" => self.adjacent_cue(true, window, cx),
                "delete" => {
                    let key = self.key.take();
                    let property = self.property;
                    if let Some((track, index)) = self
                        .cue_mut()
                        .and_then(|cue| {
                            key.and_then(|index| {
                                cue.tracks.get_mut(&property).map(|track| (track, index))
                            })
                        })
                        .filter(|(track, index)| *index < track.keys.len())
                    {
                        track.remove_key(index);
                        self.note_change(cx);
                    } else {
                        self.delete_cue(window, cx);
                    }
                }
                _ => return,
            }
        }
        cx.stop_propagation();
        window.prevent_default();
    }

    fn header(&self, client_title_bar: bool, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_component::button::Button;
        use gpui_component::button::ButtonVariants;
        use gpui_component::menu::DropdownMenu;
        use gpui_component::menu::PopupMenuItem;
        let target = cx.entity().downgrade();
        let export = Button::new("export")
            .label("Export")
            .small()
            .ghost()
            .dropdown_menu(move |mut menu, _, _| {
                for (label, format) in [
                    ("SubRip (.srt)", Format::Srt),
                    ("WebVTT (.vtt)", Format::Vtt),
                    ("Advanced SubStation Alpha (.ass)", Format::Ass),
                ] {
                    let target = target.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = target.update(cx, |editor, cx| {
                            editor.save(Save::Export(format), window, cx)
                        });
                    }));
                }
                menu
            });
        let name = self
            .path
            .as_deref()
            .and_then(Path::file_stem)
            .and_then(|name| name.to_str())
            .unwrap_or("Untitled");
        let mut title = name.to_owned();
        if self.dirty {
            title.push_str(" •");
        }
        div()
            .flex()
            .items_center()
            .h(px(46.0))
            .px(px(14.0))
            .gap(px(7.0))
            .flex_none()
            .bg(rgb(BASE))
            .border_b_1()
            .border_color(rgb(LINE))
            .when(!client_title_bar, |header| {
                header
                    .child(
                        div()
                            .text_color(rgb(ACCENT))
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(16.0))
                            .child("Etherisub"),
                    )
                    .child(div().h(px(18.0)).w(px(1.0)).bg(rgb(LINE)).mx(px(6.0)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(button(
                "media",
                "Open media",
                false,
                cx.listener(|this, _, window, cx| this.open_dialog(Open::Media, window, cx)),
            ))
            .child(button(
                "open",
                "Open subtitles",
                false,
                cx.listener(|this, _, window, cx| this.open_dialog(Open::Project, window, cx)),
            ))
            .child(button(
                "save",
                "Save project",
                false,
                cx.listener(|this, _, window, cx| this.save(Save::Project, window, cx)),
            ))
            .child(export)
    }

    fn transport(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let playing = self.clock.is_some();
        let width = self
            .info
            .as_ref()
            .filter(|_| !compact)
            .map(|info| format!("{} × {}  ·  {:.3} fps", info.width, info.height, info.fps));
        div()
            .flex()
            .items_center()
            .h(px(42.0))
            .px(px(12.0))
            .gap(px(6.0))
            .flex_none()
            .bg(rgb(PANEL))
            .border_y_1()
            .border_color(rgb(LINE))
            .child(button(
                "previous",
                "Prev cue",
                false,
                cx.listener(|this, _, window, cx| this.adjacent_cue(false, window, cx)),
            ))
            .child(button(
                "play",
                if playing { "Pause" } else { "Play" },
                true,
                cx.listener(|this, _, window, cx| this.toggle_play(window, cx)),
            ))
            .child(button(
                "next",
                "Next cue",
                false,
                cx.listener(|this, _, window, cx| this.adjacent_cue(true, window, cx)),
            ))
            .child(div().h(px(19.0)).w(px(1.0)).mx(px(3.0)).bg(rgb(LINE)))
            .child(
                div()
                    .font_family(MONO)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(PLAYHEAD))
                    .child(timecode(self.time, '.', 3)),
            )
            .child(
                div()
                    .font_family(MONO)
                    .text_color(rgb(MUTED))
                    .text_size(px(11.0))
                    .child(format!("F {}", self.project.frame(self.time))),
            )
            .child(div().flex_1())
            .when_some(width, |element, label| {
                element.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(MUTED))
                        .child(label),
                )
            })
            .child(button(
                "text-tool",
                "Text",
                self.text_tool,
                cx.listener(|this, _, window, cx| {
                    this.finish_inline(false, window, cx);
                    this.focus.focus(window);
                    this.text_tool = !this.text_tool;
                    cx.notify();
                }),
            ))
            .child(button(
                "transport-key",
                "Key",
                false,
                cx.listener(|this, _, _, cx| this.toggle_key(this.property, cx)),
            ))
            .child(button(
                "record",
                "Auto-key",
                self.auto_key,
                cx.listener(|this, _, _, cx| {
                    this.auto_key = !this.auto_key;
                    cx.notify();
                }),
            ))
    }

    fn workspace_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .h(px(40.0))
            .flex_none()
            .items_center()
            .px(px(10.0))
            .gap(px(6.0))
            .bg(rgb(PANEL))
            .border_y_1()
            .border_color(rgb(LINE))
            .child(button(
                "tab-timeline",
                "Timeline",
                self.tab == Tab::Timeline,
                cx.listener(|this, _, _, cx| {
                    this.tab = Tab::Timeline;
                    cx.notify();
                }),
            ))
            .child(button(
                "tab-cues",
                "Cue list",
                self.tab == Tab::Cues,
                cx.listener(|this, _, _, cx| {
                    this.tab = Tab::Cues;
                    cx.notify();
                }),
            ))
            .child(div().flex_1())
            .when(self.tab == Tab::Timeline, |element| {
                element
                    .child(button(
                        "zoom-out",
                        "Zoom out",
                        false,
                        cx.listener(|this, _, window, cx| this.zoom_view(1.5, window, cx)),
                    ))
                    .child(button(
                        "zoom-in",
                        "Zoom in",
                        false,
                        cx.listener(|this, _, window, cx| this.zoom_view(1.0 / 1.5, window, cx)),
                    ))
                    .child(button(
                        "fit",
                        "Fit",
                        false,
                        cx.listener(|this, _, window, cx| {
                            let mut view = View::default();
                            view.fit(this.duration());
                            this.animate_view(view, window, cx);
                        }),
                    ))
            })
            .child(button(
                "add",
                "Add cue",
                true,
                cx.listener(|this, _, window, cx| this.add_cue(window, cx)),
            ))
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let client_title_bar = cfg!(target_os = "linux")
            && matches!(window.window_decorations(), Decorations::Client { .. });
        let paddings = window_paddings(window);
        let viewport = window.viewport_size();
        let compact = viewport.width - paddings.left - paddings.right < px(1050.0);
        let mut height = viewport.height - paddings.top - paddings.bottom;
        if client_title_bar {
            height -= TITLE_BAR_HEIGHT;
        }
        let height: f32 = height.into();
        let preview_height = ((height - 70.0) * 5.0 / 9.0 - 42.0)
            .min(height - 426.0)
            .max(165.0);
        let status = self
            .status
            .as_ref()
            .filter(|(message, _)| !message.is_empty());
        let media = self
            .project
            .media
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BASE))
            .text_color(rgb(TEXT))
            .text_size(px(13.0))
            .font_family(FONT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::shortcuts))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.preview_drag = None;
                    this.timeline_drag = None;
                    this.finish_audio_drag(window, cx);
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.preview_drag = None;
                    this.timeline_drag = None;
                    this.finish_audio_drag(window, cx);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.move_preview(event.position, window, cx);
                this.move_timeline(event.position, window, cx);
                this.move_audio_drag(event.position, window, cx);
            }))
            .when(client_title_bar, |editor| {
                editor.child(
                    TitleBar::new().child(
                        div()
                            .text_color(rgb(TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Etherisub"),
                    ),
                )
            })
            .child(self.header(client_title_bar, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .w(relative(2.0 / 3.0))
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .h(px(preview_height))
                                    .flex_none()
                                    .child(self.preview(window, cx)),
                            )
                            .child(self.transport(compact, cx))
                            .child(self.waveform_view(cx))
                            .child(self.workspace_tabs(cx))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_h_0()
                                    .child(if self.tab == Tab::Timeline {
                                        self.timeline(cx).into_any_element()
                                    } else {
                                        self.cue_list(cx).into_any_element()
                                    })
                                    .with_animation(
                                        if self.tab == Tab::Timeline {
                                            "show-timeline"
                                        } else {
                                            "show-cue-list"
                                        },
                                        Animation::new(Duration::from_millis(140))
                                            .with_easing(|t| 1.0 - (1.0 - t).powi(3)),
                                        |element, progress| element.opacity(0.65 + progress * 0.35),
                                    ),
                            ),
                    )
                    .child(self.inspector_view(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .px(px(13.0))
                    .h(px(25.0))
                    .flex_none()
                    .bg(rgb(PANEL))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .text_size(px(11.0))
                    .text_color(rgb(MUTED))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(rgb(if status.is_some_and(|(_, error)| *error) {
                                0xffadad
                            } else {
                                MUTED
                            }))
                            .child(
                                status
                                    .map(|(message, _)| message.clone())
                                    .or(media)
                                    .unwrap_or_else(|| "No media loaded".into()),
                            ),
                    )
                    .child(format!("{} cues", self.project.cues.len())),
            )
    }
}

fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(26.0))
        .px(px(8.0))
        .rounded(px(4.0))
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(12.0))
        .cursor_pointer()
        .bg(rgb(if active { ACCENT_BG } else { PANEL }))
        .text_color(rgb(if active { ACCENT } else { TEXT }))
        .hover(move |style| style.bg(rgb(if active { 0x30506c } else { FIELD })))
        .active(|style| style.bg(rgb(0x35536d)))
        .on_click(click)
        .child(label.into())
}
