use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};
use tempfile::{NamedTempFile, TempDir};

use crate::model::Project;

use super::{Editor, button, settings, theme::palette, unsaved};

const CHECKPOINT: &str = "project.json";

#[derive(Serialize, Deserialize)]
struct Draft {
    project: Project,
    source: Option<PathBuf>,
}

struct Session {
    _lock: File,
    dir: TempDir,
}

impl Session {
    fn new(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        let dir = tempfile::Builder::new()
            .prefix("session-")
            .tempdir_in(root)?;
        let lock = File::create(dir.path().join("lock"))?;
        lock.try_lock()?;
        Ok(Self { _lock: lock, dir })
    }
}

struct Pending {
    lock: File,
    directory: PathBuf,
    draft: Draft,
}

impl Pending {
    fn remove(self) -> Result<()> {
        fs::remove_file(self.directory.join(CHECKPOINT))?;
        drop(self.lock);
        let _ = fs::remove_file(self.directory.join("lock"));
        let _ = fs::remove_dir(&self.directory);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Recovery {
    root: Option<PathBuf>,
    session: Option<Session>,
    last: Option<Draft>,
    pending: Option<Pending>,
    pub open: bool,
    failed: bool,
}

impl Recovery {
    pub fn new() -> Self {
        let root = settings::config_dir().map(|directory| directory.join("etherisub/recovery"));
        let pending = root.as_deref().and_then(Self::newest);
        let mut recovery = Self::default();
        recovery.root = root;
        recovery.pending = pending;
        recovery
    }

    fn newest(root: &Path) -> Option<Pending> {
        let mut candidates: Vec<_> = fs::read_dir(root)
            .ok()?
            .flatten()
            .filter_map(|entry| {
                let directory = entry.path();
                let modified = fs::metadata(directory.join(CHECKPOINT))
                    .ok()?
                    .modified()
                    .ok()?;
                Some((modified, directory))
            })
            .collect();
        candidates.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        candidates.into_iter().find_map(|(_, directory)| {
            let lock = File::options()
                .read(true)
                .write(true)
                .open(directory.join("lock"))
                .ok()?;
            lock.try_lock().ok()?;
            let draft: Draft =
                serde_json::from_reader(File::open(directory.join(CHECKPOINT)).ok()?).ok()?;
            draft.project.validate().ok()?;
            Some(Pending {
                lock,
                directory,
                draft,
            })
        })
    }

    pub fn available(&self) -> bool {
        self.pending.is_some()
    }

    fn save(&mut self, project: &Project, source: Option<&Path>) -> Result<()> {
        if self
            .last
            .as_ref()
            .is_some_and(|last| last.project == *project && last.source.as_deref() == source)
        {
            return Ok(());
        }
        let root = self
            .root
            .as_deref()
            .context("No recovery directory is available")?;
        if self.session.is_none() {
            self.session = Some(Session::new(root)?);
        }
        let directory = self.session.as_ref().unwrap().dir.path();
        let draft = Draft {
            project: project.clone(),
            source: source.map(Path::to_owned),
        };
        let mut file = NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut file, &draft)?;
        file.as_file().sync_all()?;
        file.persist(directory.join(CHECKPOINT))?;
        self.last = Some(draft);
        Ok(())
    }

    fn clear(&mut self) -> Result<()> {
        if let Some(session) = self.session.as_ref().filter(|_| self.last.is_some()) {
            let result = fs::remove_file(session.dir.path().join(CHECKPOINT));
            if let Err(error) = result
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(error.into());
            }
        }
        self.last = None;
        Ok(())
    }
}

impl Drop for Recovery {
    fn drop(&mut self) {
        if let Some(Session { _lock, dir }) = self.session.take() {
            let keep = dir.path().join(CHECKPOINT).is_file();
            drop(_lock);
            if keep {
                let _ = dir.keep();
            }
        }
    }
}

