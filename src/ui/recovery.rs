use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};
use tempfile::{NamedTempFile, TempDir};

use crate::model::Project;

use super::{Editor, button, settings, theme::palette, unsaved};

const CHECKPOINT: &str = "project.cbor";

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    project: serde_bytes::ByteBuf,
    source: Option<PathBuf>,
}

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

struct Store {
    root: Option<PathBuf>,
    session: Option<Session>,
}

type Job = Box<dyn FnOnce(&mut Store) + Send>;

pub(super) struct Recovery {
    worker: mpsc::Sender<Job>,
    last: Option<Draft>,
    next_write: u64,
    writing: Option<u64>,
    pending: Option<Pending>,
    pub open: bool,
    restoring: bool,
    failed: bool,
}

impl Recovery {
    pub fn new() -> (Self, JoinHandle<()>) {
        let root = settings::config_dir().map(|directory| directory.join("etherisub/recovery"));
        let pending = root.as_deref().and_then(Store::newest);
        let (worker, receive) = mpsc::channel::<Job>();
        let thread = std::thread::spawn(move || {
            let mut store = Store {
                root,
                session: None,
            };
            for job in receive {
                job(&mut store);
            }
        });
        (
            Self {
                worker,
                last: None,
                next_write: 0,
                writing: None,
                pending,
                open: false,
                restoring: false,
                failed: false,
            },
            thread,
        )
    }

    fn task<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Store) -> T + Send + 'static,
    ) -> async_channel::Receiver<T> {
        let (send, receive) = async_channel::bounded(1);
        let _ = self.worker.send(Box::new(move |store| {
            let _ = send.try_send(work(store));
        }));
        receive
    }

    pub fn available(&self) -> bool {
        self.pending.is_some()
    }

    pub fn persist_session(&self, update: super::session::Update) {
        let _ = self.worker.send(Box::new(move |_| {
            if let Err(error) = update.persist() {
                eprintln!("Save Etherisub session: {error:#}");
            }
        }));
    }
}

impl Store {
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
        candidates.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.0));
        candidates.into_iter().find_map(|(_, directory)| {
            let lock = File::options()
                .read(true)
                .write(true)
                .open(directory.join("lock"))
                .ok()?;
            lock.try_lock().ok()?;
            let checkpoint: Checkpoint = ciborium::from_reader(std::io::BufReader::new(
                File::open(directory.join(CHECKPOINT)).ok()?,
            ))
            .ok()?;
            let draft = Draft {
                project: crate::formats::recovery_project(&checkpoint.project).ok()?,
                source: checkpoint.source,
            };
            Some(Pending {
                lock,
                directory,
                draft,
            })
        })
    }

    fn save(&mut self, draft: &Draft) -> Result<()> {
        let root = self
            .root
            .as_deref()
            .context("No recovery directory is available")?;
        if self.session.is_none() {
            self.session = Some(Session::new(root)?);
        }
        let directory = self.session.as_ref().unwrap().dir.path();
        let mut file = NamedTempFile::new_in(directory)?;
        let mut project = Vec::new();
        crate::formats::encode(
            &draft.project,
            crate::formats::Format::Project,
            &mut project,
        )?;
        let checkpoint = Checkpoint {
            project: project.into(),
            source: draft.source.clone(),
        };
        ciborium::into_writer(&checkpoint, &mut file)?;
        file.as_file().sync_all()?;
        file.persist(directory.join(CHECKPOINT))?;
        Ok(())
    }

    fn clear(&mut self) -> Result<()> {
        if let Some(session) = self.session.as_ref() {
            let result = fs::remove_file(session.dir.path().join(CHECKPOINT));
            if let Err(error) = result
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(error.into());
            }
        }
        Ok(())
    }

    fn next(&self) -> Option<Pending> {
        self.root.as_deref().and_then(Self::newest)
    }
}

