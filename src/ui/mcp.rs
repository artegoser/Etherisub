mod controls;
mod projects;
mod sync;

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use anyhow::{Context as _, Result, ensure};
use gpui::{App, Context, Global, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Editor, Save, Tab};
use crate::mcp::{
    Access, Reply, Request, authoring,
    edit::Batch,
    inspect::{self, Revisions},
    media::Source,
};
use crate::model::Project;

#[derive(Default)]
pub(super) struct Session(Option<(Access, async_channel::Receiver<Request>)>);
impl Global for Session {}

impl Session {
    pub fn enabled(cx: &App) -> bool {
        cx.global::<Self>().0.is_some()
    }

    pub fn set(enabled: bool, cx: &mut App) -> Result<()> {
        if Self::enabled(cx) != enabled {
            cx.set_global(Self(enabled.then(Access::start).transpose()?));
        }
        Ok(())
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Page {
    offset: usize,
    limit: Option<usize>,
    start: Option<f64>,
    end: Option<f64>,
    ids: Option<BTreeSet<u64>>,
    selected: bool,
    text: Option<String>,
    regex: Option<String>,
    speaker: Option<String>,
    layer: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AtTime {
    time: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    ids: BTreeSet<u64>,
    revision: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Since {
    since: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    revision: String,
}

fn snapshot(project: &Project, page: Page, selected: &BTreeSet<u64>) -> Result<Value> {
    let limit = page.limit.unwrap_or(50);
    let offset = page.offset;
    let start = page.start.unwrap_or(0.);
    let end = page.end.unwrap_or(f64::INFINITY);
    ensure!(start >= 0. && end > start, "Invalid time range");
    let pattern = page.regex.as_deref().map(regex::Regex::new).transpose()?;
    let query = page.text.map(|text| text.to_lowercase());
    ensure!(
        (1..=200).contains(&limit),
        "Use a page size between 1 and 200"
    );
    let mut matches: Vec<_> = project
        .cues
        .iter()
        .filter(|cue| {
            cue.start < end
                && cue.end > start
                && (!page.selected || selected.contains(&cue.id))
                && page.ids.as_ref().is_none_or(|ids| ids.contains(&cue.id))
                && pattern.as_ref().is_none_or(|re| re.is_match(&cue.text))
                && page
                    .speaker
                    .as_ref()
                    .is_none_or(|actor| actor == &cue.layout.actor)
                && page.layer.is_none_or(|layer| layer == cue.layer)
                && query
                    .as_ref()
                    .is_none_or(|text| cue.text.to_lowercase().contains(text))
        })
        .collect();
    matches.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.id.cmp(&b.id)));
    let total = matches.len();
    let cues: Vec<_> = matches
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(inspect::summary)
        .collect();
    Ok(json!({"total":total,"offset":offset,"cues":cues}))
}

impl Editor {
    pub(super) fn watch_mcp(&mut self, window: &Window, cx: &mut Context<Self>) {
        cx.set_global(Session::default());
        cx.observe_global_in::<Session>(window, |_, window, cx| {
            let Some((_, receiver)) = &cx.global::<Session>().0 else {
                return;
            };
            let receiver = receiver.clone();
            cx.spawn_in(window, async move |editor, cx| {
                let mut revisions = Revisions::default();
                while let Ok(mut request) = receiver.recv().await {
                    if receiver.is_closed() {
                        break;
                    }
                    let prepared = if matches!(
                        request.name.as_str(),
                        "new_project"
                            | "close_project"
                            | "save_as"
                            | "open_project"
                            | "load_media"
                            | "import_subtitles"
                            | "switch_track"
                    ) {
                        let job = editor.update_in(cx, |editor, window, cx| {
                            editor.prepare_project(
                                request.name.clone(),
                                request.args.take(),
                                window,
                                cx,
                            )
                        });
                        match job {
                            Ok(Ok(task)) => Some(task.await),
                            Ok(Err(error)) => Some(Err(error)),
                            Err(_) => break,
                        }
                    } else {
                        None
                    };
                    let sync = if request.name == "sync_subtitles" {
                        let job = editor.update_in(cx, |editor, window, cx| {
                            editor.estimate_sync(request.args.take(), window, cx)
                        });
                        match job {
                            Ok(Ok(task)) => Some(task.await),
                            Ok(Err(error)) => Some(Err(error)),
                            Err(_) => break,
                        }
                    } else {
                        None
                    };
                    if receiver.is_closed() {
                        break;
                    }
                    let result = editor.update_in(cx, |editor, window, cx| {
                        ensure!(
                            std::time::Instant::now() < request.deadline,
                            "Request expired"
                        );
                        let result = if let Some(action) = prepared {
                            editor.finish_project(action?, window, cx)
                        } else if let Some(estimate) = sync {
                            editor.finish_sync(estimate?, window, cx)
                        } else {
                            editor.call_mcp(&request.name, request.args, &mut revisions, window, cx)
                        };
                        if let Ok(Reply::Text(value)) = &result
                            && let Some(rev) = value["revision"].as_str()
                        {
                            revisions.remember(
                                editor.document.identity(),
                                rev,
                                &editor.document.project,
                                false,
                            );
                        }
                        result
                    });
                    let Ok(reply) = result else { break };
                    let _ = request.reply.send(reply);
                }
            })
            .detach();
        })
        .detach();
        if cx.global::<super::settings::Settings>().mcp_on_startup {
            // GPUI activates the global observer after the editor window is created.
            cx.defer_in(window, |editor, _, cx| {
                if let Err(error) = Session::set(true, cx) {
                    editor.report(format!("Couldn’t start MCP. {error:#}"), cx);
                }
            });
        }
    }

    fn revision(&self) -> String {
        let project: &Project = &self.document.project;
        let mut hash = DefaultHasher::new();
        self.document.revision().hash(&mut hash);
        self.episodes.revision.hash(&mut hash);
        self.document.path.hash(&mut hash);
        project.media.hash(&mut hash);
        self.episodes.active_index().hash(&mut hash);
        self.document
            .embedded
            .as_ref()
            .map(|t| t.index)
            .hash(&mut hash);
        for cue in &project.cues {
            (
                cue.id,
                cue.start.to_bits(),
                cue.end.to_bits(),
                &cue.text,
                cue.layer,
                &cue.style,
                &cue.layout.actor,
            )
                .hash(&mut hash);
        }
        format!("{:016x}", hash.finish())
    }

    fn call_mcp(
        &mut self,
        name: &str,
        mut args: Value,
        revisions: &mut Revisions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Reply> {
        if matches!(name, "export_status" | "cancel_export") {
            let id = args["job_id"].as_u64().context("Missing job_id")?;
            return Ok(Reply::JobStatus(id, name == "cancel_export"));
        }
        if matches!(name, "export_video" | "render_preview" | "export_audio")
            || name == "export_subtitles" && args.get("path").is_some()
        {
            ensure!(
                name == "export_subtitles" || !self.playback.loading,
                "Wait for media to load"
            );
            return Ok(Reply::Job(crate::mcp::jobs::Export::new(
                name,
                args,
                &self.document.project,
                self.playback.info.as_ref(),
            )?));
        }
        if name == "screenshot" {
            return Ok(Reply::Screenshot(crate::mcp::screenshot::Capture::window(
                window,
            )?));
        }
        if name == "list_tracks" {
            return Ok(Reply::Text(self.list_tracks()));
        }
        if matches!(
            name,
            "playback"
                | "get_ui_state"
                | "set_ui_state"
                | "focus_subtitle"
                | "step_frame"
                | "play_range"
                | "timeline_view"
                | "edit_markers"
        ) {
            return self.controls(name, args, window, cx);
        }
        if matches!(
            name,
            "video_stream"
                | "audio_clip"
                | "video_clip"
                | "video_frame"
                | "audio_activity"
                | "detect_scene_changes"
        ) {
            let info = self
                .playback
                .info
                .as_ref()
                .context("Open media in Etherisub first")?;
            let source = Source {
                path: self
                    .document
                    .project
                    .media
                    .clone()
                    .context("Missing media")?,
                duration: info.duration,
                audio: info.selected_audio,
                video: info.selected_video,
                subtitles: crate::mcp::media::capture_subtitles(
                    &self.document.project,
                    info,
                    name,
                    &mut args,
                )?,
            };
            return Ok(Reply::Media(source, name.to_owned(), args));
        }
        let project: &Project = &self.document.project;
        if matches!(
            name,
            "get_styles" | "analyze_subtitles" | "get_context" | "checkpoint" | "project_diff"
        ) {
            let revision = self.revision();
            let mut result = match name {
                "get_styles" => authoring::styles(project, args)?,
                "get_context" => inspect::context(project, args, self.playback.time)?,
                "analyze_subtitles" => inspect::analyze(project, args)?,
                "checkpoint" => {
                    let input: Revision = serde_json::from_value(args)?;
                    self.check_revision(&input.revision)?;
                    revisions.remember(self.document.identity(), &revision, project, true);
                    json!({"checkpoint":revision})
                }
                _ => {
                    let Since { since } = serde_json::from_value(args)?;
                    inspect::diff(
                        revisions.get(self.document.identity(), &since, false)?,
                        project,
                    )
                }
            };
            result["revision"] = json!(revision);
            return Ok(Reply::Text(result));
        }
        if matches!(name, "project" | "get_subtitles") {
            let selected = self.selected_cue_ids();
            let mut state = snapshot(
                &self.document.project,
                serde_json::from_value(args)?,
                &selected,
            )?;
            state["revision"] = json!(self.revision());
            if name == "project" {
                let project: &Project = &self.document.project;
                state["markers"] = json!(project.markers);
                state["capabilities"] = json!(
                    crate::mcp::tools()
                        .into_iter()
                        .map(|t| t["name"].clone())
                        .collect::<Vec<_>>()
                );
                state["path"] = json!(self.document.path);
                state["loading"] = json!(self.playback.loading);
                state["media_path"] = json!(project.media);
                state["width"] = json!(project.width);
                state["height"] = json!(project.height);
                state["fps"] = json!(project.fps);
                state["styles"] = json!(project.styles.keys().collect::<Vec<_>>());
                state["layers"] = json!(project.layers);
                state["dirty"] = json!(self.project_dirty());
                state["playhead"] = json!(self.playback.time);
                state["selected"] = json!(selected);
                state["media"] = json!(self.playback.info.as_ref().map(|info| {
                    json!({
                        "audio_tracks":info.audio_tracks.iter().map(|t|json!({"index":t.index,"codec":t.codec,"label":t.label()})).collect::<Vec<_>>(),
                        "video": info.video, "audio": info.audio, "duration": info.duration,
                        "video_track": info.selected_video, "audio_track": info.selected_audio,
                        "width": info.width, "height": info.height
                    })
                }));
            }
            return Ok(Reply::Text(state));
        }
        if name == "export_subtitles" {
            return Ok(Reply::Export(
                Box::new(project.clone()),
                serde_json::from_value(args)?,
            ));
        }
        self.require_idle(window, cx)?;
        match name {
            "edit_styles" | "edit_keyframes" => {
                let mut draft = project.clone();
                let mut result = if name == "edit_styles" {
                    let edit: authoring::StyleEdit = serde_json::from_value(args)?;
                    self.check_revision(&edit.revision)?;
                    edit.apply(&mut draft)?
                } else {
                    let edit: authoring::Keys = serde_json::from_value(args)?;
                    self.check_revision(&edit.revision)?;
                    edit.apply(&mut draft)?
                };
                draft.validate()?;
                if draft != *project {
                    self.apply_agent_edit(draft, window, cx);
                }
                result["revision"] = json!(self.revision());
                return Ok(Reply::Text(result));
            }
            "restore_checkpoint" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Restore {
                    revision: String,
                    checkpoint: String,
                }
                let Restore {
                    revision,
                    checkpoint,
                } = serde_json::from_value(args)?;
                self.check_revision(&revision)?;
                let saved = revisions.get(self.document.identity(), &checkpoint, true)?;
                ensure!(
                    saved.media == project.media
                        && saved.width == project.width
                        && saved.height == project.height
                        && saved.fps == project.fps,
                    "Media or canvas changed since checkpoint"
                );
                let mut draft = saved.clone();
                draft.frames = project.frames.clone();
                draft.playhead = project.playhead;
                draft.validate()?;
                self.apply_agent_edit(draft, window, cx);
            }
            "edit_subtitles" => {
                return self
                    .edit_subtitles(serde_json::from_value(args)?, window, cx)
                    .map(Reply::Text);
            }
            "seek" => {
                let AtTime { time } = serde_json::from_value(args)?;
                ensure!(
                    (0.0..=self.duration()).contains(&time),
                    "Time outside project"
                );
                self.seek(time, window, cx);
                self.reveal_time();
            }
            "select" => {
                let Selection { ids, revision } = serde_json::from_value(args)?;
                self.check_revision(&revision)?;
                ensure!(
                    self.document
                        .project
                        .cues
                        .iter()
                        .filter(|c| ids.contains(&c.id))
                        .count()
                        == ids.len(),
                    "Unknown subtitle ID"
                );
                self.clear_cue_selection(cx);
                if let Some(&id) = ids.first() {
                    self.select(id, false, window, cx);
                    match self.tab {
                        Tab::Cues => self.cue_tools.selected = ids,
                        Tab::Timeline => self.timeline_selection.clips = ids,
                    }
                } else {
                    self.sync_inspector(self.playback.time, true, window, cx);
                }
            }
            "undo" | "redo" | "save" => {
                let Revision { revision } = serde_json::from_value(args)?;
                self.check_revision(&revision)?;
                if name == "save" {
                    let path = self
                        .document
                        .path
                        .clone()
                        .context("Use Save As in Etherisub first")?;
                    let (done, result) = std::sync::mpsc::channel();
                    self.prepare_file(path, Save::Project, None, Some((done, true)), window, cx);
                    return Ok(Reply::Saving(result));
                }
                ensure!(
                    self.restore_history(name == "redo", window, cx),
                    "Nothing to {name}"
                );
            }
            _ => anyhow::bail!("Unknown tool"),
        }
        Ok(Reply::Text(
            json!({"playhead":self.playback.time,"selected":self.selected_cue_ids(),"revision":self.revision()}),
        ))
    }

    fn check_revision(&self, revision: &str) -> Result<()> {
        ensure!(
            revision == self.revision(),
            "The project changed. Read project again."
        );
        Ok(())
    }

    fn require_idle(&self, window: &Window, cx: &Context<Self>) -> Result<()> {
        let busy = !self.mcp_dialogs().is_empty()
            || self.episodes.renaming()
            || self.inspector.has_focus(window, cx)
            || self.inspector.scrubbing()
            || self.inspector.dragging_color(cx)
            || self.inline_edit.is_some()
            || self.cue_list_edit.is_some()
            || self.preview_drag.is_some()
            || self.vector_gesture.is_some()
            || self.timeline_drag.is_some()
            || self.audio_timeline.editing()
            || self.cue_range.is_some()
            || self.formatting_editor.drag.is_some()
            || self.formatting_editor.dragging_color;
        ensure!(!busy, "Finish the current editor interaction and retry");
        Ok(())
    }

    fn edit_subtitles(
        &mut self,
        batch: Batch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value> {
        let dry_run = batch.dry_run;
        let (draft, ids) = batch.apply(&self.document.project, &self.revision())?;
        if dry_run {
            return Ok(
                json!({"dry_run":true,"ids":ids,"revision":self.revision(),"diff":inspect::diff(&self.document.project,&draft)}),
            );
        }
        self.apply_agent_edit(draft, window, cx);
        Ok(json!({"revision":self.revision(),"ids":ids,"selected":self.selected}))
    }

    fn apply_agent_edit(&mut self, draft: Project, window: &mut Window, cx: &mut Context<Self>) {
        self.document.finish_caption_edit();
        self.finish_history();
        let old = std::mem::replace(&mut *self.document.project, draft);
        let project = &self.document.project;
        let exists = |id: &u64| project.index(*id).is_some();
        self.cue_tools.retain_selection(exists);
        self.timeline_selection.clips.retain(exists);

        if let Some(id) = self.selected {
            if let Some(after) = project.cue(id) {
                if let Some(before) = old.cues.iter().find(|c| c.id == id) {
                    self.timeline_selection
                        .remap_keys(before, after, self.property, &mut self.key);
                    if let Some((address, _)) = &self.formatting_editor.inline_key
                        && address.get(before) != address.get(after)
                    {
                        self.formatting_editor.inline_key = None;
                        self.formatting_editor.inline_keys.clear();
                    }
                }
            } else {
                // Only an already selected survivor can replace a removed primary cue.
                self.selected = match self.tab {
                    Tab::Cues => self.cue_tools.selected.first().copied(),
                    Tab::Timeline => self.timeline_selection.clips.first().copied(),
                };
                self.clear_key_selection();
                self.inspector.clear_selection();
                self.close_karaoke();
                self.leave_vector_edit();
                self.graph_range = None;
                self.playback.loop_cue = false;
            }
            self.selected_layer = self.cue().map(|cue| cue.layer);
        }
        self.note_change_preserving_keys(cx);
        if self.tab == Tab::Cues {
            self.cue_list_follow.preserve_scroll(self.selected);
        }
        self.sync_inspector(self.playback.time, true, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_pages_unsaved_cues_in_time_order() -> Result<()> {
        let mut p = Project::default();
        p.add(3., 4., "first");
        p.add(1., 2., "earlier");
        p.cues[0].replace_text("edited");
        p.cues[0].layout.actor = "Sam".into();
        p.cues[0].layer = 3;
        let selected = BTreeSet::from([p.cues[1].id]);
        let read = |v| snapshot(&p, serde_json::from_value(v)?, &selected);
        assert_eq!(read(json!({"speaker":"Sam"}))?["total"], 1);
        assert_eq!(read(json!({"speaker":"Sara"}))?["total"], 0);
        assert_eq!(read(json!({"regex":"^ear"}))?["cues"][0]["id"], 2);
        assert!(read(json!({"regex":"["})).is_err());
        assert_eq!(
            read(json!({"layer":3,"speaker":"Sam","regex":"ed$","limit":1}))?["cues"][0]["id"],
            1
        );
        assert_eq!(read(json!({"layer":3,"offset":1}))?["cues"], json!([]));
        assert_eq!(read(json!({"layer":0,"speaker":"Sam"}))?["total"], 0);
        let page = read(json!({"offset":1,"limit":1}))?;
        assert_eq!(page["total"], 2);
        assert_eq!(page["cues"][0]["text"], "edited");
        assert_eq!(page["cues"][0]["start"], 3.);
        assert!(read(json!({"limit":201})).is_err());
        assert!(read(json!({"start":3,"end":2})).is_err());
        assert_eq!(read(json!({"start":2,"end":3}))?["total"], 0);
        assert_eq!(
            read(json!({"ids":[p.cues[0].id]}))?["cues"][0]["text"],
            "edited"
        );
        assert_eq!(
            read(json!({"selected":true}))?["cues"][0]["text"],
            "earlier"
        );
        assert_eq!(read(json!({"text":"eDIT"}))?["total"], 1);
        assert_eq!(read(json!({"selected":true,"text":"edited"}))?["total"], 0);
        Ok(())
    }
}
