use std::path::PathBuf;

use gpui::{AnyElement, Context, Window};
#[cfg(target_os = "linux")]
use gpui::{AppContext, IntoElement};

use super::Editor;

pub(super) struct Request {
    pub title: &'static str,
    pub directory: PathBuf,
    pub subtitles_only: bool,
    pub output: Option<Output>,
}

pub(super) struct Output {
    pub name: String,
    pub extension: &'static str,
}

impl Editor {
    pub(super) fn picking_file(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.file_picker.is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    pub(super) fn file_picker_element(&self) -> Option<AnyElement> {
        #[cfg(target_os = "linux")]
        {
            self.file_picker.clone().map(IntoElement::into_any_element)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    pub(super) fn cancel_file_picker(&mut self, _cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if let Some(picker) = &self.file_picker {
            picker.update(_cx, |_, cx| cx.emit(Picked(None)));
        }
    }

    pub(super) fn pick_file(
        &mut self,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
        finish: impl FnOnce(&mut Self, Option<PathBuf>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        #[cfg(target_os = "linux")]
        {
            if self.file_picker.is_some() {
                return;
            }
            let picker = cx.new(|cx| Picker::new(request, window, cx));
            self.file_picker = Some(picker.clone());
            let mut finish = Some(finish);
            cx.subscribe_in(
                &picker,
                window,
                move |editor, _, path: &Picked, window, cx| {
                    editor.file_picker = None;
                    editor.focus.focus(window);
                    if let Some(finish) = finish.take() {
                        finish(editor, path.0.clone(), window, cx);
                    }
                    cx.notify();
                },
            )
            .detach();
            cx.notify();
        }

        #[cfg(not(target_os = "linux"))]
        {
            let open = request.output.is_none().then(|| {
                cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(request.title.into()),
                })
            });
            let save = request
                .output
                .as_ref()
                .map(|output| cx.prompt_for_new_path(&request.directory, Some(&output.name)));
            cx.spawn_in(window, async move |editor, cx| {
                let result = if let Some(open) = open {
                    open.await.map(|result| {
                        result.map(|paths| paths.and_then(|paths| paths.into_iter().next()))
                    })
                } else {
                    save.unwrap().await
                };
                let _ = editor.update_in(cx, |editor, window, cx| {
                    let path = match result
                        .map_err(anyhow::Error::from)
                        .and_then(|result| result)
                    {
                        Ok(path) => path.map(|mut path| {
                            if let Some(output) = request.output
                                && path.extension().is_none()
                            {
                                path.set_extension(output.extension);
                            }
                            path
                        }),
                        Err(error) => {
                            editor.report(format!("File chooser: {error}"), cx);
                            None
                        }
                    };
                    finish(editor, path, window, cx);
                });
            })
            .detach();
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use gpui::{prelude::*, *};
    use gpui_component::button::{Button, ButtonVariants};
    use gpui_component::input::{Input, InputEvent, InputState};
    use gpui_component::scroll::ScrollableElement;
    use gpui_component::{Disableable, Sizable};

    use super::Request;
    use crate::ui::{
        ACCENT, ACCENT_BG, BASE, FIELD, LINE, MUTED, TEXT, icon,
        unsaved::{modal_backdrop, modal_panel},
    };

    pub(super) struct Picked(pub(super) Option<PathBuf>);

    struct Entry {
        path: PathBuf,
        name: String,
        folder: bool,
    }

    enum CheckedPath {
        Folder,
        File { exists: bool },
    }

    pub(crate) struct Picker {
        request: Request,
        path: Entity<InputState>,
        directory: PathBuf,
        entries: Arc<Vec<Entry>>,
        scroll: UniformListScrollHandle,
        selected: Option<PathBuf>,
        replace: Option<PathBuf>,
        error: Option<String>,
        busy: Option<Task<()>>,
        _input: Subscription,
    }

    impl EventEmitter<Picked> for Picker {}

    impl Picker {
        pub(super) fn new(request: Request, window: &mut Window, cx: &mut Context<Self>) -> Self {
            let path = cx.new(|cx| InputState::new(window, cx).placeholder("File or folder path"));
            let input = cx.subscribe_in(&path, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit(window, cx),
                InputEvent::Change => {
                    this.replace = None;
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            });
            let directory = std::path::absolute(&request.directory)
                .unwrap_or_else(|_| request.directory.clone());
            let mut picker = Self {
                request,
                path,
                directory: directory.clone(),
                entries: Arc::default(),
                scroll: UniformListScrollHandle::new(),
                selected: None,
                replace: None,
                error: None,
                busy: None,
                _input: input,
            };
            picker.browse(directory, window, cx);
            picker.path.update(cx, |path, cx| path.focus(window, cx));
            picker
        }

        fn browse(&mut self, directory: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
            self.directory = directory.clone();
            self.entries = Arc::default();
            self.scroll = UniformListScrollHandle::new();
            self.selected = None;
            self.replace = None;
            self.error = None;
            let value = self
                .request
                .output
                .as_ref()
                .map_or_else(|| directory.clone(), |output| directory.join(&output.name));
            self.path.update(cx, |path, cx| {
                path.set_value(value.to_string_lossy().into_owned(), window, cx);
            });
            let subtitles_only = self.request.subtitles_only;
            self.start_check(
                window,
                cx,
                move || read_folder(&directory, subtitles_only),
                |this, result, _, _| {
                    this.entries = Arc::new(result);
                },
            );
        }

        fn start_check<T: Send + 'static>(
            &mut self,
            window: &Window,
            cx: &mut Context<Self>,
            check: impl FnOnce() -> std::io::Result<T> + Send + 'static,
            complete: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        ) {
            let task = cx.background_spawn(async move { check() });
            self.busy = Some(cx.spawn_in(window, async move |picker, cx| {
                let result = task.await;
                let _ = picker.update_in(cx, |this, window, cx| {
                    this.busy = None;
                    match result {
                        Ok(result) => complete(this, result, window, cx),
                        Err(error) => this.error = Some(error.to_string()),
                    }
                    cx.notify();
                });
            }));
            cx.notify();
        }

        fn select(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
            self.path.update(cx, |input, cx| {
                input.set_value(path.to_string_lossy().into_owned(), window, cx);
            });
            self.selected = Some(path);
            self.replace = None;
            self.error = None;
            cx.notify();
        }

        fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            if self.busy.is_some() {
                return;
            }
            let value = self.path.read(cx).value();
            if value.is_empty() {
                self.error = Some("Enter a file or folder path.".into());
                cx.notify();
                return;
            }
            let path = self
                .selected
                .as_ref()
                .filter(|path| path.to_string_lossy() == value.as_str())
                .cloned()
                .unwrap_or_else(|| resolve_path(&self.directory, value.as_str()));
            let extension = self.request.output.as_ref().map(|output| output.extension);
            self.start_check(
                window,
                cx,
                move || check_path(path, extension),
                move |this, (path, result), window, cx| match result {
                    _ if this.path.read(cx).value() != value => {}
                    CheckedPath::Folder => this.browse(path, window, cx),
                    CheckedPath::File { .. }
                        if this.request.subtitles_only && !is_subtitle_file(&path) =>
                    {
                        this.error =
                            Some("Choose an ASS, SubRip, WebVTT, or Etherisub file.".into());
                    }
                    CheckedPath::File { exists: true }
                        if extension.is_some() && this.replace.as_ref() != Some(&path) =>
                    {
                        this.replace = Some(path);
                    }
                    CheckedPath::File { .. } => cx.emit(Picked(Some(path))),
                },
            );
        }
    }

    impl Render for Picker {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entries = self.entries.clone();
            let selected = self.selected.clone();
            let target = cx.entity().downgrade();
            let list = uniform_list("picker-entries", entries.len(), move |range, _, _| {
                range
                    .map(|index| {
                        let entry = &entries[index];
                        let active = selected.as_ref() == Some(&entry.path);
                        let path = entry.path.clone();
                        let folder = entry.folder;
                        let target = target.clone();
                        div()
                            .id(index)
                            .w_full()
                            .h(px(30.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .cursor_pointer()
                            .bg(rgb(if active { ACCENT_BG } else { BASE }))
                            .hover(|row| row.bg(rgb(FIELD)))
                            .on_click(move |event, window, cx| {
                                let _ = target.update(cx, |this, cx| {
                                    if folder {
                                        this.browse(path.clone(), window, cx);
                                    } else {
                                        this.select(path.clone(), window, cx);
                                        if event.click_count() > 1 {
                                            this.submit(window, cx);
                                        }
                                    }
                                });
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(if folder { ACCENT } else { MUTED }))
                                    .child(
                                        icon(if folder { "folder-open" } else { "file-text" })
                                            .small(),
                                    ),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .child(entry.name.clone()),
                            )
                    })
                    .collect()
            })
            .size_full()
            .track_scroll(self.scroll.clone());
            let saving = self.request.output.is_some();
            let replacing = self.replace.is_some();
            modal_backdrop().child(
                modal_panel(600.0)
                    .id("file-picker")
                    .tab_group()
                    .gap(px(10.0))
                    .text_color(rgb(TEXT))
                    .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" {
                            cx.emit(Picked(None));
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.request.title),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                Button::new("parent-folder")
                                    .label("Up")
                                    .small()
                                    .disabled(self.directory.parent().is_none())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(parent) =
                                            this.directory.parent().map(Path::to_path_buf)
                                        {
                                            this.browse(parent, window, cx);
                                        }
                                    })),
                            )
                            .child(div().min_w_0().flex_1().child(Input::new(&self.path))),
                    )
                    .child(
                        div()
                            .relative()
                            .h(px(280.0))
                            .overflow_hidden()
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(rgb(LINE))
                            .bg(rgb(BASE))
                            .when(!self.entries.is_empty(), |body| {
                                body.child(list).vertical_scrollbar(&self.scroll)
                            })
                            .when(self.entries.is_empty(), |body| {
                                body.child(div().p(px(12.0)).text_color(rgb(MUTED)).child(
                                    if self.busy.is_some() {
                                        "Loading folder…"
                                    } else if self.error.is_some() {
                                        "Folder unavailable"
                                    } else {
                                        "No matching files"
                                    },
                                ))
                            }),
                    )
                    .when_some(self.error.clone(), |panel, error| {
                        panel.child(div().text_color(rgb(0xffadad)).child(error))
                    })
                    .when_some(self.replace.as_ref(), |panel, path| {
                        panel.child(div().text_color(rgb(0xffcb85)).child(format!(
                                "Replace the existing file “{}”?",
                                path.file_name().unwrap_or(path.as_os_str()).to_string_lossy()
                            )))
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                Button::new("cancel-picker")
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Picked(None)))),
                            )
                            .child(
                                Button::new("submit-picker")
                                    .small()
                                    .primary()
                                    .label(if replacing {
                                        "Replace file"
                                    } else if saving {
                                        "Save"
                                    } else {
                                        "Open"
                                    })
                                    .disabled(self.busy.is_some())
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.submit(window, cx)),
                                    ),
                            ),
                    ),
            )
        }
    }

    fn read_folder(directory: &Path, subtitles_only: bool) -> std::io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(directory)?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let folder = kind.is_dir() || (kind.is_symlink() && path.is_dir());
            if folder
                || (kind.is_file() || kind.is_symlink())
                    && (!subtitles_only || is_subtitle_file(&path))
            {
                entries.push(Entry { path, name, folder });
            }
        }
        entries.sort_unstable_by(|a, b| b.folder.cmp(&a.folder).then(a.name.cmp(&b.name)));
        Ok(entries)
    }

    fn is_subtitle_file(path: &Path) -> bool {
        crate::formats::Format::from_path(path).is_ok()
    }

    fn resolve_path(directory: &Path, value: &str) -> PathBuf {
        if let Some(home) = std::env::var_os("HOME") {
            if value == "~" {
                return home.into();
            }
            if let Some(path) = value.strip_prefix("~/") {
                return PathBuf::from(home).join(path);
            }
        }
        directory.join(value)
    }

    fn check_path(
        mut path: PathBuf,
        extension: Option<&str>,
    ) -> std::io::Result<(PathBuf, CheckedPath)> {
        if fs::metadata(&path).is_ok_and(|metadata| metadata.is_dir()) {
            return Ok((path, CheckedPath::Folder));
        }
        if let Some(extension) = extension
            && path.extension().is_none()
        {
            path.set_extension(extension);
        }
        let exists = match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => true,
            Ok(_) => return Err(std::io::Error::other("Choose a regular file.")),
            Err(error) if extension.is_some() && error.kind() == ErrorKind::NotFound => {
                let parent = path
                    .parent()
                    .ok_or_else(|| std::io::Error::other("Choose a destination folder."))?;
                if !fs::metadata(parent)?.is_dir() {
                    return Err(std::io::Error::other("Choose a destination folder."));
                }
                // A dangling link still occupies this name.
                fs::symlink_metadata(&path).is_ok()
            }
            Err(error) => return Err(error),
        };
        Ok((path, CheckedPath::File { exists }))
    }
}

#[cfg(target_os = "linux")]
use linux::Picked;
#[cfg(target_os = "linux")]
pub(super) use linux::Picker;
