use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Cue, Project, Property, Track, Value, cue_tools};

const STYLE_PROPERTIES: &[Property] = &[
    Property::Size,
    Property::Spacing,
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CueStyle {
    font: String,
    emphasis: [bool; 4],
    border_style: u8,
    values: BTreeMap<Property, Value>,
}

impl CueStyle {
    fn from_cue(cue: &Cue, time: f64) -> Self {
        Self {
            font: cue.font.clone(),
            emphasis: [cue.bold, cue.italic, cue.underline, cue.strike],
            border_style: cue.layout.border_style,
            values: STYLE_PROPERTIES
                .iter()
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

    fn apply(&self, cue: &mut Cue) {
        cue.font.clone_from(&self.font);
        [cue.bold, cue.italic, cue.underline, cue.strike] = self.emphasis;
        cue.layout.border_style = self.border_style;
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
                        offset: 0.0,
                        keys: Vec::new(),
                    },
                );
            }
        }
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

    pub fn save_style(&mut self, id: u64, name: &str, time: f64) -> bool {
        let name = name.trim();
        let Some(cue) = self
            .cues
            .iter_mut()
            .find(|cue| cue.id == id && cue.shape.is_none())
        else {
            return false;
        };
        if name.is_empty() {
            return false;
        }
        let style = CueStyle::from_cue(cue, time);
        cue.style = Some(name.to_owned());
        for cue in self
            .cues
            .iter_mut()
            .filter(|cue| cue.style.as_deref() == Some(name) && cue.id != id)
        {
            style.apply(cue);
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
            changed = true;
        }
        changed
    }

    pub fn shift_cues(&mut self, ids: &BTreeSet<u64>, shift: f64) -> Result<usize> {
        ensure!(shift.is_finite(), "Enter a finite timing offset");
        if shift == 0.0 {
            return Ok(0);
        }
        let mut intervals = Vec::with_capacity(self.cues.len());
        let mut count = 0;
        for cue in &self.cues {
            let moving = ids.contains(&cue.id);
            let (start, end) = if moving {
                count += 1;
                (cue.start + shift, cue.end + shift)
            } else {
                (cue.start, cue.end)
            };
            ensure!(
                start >= 0.0 && end.is_finite() && end > start,
                "The offset places cue {} outside the valid time range",
                cue.id
            );
            intervals.push((cue.layer, start, end, moving));
        }
        intervals.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut layer = None;
        let mut ends = [0.0_f64; 2];
        for (next_layer, start, end, moving) in intervals {
            if layer != Some(next_layer) {
                layer = Some(next_layer);
                ends = [0.0; 2];
            }
            ensure!(
                ends[usize::from(!moving)] - start < 1e-8,
                "The offset overlaps another clip on {}",
                self.layer_label(next_layer)
            );
            let own_end = &mut ends[usize::from(moving)];
            *own_end = own_end.max(end);
        }
        for cue in self.cues.iter_mut().filter(|cue| ids.contains(&cue.id)) {
            cue.start += shift;
            cue.end += shift;
        }
        Ok(count)
    }

    pub fn replace_matches(&mut self, ids: &BTreeSet<u64>, find: &str, replacement: &str) -> usize {
        if find.is_empty() || find == replacement {
            return 0;
        }
        let mut count = 0;
        for cue in self
            .cues
            .iter_mut()
            .filter(|cue| ids.contains(&cue.id) && cue.shape.is_none())
        {
            let starts: Vec<_> = cue
                .text
                .match_indices(find)
                .map(|(start, _)| start)
                .collect();
            count += starts.len();
            for start in starts.into_iter().rev() {
                cue.replace_text_span(start..start + find.len(), replacement);
            }
        }
        count
    }

    pub fn cue_issues(
        &self,
        mut has_long_line: impl FnMut(&Cue, &str) -> bool,
    ) -> BTreeMap<u64, Vec<&'static str>> {
        let mut issues = BTreeMap::<_, Vec<_>>::new();
        let mut latest_end = None::<&Cue>;
        for cue in self
            .sorted()
            .into_iter()
            .filter(|cue| !crate::formats::ass_drawing::is_drawing(cue))
        {
            let text = crate::formats::ass_drawing::display_text(cue);
            let duration = cue.end - cue.start;
            let mut add = |issue| issues.entry(cue.id).or_default().push(issue);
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
            if let Some(previous) = latest_end.filter(|previous| previous.end - cue.start >= 1e-8) {
                issues
                    .entry(cue.id)
                    .or_default()
                    .push("Overlaps another text cue");
                let previous = issues.entry(previous.id).or_default();
                if !previous.contains(&"Overlaps another text cue") {
                    previous.push("Overlaps another text cue");
                }
            }
            if latest_end.is_none_or(|previous| previous.end < cue.end) {
                latest_end = Some(cue);
            }
        }
        issues
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_is_atomic_and_keeps_cue_local_animation() {
        let mut project = Project::default();
        let a = project.add(1.0, 2.0, "One");
        let b = project.add(3.0, 4.0, "Two");
        project.cues[0].set_value(Property::Size, 1.5, 25.0, true);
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
    fn updating_a_shared_style_preserves_linked_timing_and_animation() {
        let mut project = Project::default();
        let a = project.add(1.0, 2.0, "One");
        let b = project.add(2.0, 3.0, "Two");
        project.save_style(a, "Dialogue", 1.0);
        project.assign_style(&BTreeSet::from([b]), Some("Dialogue"));
        project.cues[1].set_value(Property::Size, 2.5, 25.0, true);
        let size = project.cues[1].tracks[&Property::Size].clone();
        project.cues[0].font = "Custom".to_owned();
        project.save_style(a, "Dialogue", 1.0);
        assert_eq!(project.cues[1].font, "Custom");
        assert_eq!(project.cues[1].tracks[&Property::Size], size);
        assert_eq!(project.cues[1].start, 2.0);
    }
}
