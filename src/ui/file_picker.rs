use std::path::{Path, PathBuf};

use anyhow::Result;
use gpui::{Context, Window};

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
    pub(super) fn cancel_file_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.file_picker.take().is_none() {
            return false;
        }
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

        #[cfg(target_os = "linux")]
        let parent = {
            use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
            // GPUI 0.2 does not implement raw handles for its X11 windows.
            let (handle, display) = if gpui::guess_compositor() == "Wayland" {
                (
                    window.window_handle().ok().map(|handle| handle.as_raw()),
                    window.display_handle().ok().map(|display| display.as_raw()),
                )
            } else {
                (None, None)
            };
            let (send, receive) = async_channel::bounded(1);
            cx.spawn(async move |_, _| {
                let parent = match handle {
                    Some(handle) => {
                        ashpd::WindowIdentifier::from_raw_handle(&handle, display.as_ref()).await
                    }
                    None => None,
                };
                let _ = send.try_send(parent);
            })
            .detach();
            receive
        };

        #[cfg(not(target_os = "linux"))]
        let picker = {
            let _ = request.subtitles_only;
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
                let parent = futures_lite::future::race(
                    async { parent.recv().await.ok().flatten() },
                    async {
                        timeout.await;
                        None
                    },
                )
                .await;
                portal_pick(parent.as_ref(), &request).await
            };
            #[cfg(not(target_os = "linux"))]
            let result: Result<Option<PathBuf>> = picker.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.file_picker.take();
                cx.notify();
                let path =
                    match result.and_then(|path| apply_extension(path, request.output.as_ref())) {
                        Ok(path) => path,
                        Err(error) => {
                            let message = format!("{}: {error:#}", request.title);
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
        if request.subtitles_only {
            let globs = [
                "*.[aA][sS][sS]",
                "*.[sS][sS][aA]",
                "*.[sS][rR][tT]",
                "*.[vV][tT][tT]",
                "*.[eE][tT][hH][eE][rR]",
                "*.[jJ][sS][oO][nN]",
            ]
            .map(|pattern| (0_u32, pattern));
            options.insert(
                "filters",
                Value::from(vec![("Subtitles and projects", globs.to_vec())]),
            );
        }
        "OpenFile"
    };

    let handle: OwnedObjectPath = chooser
        .call(method, &(&parent, request.title, options))
        .await?;
    anyhow::ensure!(
        handle.as_str() == path,
        "The desktop portal returned an unexpected request handle"
    );
    let response = responses
        .next()
        .await
        .context("The desktop portal closed without a response")?;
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
