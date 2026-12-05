use serde::{Deserialize, Serialize};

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

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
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
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fonts: Vec<FontResource>,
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
