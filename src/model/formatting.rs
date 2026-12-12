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
    #[serde(skip)]
    Inherit(super::document::Attribute),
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
    ResetStyle(Option<String>),
    Alignment(#[serde(with = "super::document::alignment")] u8),
    Wrapping(#[serde(with = "super::document::wrapping")] u8),
    Origin([f64; 2]),
    RectangleClip {
        bounds: [f64; 4],
        inverse: bool,
    },
    Mask(Mask),
    Graphic(Shape),
    /// A property track starting at this text boundary.
    Animated {
        property: Property,
        track: super::Track,
    },
    Highlight {
        mode: Highlight,
        start: f64,
        end: f64,
    },
}

impl Change {
    pub(crate) fn remove_key(&mut self, index: usize) -> bool {
        if let Self::Animated { property, track } = self {
            if index >= track.keys.len() {
                return false;
            }
            track.remove_key(index);
            if track.keys.is_empty() {
                *self = Self::Property {
                    property: *property,
                    value: track.sample(0.),
                };
            }
            true
        } else if let Some(path) = self.path_mut().filter(|path| index < path.keys.len()) {
            path.remove_key(index);
            true
        } else {
            false
        }
    }

    pub(crate) fn path_mut(&mut self) -> Option<&mut super::vector::AnimatedPath> {
        match self {
            Self::Graphic(s) => Some(&mut s.geometry),
            Self::Mask(m) => Some(&mut m.geometry),
            _ => None,
        }
    }
    pub(super) fn valid(&self) -> bool {
        match self {
            Self::Property { property, value } => property.inline() && property.in_bounds(*value),
            Self::Animated { property, .. } | Self::ResetProperty(property) => property.inline(),
            Self::Alignment(mode) => (1..=9).contains(mode),
            Self::Wrapping(mode) => *mode <= 3,
            Self::Origin(point) => point.iter().all(|v| v.is_finite()),
            Self::RectangleClip { bounds, .. } => bounds.iter().all(|v| v.is_finite()),
            Self::Mask(mask) => mask.valid(),
            Self::Graphic(shape) => shape.valid(),
            Self::Highlight { start, end, .. } => {
                start.is_finite() && end.is_finite() && end >= start
            }
            _ => true,
        }
    }

    pub(crate) fn sample_inline(&self, local: f64) -> Option<Self> {
        let Self::Animated { property, track } = self else {
            return None;
        };
        Some(Self::Property {
            property: *property,
            value: track.sample(local),
        })
    }
}

impl super::Cue {
    pub(super) fn clean_word_boundaries(&mut self) {
        use super::document::Attribute;
        let mut next = self.text.chars().count();
        for block in self.layout.formatting.iter_mut().rev() {
            let at = block.character;
            for index in (0..block.changes.len()).rev() {
                if matches!(
                    block.changes[index],
                    Change::Highlight { .. } | Change::Inherit(Attribute::Highlight)
                ) {
                    if at >= next {
                        block.changes.remove(index);
                    }
                    next = at;
                }
            }
        }
        let mut timed = false;
        for block in &mut self.layout.formatting {
            block.changes.retain(|c| match c {
                Change::Highlight { .. } => {
                    timed = true;
                    true
                }
                Change::Inherit(Attribute::Highlight) => std::mem::take(&mut timed),
                _ => true,
            });
        }
        self.layout.formatting.retain(|b| !b.changes.is_empty());
    }

    pub(crate) fn has_karaoke(&self) -> bool {
        self.layout
            .formatting
            .iter()
            .flat_map(|b| &b.changes)
            .any(|c| matches!(c, Change::Highlight { .. }))
    }

    pub(crate) fn feathered(&self) -> bool {
        self.tracks
            .get(&Property::Feather)
            .is_some_and(|t| t.keys.len() > 1 || t.sample(0.).scalar() > 0.)
    }

    pub(crate) fn clear_clip(&mut self) {
        self.layout.inverse_clip = false;
        self.tracks.remove(&Property::Feather);
        for property in Property::CLIP {
            self.tracks.remove(property);
        }
        for block in &mut self.layout.formatting {
            block
                .changes
                .retain(|op| !matches!(op, Change::Mask(_) | Change::RectangleClip { .. }));
        }
        self.layout.formatting.retain(|b| !b.changes.is_empty());
    }

    pub(crate) fn set_mask(
        &mut self,
        index: usize,
        path: super::vector::Geometry,
        at: f64,
    ) -> bool {
        if let Some(mask) = self.masks_mut().nth(index) {
            if !mask.keys.is_empty() && !mask.path.matches_topology(&path) {
                return false;
            }
            mask.edit_path(at, path);
            return true;
        }
        if index != 0 {
            return false;
        }
        for property in Property::CLIP {
            self.tracks.remove(property);
        }
        self.layout.formatting.insert(
            0,
            FormatChange {
                character: 0,
                changes: vec![Change::Mask(Mask::new(path.into(), false))],
            },
        );
        true
    }

    pub(crate) fn swap_masks(&mut self, index: usize) -> bool {
        let mut masks = self.masks_mut().skip(index);
        let (Some(a), Some(b)) = (masks.next(), masks.next()) else {
            return false;
        };
        std::mem::swap(a, b);
        if index == 0 {
            // The first slot supplies the base. Keep the operation in the second slot.
            std::mem::swap(&mut a.operation, &mut b.operation);
            std::mem::swap(&mut a.inverse, &mut b.inverse);
        }
        true
    }

    pub(crate) fn masks_mut(&mut self) -> impl Iterator<Item = &mut Mask> {
        self.layout
            .formatting
            .iter_mut()
            .flat_map(|b| &mut b.changes)
            .filter_map(|op| match op {
                Change::Mask(mask) => Some(mask),
                _ => None,
            })
    }

    pub(crate) fn masks(&self) -> impl Iterator<Item = &Mask> {
        self.layout
            .formatting
            .iter()
            .flat_map(|block| &block.changes)
            .filter_map(|change| match change {
                Change::Mask(mask) => Some(mask),
                _ => None,
            })
    }

    pub(crate) fn paths_mut(&mut self) -> impl Iterator<Item = &mut super::vector::AnimatedPath> {
        self.shape.iter_mut().map(|s| &mut s.geometry).chain(
            self.layout
                .formatting
                .iter_mut()
                .flat_map(|b| &mut b.changes)
                .filter_map(Change::path_mut),
        )
    }

    pub(crate) fn animated_values(&self) -> impl Iterator<Item = (&Property, &super::Track)> {
        self.tracks.iter().chain(
            self.layout
                .formatting
                .iter()
                .flat_map(|block| &block.changes)
                .filter_map(|change| match change {
                    Change::Animated { property, track } => Some((property, track)),
                    _ => None,
                }),
        )
    }

    pub(crate) fn key_times(&self) -> impl Iterator<Item = f64> + '_ {
        let values = self
            .animated_values()
            .flat_map(|(_, track)| &track.keys)
            .map(|k| (k.at, &k.channels));
        let paths = self
            .paths()
            .flat_map(|p| p.keys.iter())
            .map(|k| (k.at, &k.channels));
        values
            .chain(paths)
            .flat_map(|(at, channels)| std::iter::once(at).chain(channels.iter().map(|c| c.at)))
    }

    pub(crate) fn paths(&self) -> impl Iterator<Item = &super::vector::AnimatedPath> {
        self.shape.iter().map(|shape| &shape.geometry).chain(
            self.layout
                .formatting
                .iter()
                .flat_map(|block| &block.changes)
                .filter_map(|change| match change {
                    Change::Graphic(shape) => Some(&shape.geometry),
                    Change::Mask(mask) => Some(&mask.geometry),
                    _ => None,
                }),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Highlight {
    Instant,
    Sweep,
    Outline,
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
    #[serde(with = "super::document::wrapping::optional")]
    pub wrapping: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale_outline_and_shadow: Option<bool>,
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
