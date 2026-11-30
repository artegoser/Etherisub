use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use super::super::ass::{self, EVENT_FIELDS};
use crate::model::{AssDocument, AssLine};

#[derive(Serialize, Deserialize)]
pub(super) struct Catalog {
    sections: Vec<Section>,
}

#[derive(Serialize, Deserialize)]
struct Section {
    kind: SectionKind,
    entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum SectionKind {
    Preamble,
    Settings,
    Styles,
    LegacyStyles,
    ExtendedStyles,
    Events,
    Fonts,
    Images,
    Extension(String),
}

impl SectionKind {
    fn from_header(name: &str) -> Self {
        match name {
            "Script Info" => Self::Settings,
            "V4+ Styles" => Self::Styles,
            "V4 Styles" => Self::LegacyStyles,
            "V4++ Styles" => Self::ExtendedStyles,
            "Events" => Self::Events,
            "Fonts" => Self::Fonts,
            "Graphics" => Self::Images,
            _ => Self::Extension(name.to_owned()),
        }
    }

    fn header(&self) -> Option<&str> {
        Some(match self {
            Self::Preamble => return None,
            Self::Settings => "Script Info",
            Self::Styles => "V4+ Styles",
            Self::LegacyStyles => "V4 Styles",
            Self::ExtendedStyles => "V4++ Styles",
            Self::Events => "Events",
            Self::Fonts => "Fonts",
            Self::Images => "Graphics",
            Self::Extension(name) => name,
        })
    }

    fn tabular(&self) -> bool {
        matches!(
            self,
            Self::Styles | Self::LegacyStyles | Self::ExtendedStyles | Self::Events
        )
    }

