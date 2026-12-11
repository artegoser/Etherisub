use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

mod canvas;
pub(crate) mod cue_search;
pub(crate) mod cue_tools;
pub(crate) mod formatting;
mod frame_grid;
pub(crate) use frame_grid::FrameGrid;
mod layers;
pub(crate) use layers::CuePlacement;
pub(crate) mod track_tools;
pub mod vector;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Property {
    X,
    Y,
    Width,
    Size,
    Outline,
    FillColor,
    SecondaryColor,
    StrokeColor,
    ShadowColor,
    Opacity,
    FillOpacity,
    SecondaryOpacity,
    StrokeOpacity,
    ShadowOpacity,
    ScaleX,
    ScaleY,
    RotationX,
    RotationY,
    RotationZ,
    ShearX,
    ShearY,
    Spacing,
    ShadowX,
    ShadowY,
    Blur,
    EdgeBlur,
    OutlineX,
    OutlineY,
    OriginX,
    OriginY,
    ClipLeft,
    ClipTop,
    ClipRight,
    ClipBottom,
}

impl Property {
    pub const TRANSFORM: &[Self] = &[
        Self::X,
        Self::Y,
        Self::Width,
        Self::RotationZ,
        Self::ScaleX,
        Self::ScaleY,
        Self::RotationX,
        Self::RotationY,
        Self::ShearX,
        Self::ShearY,
        Self::OriginX,
        Self::OriginY,
    ];
    pub const CLIP: &[Self] = &[
        Self::ClipLeft,
        Self::ClipTop,
        Self::ClipRight,
        Self::ClipBottom,
    ];
    pub const TYPE: &[Self] = &[Self::Size, Self::Spacing];
    pub const EFFECTS: &[Self] = &[
        Self::Outline,
        Self::Opacity,
        Self::OutlineX,
        Self::OutlineY,
        Self::ShadowX,
        Self::ShadowY,
        Self::Blur,
        Self::EdgeBlur,
        Self::FillOpacity,
        Self::SecondaryOpacity,
        Self::StrokeOpacity,
        Self::ShadowOpacity,
    ];
    pub const COLORS: [Self; 4] = [
        Self::FillColor,
        Self::StrokeColor,
        Self::SecondaryColor,
        Self::ShadowColor,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::X => "Position X",
            Self::Y => "Position Y",
            Self::Width => "Wrap width",
            Self::Size => "Font size",
            Self::Spacing => "Letter spacing",
            Self::Outline => "Stroke width",
            Self::FillColor => "Fill",
            Self::SecondaryColor => "Secondary fill",
            Self::StrokeColor => "Stroke color",
            Self::ShadowColor => "Shadow color",
            Self::Opacity => "Opacity",
            Self::FillOpacity => "Fill opacity",
            Self::SecondaryOpacity => "Secondary opacity",
            Self::StrokeOpacity => "Stroke opacity",
            Self::ShadowOpacity => "Shadow opacity",
            Self::ScaleX => "Scale X",
            Self::ScaleY => "Scale Y",
            Self::RotationX => "Rotation X",
            Self::RotationY => "Rotation Y",
            Self::RotationZ => "Rotation",
            Self::ShearX => "Shear X",
            Self::ShearY => "Shear Y",
            Self::ShadowX => "Shadow X",
            Self::ShadowY => "Shadow Y",
            Self::Blur => "Gaussian blur",
            Self::EdgeBlur => "Edge blur",
            Self::OutlineX => "Stroke X",
            Self::OutlineY => "Stroke Y",
            Self::OriginX => "Rotation origin X",
            Self::OriginY => "Rotation origin Y",
            Self::ClipLeft => "Clip left",
            Self::ClipTop => "Clip top",
            Self::ClipRight => "Clip right",
            Self::ClipBottom => "Clip bottom",
        }
    }

    pub fn is_color(self) -> bool {
        Self::COLORS.contains(&self)
    }

    pub fn is_percent(self) -> bool {
        matches!(
            self,
            Self::X
                | Self::Y
                | Self::Width
                | Self::Opacity
                | Self::FillOpacity
                | Self::SecondaryOpacity
                | Self::StrokeOpacity
                | Self::ShadowOpacity
                | Self::ScaleX
                | Self::ScaleY
                | Self::OriginX
                | Self::OriginY
                | Self::ClipLeft
                | Self::ClipTop
                | Self::ClipRight
                | Self::ClipBottom
        )
    }

    pub fn limits(self) -> (f64, f64) {
        match self {
            Self::X
            | Self::Y
            | Self::OriginX
            | Self::OriginY
            | Self::ClipLeft
            | Self::ClipTop
            | Self::ClipRight
            | Self::ClipBottom => (-8.0, 8.0),
            Self::Opacity
            | Self::FillOpacity
            | Self::SecondaryOpacity
            | Self::StrokeOpacity
            | Self::ShadowOpacity => (0.0, 1.0),
            Self::Width => (0.01, 1.0),
            Self::Size => (1.0, 2000.0),
            Self::ScaleX | Self::ScaleY => (0.0, 20.0),
            Self::RotationX | Self::RotationY | Self::RotationZ => (-36000.0, 36000.0),
            Self::ShearX | Self::ShearY => (-20.0, 20.0),
            Self::ShadowX | Self::ShadowY | Self::Spacing => (-500.0, 500.0),
            Self::Outline | Self::OutlineX | Self::OutlineY | Self::Blur | Self::EdgeBlur => {
                (0.0, 200.0)
            }
            _ => (0.0, 1.0),
        }
    }

    pub fn default_value(self) -> Value {
        match self {
            Self::FillColor => Value::Rgb([255.0; 3]),
            Self::SecondaryColor => Value::Rgb([255.0, 220.0, 94.0]),
            Self::StrokeColor => Value::Rgb([18.0; 3]),
            Self::ShadowColor => Value::Rgb([0.0; 3]),
            Self::X | Self::OriginX => Value::Scalar(0.5),
            Self::Y | Self::OriginY => Value::Scalar(0.87),
            Self::ClipRight | Self::ClipBottom => Value::Scalar(1.0),
            Self::Width => Value::Scalar(0.82),
            Self::Size => Value::Scalar(54.0),
            Self::Outline | Self::OutlineX | Self::OutlineY => Value::Scalar(3.0),
            Self::Opacity
            | Self::FillOpacity
            | Self::SecondaryOpacity
            | Self::StrokeOpacity
            | Self::ShadowOpacity
            | Self::ScaleX
            | Self::ScaleY => Value::Scalar(1.0),
            _ => Value::Scalar(0.0),
        }
    }

    pub fn clamp(self, value: f64) -> f64 {
        let (min, max) = self.limits();
        value.clamp(min, max)
    }

    pub(crate) fn inline(self) -> bool {
        !matches!(
            self,
            Self::X | Self::Y | Self::Width | Self::OriginX | Self::OriginY
        ) && !Self::CLIP.contains(&self)
    }

    fn valid(self, value: Value) -> bool {
        match value {
            Value::Scalar(value) => !self.is_color() && value.is_finite(),
            Value::Rgb(rgb) => {
                self.is_color() && rgb.into_iter().all(|v| (0.0..=255.0).contains(&v))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Scalar(f64),
    Rgb([f64; 3]),
}

impl Value {
    pub fn interpolate(self, to: Self, progress: f64) -> Self {
        let lerp = |a, b| a + (b - a) * progress;
        match (self, to) {
            (Self::Scalar(a), Self::Scalar(b)) => Self::Scalar(lerp(a, b)),
            (Self::Rgb(a), Self::Rgb(b)) => Self::Rgb(std::array::from_fn(|i| lerp(a[i], b[i]))),
            _ => self,
        }
    }

    pub fn scalar(self) -> f64 {
        match self {
            Self::Scalar(value) => value,
            Self::Rgb(_) => 0.0,
        }
    }

    pub fn rgb(self) -> [u8; 3] {
        match self {
            Self::Rgb(rgb) => rgb.map(|value| value.round() as u8),
            Self::Scalar(_) => [0; 3],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bezier {
    pub out: [f64; 2],
    pub incoming: [f64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tangents: Option<[f64; 2]>,
}

impl Default for Bezier {
    fn default() -> Self {
        Self {
            out: [1.0 / 3.0, 1.0 / 3.0],
            incoming: [2.0 / 3.0, 2.0 / 3.0],
            tangents: None,
        }
    }
}

impl Bezier {
    pub fn point(self, t: f64) -> [f64; 2] {
        let u = 1.0 - t;
        let a = 3.0 * u * u * t;
        let b = 3.0 * u * t * t;
        let c = t * t * t;
        [
            a * self.out[0] + b * self.incoming[0] + c,
            a * self.out[1] + b * self.incoming[1] + c,
        ]
    }

    fn parameter(self, x: f64) -> f64 {
        if x <= 0.0 || x >= 1.0 {
            return x.clamp(0.0, 1.0);
        }
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if self.point(mid)[0] < x {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (lo + hi) * 0.5
    }

    pub fn sample(self, x: f64) -> f64 {
        self.point(self.parameter(x))[1]
    }

    pub fn control_values(self, a: f64, b: f64) -> [f64; 2] {
        if let Some([out, incoming]) = self.tangents {
            [a + out, b + incoming]
        } else {
            [a + (b - a) * self.out[1], a + (b - a) * self.incoming[1]]
        }
    }

    pub fn anchor_handles(&mut self, a: f64, b: f64) {
        if self.tangents.is_none() {
            let [out, incoming] = self.control_values(a, b);
            self.tangents = Some([out - a, incoming - b]);
        }
    }

    pub fn sample_scalar(self, x: f64, a: f64, b: f64) -> f64 {
        let t = self.parameter(x);
        let u = 1.0 - t;
        let [out, incoming] = self.control_values(a, b);
        u.powi(3) * a + 3.0 * u * u * t * out + 3.0 * u * t * t * incoming + t.powi(3) * b
    }

    pub fn set_handle(&mut self, incoming: bool, point: [f64; 2]) {
        let y = point[1];
        if incoming {
            self.incoming = [point[0].clamp(self.out[0], 1.0), y];
        } else {
            self.out = [point[0].clamp(0.0, self.incoming[0]), y];
        }
    }

    fn valid(self) -> bool {
        self.out[0] >= 0.0
            && self.out[0] <= self.incoming[0]
            && self.incoming[0] <= 1.0
            && [self.out[1], self.incoming[1]]
                .into_iter()
                .all(f64::is_finite)
            && self
                .tangents
                .is_none_or(|offsets| offsets.into_iter().all(f64::is_finite))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    pub at: f64,
    pub value: Value,
    #[serde(default)]
    pub curve: Bezier,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub value: Value,
    #[serde(default, skip_serializing_if = "zero_offset")]
    pub offset: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<Keyframe>,
}

fn zero_offset(offset: &f64) -> bool {
    *offset == 0.0
}

impl Track {
    pub fn sample(&self, at: f64) -> Value {
        let after = self.keys.partition_point(|key| key.at <= at);
        match (
            after.checked_sub(1).and_then(|i| self.keys.get(i)),
            self.keys.get(after),
        ) {
            (Some(left), Some(right)) => {
                let x = (at - left.at) / (right.at - left.at);
                match (left.value, right.value) {
                    (Value::Scalar(a), Value::Scalar(b)) => {
                        Value::Scalar(left.curve.sample_scalar(x, a, b))
                    }
                    (a, b) => a.interpolate(b, left.curve.sample(x)),
                }
            }
            (Some(key), None) | (None, Some(key)) => key.value,
            (None, None) => self.value,
        }
    }

    pub fn translate(&self, value: Value, undo: bool) -> Value {
        match value {
            Value::Scalar(value) => Value::Scalar(if undo {
                value - self.offset
            } else {
                value + self.offset
            }),
            color => color,
        }
    }

    pub fn set_key_value(&mut self, index: usize, value: Value) {
        if matches!(value, Value::Scalar(_)) && self.keys[index].value != value {
            let first = index.saturating_sub(1);
            let last = index.min(self.keys.len().saturating_sub(2));
            for segment in first..=last {
                if let Some(right) = self.keys.get(segment + 1) {
                    let b = right.value.scalar();
                    let a = &mut self.keys[segment];
                    a.curve.anchor_handles(a.value.scalar(), b);
                }
            }
        }
        self.keys[index].value = value;
    }

    pub fn key_at(&self, at: f64) -> Option<usize> {
        self.keys
            .iter()
            .position(|key| (key.at - at).abs() < 0.00001)
    }

    pub fn set_key(&mut self, at: f64, value: Value) -> usize {
        if let Some(index) = self.key_at(at) {
            self.set_key_value(index, value);
            return index;
        }
        let index = self.keys.partition_point(|key| key.at < at);
        self.keys.insert(
            index,
            Keyframe {
                at,
                value,
                curve: Bezier::default(),
            },
        );
        index
    }

    pub fn remove_key(&mut self, index: usize) {
        if self.keys.len() == 1 {
            self.value = self.keys[index].value;
        }
        self.keys.remove(index);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub id: u64,
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<vector::Shape>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub layer: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_layer: Option<i32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub font: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub underline: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strike: bool,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(default)]
    pub tracks: std::collections::BTreeMap<Property, Track>,
    #[serde(skip)]
    pub ass_event: Option<Arc<AssEvent>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) original_placement: Option<Placement>,
}

const PLACEMENT_PROPERTIES: [Property; 3] = [Property::X, Property::Y, Property::Width];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Placement {
    alignment: u8,
    tracks: std::collections::BTreeMap<Property, Track>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub alignment: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_placement: Option<bool>,
    pub wrap: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wrap_from_project: bool,
    pub border_style: u8,
    pub actor: String,
    #[serde(skip)]
    pub effect: String,
    pub inverse_clip: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margins: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formatting: Vec<formatting::FormatChange>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub soft_breaks: BTreeSet<usize>,
    #[serde(skip)]
    pub ass_overrides: Vec<AssOverride>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AssOverride {
    pub character: usize,
    pub code: String,
    pub mask: Option<vector::Mask>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AssEvent {
    pub line: String,
    pub format: Vec<String>,
    pub values: Vec<String>,
    pub baseline: Box<Cue>,
}

#[derive(Clone, Copy)]
pub(crate) enum AssField {
    Font,
    Bold,
    Italic,
    Underline,
    Strike,
    Alignment,
    Wrap,
    BorderStyle,
    InverseClip,
}

impl AssField {
    pub(crate) const ALL: [Self; 9] = [
        Self::Font,
        Self::Bold,
        Self::Italic,
        Self::Underline,
        Self::Strike,
        Self::Alignment,
        Self::Wrap,
        Self::BorderStyle,
        Self::InverseClip,
    ];
}

impl AssEvent {
    pub(crate) fn track_changed(
        &self,
        tracks: &std::collections::BTreeMap<Property, Track>,
        property: Property,
    ) -> bool {
        tracks.get(&property) != self.baseline.tracks.get(&property)
    }

    pub(crate) fn field_changed(&self, cue: &Cue, field: AssField) -> bool {
        use AssField::*;
        let base = &self.baseline;
        match field {
            Font => cue.font != base.font,
            Bold => cue.bold != base.bold,
            Italic => cue.italic != base.italic,
            Underline => cue.underline != base.underline,
            Strike => cue.strike != base.strike,
            Alignment => cue.layout.alignment != base.layout.alignment,
            Wrap => {
                cue.layout.wrap != base.layout.wrap
                    || cue.layout.wrap_from_project != base.layout.wrap_from_project
            }
            BorderStyle => cue.layout.border_style != base.layout.border_style,
            InverseClip => cue.layout.inverse_clip != base.layout.inverse_clip,
        }
    }

    pub(crate) fn uses_native_track(&self, property: Property, track: &Track) -> bool {
        self.baseline.tracks.get(&property) == Some(track)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssLine {
    Source(String),
    Dialogue(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssDocument {
    pub lines: Vec<AssLine>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            alignment: 5,
            automatic_placement: None,
            wrap: 1,
            wrap_from_project: true,
            border_style: 1,
            actor: String::new(),
            effect: String::new(),
            inverse_clip: false,
            margins: None,
            formatting: Vec::new(),
            soft_breaks: BTreeSet::new(),
            ass_overrides: Vec::new(),
        }
    }
}

fn is_zero(value: &i32) -> bool {
    *value == 0
}

impl Cue {
    pub(crate) fn canvas_alignment(&self) -> u8 {
        self.layout
            .formatting
            .iter()
            .flat_map(|block| &block.changes)
            .find_map(|change| {
                if let formatting::Change::Alignment(alignment) = change {
                    Some(*alignment)
                } else {
                    None
                }
            })
            .unwrap_or(self.layout.alignment)
    }

    pub(crate) fn canvas_origin(&self, time: f64, canvas: [f64; 2]) -> [f64; 2] {
        self.layout
            .formatting
            .iter()
            .flat_map(|block| &block.changes)
            .find_map(|change| {
                if let formatting::Change::Origin(point) = change {
                    Some(*point)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| {
                let position = self.canvas_position(time, canvas);
                [Property::OriginX, Property::OriginY].map(|property| {
                    let axis = usize::from(property == Property::OriginY);
                    if self.tracks.contains_key(&property) {
                        self.sample(property, time) * canvas[axis]
                    } else {
                        position[axis]
                    }
                })
            })
    }

    pub(crate) fn canvas_position(&self, time: f64, canvas: [f64; 2]) -> [f64; 2] {
        [
            self.sample(Property::X, time) * canvas[0],
            self.sample(Property::Y, time) * canvas[1],
        ]
    }

    pub fn new(id: u64, start: f64, end: f64, text: impl Into<String>) -> Self {
        Self {
            id,
            start,
            end,
            text: text.into(),
            shape: None,
            layer: 0,
            source_layer: None,
            font: String::new(),
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            layout: Layout::default(),
            style: None,
            tracks: Default::default(),
            ass_event: None,
            original_placement: None,
        }
    }

    pub fn render_layer(&self) -> i32 {
        self.source_layer.unwrap_or(self.layer)
    }

    pub fn remember_placement(&mut self) {
        self.original_placement = Some(Placement {
            alignment: self.layout.alignment,
            tracks: PLACEMENT_PROPERTIES
                .into_iter()
                .filter_map(|property| {
                    self.tracks
                        .get(&property)
                        .cloned()
                        .map(|track| (property, track))
                })
                .collect(),
        });
    }

    pub fn replace_text_span(&mut self, bytes: std::ops::Range<usize>, text: &str) {
        let start = self.text[..bytes.start].chars().count();
        let old_len = self.text[bytes.clone()].chars().count();
        let new_len = text.chars().count();
        let move_boundary = |character: usize| {
            if character > start {
                if character >= start + old_len {
                    character - old_len + new_len
                } else {
                    start + (character - start).min(new_len)
                }
            } else {
                character
            }
        };
        for tag in &mut self.layout.ass_overrides {
            tag.character = move_boundary(tag.character);
        }
        for block in &mut self.layout.formatting {
            block.character = move_boundary(block.character);
        }
        self.layout.soft_breaks = self
            .layout
            .soft_breaks
            .iter()
            .filter_map(|&character| {
                if character < start {
                    Some(character)
                } else if character >= start + old_len {
                    Some(character - old_len + new_len)
                } else {
                    None
                }
            })
            .collect();
        self.text.replace_range(bytes, text);
    }

    pub fn replace_text(&mut self, text: &str) {
        let prefix: usize = self
            .text
            .chars()
            .zip(text.chars())
            .take_while(|(old, new)| old == new)
            .map(|(old, _)| old.len_utf8())
            .sum();
        let suffix: usize = self.text[prefix..]
            .chars()
            .rev()
            .zip(text[prefix..].chars().rev())
            .take_while(|(old, new)| old == new)
            .map(|(old, _)| old.len_utf8())
            .sum();
        self.replace_text_span(
            prefix..self.text.len() - suffix,
            &text[prefix..text.len() - suffix],
        );
    }

    pub fn reset_placement(&mut self) {
        self.layout.automatic_placement = None;
        self.layout.alignment = self.original_placement.as_ref().map_or_else(
            || Layout::default().alignment,
            |placement| placement.alignment,
        );
        for property in PLACEMENT_PROPERTIES {
            if let Some(track) = self
                .original_placement
                .as_ref()
                .and_then(|p| p.tracks.get(&property))
            {
                self.tracks.insert(property, track.clone());
            } else {
                self.tracks.remove(&property);
            }
        }
    }

    pub fn center_in_frame(&mut self, time: f64, auto_key: bool) {
        self.layout.alignment = 5;
        for property in [Property::X, Property::Y] {
            self.move_property(property, time, 0.5, auto_key);
        }
    }

    pub fn wrap_center(&self, time: f64) -> f64 {
        self.sample(Property::X, time)
            + self.sample(Property::Width, time) * (0.5 - horizontal_anchor(self.layout.alignment))
    }

    pub(crate) fn wrapping(&self, project_wrap: Option<u8>) -> u8 {
        self.layout
            .formatting
            .iter()
            .flat_map(|block| &block.changes)
            .filter_map(|change| match change {
                formatting::Change::Wrapping(mode) => Some(*mode),
                _ => None,
            })
            .next_back()
            .unwrap_or_else(|| {
                if self.layout.wrap_from_project {
                    project_wrap.unwrap_or(1)
                } else {
                    self.layout.wrap
                }
            })
    }

    pub fn resize_wrap(
        &mut self,
        time: f64,
        width: f64,
        center: f64,
        auto_key: bool,
        project_wrap: Option<u8>,
    ) {
        let manual_wrapping = if self.layout.wrap_from_project {
            project_wrap == Some(2)
        } else {
            self.layout.wrap == 2
        };
        if manual_wrapping {
            self.layout.wrap = 1;
            self.layout.wrap_from_project = false;
        }
        for change in self
            .layout
            .formatting
            .iter_mut()
            .flat_map(|block| &mut block.changes)
        {
            if let formatting::Change::Wrapping(mode @ 2) = change {
                *mode = 1;
            }
        }
        let width = Property::Width.clamp(width);
        self.move_property(Property::Width, time, width, auto_key);
        let anchor = horizontal_anchor(self.layout.alignment);
        if anchor != 0.5 {
            self.move_property(Property::X, time, center + (anchor - 0.5) * width, auto_key);
        }
    }

    pub fn contains(&self, time: f64) -> bool {
        self.start <= time && time < self.end
    }

    pub fn local(&self, time: f64) -> f64 {
        (time - self.start).clamp(0.0, self.end - self.start)
    }

    pub fn track_mut(&mut self, property: Property) -> &mut Track {
        self.tracks.entry(property).or_insert_with(|| Track {
            value: property.default_value(),
            offset: 0.0,
            keys: Vec::new(),
        })
    }

    pub fn value(&self, property: Property, time: f64) -> Value {
        self.tracks.get(&property).map_or_else(
            || property.default_value(),
            |track| track.translate(track.sample(self.local(time)), false),
        )
    }

    pub fn sample(&self, property: Property, time: f64) -> f64 {
        if !self.tracks.contains_key(&property) {
            let fallback = match property {
                Property::OutlineX | Property::OutlineY => Some(Property::Outline),
                Property::OriginX => Some(Property::X),
                Property::OriginY => Some(Property::Y),
                _ => None,
            };
            if let Some(fallback) = fallback {
                return self.sample(fallback, time);
            }
        }
        property.clamp(self.value(property, time).scalar())
    }

    pub fn set_value(&mut self, property: Property, time: f64, value: f64, auto_key: bool) {
        self.set(
            property,
            time,
            Value::Scalar(property.clamp(value)),
            auto_key,
        );
    }

    pub fn set(&mut self, property: Property, time: f64, value: Value, auto_key: bool) {
        let at = self.local(time);
        let base = if property.is_color() {
            self.value(property, time)
        } else {
            Value::Scalar(self.sample(property, time))
        };
        let track = self.track_mut(property);
        let key_value = track.translate(value, true);
        if auto_key {
            if track.keys.is_empty() && at > 0.00001 {
                track.set_key(0.0, track.translate(base, true));
            }
            track.set_key(at, key_value);
        } else if let Some(index) = track.key_at(at) {
            track.set_key_value(index, key_value);
        } else if track.keys.is_empty() {
            track.value = key_value;
        } else if let (Value::Scalar(from), Value::Scalar(to)) = (base, value) {
            track.offset += to - from;
        } else if let (Value::Rgb(from), Value::Rgb(to)) = (base, value) {
            let shift = |value: Value| match value {
                Value::Rgb(rgb) => Value::Rgb(std::array::from_fn(|i| {
                    (rgb[i] + to[i] - from[i]).clamp(0.0, 255.0)
                })),
                _ => value,
            };
            track.value = shift(track.value);
            for key in &mut track.keys {
                key.value = shift(key.value);
            }
        }
    }

    pub fn move_property(&mut self, property: Property, time: f64, value: f64, auto_key: bool) {
        let value = property.clamp(value);
        let local = self.local(time);
        if !auto_key
            && self
                .tracks
                .get(&property)
                .is_some_and(|track| !track.keys.is_empty() && track.key_at(local).is_none())
        {
            let current = self.value(property, time).scalar();
            self.track_mut(property).offset += value - current;
        } else {
            self.set_value(property, time, value, auto_key);
        }
    }

    pub fn color(&self, property: Property, time: f64) -> [u8; 3] {
        self.value(property, time).rgb()
    }
}

pub(crate) fn horizontal_anchor(alignment: u8) -> f64 {
    match alignment % 3 {
        1 => 0.0,
        0 => 1.0,
        _ => 0.5,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub version: u32,
    #[serde(
        default = "default_canvas_width",
        skip_serializing_if = "is_default_canvas_width"
    )]
    pub width: u32,
    #[serde(
        default = "default_canvas_height",
        skip_serializing_if = "is_default_canvas_height"
    )]
    pub height: u32,
    #[serde(skip)]
    pub(crate) canvas_from_video: bool,
    pub fps: f64,
    #[serde(skip)]
    pub(crate) frames: FrameGrid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playhead: Option<f64>,
    pub cues: Vec<Cue>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub layers: std::collections::BTreeMap<i32, String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub speakers: std::collections::BTreeSet<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub styles: std::collections::BTreeMap<String, track_tools::CueStyle>,
    #[serde(skip)]
    pub ass: Option<Arc<AssDocument>>,
    #[serde(
        default,
        skip_serializing_if = "formatting::RenderSettings::is_default"
    )]
    pub rendering: Arc<formatting::RenderSettings>,
}

pub(crate) const DEFAULT_CANVAS: [u32; 2] = [1920, 1080];

fn default_canvas_width() -> u32 {
    DEFAULT_CANVAS[0]
}

fn default_canvas_height() -> u32 {
    DEFAULT_CANVAS[1]
}

fn is_default_canvas_width(width: &u32) -> bool {
    *width == default_canvas_width()
}

fn is_default_canvas_height(height: &u32) -> bool {
    *height == default_canvas_height()
}

impl Default for Project {
    fn default() -> Self {
        Self {
            version: 1,
            width: default_canvas_width(),
            height: default_canvas_height(),
            canvas_from_video: false,
            fps: 24.0,
            frames: FrameGrid::default(),
            media: None,
            playhead: None,
            cues: Vec::new(),
            layers: Default::default(),
            speakers: Default::default(),
            styles: Default::default(),
            ass: None,
            rendering: Default::default(),
        }
    }
}

impl Project {
    pub fn duration(&self) -> f64 {
        self.cues.iter().map(|cue| cue.end).fold(0.0, f64::max)
    }

    pub fn add(&mut self, start: f64, end: f64, text: impl Into<String>) -> u64 {
        let id = self.cues.iter().map(|cue| cue.id).max().unwrap_or(0) + 1;
        self.cues.push(Cue::new(id, start, end, text));
        id
    }

    pub fn sorted(&self) -> Vec<&Cue> {
        let mut cues: Vec<_> = self.cues.iter().collect();
        cues.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.id.cmp(&b.id)));
        cues
    }

    pub fn snap(&self, time: f64) -> f64 {
        self.frames.nearest_time(time, self.fps)
    }

    pub fn frame(&self, time: f64) -> u64 {
        self.frames.frame_at(time, self.fps)
    }

    pub fn frame_time(&self, frame: u64) -> f64 {
        self.frames.time_at(frame, self.fps)
    }

    pub fn snap_between(&self, time: f64, first: u64, last: u64) -> Option<f64> {
        (first <= last).then(|| self.frame_time(self.frame(self.snap(time)).clamp(first, last)))
    }

    pub(crate) fn apply_frame_grid(&mut self, frames: FrameGrid) -> bool {
        self.frames = frames;
        let changed = self.normalize_frame_timings();
        if changed {
            self.separate_layer_overlaps();
        }
        changed
    }

    pub fn normalize_frame_timings(&mut self) -> bool {
        if self.frames.starts().is_empty() {
            return false;
        }
        let mut changed = false;
        for cue in &mut self.cues {
            changed |= self.frames.normalize_cue(cue, self.fps);
        }
        changed
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1,
            "Unsupported project version {}",
            self.version
        );
        ensure!(
            (1..=32768).contains(&self.width) && (1..=32768).contains(&self.height),
            "Invalid canvas dimensions"
        );
        ensure!((0.01..=480.0).contains(&self.fps), "Invalid frame rate");
        ensure!(
            self.playhead
                .is_none_or(|time| time.is_finite() && time >= 0.0),
            "Invalid saved playhead position"
        );
        ensure!(
            self.rendering.wrapping.is_none_or(|v| v <= 3)
                && self
                    .rendering
                    .reference_size
                    .is_none_or(|size| !size.contains(&0)),
            "Invalid rendering settings"
        );
        for (name, style) in &self.styles {
            ensure!(
                !name.trim().is_empty() && style.values.iter().all(|(p, v)| p.valid(*v)),
                "Invalid style {name}"
            );
        }
        let mut ids = std::collections::HashSet::new();
        for cue in &self.cues {
            ensure!(
                cue.id > 0 && cue.id < u64::MAX && ids.insert(cue.id),
                "Invalid or repeated cue ID"
            );
            ensure!(
                cue.start.is_finite()
                    && cue.end.is_finite()
                    && cue.start >= 0.0
                    && cue.end > cue.start,
                "Invalid timing for cue {}",
                cue.id
            );
            ensure!(
                cue.shape.as_ref().is_none_or(vector::Shape::valid)
                    && cue
                        .layout
                        .ass_overrides
                        .iter()
                        .all(|block| { block.mask.as_ref().is_none_or(vector::Mask::valid) }),
                "Invalid vector geometry for cue {}",
                cue.id
            );
            let layout = &cue.layout;
            let count = cue.text.chars().count();
            ensure!(
                (1..=9).contains(&layout.alignment)
                    && layout.wrap <= 3
                    && matches!(layout.border_style, 1 | 3 | 4)
                    && layout
                        .margins
                        .is_none_or(|m| m.into_iter().all(f64::is_finite)),
                "Invalid layout for cue {}",
                cue.id
            );
            ensure!(
                layout.formatting.is_sorted_by_key(|b| b.character)
                    && layout
                        .formatting
                        .iter()
                        .all(|b| b.character <= count
                            && b.changes.iter().all(formatting::Change::valid))
                    && cue
                        .text
                        .chars()
                        .enumerate()
                        .filter(|(i, ch)| *ch == '\n' && layout.soft_breaks.contains(i))
                        .count()
                        == layout.soft_breaks.len(),
                "Invalid text ranges or graphics for cue {}",
                cue.id
            );
            if let Some(placement) = &cue.original_placement {
                ensure!(
                    (1..=9).contains(&placement.alignment)
                        && placement
                            .tracks
                            .keys()
                            .all(|property| PLACEMENT_PROPERTIES.contains(property)),
                    "Invalid original placement for cue {}",
                    cue.id
                );
            }
            let inline = cue
                .layout
                .formatting
                .iter()
                .flat_map(|block| &block.changes)
                .filter_map(|change| match change {
                    formatting::Change::Animated { property, track } => Some((property, track)),
                    _ => None,
                });
            for (&property, track) in cue.tracks.iter().chain(inline).chain(
                cue.original_placement
                    .iter()
                    .flat_map(|placement| placement.tracks.iter()),
            ) {
                ensure!(
                    property.valid(track.value)
                        && track.offset.is_finite()
                        && (!property.is_color() || track.offset == 0.0),
                    "Invalid track value or offset for cue {}",
                    cue.id
                );
                let mut previous = -1.0;
                for key in &track.keys {
                    ensure!(
                        key.at.is_finite()
                            && key.at >= 0.0
                            && key.at > previous
                            && property.valid(key.value)
                            && key.curve.valid(),
                        "Invalid key for cue {}",
                        cue.id
                    );
                    previous = key.at;
                }
            }
        }
        Ok(())
    }
}

pub fn timecode(seconds: f64, separator: char, precision: u32) -> String {
    let scale = 10_u64.pow(precision);
    let ticks = (seconds.max(0.0) * scale as f64).round() as u64;
    format!(
        "{:02}:{:02}:{:02}{separator}{:0width$}",
        ticks / scale / 3600,
        ticks / scale / 60 % 60,
        ticks / scale % 60,
        ticks % scale,
        width = precision as usize
    )
}

pub fn parse_time(text: &str) -> Option<f64> {
    let text = text.trim().replace(',', ".");
    let parts: Vec<_> = text.split(':').collect();
    let secs: f64 = parts.last()?.parse().ok()?;
    if !secs.is_finite() || secs < 0.0 || parts.len() > 3 {
        return None;
    }
    if parts.len() == 1 {
        return Some(secs);
    }
    let minutes: u64 = parts[parts.len() - 2].parse().ok()?;
    let hours: u64 = if parts.len() == 3 {
        parts[0].parse().ok()?
    } else {
        0
    };
    (secs < 60.0 && (parts.len() == 2 || minutes < 60))
        .then_some(secs + minutes as f64 * 60.0 + hours as f64 * 3600.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_width_changes_keep_the_center_for_every_horizontal_alignment() {
        for alignment in [4, 5, 6] {
            let mut cue = Cue::new(1, 0.0, 2.0, "Centered resizing");
            cue.layout.alignment = alignment;
            let center = cue.wrap_center(0.0);
            cue.resize_wrap(0.0, 0.45, center, false, None);
            assert!((cue.wrap_center(0.0) - center).abs() < 1e-10);
            assert_eq!(cue.sample(Property::Width, 0.0), 0.45);
        }
    }

    #[test]
    fn evaluates_bezier_by_time_and_retains_value_when_last_key_is_removed() {
        let mut track = Track {
            value: Value::Scalar(0.0),
            offset: 0.0,
            keys: Vec::new(),
        };
        track.set_key(3.0, Value::Scalar(100.0));
        track.set_key(1.0, Value::Scalar(0.0));
        track.keys[0].curve = Bezier {
            out: [0.75, 0.0],
            incoming: [1.0, 0.25],
            tangents: None,
        };
        assert!(track.sample(2.0).scalar() < 12.0);
        assert_eq!(track.sample(3.0).scalar(), 100.0);
        track.remove_key(0);
        track.remove_key(0);
        assert_eq!(track.sample(0.0).scalar(), 100.0);
    }

    #[test]
    fn color_is_one_track_and_auto_key_affects_only_the_edited_cue_and_property() {
        let mut first = Cue::new(1, 3.0, 7.0, "one");
        let mut second = Cue::new(2, 3.0, 7.0, "two");
        first.set(
            Property::FillColor,
            3.0,
            Value::Rgb([0.0, 100.0, 200.0]),
            true,
        );
        first.set(
            Property::FillColor,
            5.0,
            Value::Rgb([200.0, 0.0, 150.0]),
            true,
        );
        second.set_value(Property::X, 5.0, 0.9, true);
        let fill = &first.tracks[&Property::FillColor];
        assert_eq!(fill.keys.len(), 2);
        assert_eq!(fill.keys[1].at, 2.0);
        assert_eq!(first.color(Property::FillColor, 4.0), [100, 50, 175]);
        assert!(!first.tracks.contains_key(&Property::X));
        assert_eq!(second.color(Property::FillColor, 4.0), [255; 3]);
        second.set_value(Property::X, 4.0, 0.75, false);
        assert_eq!(second.tracks[&Property::X].keys.len(), 2);
        assert!((second.sample(Property::X, 4.0) - 0.75).abs() < 0.000001);
    }

    #[test]
    fn preview_move_keeps_keys_and_unbounded_value_tangents() {
        let mut cue = Cue::new(1, 0.0, 4.0, "motion");
        cue.set_value(Property::X, 0.0, 0.1, true);
        cue.set_value(Property::X, 2.0, 0.4, true);
        let curve = &mut cue.track_mut(Property::X).keys[0].curve;
        curve.anchor_handles(0.1, 0.4);
        curve.tangents = Some([3.4, -2.0]);
        let keys = cue.tracks[&Property::X].keys.clone();
        cue.move_property(Property::X, 1.0, 0.75, false);
        assert_eq!(cue.tracks[&Property::X].keys, keys);
        assert!((cue.sample(Property::X, 1.0) - 0.75).abs() < 0.00001);
        cue.set_value(Property::X, 2.0, -0.5, true);
        assert_eq!(
            cue.tracks[&Property::X].keys[0].curve.tangents,
            Some([3.4, -2.0])
        );
    }

    #[test]
    fn preview_move_at_an_existing_key_edits_only_that_key() {
        let mut cue = Cue::new(1, 0.5, 4.0, "motion");
        let property = Property::X;
        cue.set_value(property, 0.5, 0.2, true);
        cue.set_value(property, 2.5, 0.4, true);
        cue.move_property(property, 2.5, 0.75, false);
        assert_eq!(cue.sample(property, 0.5), 0.2);
        assert_eq!(cue.sample(property, 2.5), 0.75);
        assert_eq!(cue.tracks[&property].offset, 0.0);
        assert_eq!(cue.tracks[&property].keys.len(), 2);
    }

    #[test]
    fn parses_and_formats_frame_independent_times() {
        assert_eq!(timecode(3599.9996, ',', 3), "01:00:00,000");
        assert_eq!(parse_time("00:01:02,175"), Some(62.175));
        assert_eq!(parse_time("00:01:62.175"), None);
        assert_eq!(parse_time("NaN"), None);
    }
}
