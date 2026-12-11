//! Text ranges use Unicode scalar indices. Independent attributes can overlap.
//! Only inline graphics and cue-wide settings have a single anchor.
use super::*;
use formatting::{Change, FormatChange};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Span {
    start: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    end: Option<usize>,
    attribute: Change,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Attribute {
    Property(Property),
    Font,
    Weight,
    Italic,
    Underline,
    Strike,
    Highlight,
    Style,
}

impl Attribute {
    pub(crate) fn of(change: &Change) -> Option<Self> {
        Some(match change {
            Change::Inherit(attr) => *attr,
            Change::Property { property, .. }
            | Change::Animated { property, .. }
            | Change::ResetProperty(property) => Self::Property(*property),
            Change::Font(_) => Self::Font,
            Change::FontWeight(_) => Self::Weight,
            Change::Italic(_) => Self::Italic,
            Change::Underline(_) => Self::Underline,
            Change::Strikethrough(_) => Self::Strike,
            Change::Highlight { .. } => Self::Highlight,
            Change::ResetStyle(_) => Self::Style,
            _ => return None,
        })
    }

    pub(crate) fn inherited(self, cue: &Cue, style: Option<&CueStyle>) -> Change {
        let Some(style) = style else {
            return self.base(cue);
        };
        match self {
            Self::Property(property) => Change::Property {
                property,
                value: style
                    .value(property)
                    .unwrap_or_else(|| property.default_value()),
            },
            Self::Font => Change::Font(style.font.clone()),
            Self::Weight => Change::FontWeight(if style.emphasis[0] { 700 } else { 400 }),
            Self::Italic => Change::Italic(style.emphasis[1]),
            Self::Underline => Change::Underline(style.emphasis[2]),
            Self::Strike => Change::Strikethrough(style.emphasis[3]),
            Self::Style | Self::Highlight => self.base(cue),
        }
    }

    fn base(self, cue: &Cue) -> Change {
        match self {
            Self::Property(property) => {
                if let Some(track) = cue
                    .tracks
                    .get(&property)
                    .filter(|track| !track.keys.is_empty())
                {
                    Change::Animated {
                        property,
                        track: track.clone(),
                    }
                } else {
                    let value = if property.is_color() {
                        cue.value(property, cue.start)
                    } else {
                        Value::Scalar(cue.sample(property, cue.start))
                    };
                    Change::Property { property, value }
                }
            }
            Self::Font => Change::Font(cue.font.clone()),
            Self::Weight => Change::FontWeight(if cue.bold { 700 } else { 400 }),
            Self::Italic => Change::Italic(cue.italic),
            Self::Underline => Change::Underline(cue.underline),
            Self::Strike => Change::Strikethrough(cue.strike),
            Self::Style => Change::ResetStyle(None),
            Self::Highlight => Change::Inherit(Self::Highlight),
        }
    }
}

fn next_boundary(
    next: &mut BTreeMap<Attribute, usize>,
    attr: Attribute,
    start: usize,
    length: usize,
) -> usize {
    let end = next.insert(attr, start).unwrap_or(length);
    match attr {
        Attribute::Style => {
            next.retain(|a, _| matches!(a, Attribute::Style | Attribute::Highlight));
            end
        }
        Attribute::Highlight => end,
        _ => next
            .get(&Attribute::Style)
            .copied()
            .unwrap_or(length)
            .min(end),
    }
}

pub(super) fn store(blocks: Vec<FormatChange>, length: usize) -> Vec<Span> {
    let mut next = BTreeMap::new();
    let mut spans = Vec::new();
    for block in blocks.into_iter().rev() {
        let start = block.character;
        for attribute in block.changes.into_iter().rev() {
            let end =
                Attribute::of(&attribute).map(|attr| next_boundary(&mut next, attr, start, length));
            if matches!(attribute, Change::Inherit(_)) || end == Some(start) {
                continue;
            }
            spans.push(Span {
                start,
                end,
                attribute,
            });
        }
    }
    spans.reverse();
    spans
}

pub(super) fn resolve(spans: Vec<Span>, cue: &Cue) -> Result<Vec<FormatChange>> {
    let length = cue.text.chars().count();
    let mut next = BTreeMap::new();
    let mut changes = BTreeMap::<usize, Vec<Change>>::new();
    ensure!(
        spans.is_sorted_by_key(|s| s.start),
        "Unsorted text ranges in cue {}",
        cue.id
    );
    for span in spans.into_iter().rev() {
        let start = span.start;
        ensure!(start <= length, "Text range outside cue {}", cue.id);
        match (Attribute::of(&span.attribute), span.end) {
            (Some(attr), Some(end)) => {
                let boundary = next_boundary(&mut next, attr, start, length);
                ensure!(
                    start < end && end <= boundary,
                    "Invalid or overlapping text ranges in cue {}",
                    cue.id
                );
                if end < boundary {
                    changes.entry(end).or_default().push(Change::Inherit(attr));
                }
            }
            (None, None) => {}
            _ => anyhow::bail!("Invalid attribute range in cue {}", cue.id),
        }
        changes.entry(start).or_default().push(span.attribute);
    }
    Ok(changes
        .into_iter()
        .map(|(character, mut changes)| {
            changes.reverse();
            FormatChange { character, changes }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn word_ranges_can_end_before_untimed_text() {
        let cue = Cue::new(1, 0., 2., "one two");
        let span = Span {
            start: 0,
            end: Some(3),
            attribute: Change::Highlight {
                mode: formatting::Highlight::Sweep,
                start: 0.,
                end: 1.,
            },
        };
        let blocks = resolve(vec![span.clone()], &cue).unwrap();
        assert_eq!(store(blocks, 7), [span]);
    }

    #[test]
    fn finite_unicode_ranges_restore_the_base_and_reject_overlap() {
        let cue = Cue::new(1, 0., 1., "чай ☕");
        let span = Span {
            start: 0,
            end: Some(3),
            attribute: Change::Italic(true),
        };
        let blocks = resolve(vec![span.clone()], &cue).unwrap();
        assert_eq!(blocks[1].character, 3);
        assert_eq!(blocks[1].changes, [Change::Inherit(Attribute::Italic)]);
        assert_eq!(store(blocks, 5), std::slice::from_ref(&span));
        assert!(resolve(vec![span.clone(), span], &cue).is_err());
    }
}
