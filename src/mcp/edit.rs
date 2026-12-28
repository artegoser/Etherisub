use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;

use crate::model::{CuePlacement, Project};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    revision: String,
    #[serde(default)]
    pub dry_run: bool,
    operations: Vec<Edit>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Edit {
    Add {
        start: f64,
        end: f64,
        text: String,
        layer: Option<i32>,
        actor: Option<String>,
        style: Option<String>,
    },
    Update {
        id: u64,
        start: Option<f64>,
        end: Option<f64>,
        text: Option<String>,
        layer: Option<i32>,
        actor: Option<String>,
        style: Option<String>,
    },
    Move {
        ids: BTreeSet<u64>,
        seconds: f64,
    },
    Merge {
        ids: BTreeSet<u64>,
    },
    Split {
        id: u64,
        at: Option<usize>,
    },
    Delete {
        ids: BTreeSet<u64>,
    },
}

pub fn tool() -> Value {
    let ids = json!({"type":"array","items":{"type":"integer","minimum":1},"minItems":1,"uniqueItems":true});
    let variant = |op: &str, fields: Value, required: &[&str]| {
        let mut fields = fields;
        fields["op"] = json!({"const":op,"type":"string"});
        let mut required = required.to_vec();
        required.push("op");
        json!({"type":"object","properties":fields,"required":required,"additionalProperties":false})
    };
    let fields = json!({
        "start":{"type":"number","minimum":0},"end":{"type":"number","exclusiveMinimum":0},
        "text":{"type":"string"},"layer":{"type":"integer"},"actor":{"type":"string"},
        "style":{"type":"string","description":"Existing style name or empty to detach"}
    });
    let mut update = fields.clone();
    update["id"] = json!({"type":"integer"});
    let variants = [
        variant("add", fields, &["start", "end", "text"]),
        variant("update", update, &["id"]),
        variant(
            "move",
            json!({"ids":ids,"seconds":{"type":"number","description":"Signed offset"}}),
            &["ids", "seconds"],
        ),
        variant("merge", json!({"ids":ids}), &["ids"]),
        variant(
            "split",
            json!({"id":{"type":"integer"},"at":{"type":"integer","minimum":1,"description":"Split after this many graphemes, or omit for automatic split"}}),
            &["id"],
        ),
        variant("delete", json!({"ids":ids}), &["ids"]),
    ];
    json!({
        "name":"edit_subtitles",
        "description":"Apply an ordered batch in one undo step to the open project. Read project first for revision and IDs. Times in seconds. Add uses the nearest free layer. Merge at least two cues in time order. Returns affected IDs per operation. Does not save to disk.",
        "inputSchema":{"type":"object","required":["revision","operations"],"additionalProperties":false,"properties":{
            "revision":{"type":"string"},"dry_run":{"type":"boolean","default":false,"description":"Validate and return predicted IDs and changes without modifying the editor."},
            "operations":{"type":"array","minItems":1,"items":{"oneOf":variants}}
        }}
    })
}

impl Batch {
    pub fn apply(self, source: &Project, revision: &str) -> Result<(Project, Vec<Vec<u64>>)> {
        ensure!(
            self.revision == revision,
            "The project changed. Read project again before editing."
        );
        ensure!(
            !self.operations.is_empty(),
            "Provide at least one operation"
        );
        let mut draft = source.clone();
        let mut results = Vec::new();
        // A newly added or split cue must not inherit a deleted cue's selection.
        let mut last_id = source.cues.iter().map(|cue| cue.id).max().unwrap_or(0);
        for (i, op) in self.operations.into_iter().enumerate() {
            let creates = matches!(op, Edit::Add { .. } | Edit::Split { .. });
            let mut ids = op
                .apply(&mut draft)
                .with_context(|| format!("Operation {}", i + 1))?;
            if creates {
                last_id += 1;
                ensure!(last_id < u64::MAX, "No free cue ID");
                let id = ids.last_mut().context("Missing new cue ID")?;
                if *id != last_id {
                    let cue = draft
                        .cues
                        .iter_mut()
                        .find(|c| c.id == *id)
                        .context("Missing new cue")?;
                    cue.id = last_id;
                    *id = last_id;
                }
            }
            results.push(ids);
        }
        draft.validate()?;
        Ok((draft, results))
    }
}

