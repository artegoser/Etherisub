use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Cue, Project, Property, Track, Value, cue_tools};

const STYLE_PROPERTIES: &[Property] = &[
    Property::Opacity,
    Property::Size,
    Property::Spacing,
    Property::ScaleX,
    Property::ScaleY,
    Property::RotationZ,
    Property::FillColor,
    Property::SecondaryColor,
    Property::StrokeColor,
    Property::ShadowColor,
    Property::FillOpacity,
    Property::SecondaryOpacity,
    Property::StrokeOpacity,
    Property::ShadowOpacity,
    Property::Outline,
    Property::OutlineX,
    Property::OutlineY,
    Property::ShadowX,
    Property::ShadowY,
    Property::Blur,
    Property::EdgeBlur,
];

/// An explicitly chosen value stays local even if it matches the current style.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StyleOverrides {
    pub values: BTreeSet<Property>,
    pub font: bool,
    pub emphasis: [bool; 4],
    pub border: bool,
    pub alignment: bool,
    pub margins: bool,
}

#[derive(Clone, Debug, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CueStyle {
    pub(crate) font: String,
    pub(crate) emphasis: [bool; 4],
    #[serde(with = "super::document::border")]
    pub(crate) border_style: u8,
    #[serde(with = "super::document::alignment")]
    pub(crate) alignment: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) margins: Option<[f64; 3]>,
    pub(super) values: BTreeMap<Property, Value>,
}

pub(super) fn unique_style_name(styles: &BTreeMap<String, CueStyle>, name: &str) -> String {
    let mut candidate = name.to_owned();
    let mut suffix = 2;
    while styles.contains_key(&candidate) {
        candidate = format!("{name} {suffix}");
        suffix += 1;
    }
    candidate
}

pub(crate) fn valid_style_name(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && !name.contains([',', '{', '}', '\\'])
        && !name.chars().any(char::is_control)
}

#[derive(Clone, Copy)]
pub(crate) enum StyleField {
    Font,
    Bold,
    Italic,
    Underline,
    Strike,
    Border,
    Alignment,
    Margins,
}

impl CueStyle {
    fn reset_field(&self, cue: &mut Cue, field: StyleField) {
        use StyleField::*;
        let flags = &mut cue.style_overrides;
        match field {
            Font => {
                cue.font.clone_from(&self.font);
                flags.font = false;
            }
            Border => {
                cue.layout.border_style = self.border_style;
                flags.border = false;
            }
            Alignment => {
                cue.layout.alignment = self.alignment;
                flags.alignment = false;
            }
            Margins => {
                cue.layout.margins = self.margins;
                flags.margins = false;
            }
            _ => {
                let (i, value) = match field {
                    Bold => (0, &mut cue.bold),
                    Italic => (1, &mut cue.italic),
                    Underline => (2, &mut cue.underline),
                    Strike => (3, &mut cue.strike),
                    _ => unreachable!(),
                };
                *value = self.emphasis[i];
                flags.emphasis[i] = false;
            }
        }
    }

    pub(crate) fn set_value(&mut self, property: Property, value: Value) {
        self.values.insert(property, value);
    }

    pub(crate) fn value(&self, property: Property) -> Option<Value> {
        self.values
            .get(&property)
            .or_else(|| match property {
                Property::OutlineX | Property::OutlineY => self.values.get(&Property::Outline),
                _ => None,
            })
            .copied()
    }

    pub(crate) fn has_local_changes(&self, cue: &Cue, time: f64) -> bool {
        if cue.style_overrides != StyleOverrides::default()
            || self.font != cue.font
            || self.emphasis != [cue.bold, cue.italic, cue.underline, cue.strike]
            || self.alignment != cue.layout.alignment
            || self.border_style != cue.layout.border_style
            || self.margins != cue.layout.margins
        {
            return true;
        }
        STYLE_PROPERTIES.iter().any(|&p| {
            let value = if p.is_color() {
                cue.value(p, time)
            } else {
                Value::Scalar(cue.sample(p, time))
            };
            value != self.value(p).unwrap_or_else(|| p.default_value())
        })
    }

