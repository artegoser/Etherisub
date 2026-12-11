//! Source data retained only for direct ASS editing and lossless passthrough.
use crate::model::{Cue, Property, Track, vector};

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
