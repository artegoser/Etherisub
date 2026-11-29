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
    pub(super) fn pick_file(
        &mut self,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
        finish: impl FnOnce(&mut Self, Option<PathBuf>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.file_picker_open {
            self.report("The system file picker is already open.", cx);
            finish(self, None, window, cx);
            return;
        }
        self.file_picker_open = true;
        cx.notify();

        #[cfg(target_os = "linux")]
        let picker = {
            use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
            let handle = window.window_handle().ok().map(|handle| handle.as_raw());
            let display = window.display_handle().ok().map(|display| display.as_raw());
            (handle, display)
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

        cx.spawn_in(window, async move |editor, cx| {
            #[cfg(target_os = "linux")]
            let result = portal_pick(picker.0, picker.1, &request).await;
            #[cfg(not(target_os = "linux"))]
            let result: Result<Option<PathBuf>> = picker.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.file_picker_open = false;
                cx.notify();
                let path =
                    match result.and_then(|path| apply_extension(path, request.output.as_ref())) {
                        Ok(path) => path,
                        Err(error) => {
                            editor.report(format!("File chooser: {error:#}"), cx);
                            None
                        }
                    };
                finish(editor, path, window, cx);
            });
        })
        .detach();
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
    handle: Option<raw_window_handle::RawWindowHandle>,
    display: Option<raw_window_handle::RawDisplayHandle>,
    request: &Request,
) -> Result<Option<PathBuf>> {
    use ashpd::WindowIdentifier;
    use ashpd::desktop::file_chooser::{FileFilter, OpenFileRequest, SaveFileRequest};

    let parent = match handle {
        Some(handle) => WindowIdentifier::from_raw_handle(&handle, display.as_ref()).await,
        None => None,
    };

    let selected = if let Some(output) = &request.output {
        SaveFileRequest::default()
            .identifier(parent)
            .modal(false)
            .title(request.title)
            .current_folder(&request.directory)?
            .current_name(output.name.as_str())
            .send()
            .await
    } else {
        let mut picker = OpenFileRequest::default()
            .identifier(parent)
            .modal(false)
            .title(request.title)
            .current_folder(&request.directory)?;
        if request.subtitles_only {
            let filters = FileFilter::new("Subtitles and projects")
                .glob("*.[aA][sS][sS]")
                .glob("*.[sS][sS][aA]")
                .glob("*.[sS][rR][tT]")
                .glob("*.[vV][tT][tT]")
                .glob("*.[eE][tT][hH][eE][rR]")
                .glob("*.[jJ][sS][oO][nN]");
            picker = picker.filter(filters);
        }
        picker.send().await
    };

    match selected.and_then(|request| request.response()) {
        Ok(files) => Ok(files.uris().iter().find_map(|uri| uri.to_file_path().ok())),
        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}