impl Drop for Store {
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
        let in_flight = self.recovery.writing.take().is_some();
        let published = self.recovery.last.take().is_some();
        if in_flight || published {
            let task = self.recovery.task(Store::clear);
            cx.spawn(async move |editor, cx| {
                if let Ok(Err(error)) = task.recv().await {
                    let _ = editor.update(cx, |editor, cx| {
                        editor.report(format!("Could not clear recovery data: {error:#}"), cx);
                    });
                }
            })
            .detach();
        }
    }

    pub(super) fn autosave(&mut self, cx: &mut Context<Self>) {
        if self.recovery.restoring {
            return;
        }
        if !self.project_dirty() {
            self.discard_current_recovery(cx);
            return;
        }
        let source = self.document.path.as_deref().or_else(|| {
            self.document
                .embedded
                .as_ref()
                .map(|track| track.path.as_path())
        });
        if self.recovery.writing.is_some() {
            return;
        }
        let project = self.project_snapshot();
        if self
            .recovery
            .last
            .as_ref()
            .is_some_and(|last| last.project == project && last.source.as_deref() == source)
        {
            return;
        }
        let draft = Draft {
            project,
            source: source.map(Path::to_owned),
        };
        let id = self.recovery.next_write;
        self.recovery.next_write += 1;
        self.recovery.writing = Some(id);
        let task = self.recovery.task(move |store| {
            let result = store.save(&draft);
            (draft, result)
        });
        cx.spawn(async move |editor, cx| {
            let Ok((draft, result)) = task.recv().await else {
                return;
            };
            let _ = editor.update(cx, |editor, cx| {
                if editor.recovery.writing == Some(id) {
                    editor.recovery.writing = None;
                    if result.is_ok() {
                        editor.recovery.last = Some(draft);
                    }
                    editor.report_autosave(result, cx);
                }
            });
        })
        .detach();
    }

    fn report_autosave(&mut self, result: Result<()>, cx: &mut Context<Self>) {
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
        if std::mem::take(&mut self.reopen_after_recovery) {
            self.open_recent_project(window, cx);
        }
        cx.notify();
    }

    fn discard_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.recovery.pending.take() else {
            return;
        };
        let task = self.recovery.task(move |store| {
            let result = pending.remove();
            (store.next(), result)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let Ok((next, result)) = task.recv().await else {
                return;
            };
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.recovery.pending = next;
                if !editor.recovery.available() {
                    editor.dismiss_recovery(window, cx);
                }
                if let Err(error) = result {
                    editor.report(format!("Could not discard recovery data: {error:#}"), cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn restore_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.recovery.pending.take() else {
            return;
        };
        self.recovery.writing = None;
        self.recovery.restoring = true;
        let task = self.recovery.task(move |store| {
            if let Err(error) = store.save(&pending.draft) {
                return Err((Box::new(pending), error));
            }
            let mut draft = Draft {
                project: pending.draft.project.clone(),
                source: pending.draft.source.clone(),
            };
            draft.project.separate_layer_overlaps();
            let remove_result = pending.remove();
            Ok((store.next(), draft, remove_result))
        });
        cx.spawn_in(window, async move |editor, cx| {
            let Ok(result) = task.recv().await else {
                return;
            };
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.recovery.restoring = false;
                match result {
                    Ok((next, draft, remove_result)) => {
                        editor.recovery.pending = next;
                        editor.dismiss_recovery(window, cx);
                        let origin = draft.source.clone().or_else(|| draft.project.media.clone());
                        editor.install_project(
                            draft.project.clone(),
                            origin,
                            false,
                            Vec::new(),
                            window,
                            cx,
                        );
                        editor.recovery.last = Some(draft);
                        editor.document.path = None;
                        editor.document.reset_history(false);
                        if let Err(error) = remove_result {
                            editor.report(
                                format!(
                                    "Project recovered. Could not clear the old draft: {error:#}"
                                ),
                                cx,
                            );
                        } else {
                            editor.status(
                                "Recovered unsaved changes. Save the project to keep them.",
                                cx,
                            );
                        }
                    }
                    Err((pending, error)) => {
                        editor.recovery.pending = Some(*pending);
                        editor.report(
                            format!("Could not preserve the recovered draft: {error:#}"),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_with_recovery(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.recovery.restoring
            || self
                .video_render
                .as_ref()
                .is_some_and(super::media_workflows::VideoRender::running)
        {
            return false;
        }
        self.finish_inline(false, window, cx);
        self.finish_cue_list_edit(false, window, cx);
        self.finish_layer_edit(false, window, cx);
        self.finish_history();
        if self.project_dirty() {
            if self.unsaved.is_none() {
                self.confirm_unsaved(unsaved::Target::Close, window, cx);
            }
            false
        } else {
            self.remember_playhead();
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
                                editor.reopen_after_recovery = false;
                                editor.dismiss_recovery(window, cx);
                                if editor.project_dirty() {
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
    use super::{Draft, Project, Store};
    use anyhow::Result;

    #[test]
    fn dirty_draft_survives_exit_and_open_sessions_are_ignored() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().to_owned();
        let mut store = Store {
            root: Some(path.clone()),
            session: None,
        };
        let mut project = Project::default();
        project.add(1.0, 3.0, "Draft");
        store.save(&Draft {
            project: project.clone(),
            source: None,
        })?;
        assert!(Store::newest(&path).is_none());
        drop(store);
        let pending = Store::newest(&path).expect("closed session's draft");
        assert_eq!(pending.draft.project, project);
        pending.remove()?;
        assert!(Store::newest(&path).is_none());
        Ok(())
    }
}