    fn asset_name(&self) -> Option<&str> {
        match self {
            Self::Fonts => Some("fontname"),
            Self::Images => Some("filename"),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Entry {
    Field(Field),
    Style(Vec<Field>),
    Annotation {
        kind: String,
        fields: Vec<Field>,
    },
    Resource {
        name: String,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    Cue(u64),
    Note(String),
    ExtensionText(String),
}

#[derive(Serialize, Deserialize)]
struct Field {
    name: String,
    value: FieldValue,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FieldValue {
    Text(String),
    Number(f64),
    Color([u8; 4]),
}

fn field_name(name: &str) -> &str {
    match name {
        "PlayResX" => "canvas_width",
        "PlayResY" => "canvas_height",
        "LayoutResX" => "layout_width",
        "LayoutResY" => "layout_height",
        "Fontname" => "font_family",
        "Fontsize" => "font_size",
        "PrimaryColour" => "fill_color",
        "SecondaryColour" => "secondary_color",
        "OutlineColour" => "stroke_color",
        "TertiaryColour" => "legacy_stroke_color",
        "BackColour" => "shadow_color",
        _ => name,
    }
}

fn ass_field(name: &str) -> &str {
    match name {
        "canvas_width" => "PlayResX",
        "canvas_height" => "PlayResY",
        "layout_width" => "LayoutResX",
        "layout_height" => "LayoutResY",
        "font_family" => "Fontname",
        "font_size" => "Fontsize",
        "fill_color" => "PrimaryColour",
        "secondary_color" => "SecondaryColour",
        "stroke_color" => "OutlineColour",
        "legacy_stroke_color" => "TertiaryColour",
        "shadow_color" => "BackColour",
        _ => name,
    }
}

impl Field {
    fn read(name: &str, value: &str) -> Self {
        let name = field_name(name.trim()).to_owned();
        let value = if name.ends_with("_color") {
            ass::color(value).map(|color| {
                let [a, b, g, r] = color.to_be_bytes();
                FieldValue::Color([r, g, b, a])
            })
        } else if matches!(
            name.as_str(),
            "canvas_width"
                | "canvas_height"
                | "layout_width"
                | "layout_height"
                | "font_size"
                | "Bold"
                | "Italic"
                | "Underline"
                | "StrikeOut"
                | "ScaleX"
                | "ScaleY"
                | "Spacing"
                | "Angle"
                | "BorderStyle"
                | "Outline"
                | "Shadow"
                | "Alignment"
                | "Encoding"
                | "MarginL"
                | "MarginR"
                | "MarginV"
                | "WrapStyle"
                | "Layer"
        ) {
            value
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .map(FieldValue::Number)
        } else {
            None
        }
        .unwrap_or_else(|| FieldValue::Text(value.to_owned()));
        Self { name, value }
    }

    fn write_value(&self, out: &mut String) {
        match &self.value {
            FieldValue::Text(value) => out.push_str(value),
            FieldValue::Number(value) => {
                let _ = write!(out, "{value}");
            }
            FieldValue::Color([r, g, b, a]) => {
                let _ = write!(out, "&H{a:02X}{b:02X}{g:02X}{r:02X}");
            }
        }
    }
}

impl Catalog {
    pub fn from_document(document: &AssDocument) -> Self {
        let mut sections = vec![Section {
            kind: SectionKind::Preamble,
            entries: Vec::new(),
        }];
        let mut fields = EVENT_FIELDS.to_vec();
        let mut lines = document.lines.iter().peekable();
        let mut session_settings = false;
        while let Some(line) = lines.next() {
            let section = sections.last_mut().expect("preamble section");
            match line {
                AssLine::Dialogue(id) => section.entries.push(Entry::Cue(*id)),
                AssLine::Source(source) => {
                    let source = source.trim();
                    if source.is_empty() {
                        continue;
                    }
                    if let Some(name) = source.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                        session_settings = name.eq_ignore_ascii_case("Aegisub Project Garbage");
                        if session_settings {
                            continue;
                        }
                        let kind = SectionKind::from_header(name);
                        fields = if kind == SectionKind::Events {
                            EVENT_FIELDS.to_vec()
                        } else {
                            Vec::new()
                        };
                        sections.push(Section {
                            kind,
                            entries: Vec::new(),
                        });
                        continue;
                    }
                    if session_settings {
                        continue;
                    }
                    if let Some(comment) = source.strip_prefix(';') {
                        section.entries.push(Entry::Note(comment.to_owned()));
                        continue;
                    }
                    let Some((name, value)) = source.split_once(':') else {
                        section
                            .entries
                            .push(Entry::ExtensionText(source.to_owned()));
                        continue;
                    };
                    let value = value.trim_start();
                    if name == "Format" && section.kind.tabular() {
                        fields = value.split(',').map(str::trim).collect();
                    } else if section.kind.asset_name() == Some(name) {
                        let mut data = String::new();
                        while let Some(AssLine::Source(next)) = lines.peek() {
                            let next = next.trim();
                            if !next.bytes().all(|b| (33..=96).contains(&b))
                                || next.is_empty()
                                || (next.starts_with('[') && next.ends_with(']'))
                                || next.starts_with("filename:")
                                || next.starts_with("fontname:")
                            {
                                break;
                            }
                            data.push_str(next);
                            lines.next();
                        }
                        section.entries.push(Entry::Resource {
                            name: value.to_owned(),
                            bytes: unpack_resource(&data),
                        });
                    } else if section.kind.tabular() && !fields.is_empty() {
                        let record: Vec<_> = fields
                            .iter()
                            .copied()
                            .zip(value.splitn(fields.len(), ','))
                            .map(|(name, value)| Field::read(name, value))
                            .collect();
                        if name == "Style" {
                            section.entries.push(Entry::Style(record));
                        } else {
                            section.entries.push(Entry::Annotation {
                                kind: name.to_owned(),
                                fields: record,
                            });
                        }
                    } else {
                        section.entries.push(Entry::Field(Field::read(name, value)));
                    }
                }
            }
        }
        Self { sections }
    }

    pub fn compile(self, mut event_fields: impl FnMut(u64) -> Option<Vec<String>>) -> AssDocument {
        let mut lines = Vec::new();
        for section in self.sections {
            let mut active = Vec::new();
            if let Some(header) = section.kind.header() {
                if !lines.is_empty() {
                    lines.push(AssLine::Source(String::new()));
                }
                lines.push(AssLine::Source(format!("[{header}]")));
            }
            for entry in section.entries {
                let mut line = String::new();
                match entry {
                    Entry::Field(field) => {
                        let _ = write!(line, "{}: ", ass_field(&field.name));
                        field.write_value(&mut line);
                    }
                    Entry::Style(fields) => {
                        write_record_format(
                            &mut lines,
                            &mut active,
                            fields
                                .iter()
                                .map(|field| ass_field(&field.name).to_owned())
                                .collect(),
                        );
                        line = record_line("Style", &fields);
                    }
                    Entry::Annotation { kind, fields } => {
                        write_record_format(
                            &mut lines,
                            &mut active,
                            fields
                                .iter()
                                .map(|field| ass_field(&field.name).to_owned())
                                .collect(),
                        );
                        line = record_line(&kind, &fields);
                    }
                    Entry::Resource { name, bytes } => {
                        if let Some(asset_name) = section.kind.asset_name() {
                            lines.push(AssLine::Source(format!("{asset_name}: {name}")));
                            for row in pack_resource(&bytes).as_bytes().chunks(80) {
                                lines.push(AssLine::Source(
                                    String::from_utf8_lossy(row).into_owned(),
                                ));
                            }
                        }
                        continue;
                    }
                    Entry::Cue(id) => {
                        if let Some(fields) = event_fields(id) {
                            write_record_format(&mut lines, &mut active, fields);
                            lines.push(AssLine::Dialogue(id));
                        }
                        continue;
                    }
                    Entry::Note(note) => line = format!(";{note}"),
                    Entry::ExtensionText(text) => line = text,
                }
                lines.push(AssLine::Source(line));
            }
        }
        AssDocument { lines }
    }
}

fn record_line(name: &str, fields: &[Field]) -> String {
    let mut line = format!("{name}: ");
    for (index, field) in fields.iter().enumerate() {
        if index != 0 {
            line.push(',');
        }
        field.write_value(&mut line);
    }
    line
}

fn write_record_format(lines: &mut Vec<AssLine>, active: &mut Vec<String>, fields: Vec<String>) {
    if *active != fields {
        lines.push(AssLine::Source(format!("Format: {}", fields.join(", "))));
        *active = fields;
    }
}

fn unpack_resource(data: &str) -> Vec<u8> {
    let mut word = 0_u16;
    let mut bits = 0;
    let mut output = Vec::new();
    for byte in data.bytes() {
        word = (word << 6) | u16::from(byte - 33);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((word >> bits) as u8);
            word &= (1 << bits) - 1;
        }
    }
    output
}

fn pack_resource(data: &[u8]) -> String {
    let mut output = String::new();
    let mut word = 0_u16;
    let mut bits = 0;
    for byte in data {
        word = (word << 8) | u16::from(*byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            output.push(char::from(((word >> bits) as u8 & 63) + 33));
        }
        word &= (1 << bits) - 1;
    }
    if bits > 0 {
        output.push(char::from(((word << (6 - bits)) as u8 & 63) + 33));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{pack_resource, unpack_resource};

    #[test]
    fn subtitle_resources_preserve_binary_bytes_at_each_length_boundary() {
        let data: Vec<_> = (0..=255).collect();
        for size in [0, 1, 2, 3, 5, 60, 63, 255, 256] {
            assert_eq!(unpack_resource(&pack_resource(&data[..size])), data[..size]);
        }
    }
}