fn check_ids(project: &Project, ids: &BTreeSet<u64>) -> Result<()> {
    ensure!(!ids.is_empty(), "Choose at least one subtitle");
    let found = project
        .cues
        .iter()
        .filter(|cue| ids.contains(&cue.id) && !cue.is_drawing())
        .count();
    ensure!(
        found == ids.len(),
        "Unknown subtitle ID or drawing selected"
    );
    Ok(())
}

impl Edit {
    fn apply(self, project: &mut Project) -> Result<Vec<u64>> {
        let (id, actor, style) = match self {
            Self::Add {
                start,
                end,
                text,
                layer,
                actor,
                style,
            } => {
                ensure!(start >= 0. && end > start, "Invalid subtitle interval");
                let id = project.add_layer_cue(start, end, text, layer.unwrap_or_default());
                ensure!(id < u64::MAX, "No free cue ID");
                (id, actor, style)
            }
            Self::Update {
                id,
                start,
                end,
                text,
                layer,
                actor,
                style,
            } => {
                let cue = project
                    .cues
                    .iter_mut()
                    .find(|c| c.id == id && !c.is_drawing())
                    .context("Unknown subtitle ID")?;
                if let Some(text) = text {
                    cue.replace_text(&text);
                }
                if start.is_some() || end.is_some() || layer.is_some() {
                    let placement = CuePlacement {
                        id,
                        start: start.unwrap_or(cue.start),
                        end: end.unwrap_or(cue.end),
                        layer: layer.unwrap_or(cue.layer),
                    };
                    project.place_cues(&[placement])?;
                }
                (id, actor, style)
            }
            Self::Move { ids, seconds } => {
                check_ids(project, &ids)?;
                project.shift_cues(&ids, seconds)?;
                return Ok(ids.into_iter().collect());
            }
            Self::Merge { ids } => {
                check_ids(project, &ids)?;
                return Ok(vec![project.merge_cues(&ids)?]);
            }
            Self::Split { id, at } => {
                let cue = project
                    .cues
                    .iter()
                    .find(|c| c.id == id)
                    .context("Unknown subtitle ID")?;
                let caret = at
                    .map(|at| {
                        cue.text
                            .grapheme_indices(true)
                            .nth(at)
                            .map(|(index, _)| index)
                            .context("Split outside text")
                    })
                    .transpose()?;
                return Ok(vec![id, project.split_cue(id, caret)?]);
            }
            Self::Delete { ids } => {
                check_ids(project, &ids)?;
                project.cues.retain(|c| !ids.contains(&c.id));
                return Ok(ids.into_iter().collect());
            }
        };
        if let Some(actor) = actor {
            project
                .cues
                .iter_mut()
                .find(|c| c.id == id)
                .context("Missing edited subtitle")?
                .layout
                .actor = actor;
        }
        if let Some(style) = style {
            ensure!(
                project.assign_style(
                    &BTreeSet::from([id]),
                    (!style.is_empty()).then_some(style.as_str())
                ),
                "Unknown style"
            );
        }
        Ok(vec![id])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn project() -> Project {
        let mut p = Project::default();
        p.add(1., 3., "Первый");
        p.add(5., 7., "Second");
        p.add(9., 10., "Other");
        p
    }
    fn batch(ops: Value) -> Batch {
        serde_json::from_value(json!({"revision":"r","operations":ops})).unwrap()
    }
    #[test]
    fn add_timed_subtitle() -> Result<()> {
        let (p, ids) = batch(json!([{"op":"add","start":2.5,"end":4,"text":"New","actor":"Ann"}]))
            .apply(&project(), "r")?;
        assert_eq!(ids, [vec![4]]);
        let c = &p.cues[3];
        assert_eq!(
            (c.start, c.end, c.text.as_str(), c.layout.actor.as_str()),
            (2.5, 4., "New", "Ann")
        );
        assert_ne!(c.layer, 0);
        Ok(())
    }
    #[test]
    fn update_preserves_appearance() -> Result<()> {
        let mut source = project();
        source.cues[1].bold = true;
        let (p, _) = batch(json!([{"op":"update","id":2,"text":"Updated","start":4.5,"end":8}]))
            .apply(&source, "r")?;
        let c = &p.cues[1];
        assert_eq!(
            (c.start, c.end, c.text.as_str(), c.bold),
            (4.5, 8., "Updated", true)
        );
        assert_eq!(p.cues[0], source.cues[0]);
        Ok(())
    }
    #[test]
    fn move_individual_and_group() -> Result<()> {
        let source = project();
        let (p, _) = batch(
            json!([{"op":"move","ids":[1,2],"seconds":0.5},{"op":"move","ids":[2],"seconds":-1.0}]),
        )
        .apply(&source, "r")?;
        assert_eq!((p.cues[0].start, p.cues[0].end), (1.5, 3.5));
        assert_eq!((p.cues[1].start, p.cues[1].end), (4.5, 6.5));
        assert_eq!(p.cues[2], source.cues[2]);
        Ok(())
    }
    #[test]
    fn merge_in_time_order() -> Result<()> {
        let (p, ids) = batch(json!([{"op":"merge","ids":[2,1]}])).apply(&project(), "r")?;
        let c = &p.cues[0];
        assert_eq!(
            (c.start, c.end, c.text.as_str()),
            (1., 7., "Первый\nSecond")
        );
        assert_eq!(ids, [vec![1]]);
        assert_eq!(p.cues.len(), 2);
        Ok(())
    }
    #[test]
    fn split_by_grapheme() -> Result<()> {
        let (p, ids) = batch(json!([{"op":"split","id":1,"at":3}])).apply(&project(), "r")?;
        let (a, b) = (&p.cues[0], p.cues.iter().find(|c| c.id == 4).unwrap());
        assert_eq!((&a.text[..], &b.text[..]), ("Пер", "вый"));
        assert_eq!((a.start, a.end, b.end), (1., b.start, 3.));
        assert_eq!(ids, [vec![1, 4]]);
        Ok(())
    }
    #[test]
    fn delete_only_chosen_ids() -> Result<()> {
        let (p, _) = batch(json!([{"op":"delete","ids":[1,3]}])).apply(&project(), "r")?;
        assert_eq!(p.cues, [project().cues[1].clone()]);
        Ok(())
    }
    #[test]
    fn large_batch_applies_in_order_or_fails_as_a_whole() -> Result<()> {
        let source = project();
        let mut ops: Vec<_> = (1..=162)
            .map(|i| json!({"op":"update","id":2,"text":i.to_string()}))
            .collect();
        let (draft, ids) = batch(json!(ops)).apply(&source, "r")?;
        assert_eq!(ids, vec![vec![2]; 162]);
        assert_eq!(draft.cues[1].text, "162");

        ops.push(json!({"op":"delete","ids":[999]}));
        let error = batch(json!(ops)).apply(&source, "r").unwrap_err();
        assert_eq!(error.to_string(), "Operation 163");
        assert_eq!(source, project());
        Ok(())
    }
    #[test]
    fn stale_or_invalid_batch_never_commits() {
        let p = project();
        assert!(batch(json!([])).apply(&p, "r").is_err());
        let ops = json!([{"op":"delete","ids":[1]},{"op":"move","ids":[2,90],"seconds":1}]);
        assert!(batch(ops).apply(&p, "r").is_err());
        assert!(
            batch(json!([{"op":"delete","ids":[1]}]))
                .apply(&p, "old")
                .is_err()
        );
        assert_eq!(p, project());
    }
}