impl Editor {
    pub(super) fn start_recovery_timer(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |editor, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                if editor.update(cx, |editor, cx| editor.autosave(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn discard_current_recovery(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.recovery.clear() {
            self.report(format!("Could not clear recovery data: {error:#}"), cx);
        }
    }

    fn autosave(&mut self, cx: &mut Context<Self>) {
        let result = if self.dirty {
            let source = self
                .path
                .as_deref()
                .or_else(|| self.embedded.as_ref().map(|track| track.path.as_path()));
            self.recovery.save(&self.project, source)
        } else {
            self.recovery.clear()
        };
        match result {
            Ok(()) => self.recovery.failed = false,
            Err(error) if !std::mem::replace(&mut self.recovery.failed, true) => {
                self.report(format!("Could not save recovery data: {error:#}"), cx);
            }
            Err(_) => {}
        }
    }

    pub(super) fn show_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        if self.recovery.available() {
            self.recovery.open = true;
            self.unsaved_focus.focus(window);
            cx.notify();
        }
    }

    pub(super) fn dismiss_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recovery.open = false;
        self.focus.focus(window);
        cx.notify();
    }

    fn discard_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pending) = self.recovery.pending.take() {
            if let Err(error) = pending.remove() {
                self.report(format!("Could not discard recovery data: {error:#}"), cx);
            }
        }
        self.recovery.pending = self.recovery.root.as_deref().and_then(Recovery::newest);
        self.recovery.open = self.recovery.available();
        if !self.recovery.open {
            self.focus.focus(window);
        }
        cx.notify();
    }

    pub(super) fn restore_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.recovery.pending.take() else {
            return;
        };
        let project = pending.draft.project.clone();
        let source = pending.draft.source.clone();
        if let Err(error) = self.recovery.save(&project, source.as_deref()) {
            self.recovery.pending = Some(pending);
            self.report(
                format!("Could not preserve the recovered draft: {error:#}"),
                cx,
            );
            return;
        }
        let remove_result = pending.remove();
        self.recovery.pending = self.recovery.root.as_deref().and_then(Recovery::newest);
        self.dismiss_recovery(window, cx);
        let origin = source.or_else(|| project.media.clone()).unwrap_or_default();
        self.install_project(project, origin, false, Vec::new(), window, cx);
        self.path = None;
        self.history.reset(&self.project, false);
        self.dirty = true;
        if let Err(error) = remove_result {
            self.report(
                format!("Project recovered. Could not clear the old draft: {error:#}"),
                cx,
            );
        } else {
            self.status(
                "Recovered unsaved changes. Save the project to keep them.",
                cx,
            );
        }
    }

    pub(super) fn close_with_recovery(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_layer_edit(false, window, cx);
        self.finish_history();
        if self.dirty {
            if self.unsaved.is_none() {
                self.confirm_unsaved(unsaved::Target::Close, window, cx);
            }
            false
        } else {
            self.autosave(cx);
            true
        }
    }

    pub(super) fn recovery_dialog(&self, corners: Corners<Pixels>, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let label = self
            .recovery
            .pending
            .as_ref()
            .and_then(|pending| {
                pending
                    .draft
                    .source
                    .as_ref()
                    .or(pending.draft.project.media.as_ref())
            })
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled project".to_owned());
        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(426.0, cx)
                .id("recovery")
                .track_focus(&self.unsaved_focus)
                .tab_group()
                .gap(px(12.0))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child("Recover unsaved work?"),
                )
                .child(div().text_color(rgb(p.muted)).child(label))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(6.0))
                        .child(button(
                            "discard-draft",
                            "Discard draft",
                            false,
                            cx.listener(|editor, _, window, cx| {
                                editor.discard_recovery(window, cx)
                            }),
                            cx,
                        ))
                        .child(button(
                            "recovery-later",
                            "Later",
                            false,
                            cx.listener(|editor, _, window, cx| {
                                editor.dismiss_recovery(window, cx)
                            }),
                            cx,
                        ))
                        .child(button(
                            "recover-draft",
                            "Recover",
                            true,
                            cx.listener(|editor, _, window, cx| {
                                editor.dismiss_recovery(window, cx);
                                if editor.dirty {
                                    editor.confirm_unsaved(unsaved::Target::Recover, window, cx);
                                } else {
                                    editor.restore_recovery(window, cx);
                                }
                            }),
                            cx,
                        )),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Project, Recovery};
    use anyhow::Result;

    #[test]
    fn dirty_draft_survives_exit_and_open_sessions_are_ignored() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().to_owned();
        let mut recovery = Recovery::default();
        recovery.root = Some(path.clone());
        let mut project = Project::default();
        project.add(1.0, 3.0, "Draft");
        recovery.save(&project, None)?;
        assert!(Recovery::newest(&path).is_none());
        drop(recovery);
        let pending = Recovery::newest(&path).expect("closed session's draft");
        assert_eq!(pending.draft.project, project);
        pending.remove()?;
        assert!(Recovery::newest(&path).is_none());
        Ok(())
    }
}
