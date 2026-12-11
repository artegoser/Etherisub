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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Attribute {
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
    fn of(change: &Change) -> Option<Self> {
        Some(match change {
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
            Self::Highlight => unreachable!("word boundaries are explicit"),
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
                    start <= end && end <= boundary,
                    "Invalid or overlapping text ranges in cue {}",
                    cue.id
                );
                if end < boundary {
                    ensure!(
                        attr != Attribute::Highlight,
                        "Incomplete word range in cue {}",
                        cue.id
                    );
                    changes.entry(end).or_default().push(attr.base(cue));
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
    fn finite_unicode_ranges_restore_the_base_and_reject_overlap() {
        let cue = Cue::new(1, 0., 1., "чай ☕");
        let span = Span {
            start: 0,
            end: Some(3),
            attribute: Change::Italic(true),
        };
        let blocks = resolve(vec![span.clone()], &cue).unwrap();
        assert_eq!(blocks[1].character, 3);
        assert_eq!(blocks[1].changes, [Change::Italic(false)]);
        assert!(resolve(vec![span.clone(), span], &cue).is_err());
    }
}