    pub(crate) fn matches_appearance(&self, cue: &Cue) -> bool {
        self.font == cue.font
            && self.emphasis == [cue.bold, cue.italic, cue.underline, cue.strike]
            && cue.tracks.iter().all(|(&p, t)| {
                matches!(p, Property::X | Property::Y | Property::Width) || self.inherited(p, t)
            })
            && self
                .values
                .iter()
                .all(|(&p, &value)| cue.tracks.contains_key(&p) || p.default_value() == value)
    }

    pub(super) fn valid(&self) -> bool {
        matches!(self.border_style, 1 | 3 | 4)
            && (1..=9).contains(&self.alignment)
            && self
                .margins
                .is_none_or(|m| m.into_iter().all(f64::is_finite))
            && self
                .values
                .iter()
                .all(|(p, v)| STYLE_PROPERTIES.contains(p) && p.in_bounds(*v))
    }

    pub(crate) fn from_cue(cue: &Cue, time: f64) -> Self {
        Self {
            font: cue.font.clone(),
            emphasis: [cue.bold, cue.italic, cue.underline, cue.strike],
            border_style: cue.layout.border_style,
            alignment: cue.layout.alignment,
            margins: cue.layout.margins,
            values: STYLE_PROPERTIES
                .iter()
                .filter(|&&property| {
                    !matches!(property, Property::OutlineX | Property::OutlineY)
                        || cue.tracks.contains_key(&property)
                })
                .map(|&property| {
                    let value = if property.is_color() {
                        cue.value(property, time)
                    } else {
                        Value::Scalar(cue.sample(property, time))
                    };
                    (property, value)
                })
                .collect(),
        }
    }

    pub(crate) fn inherited(&self, property: Property, track: &Track) -> bool {
        track.keys.is_empty() && self.values.get(&property) == Some(&track.value)
    }

    fn update_linked(&self, previous: &Self, cue: &mut Cue) {
        if !cue.style_overrides.font && cue.font == previous.font {
            cue.font.clone_from(&self.font);
        }
        for (index, field) in [
            &mut cue.bold,
            &mut cue.italic,
            &mut cue.underline,
            &mut cue.strike,
        ]
        .into_iter()
        .enumerate()
        {
            if !cue.style_overrides.emphasis[index] && *field == previous.emphasis[index] {
                *field = self.emphasis[index];
            }
        }
        if !cue.style_overrides.border && cue.layout.border_style == previous.border_style {
            cue.layout.border_style = self.border_style;
        }
        if !cue.style_overrides.alignment && cue.layout.alignment == previous.alignment {
            cue.layout.alignment = self.alignment;
        }
        if !cue.style_overrides.margins && cue.layout.margins == previous.margins {
            cue.layout.margins = self.margins;
        }
        for axis in [Property::OutlineX, Property::OutlineY] {
            if !cue.style_overrides.values.contains(&axis)
                && !self.values.contains_key(&axis)
                && cue
                    .tracks
                    .get(&axis)
                    .is_some_and(|t| previous.inherited(axis, t))
            {
                cue.tracks.remove(&axis);
            }
        }
        for (&p, &value) in &self.values {
            if !cue.style_overrides.values.contains(&p)
                && cue.tracks.get(&p).is_none_or(|t| previous.inherited(p, t))
            {
                cue.track_mut(p).value = value;
            }
        }
    }

    pub(crate) fn apply(&self, cue: &mut Cue) {
        cue.style_overrides = Default::default();
        cue.font.clone_from(&self.font);
        [cue.bold, cue.italic, cue.underline, cue.strike] = self.emphasis;
        cue.layout.border_style = self.border_style;
        cue.layout.alignment = self.alignment;
        cue.layout.margins = self.margins;
        for axis in [Property::OutlineX, Property::OutlineY] {
            if !self.values.contains_key(&axis)
                && cue.tracks.get(&axis).is_some_and(|t| t.keys.is_empty())
            {
                cue.tracks.remove(&axis);
            }
        }
        for (&property, &value) in &self.values {
            if cue
                .tracks
                .get(&property)
                .is_none_or(|track| track.keys.is_empty())
            {
                cue.tracks.insert(
                    property,
                    Track {
                        value,
                        keys: Vec::new(),
                    },
                );
            }
        }
    }
}

