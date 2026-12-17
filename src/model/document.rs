//! Persistent types contain only authored values. Resolve shared styles once on load.
use super::*;
use std::collections::BTreeMap;
use track_tools::CueStyle;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Document {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<Arc<Workspace>>,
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
    pub fps: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playhead: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<f64>,
    pub cues: Vec<StoredCue>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub layers: std::collections::BTreeMap<i32, String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub speakers: std::collections::BTreeSet<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub styles: std::collections::BTreeMap<String, track_tools::CueStyle>,
    #[serde(
        default,
        skip_serializing_if = "formatting::RenderSettings::is_default"
    )]
    pub rendering: Arc<formatting::RenderSettings>,
}

macro_rules! named_choices {
    ($module:ident, $($number:literal => $name:ident),+) => {
        pub(super) mod $module {
            use serde::{Serialize,Deserialize,Serializer,Deserializer};
            #[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize)]
            #[serde(rename_all="snake_case")]
            pub(crate) enum Choice { $($name),+ }
            impl TryFrom<u8> for Choice {
                type Error=&'static str;
                fn try_from(value:u8)->Result<Self,Self::Error>{
                    match value { $($number=>Ok(Self::$name),)+ _=>Err(concat!("Invalid ", stringify!($module))) }
                }
            }
            impl From<Choice> for u8 {
                fn from(value:Choice)->u8 { match value { $(Choice::$name=>$number,)+ } }
            }
            pub(crate) mod optional {
                use super::*;
                pub(crate) fn serialize<S:Serializer>(value:&Option<u8>,s:S)->Result<S::Ok,S::Error>{
                    value.map(Choice::try_from).transpose().map_err(serde::ser::Error::custom)?.serialize(s)
                }
                pub(crate) fn deserialize<'de,D:Deserializer<'de>>(d:D)->Result<Option<u8>,D::Error>{
                    Ok(Option::<Choice>::deserialize(d)?.map(Into::into))
                }
            }
            pub(crate) fn serialize<S:Serializer>(value:&u8,s:S)->Result<S::Ok,S::Error>{
                Choice::try_from(*value).map_err(serde::ser::Error::custom)?.serialize(s)
            }
            pub(crate) fn deserialize<'de,D:Deserializer<'de>>(d:D)->Result<u8,D::Error>{
                Choice::deserialize(d).map(Into::into)
            }
        }
    };
}

pub(crate) use alignment::Choice as Alignment;
pub(crate) use border::Choice as Border;
pub(crate) use wrapping::Choice as Wrapping;
named_choices!(alignment,1=>BottomLeft,2=>Bottom,3=>BottomRight,4=>Left,5=>Center,6=>Right,7=>TopLeft,8=>Top,9=>TopRight);
named_choices!(border,1=>Outline,3=>Box,4=>Background);
named_choices!(wrapping,0=>BalancedTop,1=>Word,2=>Manual,3=>BalancedBottom);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ResetPlacement {
    Current,
    Saved(Placement),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredCue {
    id: u64,
    start: f64,
    end: f64,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shape: Option<vector::Shape>,
    #[serde(default, skip_serializing_if = "is_zero")]
    layer: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compositing_order: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    italic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    underline: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    strike: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reset_placement: Option<ResetPlacement>,
    #[serde(default, skip_serializing_if = "StoredLayout::is_empty")]
    layout: StoredLayout,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    spans: Vec<spans::Span>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) tracks: BTreeMap<Property, Track>,
}

mod spans;
pub(crate) use spans::Attribute;

/// A track stores either a constant or absolute key values.
#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum StoredTrack {
    Constant { value: Value },
    Animated { keys: Vec<Keyframe> },
}

impl From<Track> for StoredTrack {
    fn from(track: Track) -> Self {
        if track.keys.is_empty() {
            return Self::Constant { value: track.value };
        }
        Self::Animated { keys: track.keys }
    }
}

