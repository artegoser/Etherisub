use crate::{
    formats,
    model::{
        Alignment, Project, Property, Value as KeyValue,
        track_tools::{CueStyle, valid_style_name},
    },
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) const FORMATS: [&str; 8] = ["srt", "ass", "ssa", "vtt", "webvtt", "ttml", "lrc", "eths"];

pub fn tools() -> Vec<Value> {
    let revision = json!({"type":"string"});
    let properties = Property::TRANSFORM
        .iter()
        .chain(Property::CLIP)
        .chain(Property::TYPE)
        .chain(Property::EFFECTS)
        .chain(&Property::COLORS)
        .chain([&Property::Feather])
        .collect::<Vec<_>>();
    let value = json!({"oneOf":[{"type":"number"},{"type":"array","items":{"type":"number","minimum":0,"maximum":255},"minItems":3,"maxItems":3}]});
    vec![
        super::tool(
            "get_styles",
            "Read named styles, usage and canvas size. Optionally inspect a cue's effective style at its start and animation tracks.",
            json!({"id":{"type":"integer"}}),
            &[],
        ),
        super::tool(
            "edit_styles",
            "Patch one named style and linked cues, preserving local overrides. To create, provide a new name and from_id to copy a cue. Assign via edit_subtitles. Values include size, outline, blur, fill_color and stroke_color (RGB 0..255), opacity (0..1).",
            json!({
                "revision":revision,"name":{"type":"string"},"from_id":{"type":"integer"},
                "font":{"type":"string"},"alignment":{"enum":["bottom_left","bottom","bottom_right","left","center","right","top_left","top","top_right"]},
                "margins":{"description":"Left, right, vertical in canvas pixels","type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":0}},
                "emphasis":{"description":"Bold, italic, underline, strike","type":"array","items":{"type":"boolean"},"minItems":4,"maxItems":4},
                "values":{"type":"object","additionalProperties":value}
            }),
            &["revision", "name"],
        ),
        super::tool(
            "edit_keyframes",
            "Set or delete keys on one cue in one undo step. Time at is seconds from the cue start. Position x/y is normalized, opacity is 0..1, rotation in degrees, colors RGB 0..255. Omit value to remove the key.",
            json!({
                "revision":revision,"id":{"type":"integer"},"keys":{"type":"array","minItems":1,"maxItems":200,"items":{"type":"object","additionalProperties":false,"required":["property","at"],"properties":{"property":{"enum":properties},"at":{"type":"number","minimum":0},"value":value}}}
            }),
            &["revision", "id", "keys"],
        ),
        super::tool(
            "export_subtitles",
            "Export current unsaved subtitles. With an absolute path, start a permanent export and poll export_status using job_id. Otherwise return a temporary path and warnings. Read before expiry or disconnect.",
            json!({"format":{"type":"string","enum":FORMATS},"path":{"type":"string"},"overwrite":{"type":"boolean","default":false}}),
            &["format"],
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    id: Option<u64>,
}

pub fn styles(p: &Project, args: Value) -> Result<Value> {
    let Read { id } = serde_json::from_value(args)?;
    let mut result =
        json!({"styles":p.styles,"usage":p.style_usage(),"width":p.width,"height":p.height});
    if let Some(id) = id {
        let cue = p.cues.iter().find(|c| c.id == id).context("Unknown cue")?;
        result["cue"] = json!({"id":id,"style":cue.style,"effective":CueStyle::from_cue(cue,cue.start),"tracks":cue.tracks});
    }
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StyleEdit {
    pub revision: String,
    name: String,
    from_id: Option<u64>,
    font: Option<String>,
    alignment: Option<Alignment>,
    margins: Option<[f64; 3]>,
    emphasis: Option<[bool; 4]>,
    #[serde(default)]
    values: BTreeMap<Property, KeyValue>,
}

impl StyleEdit {
    pub fn apply(self, p: &mut Project) -> Result<Value> {
        ensure!(valid_style_name(&self.name), "Invalid style name");
        ensure!(
            self.font
                .as_ref()
                .is_none_or(|s| !s.trim().is_empty() && !s.contains(['\n', '\r'])),
            "Invalid font"
        );
        ensure!(
            self.margins.is_none_or(|m| m.iter().all(|n| *n >= 0.)),
            "Invalid margins"
        );
        if let Some(id) = self.from_id {
            ensure!(
                !p.styles.contains_key(&self.name),
                "Style exists. Omit from_id to patch it."
            );
            let cue = p
                .cues
                .iter()
                .find(|c| c.id == id && !c.is_drawing())
                .context("Unknown text cue")?;
            p.styles
                .insert(self.name.clone(), CueStyle::from_cue(cue, cue.start));
        }
        ensure!(
            p.edit_style(&self.name, |style| {
                if let Some(font) = self.font {
                    style.font = font;
                }
                if let Some(alignment) = self.alignment {
                    style.alignment = alignment.into();
                }
                if let Some(margins) = self.margins {
                    style.margins = Some(margins);
                }
                if let Some(emphasis) = self.emphasis {
                    style.emphasis = emphasis;
                }
                for (prop, value) in self.values {
                    style.set_value(prop, value);
                }
            }),
            "Unknown style or invalid style property"
        );
        Ok(json!({"name":self.name,"style":p.styles[&self.name]}))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    pub revision: String,
    id: u64,
    keys: Vec<Key>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    property: Property,
    at: f64,
    value: Option<KeyValue>,
}

impl Keys {
    pub fn apply(self, p: &mut Project) -> Result<Value> {
        ensure!(
            (1..=200).contains(&self.keys.len()),
            "Expected 1 to 200 keys"
        );
        let cue = p
            .cues
            .iter_mut()
            .find(|c| c.id == self.id)
            .context("Unknown cue")?;
        for Key {
            property,
            at,
            value,
        } in self.keys
        {
            ensure!(
                at >= 0. && at <= cue.end - cue.start + 1e-8,
                "Key outside cue"
            );
            if let Some(value) = value {
                ensure!(
                    property.in_bounds(value),
                    "Invalid value for {}",
                    property.label()
                );
                if matches!(property, Property::X | Property::Y) {
                    cue.layout.automatic_placement = Some(false);
                }
                cue.key_property(property, cue.start + at);
                cue.set(property, cue.start + at, value);
            } else {
                let track = cue.track_mut(property);
                let index = track.key_at(at).context("No key at requested time")?;
                track.remove_key(index);
            }
        }
        Ok(json!({"id":cue.id,"tracks":cue.tracks}))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Export {
    format: String,
}

impl Export {
    pub(super) fn write(
        self,
        p: &Project,
        files: &super::files::Files,
        client: u32,
    ) -> Result<Value> {
        ensure!(
            FORMATS.contains(&self.format.as_str()),
            "Unsupported subtitle format"
        );
        let ext = if self.format == "webvtt" {
            "vtt"
        } else {
            &self.format
        };
        let output = files.create(&format!(".{ext}"))?;
        let format = formats::Format::from_path(&output)?;
        let mut file = std::fs::File::create(&output)?;
        let warnings = formats::encode(p, format, &mut file)?;
        drop(file);
        let info = json!({"format":ext,"warnings":warnings,"path":output.to_str().context("Unsupported temporary path")?,"expires_in_seconds":super::files::LIFETIME.as_secs()});
        files.keep(client, output)?;
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linked_styles() -> Result<()> {
        let mut p = Project::default();
        p.add(2., 4., "hello");
        p.save_style(1, "main", 2.);
        let edit: StyleEdit = serde_json::from_value(
            json!({"revision":"x","name":"main","font":"Serif","values":{"outline":5,"fill_color":[1,2,3]},"alignment":"top_right","margins":[5,7,9]}),
        )?;
        edit.apply(&mut p)?;
        p.validate()?;
        let cue = &p.cues[0];
        assert_eq!(cue.font, "Serif");
        assert_eq!(cue.layout.alignment, 9);
        assert_eq!(cue.layout.margins, Some([5., 7., 9.]));
        assert_eq!(cue.sample(Property::Outline, 2.), 5.);
        assert_eq!(cue.color(Property::FillColor, 2.), [1, 2, 3]);
        let result = styles(&p, json!({"id":1}))?;
        let read = &result["styles"]["main"];
        assert_eq!(read["font"], "Serif");
        assert_eq!(read["values"]["outline"], 5.);
        assert_eq!(read["values"]["fill_color"], json!([1., 2., 3.]));
        assert_eq!(read["alignment"], "top_right");
        assert_eq!(read["margins"], json!([5., 7., 9.]));
        assert_eq!(read, &result["cue"]["effective"]);
        Ok(())
    }

    #[test]
    fn animated_properties() -> Result<()> {
        let mut p = Project::default();
        p.add(2., 4., "hello");
        for (prop, a, b) in [
            (Property::X, 0.2, 0.8),
            (Property::Opacity, 0., 1.),
            (Property::Blur, 2., 10.),
        ] {
            let edit = |keys| {
                serde_json::from_value::<Keys>(json!({"revision":"x","id":1,"keys":keys})).unwrap()
            };
            let reply = edit(
                json!([{"property":prop,"at":0,"value":a},{"property":prop,"at":2,"value":b}]),
            )
            .apply(&mut p)?;
            assert!(reply["tracks"][serde_json::to_value(prop)?.as_str().unwrap()].is_object());
            p.validate()?;
            assert_eq!(p.cues[0].sample(prop, 2.), a);
            assert!((p.cues[0].sample(prop, 3.) - (a + b) / 2.).abs() < 1e-5);
            assert_eq!(p.cues[0].sample(prop, 4.), b);
            assert!(
                edit(json!([{"property":prop,"at":3,"value":b}]))
                    .apply(&mut p)
                    .is_err()
            );
            edit(json!([{"property":prop,"at":2}])).apply(&mut p)?;
            assert_eq!(p.cues[0].sample(prop, 4.), a);
        }
        Ok(())
    }

    #[test]
    fn export_round_trips() -> Result<()> {
        let mut p = Project::default();
        p.add(2., 4., "Unsaved text");
        let (_dir, files) = super::super::files::Files::start()?;
        for format in FORMATS {
            let info = Export {
                format: format.to_owned(),
            }
            .write(&p, &files, 1)?;
            let path = std::path::Path::new(info["path"].as_str().unwrap());
            let (decoded, _) = formats::read(path)?;
            assert_eq!(decoded.cues[0].text, "Unsaved text", "{format}");
            assert!(path.is_absolute());
            assert_eq!(
                path.extension().unwrap(),
                if format == "webvtt" { "vtt" } else { format }
            );
        }
        Ok(())
    }
}
