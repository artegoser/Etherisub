use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ass::{self, EVENT_FIELDS};
use crate::model::{AssEdits, AssEvent, AssField, Cue, Property};

/// The ASS attributes needed alongside the editable cue. Overrides identify
/// which controls are driven by the editor instead of the ASS style or tags.
#[derive(Serialize, Deserialize)]
pub(super) struct AssBinding {
    name: String,
    #[serde(default)]
    margins: [i32; 3],
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    format: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    attributes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "AssEdits::is_empty")]
    overrides: AssEdits,
}

impl AssBinding {
    pub(super) fn from_cue(cue: &Cue) -> Option<Self> {
        let event = cue.ass_event.as_ref()?;
        let fields = event.format.iter().zip(&event.values);
        let get = |key| {
            fields
                .clone()
                .find_map(|(name, value)| (name == key).then_some(value.as_str()))
                .unwrap_or("")
        };
        Some(Self {
            name: get("Style").trim().to_owned(),
            margins: ["MarginL", "MarginR", "MarginV"]
                .map(|column| get(column).trim().parse().unwrap_or_default()),
            format: if event.format == EVENT_FIELDS {
                Vec::new()
            } else {
                event.format.clone()
            },
            attributes: fields
                .filter(|(name, _)| !EVENT_FIELDS.contains(&name.as_str()))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            overrides: event.edits(cue),
        })
    }

    pub(super) fn restore(self, cue: &mut Cue, body: String) {
        let format = if self.format.is_empty() {
            EVENT_FIELDS.map(str::to_owned).to_vec()
        } else {
            self.format
        };
        let values = format
            .iter()
            .map(|column| match column.as_str() {
                "Layer" => cue.render_layer().to_string(),
                "Style" => self.name.clone(),
                "Name" => cue.layout.actor.replace([',', '\n', '\r'], ""),
                "MarginL" => self.margins[0].to_string(),
                "MarginR" => self.margins[1].to_string(),
                "MarginV" => self.margins[2].to_string(),
                "Effect" => cue.layout.effect.replace([',', '\n', '\r'], ""),
                "Text" => body.clone(),
                name => self.attributes.get(name).cloned().unwrap_or_default(),
            })
            .collect();
        let mut baseline = cue.clone();
        baseline.ass_event = None;
        let mut edits = self.overrides;
        if cue.original_placement.is_some() {
            let mut reset = baseline.clone();
            reset.reset_placement();
            // Reset placement remains comparable with the original placement preset.
            if reset.layout.alignment != cue.layout.alignment
                && edits.fields.remove(&AssField::Alignment)
            {
                baseline.layout.alignment = reset.layout.alignment;
            }
            for property in [Property::X, Property::Y, Property::Width] {
                if reset.tracks.get(&property) != cue.tracks.get(&property)
                    && edits.tracks.remove(&property)
                {
                    if let Some(track) = reset.tracks.remove(&property) {
                        baseline.tracks.insert(property, track);
                    } else {
                        baseline.tracks.remove(&property);
                    }
                }
            }
        }
        cue.ass_event = Some(Arc::new(AssEvent {
            line: String::new(),
            format,
            values,
            baseline: Box::new(baseline),
            edits,
        }));
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Spacing {
    SoftBreak,
    HardSpace,
}

#[derive(Serialize, Deserialize)]
struct SavedCue<T> {
    #[serde(flatten)]
    cue: T,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ass_style: Option<AssBinding>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    spacing: BTreeMap<usize, Spacing>,
}

pub(crate) fn serialize<S: Serializer>(cues: &[Cue], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(cues.iter().map(|cue| {
        SavedCue {
            cue,
            ass_style: AssBinding::from_cue(cue),
            spacing: ass::source_spacing(cue)
                .into_iter()
                .filter_map(|(character, escape)| {
                    let spacing = match escape {
                        "\\n" => Spacing::SoftBreak,
                        "\\h" => Spacing::HardSpace,
                        _ => return None,
                    };
                    Some((character, spacing))
                })
                .collect(),
        }
    }))
}

pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Cue>, D::Error> {
    let rows = Vec::<SavedCue<Cue>>::deserialize(deserializer)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let mut cue = row.cue;
            if let Some(binding) = row.ass_style {
                let body = ass::current_body(&cue, |character| match row.spacing.get(&character) {
                    Some(Spacing::SoftBreak) => Some("\\n"),
                    Some(Spacing::HardSpace) => Some("\\h"),
                    None => None,
                });
                binding.restore(&mut cue, body);
            }
            cue
        })
        .collect())
}