impl Cue {
    pub(crate) fn inline_styles(&self) -> impl Iterator<Item = &String> {
        self.layout
            .formatting
            .iter()
            .flat_map(|b| &b.changes)
            .filter_map(|op| match op {
                super::formatting::Change::ResetStyle(Some(name)) => Some(name),
                _ => None,
            })
    }

    fn style_references(&self) -> impl Iterator<Item = &String> {
        self.style.iter().chain(self.inline_styles())
    }
}

impl Project {
    pub fn speaker_names(&self) -> BTreeSet<&str> {
        self.speakers
            .iter()
            .map(String::as_str)
            .chain(self.cues.iter().map(|cue| cue.layout.actor.as_str()))
            .filter(|name| !name.is_empty())
            .collect()
    }

    pub fn set_speaker(&mut self, ids: &BTreeSet<u64>, name: &str) -> bool {
        let name = name.trim();
        let mut changed = false;
        for cue in self.cues.iter_mut().filter(|cue| ids.contains(&cue.id)) {
            if cue.layout.actor != name {
                cue.layout.actor = name.to_owned();
                changed = true;
            }
        }
        changed | (!name.is_empty() && self.speakers.insert(name.to_owned()))
    }

    /// Count a cue once even if it uses the same style for several text ranges.
    pub(crate) fn style_usage(&self) -> BTreeMap<&String, usize> {
        let mut counts = BTreeMap::new();
        let mut names = BTreeSet::new();
        for cue in &self.cues {
            names.clear();
            names.extend(cue.style_references());
            for &name in &names {
                *counts.entry(name).or_default() += 1;
            }
        }
        counts
    }

    pub(crate) fn retain_used_styles(&mut self) {
        let used: BTreeSet<_> = self.cues.iter().flat_map(Cue::style_references).collect();
        self.styles.retain(|name, _| used.contains(name));
    }

    /// Keep the most frequently referenced name for each identical definition.
    pub(crate) fn deduplicate_styles(&mut self) {
        if self.styles.len() < 2 {
            return;
        }
        let usage = self.style_usage();
        let mut styles: Vec<_> = self.styles.iter().collect();
        styles.sort_by(|(a, left), (b, right)| {
            left.partial_cmp(right)
                .expect("validated styles have finite values")
                .then_with(|| usage.get(b).cmp(&usage.get(a)))
        });
        let mut aliases = BTreeMap::new();
        for group in styles.chunk_by(|a, b| a.1 == b.1) {
            let canonical = group[0].0;
            for &(name, _) in &group[1..] {
                aliases.insert(name.clone(), canonical.clone());
            }
        }
        if !aliases.is_empty() {
            self.styles.retain(|name, _| !aliases.contains_key(name));
            self.remap_style_names(&aliases);
        }
    }

    pub(crate) fn edit_style(&mut self, name: &str, edit: impl FnOnce(&mut CueStyle)) -> bool {
        let Some(style) = self.styles.get_mut(name) else {
            return false;
        };
        let previous = style.clone();
        edit(style);
        if !style.valid() {
            *style = previous;
            return false;
        }
        if *style != previous {
            for cue in self
                .cues
                .iter_mut()
                .filter(|cue| cue.style.as_deref() == Some(name))
            {
                style.update_linked(&previous, cue);
            }
        }
        true
    }

    pub fn save_style(&mut self, id: u64, name: &str, time: f64) -> bool {
        let name = name.trim();
        let Some(cue) = self
            .cues
            .iter_mut()
            .find(|cue| cue.id == id && cue.shape.is_none())
        else {
            return false;
        };
        if !valid_style_name(name) {
            return false;
        }
        let style = CueStyle::from_cue(cue, time);
        cue.style = Some(name.to_owned());
        cue.style_overrides = Default::default();
        let previous = self.styles.get(name);
        for cue in self
            .cues
            .iter_mut()
            .filter(|cue| cue.style.as_deref() == Some(name) && cue.id != id)
        {
            if let Some(previous) = previous {
                style.update_linked(previous, cue);
            } else {
                style.apply(cue);
            }
        }
        self.styles.insert(name.to_owned(), style);
        true
    }

