//! Editing ranges in caption text. Positions from the text field are UTF-8 bytes.
use super::{
    Cue, Property, Value,
    document::Attribute,
    formatting::{Change, FormatChange},
};
use std::ops::Range;

#[derive(Clone, Copy)]
pub enum Emphasis {
    Bold,
    Italic,
    Underline,
    Strike,
}

impl Emphasis {
    pub fn name(self) -> &'static str {
        match self {
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Underline => "underline",
            Self::Strike => "strikethrough",
        }
    }
    fn change(self, value: bool) -> Change {
        match self {
            Self::Bold => Change::FontWeight(if value { 700 } else { 400 }),
            Self::Italic => Change::Italic(value),
            Self::Underline => Change::Underline(value),
            Self::Strike => Change::Strikethrough(value),
        }
    }

    pub fn active(self, cue: &Cue, byte: usize) -> bool {
        let attr = Attribute::of(&self.change(false)).unwrap();
        let base = attr.base(cue);
        match active(cue, byte, attr).unwrap_or(&base) {
            Change::FontWeight(n) => *n >= 600,
            Change::Italic(b) | Change::Underline(b) | Change::Strikethrough(b) => *b,
            _ => false,
        }
    }

    pub fn toggle(self, cue: &mut Cue, bytes: Range<usize>) {
        if cue.text.get(bytes.clone()).is_some() {
            apply(
                cue,
                bytes.clone(),
                self.change(!self.active(cue, bytes.start)),
            );
        }
    }
}

pub fn active(cue: &Cue, byte: usize, attr: Attribute) -> Option<&Change> {
    let at = cue.text.get(..byte)?.chars().count();
    let blocks = &cue.layout.formatting;
    let end = blocks.partition_point(|b| b.character <= at);
    for change in blocks[..end]
        .iter()
        .rev()
        .flat_map(|b| b.changes.iter().rev())
    {
        if Attribute::of(change) == Some(attr) {
            return (!matches!(change, Change::Inherit(_) | Change::ResetProperty(_)))
                .then_some(change);
        }
        if matches!(
            change,
            Change::ResetStyle(_) | Change::Inherit(Attribute::Style)
        ) {
            break;
        }
    }
    None
}

pub fn font_weight_at(cue: &Cue, byte: usize) -> u16 {
    match active(cue, byte, Attribute::Weight) {
        Some(Change::FontWeight(weight)) => *weight,
        _ if cue.bold => 700,
        _ => 400,
    }
}

pub fn font_at(cue: &Cue, byte: usize) -> &str {
    match active(cue, byte, Attribute::Font) {
        Some(Change::Font(font)) => font,
        _ => &cue.font,
    }
}

pub fn set_font_weight(cue: &mut Cue, bytes: Range<usize>, weight: u16) {
    apply(cue, bytes, Change::FontWeight(weight));
}

pub fn set_font(cue: &mut Cue, bytes: Range<usize>, value: &str) {
    apply(cue, bytes, Change::Font(value.to_owned()));
}

pub fn value_at(cue: &Cue, byte: usize, property: Property, time: f64) -> Value {
    match active(cue, byte, Attribute::Property(property)) {
        Some(Change::Property { value, .. }) => *value,
        Some(Change::Animated { track, .. }) => {
            track.translate(track.sample(cue.local(time)), false)
        }
        _ if property.is_color() => cue.value(property, time),
        _ => Value::Scalar(cue.sample(property, time)),
    }
}

pub(crate) fn mixed(cue: &Cue, bytes: &Range<usize>, property: Property, time: f64) -> bool {
    let first = value_at(cue, bytes.start, property, time);
    let mut positions = cue.text.char_indices().enumerate().peekable();
    for block in &cue.layout.formatting {
        if !block.changes.iter().any(|op| {
            matches!(Attribute::of(op), Some(Attribute::Style))
                || Attribute::of(op) == Some(Attribute::Property(property))
        }) {
            continue;
        }
        while positions.peek().is_some_and(|(i, _)| *i < block.character) {
            positions.next();
        }
        let Some(&(_, (at, _))) = positions.peek() else {
            break;
        };
        if at >= bytes.end {
            break;
        }
        if at > bytes.start && value_at(cue, at, property, time) != first {
            return true;
        }
    }
    false
}

pub fn set_value(
    cue: &mut Cue,
    bytes: Range<usize>,
    property: Property,
    value: Value,
    time: f64,
) -> bool {
    if !property.inline() {
        return false;
    }
    let change = if let Some(Change::Animated { track, .. }) =
        active(cue, bytes.start, Attribute::Property(property))
    {
        let mut track = track.clone();
        track.set_key(cue.local(time), track.translate(value, true));
        Change::Animated { property, track }
    } else {
        Change::Property { property, value }
    };
    apply(cue, bytes, change).is_some()
}

