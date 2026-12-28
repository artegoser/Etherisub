use std::hash::{DefaultHasher, Hash, Hasher};

use anyhow::{Context as _, Result, ensure};
use gpui::{App, Context, Global, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Editor;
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

fn snapshot(project: &Project, args: Value) -> Result<Value> {
    let Page { offset, limit } = serde_json::from_value(args)?;
    let limit = limit.unwrap_or(50);
    ensure!(
        (1..=200).contains(&limit),
        "Use a page size between 1 and 200"
    );
    let cues: Vec<_> = project
        .sorted()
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
    Ok(
        json!({"fps":project.fps,"total":project.cues.len(),"offset":offset,"cues":cues,
        "styles":project.styles.keys().collect::<Vec<_>>(),"layers":project.layers}),
    )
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
        if cx.global::<super::settings::Settings>().mcp_on_startup
            && let Err(error) = Session::set(true, cx)
        {
            self.report(format!("Couldn’t start MCP. {error:#}"), cx);
        }
    }

    fn revision(&self) -> String {
        let project = &self.document.project;
        let mut hash = DefaultHasher::new();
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
        args: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Reply> {
        if matches!(name, "video_stream" | "audio_clip" | "video_clip") {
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
            };
            return Ok(Reply::Media(source, name.to_owned(), args));
        }
        if name == "edit_subtitles" {
            let batch: Batch = serde_json::from_value(args)?;
            return self.edit_subtitles(batch, window, cx).map(Reply::Text);
        }
        ensure!(name == "project", "Unknown tool");
        let mut state = snapshot(&self.document.project, args)?;
        state["revision"] = json!(self.revision());
        state["playhead"] = json!(self.playback.time);
        state["selected"] = json!(self.selected_cue_ids());
        state["media"] = json!(self.playback.info.as_ref().map(|info| {
            json!({
                "video": info.video, "audio": info.audio, "duration": info.duration,
                "video_track": info.selected_video, "audio_track": info.selected_audio,
                "width": info.width, "height": info.height
            })
        }));
        Ok(Reply::Text(state))
    }

    fn edit_subtitles(
        &mut self,
        batch: Batch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value> {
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
        let page = snapshot(&p, json!({"offset":1,"limit":1}))?;
        assert_eq!(page["total"], 2);
        assert_eq!(page["cues"][0]["text"], "edited");
        assert_eq!(page["cues"][0]["start"], 3.);
        assert!(snapshot(&p, json!({"limit":201})).is_err());
        Ok(())
    }
}