    pub fn assign_style(&mut self, ids: &BTreeSet<u64>, name: Option<&str>) -> bool {
        let style = match name {
            Some(name) => {
                let Some(style) = self.styles.get(name) else {
                    return false;
                };
                Some(style)
            }
            None => None,
        };
        let mut changed = false;
        for cue in self
            .cues
            .iter_mut()
            .filter(|cue| ids.contains(&cue.id) && cue.shape.is_none())
        {
            if let Some(style) = style {
                style.apply(cue);
            }
            cue.style = name.map(str::to_owned);
            cue.style_overrides = Default::default();
            changed = true;
        }
        changed
    }

    pub(crate) fn reset_style_field(&mut self, ids: &BTreeSet<u64>, field: StyleField) {
        for cue in &mut self.cues {
            if ids.contains(&cue.id)
                && let Some(style) = cue.style.as_ref().and_then(|n| self.styles.get(n))
            {
                style.reset_field(cue, field);
            }
        }
    }

    pub fn reset_style_property(&mut self, ids: &BTreeSet<u64>, property: Property) -> bool {
        let mut changed = false;
        for cue in &mut self.cues {
            if !ids.contains(&cue.id)
                || cue
                    .tracks
                    .get(&property)
                    .is_some_and(|t| !t.keys.is_empty())
            {
                continue;
            }
            let Some(style) = cue.style.as_ref().and_then(|n| self.styles.get(n)) else {
                continue;
            };
            if !STYLE_PROPERTIES.contains(&property) {
                continue;
            }
            changed |= cue.style_overrides.values.remove(&property);
            if let Some(&value) = style.values.get(&property) {
                let t = cue.track_mut(property);
                changed |= t.value != value;
                t.value = value;
            } else {
                changed |= cue.tracks.remove(&property).is_some();
            }
        }
        changed
    }

    pub fn insert_style_copy(&mut self, name: &str, style: CueStyle) -> Option<String> {
        let name = name.trim();
        if !valid_style_name(name) || !style.valid() {
            return None;
        }
        let candidate = unique_style_name(&self.styles, name);
        self.styles.insert(candidate.clone(), style);
        Some(candidate)
    }

    pub fn rename_style(&mut self, old: &str, new: &str) -> bool {
        let new = new.trim();
        if !valid_style_name(new) || self.styles.contains_key(new) {
            return false;
        }
        let Some(style) = self.styles.remove(old) else {
            return false;
        };
        self.styles.insert(new.to_owned(), style);
        self.remap_style_names(&BTreeMap::from([(old.to_owned(), new.to_owned())]));
        true
    }

    pub(crate) fn remap_style_names(&mut self, names: &BTreeMap<String, String>) {
        use super::formatting::Change;
        for cue in &mut self.cues {
            let resets = cue
                .layout
                .formatting
                .iter_mut()
                .flat_map(|b| &mut b.changes)
                .filter_map(|change| match change {
                    Change::ResetStyle(Some(name)) => Some(name),
                    _ => None,
                });
            for name in cue.style.iter_mut().chain(resets) {
                if let Some(new) = names.get(name) {
                    name.clone_from(new);
                }
            }
        }
    }

    pub fn remove_style(&mut self, name: &str) -> bool {
        let Some(style) = self.styles.remove(name) else {
            return false;
        };
        let mut sample = Cue::new(1, 0., 1., "");
        style.apply(&mut sample);
        let appearance = cue_tools::line_appearance(&sample, 0.);
        use super::formatting::Change;
        for cue in &mut self.cues {
            if cue.style.as_deref() == Some(name) {
                cue.style = None;
                cue.style_overrides = Default::default();
            }
            for block in &mut cue.layout.formatting {
                for index in (0..block.changes.len()).rev() {
                    if let Change::ResetStyle(reset) = &mut block.changes[index]
                        && reset.as_deref() == Some(name)
                    {
                        *reset = None;
                        block
                            .changes
                            .splice(index + 1..index + 1, appearance.iter().cloned());
                    }
                }
            }
        }
        true
    }

    pub fn shift_cues(&mut self, ids: &BTreeSet<u64>, shift: f64) -> Result<usize> {
        ensure!(shift.is_finite(), "Enter a finite timing offset");
        if shift == 0.0 {
            return Ok(0);
        }
        self.shift_by(|cue| if ids.contains(&cue.id) { shift } else { 0. })
    }