/// Return the block where the selection starts. Preserve complete tracks at
/// both ends and reapply the chosen attribute across embedded style changes.
pub fn apply(cue: &mut Cue, bytes: Range<usize>, change: Change) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    let attr = Attribute::of(&change)?;
    let start = cue.text.get(..bytes.start)?.chars().count();
    let end = start + cue.text.get(bytes.clone())?.chars().count();
    let restore = active(cue, bytes.end, attr)
        .cloned()
        .unwrap_or(Change::Inherit(attr));
    let blocks = &mut cue.layout.formatting;
    let same = |op: &Change| Attribute::of(op) == Some(attr);
    let reset = |op: &Change| Attribute::of(op) == Some(Attribute::Style);
    let mut needs_restore = bytes.end < cue.text.len();
    for block in blocks.iter_mut() {
        if (start..end).contains(&block.character) {
            block.changes.retain(|op| !same(op));
            if block.character > start && block.changes.iter().any(reset) {
                block.changes.push(change.clone());
            }
        } else if block.character == end && block.changes.iter().any(|op| same(op) || reset(op)) {
            needs_restore = false;
        }
    }
    blocks.retain(|block| !block.changes.is_empty());
    let mut insert = |character, op| {
        let i = blocks.partition_point(|b| b.character <= character);
        blocks.insert(
            i,
            FormatChange {
                character,
                changes: vec![op],
            },
        );
        i
    };
    if needs_restore {
        insert(end, restore);
    }
    Some(insert(start, change))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weight_edits_keep_the_exact_weight_after_the_selection() {
        let mut cue = Cue::new(1, 0.0, 1.0, "αβγ");
        set_font_weight(&mut cue, 0.."αβγ".len(), 650);
        let selection = "α".len().."αβ".len();
        Emphasis::Bold.toggle(&mut cue, selection.clone());
        assert_eq!(font_weight_at(&cue, selection.start), 400);
        assert_eq!(font_weight_at(&cue, selection.end), 650);
        let count = cue.layout.formatting.len();
        set_font_weight(&mut cue, selection.clone(), 500);
        assert_eq!(cue.layout.formatting.len(), count);
        assert_eq!(font_weight_at(&cue, selection.start), 500);
        assert_eq!(font_weight_at(&cue, selection.end), 650);
    }

    #[test]
    fn mixed_indicators_follow_the_range_and_restore_animated_values() {
        let mut cue = Cue::new(1, 0., 2., "abé");
        let p = Property::Size;
        let track = cue.track_mut(p);
        track.set_key(0., Value::Scalar(30.));
        track.set_key(2., Value::Scalar(70.));
        set_value(&mut cue, 1..2, p, Value::Scalar(50.), 0.);
        assert!(mixed(&cue, &(0..4), p, 0.));
        assert!(!mixed(&cue, &(0..4), p, 1.));
        assert_eq!(value_at(&cue, 2, p, 1.5), Value::Scalar(60.));
    }

    #[test]
    fn font_and_paint_restore_at_the_selection_boundary() {
        let mut cue = Cue::new(1, 0.0, 1.0, "αβγ");
        cue.font = "Sans".into();
        let selection = "α".len().."αβ".len();
        set_font(&mut cue, selection.clone(), "Serif");
        assert!(set_value(
            &mut cue,
            selection.clone(),
            Property::Size,
            Value::Scalar(28.0),
            0.0
        ));
        assert!(set_value(
            &mut cue,
            selection.clone(),
            Property::FillColor,
            Value::Rgb([240., 112., 9.]),
            0.0
        ));
        assert!(set_value(
            &mut cue,
            selection.clone(),
            Property::FillColor,
            Value::Rgb([10., 20., 200.]),
            0.0
        ));
        assert_eq!(font_at(&cue, 0), "Sans");
        assert_eq!(font_at(&cue, selection.start), "Serif");
        assert_eq!(font_at(&cue, selection.end), "Sans");
        assert_eq!(
            value_at(&cue, selection.start, Property::Size, 0.0),
            Value::Scalar(28.0)
        );
        assert_eq!(
            value_at(&cue, selection.end, Property::Size, 0.0),
            cue.value(Property::Size, 0.0)
        );
        assert_eq!(
            value_at(&cue, selection.start, Property::FillColor, 0.0),
            Value::Rgb([10., 20., 200.])
        );
        assert_eq!(
            value_at(&cue, selection.end, Property::FillColor, 0.0),
            cue.value(Property::FillColor, 0.0)
        );
    }

    #[test]
    fn styles_only_the_selection_and_keeps_offsets_on_edit() {
        let mut cue = Cue::new(1, 0.0, 1.0, "αβγ");
        Emphasis::Bold.toggle(&mut cue, "α".len().."αβ".len());
        assert!(!Emphasis::Bold.active(&cue, 0));
        assert!(Emphasis::Bold.active(&cue, "α".len()));
        assert!(!Emphasis::Bold.active(&cue, "αβ".len()));
        cue.replace_text("extra αβγ");
        assert!(Emphasis::Bold.active(&cue, "extra α".len()));
        assert!(!Emphasis::Bold.active(&cue, "extra αβ".len()));
    }
}
