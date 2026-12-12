use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use crate::formats::ass::source::{AssDocument, AssEvent, AssOverride};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

mod canvas;
pub(crate) mod channels;
pub(crate) mod cue_search;
pub(crate) mod cue_tools;
pub(crate) mod document;
pub(crate) use document::{Alignment, Border, Wrapping};
pub(crate) mod formatting;
mod frame_grid;
pub(crate) mod inline;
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
    Feather,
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
            Self::Feather => "Feather",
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

    /// Editable distances in script pixels. Position tracks already use frame fractions.
    pub(crate) fn pixel_axis(self) -> Option<usize> {
        use Property::*;
        match self {
            Spacing | OutlineX | ShadowX => Some(0),
            Size | Outline | OutlineY | ShadowY | Blur | Feather => Some(1),
            _ => None,
        }
    }

    pub(crate) fn slider_bounds(self, canvas: [u32; 2], value: f64) -> Option<(f64, f64)> {
        let (mut lo, mut hi): (f64, f64) = match self {
            Property::Opacity
            | Property::FillOpacity
            | Property::ShadowOpacity
            | Property::SecondaryOpacity
            | Property::StrokeOpacity => (0.0, 1.0),
            Property::Size => (1., 160.),
            Property::OutlineX | Property::OutlineY => (0., 20.),
            Property::ShearX | Property::ShearY => (-2., 2.),
            Property::X
            | Property::Y
            | Property::OriginX
            | Property::OriginY
            | Property::ClipLeft
            | Property::ClipTop
            | Property::ClipRight
            | Property::ClipBottom => (0., 1.),
            Property::Width => (0.01, 1.),
            Property::ScaleX | Property::ScaleY => (0.0, 2.0),
            Property::RotationZ | Property::RotationX | Property::RotationY => (-180.0, 180.0),
            Property::Feather => (0., 100.),
            Property::Blur | Property::Outline | Property::EdgeBlur => (0.0, 20.0),
            Property::Spacing | Property::ShadowX | Property::ShadowY => (-30.0, 30.0),
            _ => return None,
        };
        if let Some(axis) = self.pixel_axis() {
            let factor = f64::from(canvas[axis]) / f64::from(DEFAULT_CANVAS[axis]);
            lo *= factor;
            hi *= factor;
        }
        let (min, max) = self.limits();
        let width = (hi - lo) * 0.15;
        if lo > min {
            lo = lo.min(value - width).max(min);
        }
        if hi < max {
            hi = hi.max(value + width).min(max);
        }
        Some((lo.min(value), hi.max(value)))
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
            Self::Size => (0.01, 32768.0),
            Self::Feather => (0., 32768.),
            Self::ScaleX | Self::ScaleY => (0.0, 20.0),
            Self::RotationX | Self::RotationY | Self::RotationZ => (-36000.0, 36000.0),
            Self::ShearX | Self::ShearY => (-20.0, 20.0),
            Self::ShadowX | Self::ShadowY | Self::Spacing => (-32768., 32768.),
            Self::Outline | Self::OutlineX | Self::OutlineY | Self::Blur => (0., 32768.),
            Self::EdgeBlur => (0., 200.),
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
            Self::X | Self::Y | Self::Width | Self::OriginX | Self::OriginY | Self::Feather
        ) && !Self::CLIP.contains(&self)
    }

    // Editor drag ranges are conveniences, not limits on a resized document.
    fn rendered(self, n: f64) -> f64 {
        match self {
            Self::Size => n.max(f64::MIN_POSITIVE),
            Self::Spacing | Self::ShadowX | Self::ShadowY => n,
            p if p.pixel_axis().is_some() => n.max(0.),
            _ => self.clamp(n),
        }
    }

    fn in_bounds(self, value: Value) -> bool {
        self.valid(value)
            && match value {
                Value::Scalar(n) if self.pixel_axis().is_some() => n == self.rendered(n),
                Value::Scalar(n) => (self.clamp(n) - n).abs() < 1e-8,
                Value::Rgb(_) => true,
            }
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold: bool,
    pub out: [f64; 2],
    pub incoming: [f64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tangents: Option<[f64; 2]>,
}

impl Default for Bezier {
    fn default() -> Self {
        Self {
            hold: false,
            out: [1.0 / 3.0, 1.0 / 3.0],
            incoming: [2.0 / 3.0, 2.0 / 3.0],
            tangents: None,
        }
    }
}

impl Bezier {
    pub(crate) fn is_linear_default(&self) -> bool {
        *self == Self::default()
    }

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
        if x <= 0.0 || x >= 1.0 || (self.out[0] == 1. / 3. && self.incoming[0] == 2. / 3.) {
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
        if self.hold && x < 1.0 {
            return 0.0;
        }
        if self.out[0] == self.out[1] && self.incoming[0] == self.incoming[1] {
            return x.clamp(0.0, 1.0);
        }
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
        if self.hold && x < 1.0 {
            return a;
        }
        if self.tangents.is_none() {
            return a + (b - a) * self.sample(x);
        }
        let t = self.parameter(x);
        let u = 1.0 - t;
        let [out, incoming] = self.control_values(a, b);
        u.powi(3) * a + 3.0 * u * u * t * out + 3.0 * u * t * t * incoming + t.powi(3) * b
    }

    pub fn set_handle(&mut self, incoming: bool, point: [f64; 2]) {
        self.hold = false;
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<channels::Component>,
    pub at: f64,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Bezier::is_linear_default")]
    pub curve: Bezier,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "document::StoredTrack", into = "document::StoredTrack")]
pub struct Track {
    pub value: Value,
    pub keys: Vec<Keyframe>,
}

impl Keyframe {
    pub(crate) fn retime(&mut self, at: f64) {
        let delta = at - self.at;
        channels::Composite::shift_components(self, delta);
        self.at = at;
    }
}

impl Track {
    pub fn sample(&self, at: f64) -> Value {
        if matches!(self.value, Value::Rgb(_)) && self.has_channels() {
            return channels::rgb(&self.keys, at);
        }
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
        if index == 0 {
            self.value = value;
        }
    }

    pub fn key_at(&self, at: f64) -> Option<usize> {
        self.keys
            .iter()
            .position(|key| (key.at - at).abs() < 0.00001)
    }

    pub(crate) fn edit(&mut self, at: f64, value: Value) {
        if self.keys.is_empty() {
            self.value = value;
        } else {
            let next = self.keys.partition_point(|k| k.at < at);
            if next > 0 && next < self.keys.len() && !self.keys[next - 1].curve.is_linear_default()
            {
                let index = self.insert_sample(at);
                self.set_key_value(index, value);
            } else {
                self.set_key(at, value);
            }
        }
    }

    pub(crate) fn has_channels(&self) -> bool {
        self.keys.iter().any(|k| !k.channels.is_empty())
    }

    pub(crate) fn synchronize_channels(&mut self, at: f64) {
        self.keys = channels::common_keys(&self.keys, at, |at, curve| Keyframe {
            at,
            value: self.sample(at),
            curve,
            channels: vec![],
        });
        self.value = self.keys[0].value;
    }

    pub fn set_key(&mut self, at: f64, value: Value) -> usize {
        if matches!(value, Value::Rgb(_)) && self.key_at(at).is_none() && self.has_channels() {
            self.synchronize_channels(at);
        }
        if let Some(index) = self.key_at(at) {
            self.set_key_value(index, value);
            return index;
        }
        let index = self.keys.partition_point(|key| key.at < at);
        if index == 0 {
            self.value = value;
        }
        self.keys.insert(
            index,
            Keyframe {
                channels: vec![],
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
        if index == 0
            && let Some(first) = self.keys.first()
        {
            self.value = first.value;
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub id: u64,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub shape: Option<vector::Shape>,
    pub layer: i32,
    pub(crate) compositing_order: Option<i32>,
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub layout: Layout,
    pub style: Option<String>,
    pub(crate) style_overrides: track_tools::StyleOverrides,
    pub tracks: std::collections::BTreeMap<Property, Track>,
    pub ass_event: Option<Arc<AssEvent>>,
    pub(crate) original_placement: Option<Placement>,
}

const PLACEMENT_PROPERTIES: [Property; 3] = [Property::X, Property::Y, Property::Width];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Placement {
    #[serde(with = "document::alignment")]
    alignment: u8,
    pub(crate) automatic: Option<bool>,
    tracks: std::collections::BTreeMap<Property, Track>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub alignment: u8,
    pub automatic_placement: Option<bool>,
    pub wrap: u8,
    pub wrap_from_project: bool,
    pub border_style: u8,
    pub actor: String,
    pub effect: String,
    pub inverse_clip: bool,
    pub margins: Option<[f64; 3]>,
    pub formatting: Vec<formatting::FormatChange>,
    pub soft_breaks: BTreeSet<usize>,
    pub ass_overrides: Vec<AssOverride>,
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
    pub(crate) fn is_drawing(&self) -> bool {
        self.shape.is_some()
            || (self.text.trim().is_empty()
                && self
                    .layout
                    .formatting
                    .iter()
                    .flat_map(|b| &b.changes)
                    .any(|c| matches!(c, formatting::Change::Graphic(_))))
    }

    pub(crate) fn display_text(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed(if let Some(shape) = &self.shape {
            shape.kind.label()
        } else if self.is_drawing() {
            "Vector drawing"
        } else {
            &self.text
        })
    }

    pub(crate) fn automatic_placement(&self) -> bool {
        self.layout.automatic_placement.unwrap_or(false) && !self.is_drawing()
    }

    pub(crate) fn mask_inverse(&self) -> Option<bool> {
        self.masks().next().map(|_| self.layout.inverse_clip)
    }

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
            compositing_order: None,
            font: String::new(),
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            layout: Layout::default(),
            style: None,
            style_overrides: Default::default(),
            tracks: Default::default(),
            ass_event: None,
            original_placement: None,
        }
    }

    pub fn render_layer(&self) -> i32 {
        self.compositing_order.unwrap_or(self.layer)
    }

    pub fn remember_placement(&mut self) {
        self.original_placement = Some(Placement {
            alignment: self.layout.alignment,
            automatic: self.layout.automatic_placement,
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
        if new_len < old_len && self.has_karaoke() {
            self.clean_word_boundaries();
        }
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
        self.layout.automatic_placement =
            self.original_placement.as_ref().and_then(|p| p.automatic);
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

    pub fn center_in_frame(&mut self, time: f64) {
        self.layout.alignment = 5;
        for property in [Property::X, Property::Y] {
            self.set_value(property, time, 0.5);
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

    pub fn resize_wrap(&mut self, time: f64, width: f64, center: f64, project_wrap: Option<u8>) {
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
        self.set_value(Property::Width, time, width);
        let anchor = horizontal_anchor(self.layout.alignment);
        if anchor != 0.5 {
            self.set_value(Property::X, time, center + (anchor - 0.5) * width);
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
            keys: Vec::new(),
        })
    }

    pub fn value(&self, property: Property, time: f64) -> Value {
        self.tracks.get(&property).map_or_else(
            || property.default_value(),
            |track| track.sample(self.local(time)),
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
        property.rendered(self.value(property, time).scalar())
    }

    /// Only an explicit key action turns a constant property into an animation.
    pub fn key_property(&mut self, property: Property, time: f64) -> usize {
        let local = self.local(time);
        let value = if property.is_color() {
            self.value(property, time)
        } else {
            Value::Scalar(self.sample(property, time))
        };
        let track = self.track_mut(property);
        if track.keys.is_empty() {
            track.set_key(local, value)
        } else {
            track.insert_sample(local)
        }
    }

    pub fn set_value(&mut self, property: Property, time: f64, value: f64) {
        self.set(property, time, Value::Scalar(property.clamp(value)));
    }

    pub fn set(&mut self, property: Property, time: f64, value: Value) {
        let at = self.local(time);
        if self.style.is_some() && property.inline() {
            self.style_overrides.values.insert(property);
        }
        self.track_mut(property).edit(at, value);
    }

    pub fn color(&self, property: Property, time: f64) -> [u8; 3] {
        self.value(property, time).rgb()
    }
}

impl Alignment {
    pub(crate) fn row(self) -> [Self; 3] {
        use Alignment::*;
        match self {
            TopLeft | Top | TopRight => [TopLeft, Top, TopRight],
            Left | Center | Right => [Left, Center, Right],
            _ => [BottomLeft, Bottom, BottomRight],
        }
    }

    pub(crate) fn column(self) -> [Self; 3] {
        use Alignment::*;
        match self {
            TopLeft | Left | BottomLeft => [TopLeft, Left, BottomLeft],
            TopRight | Right | BottomRight => [TopRight, Right, BottomRight],
            _ => [Top, Center, Bottom],
        }
    }

    pub(crate) fn anchor(self) -> [f64; 2] {
        let offset = |choices: [Self; 3]| {
            if self == choices[0] {
                0.
            } else if self == choices[1] {
                0.5
            } else {
                1.
            }
        };
        [offset(self.row()), offset(self.column())]
    }
}

pub(crate) fn horizontal_anchor(alignment: u8) -> f64 {
    Alignment::try_from(alignment)
        .unwrap_or(Alignment::Center)
        .anchor()[0]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(into = "document::Document", try_from = "document::Document")]
pub struct Project {
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub(crate) canvas_from_video: bool,
    pub fps: f64,
    pub(crate) frames: FrameGrid,
    pub media: Option<PathBuf>,
    pub playhead: Option<f64>,
    pub markers: Vec<f64>,
    pub cues: Vec<Cue>,
    pub layers: std::collections::BTreeMap<i32, String>,
    pub speakers: std::collections::BTreeSet<String>,
    pub styles: std::collections::BTreeMap<String, track_tools::CueStyle>,
    pub ass: Option<Arc<AssDocument>>,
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
            markers: Vec::new(),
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
        self.cues.push(self.new_cue(id, start, end, text));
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

    /// First displayed frame whose presentation time is at or after this boundary.
    pub fn effective_frame(&self, time: f64) -> u64 {
        let f = self.frame(time);
        f.saturating_add(u64::from(self.frame_time(f) < time - 1e-6))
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

    pub(crate) fn apply_frame_grid(&mut self, frames: FrameGrid) {
        self.frames = frames;
    }

    pub(crate) fn quantize(&mut self, ids: Option<&BTreeSet<u64>>) -> Result<usize> {
        let mut edits = Vec::new();
        for (index, cue) in self.cues.iter().enumerate() {
            if ids.is_some_and(|ids| !ids.contains(&cue.id)) {
                continue;
            }
            let mut next = cue.clone();
            if self.frames.normalize_cue(&mut next, self.fps)? {
                self.validate_cue(&next)?;
                edits.push((index, next));
            }
        }
        let count = edits.len();
        if count > 0 {
            for (index, next) in edits {
                self.cues[index] = next;
            }
            self.separate_layer_overlaps();
        }
        Ok(count)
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
            self.markers.iter().all(|t| t.is_finite() && *t >= 0.)
                && self.markers.windows(2).all(|pair| pair[0] < pair[1]),
            "Invalid timeline markers"
        );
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
                track_tools::valid_style_name(name) && style.valid(),
                "Invalid style {name}"
            );
        }
        let mut ids = std::collections::HashSet::new();
        for cue in &self.cues {
            ensure!(
                cue.id > 0 && cue.id < u64::MAX && ids.insert(cue.id),
                "Invalid or repeated cue ID"
            );
            self.validate_cue(cue)?;
        }
        Ok(())
    }

    pub(crate) fn validate_cue(&self, cue: &Cue) -> Result<()> {
        ensure!(
            cue.start.is_finite() && cue.end.is_finite() && cue.start >= 0.0 && cue.end > cue.start,
            "Invalid timing for cue {}",
            cue.id
        );
        ensure!(
            cue.shape.as_ref().is_none_or(vector::Shape::valid)
                && cue
                    .layout
                    .ass_overrides
                    .iter()
                    .all(|block| { block.mask.as_ref().is_none_or(|m| m.valid()) }),
            "Invalid vector geometry for cue {}",
            cue.id
        );
        ensure!(
            cue.style
                .as_ref()
                .is_none_or(|name| self.styles.contains_key(name)),
            "Missing style for cue {}",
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
                && layout.formatting.iter().all(
                    |b| b.character <= count && b.changes.iter().all(formatting::Change::valid)
                )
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
        let mut last_end = 0.;
        for change in layout.formatting.iter().flat_map(|b| &b.changes) {
            match change {
                formatting::Change::Highlight { start, end, .. } => {
                    ensure!(
                        *start >= last_end,
                        "Invalid or overlapping word timing in cue {}",
                        cue.id
                    );
                    last_end = *end;
                }
                formatting::Change::ResetStyle(Some(name)) => {
                    ensure!(
                        self.styles.contains_key(name),
                        "Missing inline style {name} in cue {}",
                        cue.id
                    );
                }
                _ => {}
            }
        }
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
                    && (!track.keys.is_empty() || property.in_bounds(track.value)),
                "Invalid track value for cue {}",
                cue.id
            );
            ensure!(
                channels::valid(&track.keys, if property.is_color() { 3 } else { 0 }),
                "Invalid component timing for cue {}",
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
            cue.resize_wrap(0.0, 0.45, center, None);
            assert!((cue.wrap_center(0.0) - center).abs() < 1e-10);
            assert_eq!(cue.sample(Property::Width, 0.0), 0.45);
        }
    }

    #[test]
    fn evaluates_bezier_by_time_and_retains_value_when_last_key_is_removed() {
        let mut track = Track {
            value: Value::Scalar(0.0),
            keys: Vec::new(),
        };
        track.set_key(3.0, Value::Scalar(100.0));
        track.set_key(1.0, Value::Scalar(0.0));
        track.keys[0].curve = Bezier {
            hold: false,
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
    fn keying_is_local_to_each_property_and_cue() {
        let mut first = Cue::new(1, 3.0, 7.0, "one");
        let mut second = Cue::new(2, 3.0, 7.0, "two");
        first.key_property(Property::FillColor, 3.);
        first.set(Property::FillColor, 3.0, Value::Rgb([0.0, 100.0, 200.0]));
        first.set(Property::FillColor, 5.0, Value::Rgb([200.0, 0.0, 150.0]));
        second.set_value(Property::X, 5.0, 0.9);
        assert!(second.tracks[&Property::X].keys.is_empty());
        second.key_property(Property::X, 5.);
        first.set_value(Property::Size, 4., 42.);
        assert!(first.tracks[&Property::Size].keys.is_empty());
        let fill = &first.tracks[&Property::FillColor];
        assert_eq!(fill.keys.len(), 2);
        assert_eq!(fill.keys[1].at, 2.0);
        assert_eq!(first.color(Property::FillColor, 4.0), [100, 50, 175]);
        assert!(!first.tracks.contains_key(&Property::X));
        assert_eq!(second.color(Property::FillColor, 4.0), [255; 3]);
        second.set_value(Property::X, 4.0, 0.75);
        assert_eq!(second.tracks[&Property::X].keys.len(), 2);
        assert!((second.sample(Property::X, 4.0) - 0.75).abs() < 0.000001);
    }

    #[test]
    fn editing_an_animated_property_inserts_one_key_and_removing_the_last_stops_keying() {
        let mut cue = Cue::new(1, 0., 4., "motion");
        let p = Property::X;
        cue.set_value(p, 0., 0.1);
        cue.key_property(p, 0.);
        cue.set_value(p, 2., 0.4);
        assert!((cue.sample(p, 1.) - 0.25).abs() < 1e-8);
        cue.set_value(p, 1., 0.7);
        cue.set_value(p, 1., 0.75);
        assert_eq!(cue.tracks[&p].keys.len(), 3);
        assert_eq!([0., 1., 2.].map(|t| cue.sample(p, t)), [0.1, 0.75, 0.4]);
        for i in (0..3).rev() {
            cue.track_mut(p).remove_key(i);
        }
        cue.set_value(p, 2., 0.9);
        assert!(cue.tracks[&p].keys.is_empty());
        assert_eq!(cue.sample(p, 0.), 0.9);
    }

    #[test]
    fn preview_move_at_an_existing_key_edits_only_that_key() {
        let mut cue = Cue::new(1, 0.5, 4.0, "motion");
        let property = Property::X;
        cue.key_property(property, 0.5);
        cue.set_value(property, 0.5, 0.2);
        cue.set_value(property, 2.5, 0.4);
        cue.set_value(property, 2.5, 0.75);
        assert_eq!(cue.sample(property, 0.5), 0.2);
        assert_eq!(cue.sample(property, 2.5), 0.75);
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
