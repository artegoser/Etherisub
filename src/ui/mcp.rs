use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use anyhow::{Context as _, Result, ensure};
use gpui::{App, Context, Global, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Editor, Save, Tab};
use crate::mcp::{Access, Reply, Request, edit::Batch, media::Source};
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
struct Revision {
    revision: String,
}

fn snapshot(project: &Project, page: Page, selected: &BTreeSet<u64>) -> Result<Value> {
    let limit = page.limit.unwrap_or(50);
    let offset = page.offset;
    let start = page.start.unwrap_or(0.);
    let end = page.end.unwrap_or(f64::INFINITY);
    ensure!(start >= 0. && end > start, "Invalid time range");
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
        .map(|cue| {
            json!({
                "id":cue.id,"start":cue.start,"end":cue.end,"text":cue.text,"layer":cue.layer,
                "actor":cue.layout.actor,"style":cue.style,"drawing":cue.is_drawing()
            })
        })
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
                while let Ok(request) = receiver.recv().await {
                    if receiver.is_closed() {
                        break;
                    }
                    let result = editor.update_in(cx, |editor, window, cx| {
                        editor.call_mcp(&request.name, request.args, window, cx)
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
        let project = &self.document.project;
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Reply> {
        if matches!(
            name,
            "video_stream" | "audio_clip" | "video_clip" | "video_frame"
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
        if matches!(name, "project" | "get_subtitles") {
            let selected = self.selected_cue_ids();
            let mut state = snapshot(
                &self.document.project,
                serde_json::from_value(args)?,
                &selected,
            )?;
            state["revision"] = json!(self.revision());
            if name == "project" {
                let project = &self.document.project;
                state["fps"] = json!(project.fps);
                state["styles"] = json!(project.styles.keys().collect::<Vec<_>>());
                state["layers"] = json!(project.layers);
                state["dirty"] = json!(self.project_dirty());
                state["playhead"] = json!(self.playback.time);
                state["selected"] = json!(selected);
                state["media"] = json!(self.playback.info.as_ref().map(|info| {
                    json!({
                        "video": info.video, "audio": info.audio, "duration": info.duration,
                        "video_track": info.selected_video, "audio_track": info.selected_audio,
                        "width": info.width, "height": info.height
                    })
                }));
            }
            return Ok(Reply::Text(state));
        }
        self.require_idle(window, cx)?;
        match name {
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
                    self.prepare_file(path, Save::Project, None, Some(done), window, cx);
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
        let busy = self.unsaved.is_some()
            || self.recovery.open
            || self.episodes.renaming()
            || self.export_review.is_some()
            || self.ass_source.is_some()
            || self.file_picker.is_some()
            || self.video_render.is_some()
            || self.track_sync.is_some()
            || self.media_job.is_some()
            || self.inspector.font.confirming()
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
        let (draft, ids) = batch.apply(&self.document.project, &self.revision())?;
        let focus = ids
            .iter()
            .rev()
            .flatten()
            .find(|id| draft.cues.iter().any(|cue| cue.id == **id))
            .copied();
        self.document.finish_caption_edit();
        self.finish_history();
        self.deselect(cx);
        *self.document.project = draft;
        self.note_change(cx);
        if let Some(id) = focus {
            self.select(id, false, window, cx);
        } else {
            self.sync_inspector(self.playback.time, true, window, cx);
        }
        self.status("Agent edited subtitles · Undo to revert", cx);
        Ok(json!({"revision":self.revision(),"ids":ids,"selected":self.selected}))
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
        let selected = BTreeSet::from([p.cues[1].id]);
        let read = |v| snapshot(&p, serde_json::from_value(v)?, &selected);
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