impl TryFrom<StoredTrack> for Track {
    type Error = &'static str;
    fn try_from(track: StoredTrack) -> Result<Self, Self::Error> {
        let (value, keys) = match track {
            StoredTrack::Constant { value } => (value, Vec::new()),
            StoredTrack::Animated { keys } => {
                (keys.first().ok_or("Missing keyframes")?.value, keys)
            }
        };
        Ok(Self { value, keys })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Margins {
    Automatic,
    Fixed([f64; 3]),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StoredLayout {
    #[serde(with = "alignment::optional", skip_serializing_if = "Option::is_none")]
    alignment: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    automatic_placement: Option<bool>,
    #[serde(with = "wrapping::optional", skip_serializing_if = "Option::is_none")]
    wrap: Option<u8>,
    #[serde(with = "border::optional", skip_serializing_if = "Option::is_none")]
    border_style: Option<u8>,
    #[serde(skip_serializing_if = "String::is_empty")]
    actor: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    inverse_clip: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    margins: Option<Margins>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    soft_breaks: BTreeSet<usize>,
}

impl StoredLayout {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn store(
        layout: Layout,
        style: Option<&CueStyle>,
        local: &track_tools::StyleOverrides,
    ) -> Self {
        let defaults = Layout::default();
        Self {
            alignment: (local.alignment
                || layout.alignment != style.map_or(defaults.alignment, |s| s.alignment))
            .then_some(layout.alignment),
            border_style: (local.border
                || layout.border_style != style.map_or(defaults.border_style, |s| s.border_style))
            .then_some(layout.border_style),
            automatic_placement: layout.automatic_placement,
            wrap: (!layout.wrap_from_project).then_some(layout.wrap),
            margins: (local.margins || layout.margins != style.and_then(|s| s.margins))
                .then(|| layout.margins.map_or(Margins::Automatic, Margins::Fixed)),
            actor: layout.actor,
            inverse_clip: layout.inverse_clip,
            soft_breaks: layout.soft_breaks,
        }
    }

    fn apply(self, layout: &mut Layout) {
        layout.alignment = self.alignment.unwrap_or(layout.alignment);
        layout.border_style = self.border_style.unwrap_or(layout.border_style);
        layout.automatic_placement = self.automatic_placement;
        layout.wrap_from_project = self.wrap.is_none();
        layout.wrap = self.wrap.unwrap_or(layout.wrap);
        if let Some(margins) = self.margins {
            layout.margins = match margins {
                Margins::Automatic => None,
                Margins::Fixed(m) => Some(m),
            };
        }
        layout.actor = self.actor;
        layout.inverse_clip = self.inverse_clip;
        layout.soft_breaks = self.soft_breaks;
    }
}

impl StoredCue {
    pub(crate) fn store(mut cue: Cue, styles: &BTreeMap<String, CueStyle>) -> Self {
        let style = cue.style.as_ref().and_then(|name| styles.get(name));
        let reset_placement = cue.original_placement.take().map(|reset| {
            if reset.alignment == cue.layout.alignment
                && reset.automatic == cue.layout.automatic_placement
                && PLACEMENT_PROPERTIES
                    .iter()
                    .all(|p| cue.tracks.get(p) == reset.tracks.get(p))
            {
                ResetPlacement::Current
            } else {
                ResetPlacement::Saved(reset)
            }
        });
        if let Some(style) = style {
            cue.tracks
                .retain(|p, t| cue.style_overrides.values.contains(p) || !style.inherited(*p, t));
        }
        let base = style.map_or([false; 4], |s| s.emphasis);
        let [bold, italic, underline, strike] = std::array::from_fn(|i| {
            let value = [cue.bold, cue.italic, cue.underline, cue.strike][i];
            (cue.style_overrides.emphasis[i] || value != base[i]).then_some(value)
        });
        let spans = spans::store(
            std::mem::take(&mut cue.layout.formatting),
            cue.text.chars().count(),
        );
        let font = (cue.style_overrides.font || cue.font != style.map_or("", |s| s.font.as_str()))
            .then_some(cue.font);
        Self {
            id: cue.id,
            start: cue.start,
            end: cue.end,
            text: cue.text,
            shape: cue.shape,
            layer: cue.layer,
            compositing_order: cue.compositing_order,
            style: cue.style,
            font,
            bold,
            italic,
            underline,
            strike,
            reset_placement,
            layout: StoredLayout::store(cue.layout, style, &cue.style_overrides),
            spans,
            tracks: cue.tracks,
        }
    }

    pub(crate) fn resolve(self, styles: &BTreeMap<String, CueStyle>) -> Result<Cue> {
        let mut cue = Cue::new(self.id, self.start, self.end, self.text);
        if let Some(name) = &self.style {
            styles
                .get(name)
                .ok_or_else(|| anyhow::anyhow!("Missing style {name} for cue {}", self.id))?
                .apply(&mut cue);
        }
        cue.style = self.style;
        cue.layer = self.layer;
        cue.compositing_order = self.compositing_order;
        cue.shape = self.shape;
        if cue.style.is_some() {
            let local = &mut cue.style_overrides;
            local.font = self.font.is_some();
            local.emphasis =
                [self.bold, self.italic, self.underline, self.strike].map(|v| v.is_some());
            local.alignment = self.layout.alignment.is_some();
            local.margins = self.layout.margins.is_some();
            local.border = self.layout.border_style.is_some();
        }
        self.layout.apply(&mut cue.layout);
        if let Some(font) = self.font {
            cue.font = font;
        }
        cue.bold = self.bold.unwrap_or(cue.bold);
        cue.italic = self.italic.unwrap_or(cue.italic);
        cue.underline = self.underline.unwrap_or(cue.underline);
        cue.strike = self.strike.unwrap_or(cue.strike);
        if cue.style.is_some() {
            cue.style_overrides
                .values
                .extend(self.tracks.keys().copied().filter(|p| p.inline()));
        }
        cue.tracks.extend(self.tracks);
        cue.layout.formatting = spans::resolve(self.spans, &cue)?;
        match self.reset_placement {
            Some(ResetPlacement::Current) => cue.remember_placement(),
            Some(ResetPlacement::Saved(reset)) => cue.original_placement = Some(reset),
            None => {}
        }
        Ok(cue)
    }
}

impl From<Project> for Document {
    fn from(p: Project) -> Self {
        Self {
            version: p.version,
            workspace: p.workspace,
            width: p.width,
            height: p.height,
            fps: p.fps,
            media: p.media,
            playhead: p.playhead,
            markers: p.markers,
            cues: p
                .cues
                .into_iter()
                .map(|cue| StoredCue::store(cue, &p.styles))
                .collect(),
            layers: p.layers,
            speakers: p.speakers,
            styles: p.styles,
            rendering: p.rendering,
        }
    }
}
impl TryFrom<Document> for Project {
    type Error = anyhow::Error;
    fn try_from(p: Document) -> Result<Self> {
        Ok(Self {
            version: p.version,
            workspace: p.workspace,
            width: p.width,
            height: p.height,
            fps: p.fps,
            media: p.media,
            playhead: p.playhead,
            markers: p.markers,
            cues: p
                .cues
                .into_iter()
                .map(|cue| cue.resolve(&p.styles))
                .collect::<Result<_>>()?,
            layers: p.layers,
            speakers: p.speakers,
            styles: p.styles,
            rendering: p.rendering,
            ..Self::default()
        })
    }
}
