use std::path::{Path, PathBuf};

use anyhow::Result;
use gpui::{Context, Window};

use super::Editor;
use crate::debug_log;

#[cfg(target_os = "linux")]
#[derive(Clone)]
// Keep one exported Wayland parent alive for the lifetime of the editor.
pub(super) struct PortalParent {
    identifier: std::rc::Rc<std::cell::OnceCell<ashpd::WindowIdentifier>>,
    ready: async_channel::Receiver<()>,
}

#[cfg(target_os = "linux")]
impl PortalParent {
    fn new(window: &Window, cx: &mut Context<Editor>) -> Self {
        use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

        let (send, ready) = async_channel::bounded(1);
        let identifier = std::rc::Rc::new(std::cell::OnceCell::new());
        if gpui::guess_compositor() == "Wayland" {
            let handle = HasWindowHandle::window_handle(window)
                .ok()
                .map(|handle| handle.as_raw());
            let display = window.display_handle().ok().map(|display| display.as_raw());
            let identifier = identifier.clone();
            cx.spawn(async move |_, _| {
                debug_log::event("portal.parent.start", format_args!(""));
                if let Some(handle) = handle
                    && let Some(parent) =
                        ashpd::WindowIdentifier::from_raw_handle(&handle, display.as_ref()).await
                {
                    let _ = identifier.set(parent);
                }
                debug_log::event(
                    "portal.parent.ready",
                    format_args!("exported={}", identifier.get().is_some()),
                );
                send.close();
            })
            .detach();
        }
        Self { identifier, ready }
    }

    async fn resolve(&self, timeout: gpui::Task<()>) -> Option<&ashpd::WindowIdentifier> {
        if !self.ready.is_closed() {
            futures_lite::future::race(
                async {
                    let _ = self.ready.recv().await;
                },
                timeout,
            )
            .await;
        }
        let parent = self.identifier.get();
        debug_log::event(
            "portal.parent.use",
            format_args!(
                "exported={} pending={}",
                parent.is_some(),
                !self.ready.is_closed()
            ),
        );
        parent
    }
}

pub(super) struct Request {
    pub title: &'static str,
    pub directory: PathBuf,
    pub filter: Filter,
    pub output: Option<Output>,
}

#[derive(Clone, Copy)]
pub(super) enum Filter {
    Any,
    Projects,
    Subtitles,
    Fonts,
}

pub(super) struct Output {
    pub name: String,
    pub extension: &'static str,
}

impl Editor {
    pub(super) fn cancel_file_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.file_picker.take().is_none() {
            return false;
        }
        debug_log::event("file.picker.cancel", format_args!(""));
        self.finish_confirmed_save(window, cx);
        cx.notify();
        true
    }

    pub(super) fn pick_file(
        &mut self,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
        finish: impl FnOnce(&mut Self, Option<PathBuf>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        #[cfg(target_os = "linux")]
        self.cancel_file_picker(window, cx);
        #[cfg(not(target_os = "linux"))]
        if self.file_picker.is_some() {
            self.report("The system file picker is already open.", cx);
            finish(self, None, window, cx);
            return;
        }

        debug_log::event(
            "file.picker.start",
            format_args!(
                "title={:?} directory={:?}",
                request.title, request.directory
            ),
        );
        #[cfg(target_os = "linux")]
        let parent = self
            .portal_parent
            .get_or_insert_with(|| PortalParent::new(window, cx))
            .clone();

        #[cfg(not(target_os = "linux"))]
        let picker = {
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
            async move {
                match (open, save) {
                    (Some(open), _) => Ok(open.await??.and_then(|paths| paths.into_iter().next())),
                    (_, Some(save)) => Ok(save.await??),
                    _ => Ok(None),
                }
            }
        };

        self.file_picker = Some(cx.spawn_in(window, async move |editor, cx| {
            #[cfg(target_os = "linux")]
            let result = {
                let timeout = cx
                    .background_executor()
                    .timer(std::time::Duration::from_secs(2));
                portal_pick(parent.resolve(timeout).await, &request).await
            };
            #[cfg(not(target_os = "linux"))]
            let result: Result<Option<PathBuf>> = picker.await;
            let title = request.title;
            let result = cx
                .background_executor()
                .spawn(async move {
                    let path =
                        result.and_then(|path| apply_extension(path, request.output.as_ref()))?;
                    Ok::<_, anyhow::Error>(path.map(|path| {
                        let path = std::path::absolute(&path).unwrap_or(path);
                        let directory = path.parent().map(Path::to_owned);
                        let path =
                            if request.output.is_none() && matches!(request.filter, Filter::Any) {
                                path.canonicalize().unwrap_or(path)
                            } else {
                                path
                            };
                        (path, directory)
                    }))
                })
                .await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.file_picker.take();
                cx.notify();
                let path = match result {
                    Ok(selection) => {
                        let path = selection.map(|(path, directory)| {
                            if let Some(directory) = directory {
                                editor.update_session(super::session::Update::Directory(directory));
                            }
                            path
                        });
                        debug_log::event(
                            "file.picker.finish",
                            format_args!("title={title:?} result={path:?}"),
                        );
                        path
                    }
                    Err(error) => {
                        debug_log::event(
                            "file.picker.failed",
                            format_args!("title={title:?} {error:#}"),
                        );
                        let message = format!("{title}: {error:#}");
                        eprintln!("{message}");
                        editor.report(message, cx);
                        None
                    }
                };
                finish(editor, path, window, cx);
            });
        }));
        cx.notify();
    }
}

