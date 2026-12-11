use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::{
    Property, Value,
    vector::{Mask, Shape},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FormatChange {
    pub character: usize,
    pub changes: Vec<Change>,
}

/// Changes to the text or graphics at a character boundary. Times are local to
/// the cue, distances are in canvas pixels, and opacity is in the range 0–1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Property {
        property: Property,
        value: Value,
    },
    ResetProperty(Property),
    Font(String),
    FontWeight(u16),
    Italic(bool),
    Underline(bool),
    Strikethrough(bool),
    FontSizeFactor(f64),
    Encoding(u16),
    ResetStyle(Option<String>),
    Alignment(u8),
    Wrapping(u8),
    Position([f64; 2]),
    Motion {
        start: [f64; 2],
        end: [f64; 2],
        interval: Option<[f64; 2]>,
    },
    Origin([f64; 2]),
    RectangleClip {
        bounds: [f64; 4],
        inverse: bool,
    },
    Mask(Mask),
    Graphic(Shape),
    Fade {
        enter: f64,
        exit: f64,
    },
    OpacityEnvelope {
        values: [f64; 3],
        times: [f64; 4],
    },
    Transition {
        interval: Option<[f64; 2]>,
        exponent: f64,
        target: Vec<Change>,
    },
    Highlight {
        mode: Highlight,
        duration: f64,
    },
}

impl super::Cue {
    pub(crate) fn paths(&self) -> impl Iterator<Item = &Shape> {
        self.shape.iter().chain(
            self.layout
                .formatting
                .iter()
                .flat_map(|block| &block.changes)
                .filter_map(|change| match change {
                    Change::Graphic(shape) => Some(shape),
                    _ => None,
                }),
        )
    }
}

