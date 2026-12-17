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
        self.pick_files(
            request,
            false,
            window,
            cx,
            move |editor, paths, window, cx| {
                finish(editor, paths.into_iter().next(), window, cx);
            },
        );
    }

    pub(super) fn pick_files(
        &mut self,
        request: Request,
        multiple: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        finish: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        #[cfg(target_os = "linux")]
        self.cancel_file_picker(window, cx);
        #[cfg(not(target_os = "linux"))]
        if self.file_picker.is_some() {
            self.report("The system file picker is already open.", cx);
            finish(self, Vec::new(), window, cx);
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
                    multiple,
                    prompt: Some(request.title.into()),
                })
            });
            let save = request
                .output
                .as_ref()
                .map(|output| cx.prompt_for_new_path(&request.directory, Some(&output.name)));
            async move {
                match (open, save) {
                    (Some(open), _) => Ok(open.await??.unwrap_or_default()),
                    (_, Some(save)) => Ok(save.await??.into_iter().collect()),
                    _ => Ok(Vec::new()),
                }
            }
        };

        self.file_picker = Some(cx.spawn_in(window, async move |editor, cx| {
            #[cfg(target_os = "linux")]
            let result = {
                let timeout = cx
                    .background_executor()
                    .timer(std::time::Duration::from_secs(2));
                portal_pick(parent.resolve(timeout).await, &request, multiple).await
            };
            #[cfg(not(target_os = "linux"))]
            let result: Result<Vec<PathBuf>> = picker.await;
            let title = request.title;
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut paths = result?;
                    if request.output.is_some() {
                        paths = apply_extension(paths.pop(), request.output.as_ref())?
                            .into_iter()
                            .collect();
                    }
                    let directory = paths.first().and_then(|p| p.parent()).map(Path::to_owned);
                    for path in &mut paths {
                        *path = std::path::absolute(&*path).unwrap_or_else(|_| path.clone());
                        if request.output.is_none()
                            && matches!(request.filter, Filter::Any)
                            && let Ok(canonical) = path.canonicalize()
                        {
                            *path = canonical;
                        }
                    }
                    Ok::<_, anyhow::Error>((paths, directory))
                })
                .await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.file_picker.take();
                cx.notify();
                let paths = match result {
                    Ok((paths, directory)) => {
                        if let Some(directory) = directory {
                            editor.update_session(super::session::Update::Directory(directory));
                        }
                        debug_log::event(
                            "file.picker.finish",
                            format_args!("title={title:?} count={}", paths.len()),
                        );
                        paths
                    }
                    Err(error) => {
                        debug_log::event(
                            "file.picker.failed",
                            format_args!("title={title:?} {error:#}"),
                        );
                        let message = format!("{title}: {error:#}");
                        eprintln!("{message}");
                        editor.report(message, cx);
                        Vec::new()
                    }
                };
                finish(editor, paths, window, cx);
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
    multiple: bool,
) -> Result<Vec<PathBuf>> {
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
        options.insert("multiple", Value::from(multiple));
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
            let paths: Vec<_> = files
                .uris()
                .iter()
                .filter_map(|uri| uri.to_file_path().ok())
                .collect();
            anyhow::ensure!(
                !paths.is_empty(),
                "The desktop portal returned no local file"
            );
            Ok(paths)
        }
        Response::Err(ResponseError::Cancelled) => Ok(Vec::new()),
        Response::Err(ResponseError::Other) => {
            anyhow::bail!("The desktop portal could not open the file chooser")
        }
    }
}