    pub(crate) fn shift_by(&mut self, offset: impl Fn(&Cue) -> f64) -> Result<usize> {
        let mut intervals = Vec::with_capacity(self.cues.len());
        let mut edits = Vec::new();
        for (i, cue) in self.cues.iter().enumerate() {
            let shift = offset(cue);
            let (start, end) = (cue.start + shift, cue.end + shift);
            ensure!(
                start >= 0.0 && end.is_finite() && end > start,
                "The offset places cue {} outside the valid time range",
                cue.id
            );
            if shift != 0. {
                edits.push((i, start, end));
            }
            intervals.push((cue.layer, start, end, shift));
        }
        intervals.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        // A connected set of overlapping intervals must share one offset.
        let mut previous = None;
        for (layer, start, end, shift) in intervals {
            if let Some((last_layer, until, last_shift)) = previous
                && last_layer == layer
                && start < until - 1e-8
            {
                ensure!(
                    shift == last_shift,
                    "The offset overlaps another clip on {}",
                    self.layer_label(layer)
                );
                previous = Some((layer, end.max(until), shift));
            } else {
                previous = Some((layer, end, shift));
            }
        }
        let count = edits.len();
        for (i, start, end) in edits {
            self.cues[i].start = start;
            self.cues[i].end = end;
        }
        Ok(count)
    }

    pub fn cue_issues(
        &self,
        mut has_long_line: impl FnMut(&Cue, &str) -> bool,
    ) -> BTreeMap<u64, Vec<&'static str>> {
        let mut issues = BTreeMap::<_, Vec<_>>::new();
        for cue in self.sorted() {
            use super::formatting::Change;
            let duration = cue.end - cue.start;
            let mut add = |issue| issues.entry(cue.id).or_default().push(issue);
            if self.validate_cue(cue).is_err() {
                add("Invalid cue data, geometry or animation");
            }
            let changes = || cue.layout.formatting.iter().flat_map(|b| &b.changes);
            if changes().any(|c| matches!(c, Change::Highlight{start,end,..} if start >= end || *end > duration + 1e-6)) {
                add("Word timing outside cue or empty");
            }
            if cue.key_times().any(|at| at > duration + 1e-6) {
                add("Keyframe after cue end");
            }
            if cue.is_drawing() {
                continue;
            }
            let text = cue.display_text();
            if text.trim().is_empty() {
                add("Empty subtitle");
                continue;
            }
            if duration < 1.0 {
                add("Shorter than 1 second");
            }
            if cue_tools::character_count(&text) as f64 / duration > cue_tools::READING_TARGET {
                add("High reading speed");
            }
            if has_long_line(cue, &text) {
                add("Estimated subtitle line exceeds 42 characters");
            }
        }
        issues
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_border_units_are_independent_of_the_source_and_destination_ass_flags() {
        for scaled in [true, false] {
            let mut source = Project::default();
            source.fit_video_canvas([640, 360]);
            std::sync::Arc::make_mut(&mut source.rendering).scale_outline_and_shadow = Some(scaled);
            let id = source.add(0., 1., "Source");
            source.cues[0].set_value(Property::Outline, 0., 2.);
            source.cues[0].set_value(Property::ShadowX, 0., -3.);
            source.save_style(id, "Body", 0.);
            let style = source.portable_style(&source.styles["Body"]);
            let mut target = Project::default();
            target.fit_video_canvas([1280, 720]);
            std::sync::Arc::make_mut(&mut target.rendering).scale_outline_and_shadow =
                Some(!scaled);
            let name = target.import_style("Body", style).unwrap();
            assert_eq!(
                target.styles[&name].value(Property::Outline),
                Some(Value::Scalar(4.))
            );
            assert_eq!(
                target.styles[&name].value(Property::ShadowX),
                Some(Value::Scalar(-6.))
            );
        }
    }