impl Change {
    pub fn position_at(&self, local: f64, duration: f64) -> Option<[f64; 2]> {
        match self {
            Self::Position(point) => Some(*point),
            Self::Motion {
                start,
                end,
                interval,
            } => {
                let [from, to] = interval.unwrap_or([0.0, duration]);
                let t = if to > from {
                    ((local - from) / (to - from)).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                Some(std::array::from_fn(|axis| {
                    start[axis] + (end[axis] - start[axis]) * t
                }))
            }
            _ => None,
        }
    }

    pub fn translate_position(&mut self, delta: [f64; 2]) {
        let shift = |point: &mut [f64; 2]| {
            for (value, delta) in point.iter_mut().zip(delta) {
                *value += delta;
            }
        };
        match self {
            Self::Position(point) => shift(point),
            Self::Motion { start, end, .. } => {
                shift(start);
                shift(end);
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Highlight {
    Instant,
    Sweep,
    Outline,
    Offset,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionEffect {
    Marquee {
        step_time: f64,
        left_to_right: bool,
        edge_fade: f64,
    },
    Scroll {
        region: [f64; 2],
        step_time: f64,
        down: bool,
        edge_fade: f64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontResource {
    pub name: String,
    pub bytes: Arc<serde_bytes::ByteBuf>,
    #[serde(skip)]
    pub families: Vec<String>,
}

impl FontResource {
    pub fn new(name: String, bytes: Vec<u8>) -> Self {
        let mut font = Self {
            name,
            bytes: Arc::new(bytes.into()),
            families: Vec::new(),
        };
        font.read_families();
        font
    }

    pub fn read_families(&mut self) {
        use ttf_parser::name_id::{FAMILY, TYPOGRAPHIC_FAMILY};
        self.families = self
            .faces()
            .filter_map(|face| {
                [TYPOGRAPHIC_FAMILY, FAMILY]
                    .into_iter()
                    .find_map(|id| font_name(&face, id))
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
    }

    fn faces(&self) -> impl Iterator<Item = ttf_parser::Face<'_>> {
        let count = ttf_parser::fonts_in_collection(&self.bytes).map_or(1, |count| {
            count.min((self.bytes.len().saturating_sub(12) / 4) as u32)
        });
        (0..count).filter_map(|index| ttf_parser::Face::parse(&self.bytes, index).ok())
    }

    pub fn face_labels(&self, family: Option<&str>) -> Vec<String> {
        use ttf_parser::name_id::{FAMILY, SUBFAMILY, TYPOGRAPHIC_FAMILY, TYPOGRAPHIC_SUBFAMILY};
        self.faces()
            .filter_map(|face| {
                let name =
                    font_name(&face, TYPOGRAPHIC_FAMILY).or_else(|| font_name(&face, FAMILY))?;
                if family.is_some_and(|family| family != name) {
                    return None;
                }
                let style = font_name(&face, TYPOGRAPHIC_SUBFAMILY)
                    .or_else(|| font_name(&face, SUBFAMILY))
                    .unwrap_or_default();
                let weight = face
                    .variation_axes()
                    .into_iter()
                    .find(|axis| axis.tag == ttf_parser::Tag::from_bytes(b"wght"))
                    .map_or_else(
                        || face.weight().to_number().to_string(),
                        |axis| format!("{}–{}", axis.min_value, axis.max_value),
                    );
                let mut label = format!("{name} {style} · weight {weight}");
                if family.is_none() {
                    let instances = named_font_instances(&face);
                    if !instances.is_empty() {
                        label.push_str(&format!("\n{}", instances.join(", ")));
                    }
                }
                Some(label)
            })
            .collect()
    }
}

fn font_name(face: &ttf_parser::Face<'_>, id: u16) -> Option<String> {
    face.names()
        .into_iter()
        .filter(|name| name.name_id == id)
        .find_map(|name| name.to_string().filter(|name| !name.trim().is_empty()))
}

fn named_font_instances(face: &ttf_parser::Face<'_>) -> Vec<String> {
    let Some(table) = face.raw_face().table(ttf_parser::Tag::from_bytes(b"fvar")) else {
        return Vec::new();
    };
    let value = |offset| {
        table
            .get(offset..offset + 2)
            .and_then(|bytes: &[u8]| bytes.try_into().ok().map(u16::from_be_bytes))
    };
    // Instance records follow the axis records. Their first field is a name-table ID.
    let (Some(axes), Some(axis_count), Some(axis_size), Some(count), Some(size)) =
        (value(4), value(8), value(10), value(12), value(14))
    else {
        return Vec::new();
    };
    let Some(instances) =
        table.get(usize::from(axes) + usize::from(axis_count) * usize::from(axis_size)..)
    else {
        return Vec::new();
    };
    if size < 4 {
        return Vec::new();
    }
    instances
        .chunks_exact(usize::from(size))
        .take(usize::from(count))
        .filter_map(|instance| font_name(face, u16::from_be_bytes([instance[0], instance[1]])))
        .collect()
}

impl super::Project {
    pub fn embed_font(&mut self, mut font: FontResource) -> bool {
        let fonts = &self.rendering.fonts;
        if fonts.iter().any(|existing| existing.bytes == font.bytes) {
            return false;
        }
        if fonts.iter().any(|existing| existing.name == font.name) {
            let (stem, extension) = font.name.rsplit_once('.').unwrap_or((&font.name, "ttf"));
            font.name = (2..)
                .map(|number| format!("{stem}-{number}.{extension}"))
                .find(|name| fonts.iter().all(|existing| existing.name != *name))
                .unwrap();
        }
        Arc::make_mut(&mut Arc::make_mut(&mut self.rendering).fonts).push(font);
        true
    }
}

#[cfg(test)]
mod font_tests {
    use super::*;

    #[test]
    fn embedding_keeps_distinct_files_and_reuses_identical_data() {
        let mut project = super::super::Project::default();
        assert!(project.embed_font(FontResource::new("Family.ttf".into(), vec![1])));
        assert!(!project.embed_font(FontResource::new("Other name.ttf".into(), vec![1])));
        assert!(project.embed_font(FontResource::new("Family.ttf".into(), vec![2])));
        assert_eq!(project.rendering.fonts.len(), 2);
        assert_eq!(project.rendering.fonts[0].name, "Family.ttf");
        assert_eq!(project.rendering.fonts[1].name, "Family-2.ttf");
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderSettings {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_size: Option<[u32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_matrix: Option<ColorMatrix>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrapping: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale_outline_and_shadow: Option<bool>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub scale_blur_with_canvas: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fonts: Arc<Vec<FontResource>>,
}

impl RenderSettings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorMatrix {
    Identity,
    Bt601Limited,
    Bt601Full,
    Bt709Limited,
    Bt709Full,
    Smpte240mLimited,
    Smpte240mFull,
    FccLimited,
    FccFull,
}
