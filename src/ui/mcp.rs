use std::hash::{DefaultHasher, Hash, Hasher};

use anyhow::{Result, ensure};
use gpui::{App, Context, Global, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Editor;
use crate::mcp::{Access, Request};
use crate::model::Project;

#[derive(Default)]
pub(super) struct Session(Option<(Access, async_channel::Receiver<Request>)>);
impl Global for Session {}

impl Session {
    pub fn enabled(cx: &App) -> bool {
        cx.global::<Self>().0.is_some()
    }

    pub fn set(enabled: bool, cx: &mut App) -> Result<()> {
        cx.set_global(Self(enabled.then(Access::start).transpose()?));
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
    pub(super) fn watch_mcp(&self, window: &Window, cx: &mut Context<Self>) {
        cx.set_global(Session::default());
        cx.observe_global_in::<Session>(window,|_,window,cx|{
            let Some((_,receiver))=&cx.global::<Session>().0 else {return;};
            let receiver=receiver.clone();
            cx.spawn_in(window,async move |editor,cx|{
                while let Ok(request)=receiver.recv().await {
                    if receiver.is_closed(){ break; }
                    if editor.update_in(cx,|editor,window,cx|{
                        let result=editor.call_mcp(&request.name, request.args, window, cx);
                        let _=request.reply.send(result.map(|value|json!({"content":[{"type":"text","text":value.to_string()}]})));
                    }).is_err(){break;}
                }
            }).detach();
        }).detach();
    }

    fn revision(&self) -> String {
        let project = &self.document.project;
        let mut hash = DefaultHasher::new();
        self.document.path.hash(&mut hash);
        project.media.hash(&mut hash);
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
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Result<Value> {
        ensure!(name == "project", "Unknown tool");
        let mut state = snapshot(&self.document.project, args)?;
        state["revision"] = json!(self.revision());
        state["playhead"] = json!(self.playback.time);
        state["selected"] = json!(self.selected_cue_ids());
        state["media"]=json!(self.playback.info.as_ref().map(|info|json!({
            "video":info.video,"audio":info.audio,"duration":info.duration,"audio_track":info.selected_audio,
            "width":info.width,"height":info.height
        })));
        Ok(state)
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