    #[test]
    fn portable_styles_resize_and_reset_fields_individually() {
        let mut p = Project::default();
        p.fit_video_canvas([1280, 720]);
        let id = p.add(0., 2., "x");
        p.cues[0].set_value(Property::Size, 0., 30.);
        p.cues[0].layout.margins = Some([10., 10., 10.]);
        assert!(!p.save_style(id, "unsafe}", 0.));
        assert!(p.save_style(id, "Body", 0.));
        let style = p.portable_style(&p.styles["Body"]);
        let mut q = Project::default();
        let name = q.import_style("Body", style).unwrap();
        assert_eq!(q.styles[&name].margins, Some([15.; 3]));
        assert_eq!(
            q.styles[&name].value(Property::Size),
            Some(Value::Scalar(45.))
        );
        let ids = BTreeSet::from([q.add(0., 2., "x")]);
        q.assign_style(&ids, Some(&name));
        q.cues[0].bold = true;
        q.cues[0].italic = true;
        q.reset_style_field(&ids, StyleField::Bold);
        assert!(!q.cues[0].bold && q.cues[0].italic);
    }

    #[test]
    fn shift_is_atomic_and_keeps_cue_local_animation() {
        let mut project = Project::default();
        let a = project.add(1.0, 2.0, "One");
        let b = project.add(3.0, 4.0, "Two");
        project.cues[0].key_property(Property::Size, 1.);
        project.cues[0].set_value(Property::Size, 1.5, 25.0);
        let before = project.clone();
        assert!(project.shift_cues(&BTreeSet::from([a]), 1.5).is_err());
        assert_eq!(project, before);
        assert!(project.shift_cues(&BTreeSet::from([a, b]), -2.0).is_err());
        assert_eq!(project, before);
        assert_eq!(project.shift_cues(&BTreeSet::from([a, b]), 0.5).unwrap(), 2);
        assert_eq!(project.cues[0].start, 1.5);
        assert_eq!(project.cues[0].tracks, before.cues[0].tracks);
    }

    #[test]
    fn styles_store_only_local_overrides_and_propagate_updates() -> Result<()> {
        let mut p = Project::default();
        let a = p.add(0.0, 1.0, "A");
        let b = p.add(1.0, 2.0, "B");
        p.cues[0].font = "Serif".into();
        p.cues[0].bold = true;
        p.cues[0].layout.alignment = 8;
        p.save_style(a, "Title", 0.0);
        p.assign_style(&BTreeSet::from([b]), Some("Title"));
        p.cues[1].bold = false;
        p.cues[1].set_value(Property::Size, 1.0, 40.0);
        let wire = serde_json::to_value(&p)?;
        assert!(wire["cues"][1].get("font").is_none());
        assert!(wire["cues"][1].get("layout").is_none());
        assert!(wire["styles"]["Title"]["values"].get("outline_x").is_none());
        assert_eq!(wire["cues"][1]["tracks"].as_object().unwrap().len(), 1);
        let mut restored: Project = serde_json::from_value(wire)?;
        restored.cues[1].set_value(Property::Outline, 1., 8.);
        assert_eq!(restored.cues[1].sample(Property::OutlineX, 1.), 8.);
        restored.cues[0].font = "Other".into();
        restored.cues[0].set_value(Property::Size, 0.0, 80.0);
        restored.save_style(a, "Title", 0.0);
        assert_eq!(restored.cues[1].font, "Other");
        assert!(!restored.cues[1].bold);
        assert_eq!(restored.cues[1].sample(Property::Size, 1.0), 40.0);
        assert!(restored.rename_style("Title", "Heading"));
        assert_eq!(restored.cues[1].style.as_deref(), Some("Heading"));
        assert!(restored.remove_style("Heading"));
        assert!(restored.cues[1].style.is_none());
        assert_eq!(restored.cues[1].font, "Other");
        Ok(())
    }

