use std::collections::{BTreeMap, VecDeque};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::{Cue, Project, cue_tools::character_count};

pub fn tools() -> Vec<Value> {
    let count = json!({"type":"integer","minimum":0,"maximum":50,"default":3});
    let revision = json!({"type":"string"});
    vec![
        super::tool(
            "get_context",
            "Read a cue and its chronological neighbors by id or time in seconds. Defaults to the playhead. In a gap, prefers the following cue.",
            json!({"id":{"type":"integer"},"time":{"type":"number","minimum":0},"before":count,"after":count}),
            &[],
        ),
        super::tool(
            "analyze_subtitles",
            "Check reading speed (>17 characters/s), lines over 42 characters, durations under 1s, overlaps, suspicious gaps and editor validation issues. Times in seconds.",
            json!({"min_gap":{"type":"number","minimum":0,"default":0.08},"max_gap":{"type":"number","default":5},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}}),
            &[],
        ),
        super::tool(
            "checkpoint",
            "Pin this unsaved project revision for rollback. The last four distinct checkpoints are kept in this editor MCP session for the active document.",
            json!({"revision":revision}),
            &["revision"],
        ),
        super::tool(
            "restore_checkpoint",
            "Replace all unsaved changes since the checkpoint, including manual edits. Undoable. Does not save.",
            json!({"revision":revision,"checkpoint":revision}),
            &["revision", "checkpoint"],
        ),
        super::tool(
            "project_diff",
            "Compare current project with a checkpoint or one of the last eight revisions read or edited in this session. Pass the previous revision as since.",
            json!({"since":revision}),
            &["since"],
        ),
    ]
}