fn apply_extension(mut path: Option<PathBuf>, output: Option<&Output>) -> Result<Option<PathBuf>> {
    if let (Some(path), Some(output)) = (&mut path, output)
        && path.extension().is_none()
    {
        path.set_extension(output.extension);
        anyhow::ensure!(
            Path::symlink_metadata(path)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
            "Choose the full filename {} to confirm replacing the existing file",
            path.display(),
        );
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
async fn portal_pick(
    parent: Option<&ashpd::WindowIdentifier>,
    request: &Request,
) -> Result<Option<PathBuf>> {
    use std::collections::HashMap;
    use std::os::unix::ffi::OsStrExt;
    use std::time::Duration;

    use anyhow::Context as _;
    use ashpd::desktop::file_chooser::SelectedFiles;
    use ashpd::desktop::{Response, ResponseError};
    use ashpd::zbus::{
        Proxy, connection,
        zvariant::{OwnedObjectPath, Value},
    };
    use futures_lite::StreamExt;

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const DESKTOP: &str = "/org/freedesktop/portal/desktop";

    // A dedicated connection lets the portal cancel this request if the editor
    // drops the task. Only the method handshake has a deadline.
    debug_log::event("portal.connect", format_args!("title={:?}", request.title));
    let bus = connection::Builder::session()?
        .method_timeout(Duration::from_secs(5))
        .build()
        .await?;
    let token = "etherisub";
    let sender = bus
        .unique_name()
        .context("Missing desktop bus name")?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let path = format!("{DESKTOP}/request/{sender}/{token}");
    let reply = Proxy::new(
        &bus,
        PORTAL,
        path.as_str(),
        "org.freedesktop.portal.Request",
    )
    .await?;
    let mut responses = reply.receive_signal("Response").await?;

    let chooser = Proxy::new(&bus, PORTAL, DESKTOP, "org.freedesktop.portal.FileChooser").await?;
    let parent = parent.map_or_else(String::new, ToString::to_string);
    let mut folder = request.directory.as_os_str().as_bytes().to_vec();
    folder.push(0);
    let mut options = HashMap::from([
        ("handle_token", Value::from(token)),
        ("modal", Value::from(true)),
        ("current_folder", Value::from(folder)),
    ]);
    let method = if let Some(output) = &request.output {
        options.insert("current_name", Value::from(output.name.as_str()));
        "SaveFile"
    } else {
        let filter = match request.filter {
            Filter::Any => None,
            Filter::Fonts => Some((
                "OpenType and TrueType fonts",
                &[
                    "*.[oO][tT][fF]",
                    "*.[tT][tT][fF]",
                    "*.[tT][tT][cC]",
                    "*.[oO][tT][cC]",
                ][..],
            )),
            Filter::Projects => Some((
                "Etherisub projects",
                &["*.[eE][tT][hH][eE][rR]", "*.[jJ][sS][oO][nN]"][..],
            )),
            Filter::Subtitles => Some((
                "Subtitle files",
                &[
                    "*.[aA][sS][sS]",
                    "*.[sS][sS][aA]",
                    "*.[sS][rR][tT]",
                    "*.[vV][tT][tT]",
                    "*.[eE][tT][hH][sS]",
                    "*.[lL][rR][cC]",
                    "*.[tT][tT][mM][lL]",
                    "*.[dD][fF][xX][pP]",
                ][..],
            )),
        };
        if let Some((label, globs)) = filter {
            let patterns: Vec<_> = globs.iter().map(|&pattern| (0_u32, pattern)).collect();
            options.insert("filters", Value::from(vec![(label, patterns)]));
        }
        "OpenFile"
    };

    debug_log::event(
        "portal.request",
        format_args!("method={method} title={:?}", request.title),
    );
    let handle: OwnedObjectPath = chooser
        .call(method, &(&parent, request.title, options))
        .await?;
    debug_log::event("portal.accepted", format_args!("handle={handle}"));
    anyhow::ensure!(
        handle.as_str() == path,
        "The desktop portal returned an unexpected request handle"
    );
    let response = responses
        .next()
        .await
        .context("The desktop portal closed without a response")?;
    debug_log::event("portal.response", format_args!("title={:?}", request.title));
    match response.body().deserialize::<Response<SelectedFiles>>()? {
        Response::Ok(files) => {
            let path = files
                .uris()
                .iter()
                .find_map(|uri| uri.to_file_path().ok())
                .context("The desktop portal returned no local file")?;
            Ok(Some(path))
        }
        Response::Err(ResponseError::Cancelled) => Ok(None),
        Response::Err(ResponseError::Other) => {
            anyhow::bail!("The desktop portal could not open the file chooser")
        }
    }
}