    #[test]
    fn direct_style_edits_respect_explicit_equal_fields_after_reopening() -> Result<()> {
        let mut p = Project::default();
        let a = p.add(0., 2., "First");
        let b = p.add(2., 4., "Second");
        p.save_style(a, "Body", 0.);
        p.assign_style(&[b].into(), Some("Body"));
        let overrides = &mut p.cues[1].style_overrides;
        overrides.font = true;
        overrides.emphasis[1] = true;
        overrides.margins = true;
        overrides.alignment = true;
        let mut p: Project = serde_json::from_value(serde_json::to_value(p)?)?;
        let original = p.cues[1].clone();
        assert!(p.edit_style("Body", |s| {
            s.font = "Sans".into();
            s.emphasis[1] = true;
            s.margins = Some([10., 10., 20.]);
            s.alignment = 9;
            s.set_value(Property::Size, Value::Scalar(30.));
        }));
        assert_eq!(p.cues[0].font, "Sans");
        assert!(p.cues[0].italic);
        assert_eq!(p.cues[0].layout.alignment, 9);
        assert_eq!(p.cues[1].font, original.font);
        assert_eq!(p.cues[1].italic, original.italic);
        assert_eq!(p.cues[1].layout, original.layout);
        assert_eq!(p.cues[1].sample(Property::Size, 2.), 30.);
        Ok(())
    }

    #[test]
    fn matching_explicit_values_survive_style_updates_until_reset() -> Result<()> {
        let mut p = Project::default();
        let a = p.add(0., 2., "ab");
        let b = p.add(2., 4., "cd");
        p.save_style(a, "Body", 0.);
        let ids = BTreeSet::from([b]);
        p.assign_style(&ids, Some("Body"));
        let size = p.cues[1].sample(Property::Size, 2.);
        p.cues[1].set_value(Property::Size, 2., size);
        let mut p: Project = serde_json::from_value(serde_json::to_value(p)?)?;
        p.cues[0].set_value(Property::Size, 0., size + 20.);
        p.save_style(a, "Body", 0.);
        assert_eq!(p.cues[1].sample(Property::Size, 2.), size);
        assert!(p.reset_style_property(&ids, Property::Size));
        assert_eq!(p.cues[1].sample(Property::Size, 2.), size + 20.);
        Ok(())
    }

    #[test]
    fn style_usage_counts_each_cue_once_including_inline_references() {
        use crate::model::{formatting::Change, inline};
        let mut project = Project::default();
        let id = project.add(0., 1., "one");
        assert!(project.save_style(id, "Shared", 0.));
        project.add(1., 2., "two");
        for cue in &mut project.cues {
            inline::apply(cue, 0..1, Change::ResetStyle(Some("Shared".into())));
            inline::apply(cue, 2..3, Change::ResetStyle(Some("Shared".into())));
        }
        assert_eq!(
            project.style_usage().values().copied().collect::<Vec<_>>(),
            [2]
        );
    }

    #[test]
    fn inline_style_removal_preserves_its_appearance_and_copies_are_independent() {
        use super::super::formatting::{Change, FormatChange};
        let mut p = Project::default();
        let a = p.add(0., 2., "ab");
        p.cues[0].font = "Serif".into();
        p.cues[0].set_value(Property::Opacity, 0., 0.5);
        assert!(p.save_style(a, "Title", 0.));
        assert_eq!(
            p.insert_style_copy("Title", p.styles["Title"].clone())
                .as_deref(),
            Some("Title 2")
        );
        p.cues[0].layout.formatting.push(FormatChange {
            character: 1,
            changes: vec![Change::ResetStyle(Some("Title".into()))],
        });
        assert!(p.remove_style("Title"));
        assert!(
            p.cues[0].layout.formatting[0]
                .changes
                .contains(&Change::Font("Serif".into()))
        );
        assert_eq!(
            p.styles["Title 2"].value(Property::Opacity),
            Some(Value::Scalar(0.5))
        );
        p.validate().unwrap();
    }

    #[test]
    fn updating_a_shared_style_preserves_linked_timing_and_animation() {
        let mut project = Project::default();
        let a = project.add(1.0, 2.0, "One");
        let b = project.add(2.0, 3.0, "Two");
        project.save_style(a, "Dialogue", 1.0);
        project.assign_style(&BTreeSet::from([b]), Some("Dialogue"));
        project.cues[1].key_property(Property::Size, 2.);
        project.cues[1].set_value(Property::Size, 2.5, 25.0);
        let size = project.cues[1].tracks[&Property::Size].clone();
        project.cues[0].font = "Custom".to_owned();
        project.save_style(a, "Dialogue", 1.0);
        assert_eq!(project.cues[1].font, "Custom");
        assert_eq!(project.cues[1].tracks[&Property::Size], size);
        assert_eq!(project.cues[1].start, 2.0);
    }
}