pub fn summary(cue: &Cue) -> Value {
    json!({"id":cue.id,"start":cue.start,"end":cue.end,"text":cue.text,"layer":cue.layer,
        "actor":cue.layout.actor,"style":cue.style,"drawing":cue.is_drawing()})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Around {
    id: Option<u64>,
    time: Option<f64>,
    before: Option<usize>,
    after: Option<usize>,
}

pub fn context(p: &Project, args: Value, playhead: f64) -> Result<Value> {
    let Around {
        id,
        time,
        before,
        after,
    } = serde_json::from_value(args)?;
    ensure!(id.is_none() || time.is_none(), "Use either id or time");
    let time = time.unwrap_or(playhead);
    let (before, after) = (before.unwrap_or(3), after.unwrap_or(3));
    ensure!(
        time >= 0. && before <= 50 && after <= 50,
        "Invalid context range"
    );
    let cues = p.sorted();
    let index = if let Some(id) = id {
        cues.iter()
            .position(|c| c.id == id)
            .context("Unknown subtitle ID")?
    } else {
        cues.iter()
            .position(|c| c.end > time)
            .unwrap_or(cues.len().saturating_sub(1))
    };
    let neighbors = cues[index.saturating_sub(before)..cues.len().min(index + after + 1)]
        .iter()
        .map(|c| summary(c))
        .collect::<Vec<_>>();
    Ok(json!({"focus":cues.get(index).map(|c|c.id),"cues":neighbors,"speakers":p.speakers}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Analysis {
    min_gap: Option<f64>,
    max_gap: Option<f64>,
    offset: Option<usize>,
    limit: Option<usize>,
}

pub fn analyze(p: &Project, args: Value) -> Result<Value> {
    let Analysis {
        min_gap,
        max_gap,
        offset,
        limit,
    } = serde_json::from_value(args)?;
    let (min, max) = (min_gap.unwrap_or(0.08), max_gap.unwrap_or(5.));
    let (offset, limit) = (offset.unwrap_or(0), limit.unwrap_or(100));
    ensure!(
        min >= 0. && max > min && (1..=200).contains(&limit),
        "Invalid analysis options"
    );
    let mut issues = p.cue_issues(|_, text| text.lines().any(|line| character_count(line) > 42));
    let mut coverage: Option<&Cue> = None;
    let mut rows = Vec::new();
    let mut total = 0;
    for cue in p.sorted() {
        let mut problems = issues.remove(&cue.id).unwrap_or_default();
        let mut relation = None;
        if !cue.is_drawing() {
            if let Some(prev) = coverage {
                let gap = cue.start - prev.end;
                if gap < -1e-6 {
                    problems.push("Overlap");
                } else if gap > 1e-6 && gap < min - 1e-6 {
                    problems.push("Short gap");
                } else if gap > max + 1e-6 {
                    problems.push("Long gap");
                }
                relation = Some(json!({"id":prev.id,"gap":gap}));
            }
            if coverage.is_none_or(|c| c.end < cue.end) {
                coverage = Some(cue);
            }
        }
        if problems.is_empty() {
            continue;
        }
        if total >= offset && rows.len() < limit {
            rows.push(json!({"id":cue.id,"start":cue.start,"end":cue.end,"issues":problems,"previous":relation,
                "characters_per_second":character_count(&cue.display_text()) as f64/(cue.end-cue.start)}));
        }
        total += 1;
    }
    Ok(json!({"total":total,"offset":offset,"results":rows}))
}

#[derive(Default)]
pub struct Revisions {
    document: u64,
    recent: VecDeque<(String, Project)>,
    pinned: VecDeque<(String, Project)>,
}
impl Revisions {
    pub fn remember(&mut self, document: u64, rev: &str, project: &Project, pin: bool) {
        if self.document != document {
            *self = Self {
                document,
                ..Self::default()
            };
        }
        let (queue, limit) = if pin {
            (&mut self.pinned, 4)
        } else {
            (&mut self.recent, 8)
        };
        if queue.back().is_some_and(|(r, _)| r == rev) {
            return;
        }
        queue.retain(|(r, _)| r != rev);
        if queue.len() == limit {
            queue.pop_front();
        }
        queue.push_back((rev.to_owned(), project.clone()));
    }

    pub fn get(&self, document: u64, rev: &str, pinned_only: bool) -> Result<&Project> {
        ensure!(document == self.document, "No snapshots of this document");
        self.pinned
            .iter()
            .chain(self.recent.iter().filter(|_| !pinned_only))
            .find(|(r, _)| r == rev)
            .map(|(_, p)| p)
            .context("Unknown or expired revision or checkpoint in this document")
    }
}

pub fn diff(before: &Project, after: &Project) -> Value {
    fn index(p: &Project) -> BTreeMap<u64, &Cue> {
        p.cues.iter().map(|c| (c.id, c)).collect()
    }
    let old = index(before);
    let new = index(after);
    let mut added = Vec::new();
    let mut changed = Vec::new();
    for (id, c) in &new {
        match old.get(id){
            None=>added.push(summary(c)),
            Some(prev) if prev!=c=>changed.push(json!({"id":id,"before":summary(prev),"after":summary(c),
                "tracks_changed":prev.tracks!=c.tracks,"layout_changed":prev.layout!=c.layout||prev.font!=c.font})),
            _=>{}
        }
    }
    let removed = old
        .iter()
        .filter(|(id, _)| !new.contains_key(id))
        .map(|(_, c)| summary(c))
        .collect::<Vec<_>>();
    let mut data = json!({"added":added,"removed":removed,"changed":changed});
    macro_rules! field {($name:ident)=>{if before.$name!=after.$name{
        data[stringify!($name)]=json!({"before":before.$name,"after":after.$name});
    }}}
    field!(markers);
    field!(layers);
    field!(styles);
    field!(speakers);
    field!(fps);
    field!(width);
    field!(height);
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coverage_and_readability() -> Result<()> {
        let mut p = Project::default();
        p.add(0., 10., "a".repeat(43));
        p.add(1., 1.5, "123456789");
        p.add(2., 3., "a".repeat(17));
        p.add(10., 15., format!("{}\n{}", "b".repeat(42), "b".repeat(42)));
        p.add(15.04, 17., "short gap");
        p.add(23., 25., "long gap");
        p.add(26., 28., "normal gap");
        let result = analyze(&p, json!({}))?;
        let rows = &result["results"];
        assert_eq!(
            rows[0]["issues"],
            json!(["Estimated subtitle line exceeds 42 characters"])
        );
        assert_eq!(
            rows[1]["issues"],
            json!(["Shorter than 1 second", "High reading speed", "Overlap"])
        );
        assert_eq!(rows[2]["issues"], json!(["Overlap"]));
        assert_eq!(rows[2]["previous"]["id"], 1);
        assert_eq!(rows[3]["issues"], json!(["Short gap"]));
        assert_eq!(rows[4]["issues"], json!(["Long gap"]));
        assert_eq!(result["total"], 5);
        Ok(())
    }
    #[test]
    fn context_with_actor() -> Result<()> {
        let mut p = Project::default();
        p.add(5., 6., "second");
        p.add(1., 3., "first");
        p.cues[0].layout.actor = "Sam".into();
        let data = context(&p, json!({}), 5.2)?;
        assert_eq!(data["focus"], 1);
        assert_eq!(data["cues"][1]["actor"], "Sam");
        assert_eq!(data["cues"][0]["end"], 3.);
        assert_eq!(context(&p, json!({"time":1.5}), 5.)?["focus"], 2);
        assert_eq!(
            context(&p, json!({"id":1,"before":0}), 1.)?["cues"][0]["start"],
            5.
        );
        Ok(())
    }
    #[test]
    fn snapshots_survive_edits_but_not_document_switches() -> Result<()> {
        let mut p = Project::default();
        p.add(1., 3., "unsaved");
        let mut snapshots = Revisions::default();
        snapshots.remember(1, "a", &p, true);
        snapshots.remember(1, "b", &p, false);
        p.cues[0].key_property(crate::model::Property::X, 1.5);
        assert_eq!(
            diff(snapshots.get(1, "b", false)?, &p)["changed"][0]["tracks_changed"],
            true
        );
        for i in 0..10 {
            p.cues[0].replace_text(&i.to_string());
            snapshots.remember(1, &i.to_string(), &p, false);
        }
        assert!(snapshots.get(1, "b", false).is_err());
        assert_eq!(snapshots.get(1, "a", true)?.cues[0].text, "unsaved");
        assert!(snapshots.get(2, "a", true).is_err());
        assert!(snapshots.get(1, "9", true).is_err());
        p.add(3., 4., "remove");
        let mut q = p.clone();
        q.add(6., 7., "added");
        q.cues.remove(1);
        q.markers.push(3.);
        q.save_style(1, "style", 1.);
        let changes = diff(&p, &q);
        assert_eq!(changes["added"][0]["id"], 3);
        assert_eq!(changes["removed"][0]["id"], 2);
        assert_eq!(changes["changed"][0]["after"]["style"], "style");
        assert_eq!(changes["markers"]["after"], json!([3.]));
        assert!(changes["styles"]["after"]["style"].is_object());
        Ok(())
    }
}
