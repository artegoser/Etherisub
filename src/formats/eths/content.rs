use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use super::super::{
    ass,
    ass_drawing::{self, Path},
};
use crate::model::{
    AssOverride, Cue,
    vector::{Geometry, Mask, Shape},
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Part {
    Text {
        text: String,
    },
    SoftBreak,
    HardSpace,
    Drawing {
        path: Geometry,
    },
    Shape {
        shape: Shape,
    },
    Mask {
        mask: Mask,
    },
    Formatting {
        operations: Vec<Operation>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        comment: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Operation {
    operation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<Argument>,
    #[serde(default)]
    descendants: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Argument {
    Number(f64),
    Text(String),
    Tuple(Vec<Scalar>),
    Color { rgb: [u8; 3], alpha: u8 },
    Opacity { opacity: u8 },
    Mask { scale: Option<u8>, path: Geometry },
    Animation(Vec<Scalar>),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scalar {
    Number(f64),
    Text(String),
}

impl Scalar {
    fn compile(&self, out: &mut String) {
        match self {
            Self::Number(value) => {
                let _ = write!(out, "{value}");
            }
            Self::Text(value) => out.push_str(value),
        }
    }
}

const OPERATIONS: &[(&str, &str)] = &[
    ("1c", "fill_color"),
    ("c", "fill_color"),
    ("2c", "secondary_color"),
    ("3c", "stroke_color"),
    ("4c", "shadow_color"),
    ("alpha", "opacity"),
    ("1a", "fill_opacity"),
    ("2a", "secondary_opacity"),
    ("3a", "stroke_opacity"),
    ("4a", "shadow_opacity"),
    ("an", "alignment"),
    ("a", "legacy_alignment"),
    ("pos", "position"),
    ("move", "motion"),
    ("org", "origin"),
    ("clip", "clip"),
    ("iclip", "inverse_clip"),
    ("fn", "font_family"),
    ("fs", "font_size"),
    ("fe", "font_encoding"),
    ("b", "font_weight"),
    ("i", "italic"),
    ("u", "underline"),
    ("s", "strikethrough"),
    ("fscx", "scale_x"),
    ("fscy", "scale_y"),
    ("fsc", "scale"),
    ("frx", "rotation_x"),
    ("fry", "rotation_y"),
    ("frz", "rotation_z"),
    ("fr", "rotation_z"),
    ("fax", "shear_x"),
    ("fay", "shear_y"),
    ("fsp", "letter_spacing"),
    ("bord", "stroke_width"),
    ("xbord", "stroke_width_x"),
    ("ybord", "stroke_width_y"),
    ("shad", "shadow_distance"),
    ("xshad", "shadow_x"),
    ("yshad", "shadow_y"),
    ("blur", "gaussian_blur"),
    ("be", "edge_blur"),
    ("r", "reset_style"),
    ("q", "wrap_mode"),
    ("p", "drawing_scale"),
    ("pbo", "drawing_baseline"),
    ("t", "animate"),
    ("fad", "fade_lengths"),
    ("fade", "fade_envelope"),
    ("k", "karaoke_duration"),
    ("kf", "karaoke_fill"),
    ("K", "karaoke_fill"),
    ("ko", "karaoke_outline"),
    ("kt", "karaoke_start"),
];

impl Operation {
    fn parse(tag: &str, value: &str) -> Self {
        let operation = OPERATIONS
            .iter()
            .find(|(code, _)| *code == tag)
            .map_or_else(
                || format!("extension:{tag}"),
                |(_, name)| (*name).to_owned(),
            );
        let value = value.trim();
        let arguments = if value.is_empty() {
            None
        } else if matches!(tag, "c" | "1c" | "2c" | "3c" | "4c") {
            ass::color(value).map(|value| {
                let [alpha, b, g, r] = value.to_be_bytes();
                Argument::Color {
                    rgb: [r, g, b],
                    alpha,
                }
            })
        } else if matches!(tag, "alpha" | "1a" | "2a" | "3a" | "4a") {
            ass::color(value).map(|value| Argument::Opacity {
                opacity: 255 - value as u8,
            })
        } else if matches!(tag, "fn" | "r") || (tag == "fs" && value.starts_with(['+', '-'])) {
            Some(Argument::Text(value.to_owned()))
        } else if let Some(inner) = value.strip_prefix('(').and_then(|v| v.strip_suffix(')')) {
            Some(parse_tuple(tag, inner))
        } else {
            Some(match scalar(value) {
                Scalar::Number(value) => Argument::Number(value),
                Scalar::Text(value) => Argument::Text(value),
            })
        }
        .or_else(|| (!value.is_empty()).then(|| Argument::Text(value.to_owned())));
        Self {
            operation,
            arguments,
            descendants: 0,
        }
    }

    fn compile(&self, out: &mut String) -> bool {
        let tag = self.operation.strip_prefix("extension:").or_else(|| {
            OPERATIONS
                .iter()
                .find(|(_, name)| *name == self.operation)
                .map(|(code, _)| *code)
        });
        let Some(tag) = tag else { return false };
        out.push('\\');
        out.push_str(tag);
        if let Some(arguments) = &self.arguments {
            arguments.compile(out);
        }
        matches!(self.arguments, Some(Argument::Animation(_)))
    }

    fn mode(&self) -> Option<bool> {
        if self.operation != "drawing_scale" {
            return None;
        }
        Some(matches!(&self.arguments, Some(Argument::Number(scale)) if *scale > 0.0))
    }
}

fn scalar(value: &str) -> Scalar {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map_or_else(|| Scalar::Text(value.trim().to_owned()), Scalar::Number)
}

fn parse_tuple(tag: &str, inner: &str) -> Argument {
    if matches!(tag, "clip" | "iclip") {
        let (scale, path) = match inner.split_once(',') {
            Some((scale, path)) => (scale.trim().parse::<u8>().ok(), path),
            None => (None, inner),
        };
        if let Some(path) = Path::parse(path).map(Path::into_geometry) {
            return Argument::Mask { scale, path };
        }
    }
    if tag == "t"
        && let Some(slash) = inner.find('\\')
    {
        return Argument::Animation(
            inner[..slash]
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(scalar)
                .collect(),
        );
    }
    if inner.contains('(') || inner.contains(')') {
        return Argument::Text(format!("({inner})"));
    }
    Argument::Tuple(inner.split(',').map(scalar).collect())
}

impl Argument {
    fn compile(&self, out: &mut String) {
        match self {
            Self::Number(value) => {
                let _ = write!(out, "{value}");
            }
            Self::Text(value) => out.push_str(value),
            Self::Tuple(values) => {
                out.push('(');
                for (index, value) in values.iter().enumerate() {
                    if index != 0 {
                        out.push(',');
                    }
                    value.compile(out);
                }
                out.push(')');
            }
            Self::Color {
                rgb: [r, g, b],
                alpha,
            } => {
                let _ = write!(out, "&H{alpha:02X}{b:02X}{g:02X}{r:02X}&");
            }
            Self::Opacity { opacity } => {
                let _ = write!(out, "&H{:02X}&", 255 - opacity);
            }
            Self::Mask { scale, path } => {
                out.push('(');
                if let Some(scale) = scale {
                    let _ = write!(out, "{scale},");
                }
                out.push_str(&ass_drawing::compile(path, 1.0));
                out.push(')');
            }
            Self::Animation(timing) => {
                out.push('(');
                for value in timing {
                    value.compile(out);
                    out.push(',');
                }
            }
        }
    }
}

fn compile_operations(operations: &[Operation], out: &mut String) {
    let mut closes = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        while closes.last().is_some_and(|end| *end <= index) {
            out.push(')');
            closes.pop();
        }
        if operation.compile(out) {
            let outer_end = closes.last().copied().unwrap_or(operations.len());
            closes.push(
                (index + 1)
                    .saturating_add(operation.descendants as usize)
                    .min(outer_end),
            );
        }
    }
    out.extend(std::iter::repeat_n(')', closes.len()));
}

fn formatting(code: &str) -> Part {
    let (comment, _) = code.split_once('\\').unwrap_or((code, ""));
    let mut operations = Vec::<Operation>::new();
    let mut stack = vec![(None, ass::tags_iter(code))];
    while let Some((parent, tags)) = stack.last_mut() {
        if let Some((tag, value)) = tags.next() {
            let operation = Operation::parse(tag, value);
            let nested = matches!(operation.arguments, Some(Argument::Animation(_)))
                .then(|| {
                    value
                        .trim()
                        .strip_suffix(')')?
                        .find('\\')
                        .map(|at| &value.trim()[at..value.trim().len() - 1])
                })
                .flatten();
            let index = operations.len();
            operations.push(operation);
            if let Some(nested) = nested {
                stack.push((Some(index), ass::tags_iter(nested)));
            }
        } else {
            if let Some(index) = *parent {
                operations[index].descendants = (operations.len() - index - 1) as u32;
            }
            stack.pop();
        }
    }
    Part::Formatting {
        operations,
        comment: comment.to_owned(),
    }
}

pub(super) fn from_cue(cue: &Cue) -> Vec<Part> {
    let spacing = ass::source_spacing(cue);
    let mut parts = Vec::new();
    let mut pending = String::new();
    let mut drawing = false;
    let flush = |parts: &mut Vec<Part>, text: &mut String, drawing| {
        if drawing && let Some(path) = Path::parse(text).map(Path::into_geometry) {
            parts.push(Part::Drawing { path });
            text.clear();
        } else if !text.is_empty() {
            parts.push(Part::Text {
                text: std::mem::take(text),
            });
        }
    };
    let mut tags = cue.layout.ass_overrides.iter().peekable();
    for (index, character) in cue.text.chars().map(Some).chain([None]).enumerate() {
        for tag in std::iter::from_fn(|| tags.next_if(|tag| tag.character <= index)) {
            flush(&mut parts, &mut pending, drawing);
            if let Some(mask) = &tag.mask {
                parts.push(Part::Mask { mask: mask.clone() });
                continue;
            }
            let block = formatting(&tag.code);
            if let Part::Formatting { operations, .. } = &block {
                for mode in operations.iter().filter_map(Operation::mode) {
                    drawing = mode;
                }
            }
            parts.push(block);
        }
        let Some(character) = character else { break };
        let special = match spacing.get(&index).copied() {
            Some("\\n") => Some(Part::SoftBreak),
            Some("\\h") => Some(Part::HardSpace),
            _ => None,
        };
        if let Some(special) = special {
            flush(&mut parts, &mut pending, drawing);
            parts.push(special);
        } else {
            pending.push(character);
        }
    }
    flush(&mut parts, &mut pending, drawing);
    if let Some(shape) = &cue.shape {
        parts.push(Part::Shape {
            shape: shape.clone(),
        });
    }
    for tag in tags {
        if let Some(mask) = &tag.mask {
            parts.push(Part::Mask { mask: mask.clone() });
        } else {
            parts.push(formatting(&tag.code));
        }
    }
    parts
}

pub(super) fn to_cue(parts: &[Part], cue: &mut Cue) -> String {
    let mut source = String::new();
    let mut text = String::new();
    let mut overrides = Vec::new();
    let mut characters = 0;
    for part in parts {
        match part {
            Part::Text { text: value } => {
                text.push_str(value);
                characters += value.chars().count();
                for c in value.chars() {
                    match c {
                        '{' => source.push('｛'),
                        '}' => source.push('｝'),
                        '\n' => source.push_str("\\N"),
                        _ => source.push(c),
                    }
                }
            }
            Part::SoftBreak => {
                text.push('\n');
                characters += 1;
                source.push_str("\\n");
            }
            Part::HardSpace => {
                text.push('\u{a0}');
                characters += 1;
                source.push_str("\\h");
            }
            Part::Drawing { path } => {
                let path = ass_drawing::compile(path, 1.0);
                characters += path.chars().count();
                text.push_str(&path);
                source.push_str(&path);
            }
            Part::Shape { shape } => {
                source.push_str(&ass_drawing::shape_text(shape));
                cue.shape = Some(shape.clone());
                characters += 1;
            }
            Part::Mask { mask } => {
                source.push('{');
                source.push_str(&ass_drawing::mask_code(mask));
                source.push('}');
                overrides.push(AssOverride {
                    character: characters,
                    code: String::new(),
                    mask: Some(mask.clone()),
                });
            }
            Part::Formatting {
                operations,
                comment,
            } => {
                let mut code = comment.clone();
                compile_operations(operations, &mut code);
                source.push('{');
                source.push_str(&code);
                source.push('}');
                overrides.push(AssOverride {
                    character: characters,
                    code,
                    mask: None,
                });
            }
        }
    }
    cue.text = text;
    cue.layout.ass_overrides = overrides;
    source
}
