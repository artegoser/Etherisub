//! Editing ranges in caption text. Positions from the text field are UTF-8 bytes.
use super::{
    Cue, Property, Value,
    document::Attribute,
    formatting::{Change, FormatChange},
    track_tools::CueStyle,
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

    pub fn active(self, run: Run<'_>) -> bool {
        let attr = Attribute::of(&self.change(false)).unwrap();
        match run.explicit(attr) {
            Some(Change::FontWeight(n)) => *n >= 600,
            Some(Change::Italic(b) | Change::Underline(b) | Change::Strikethrough(b)) => *b,
            _ => {
                let cue = run.cue;
                let flags = run
                    .style
                    .map_or([cue.bold, cue.italic, cue.underline, cue.strike], |s| {
                        s.emphasis
                    });
                flags[self as usize]
            }
        }
    }

    pub fn set(self, cue: &mut Cue, bytes: Range<usize>, enabled: bool) {
        apply(cue, bytes, self.change(enabled));
    }
}

type Styles = std::collections::BTreeMap<String, CueStyle>;

/// A position in text, including the shared style in effect at that position.
#[derive(Clone, Copy)]
pub(crate) struct Run<'a> {
    cue: &'a Cue,
    byte: usize,
    style: Option<&'a CueStyle>,
}

impl<'a> Run<'a> {
    pub fn at(cue: &'a Cue, byte: usize, styles: &'a Styles) -> Self {
        let style = match active(cue, byte, Attribute::Style) {
            Some(Change::ResetStyle(Some(name))) => styles.get(name),
            _ => None,
        };
        Self { cue, byte, style }
    }

    fn explicit(self, attr: Attribute) -> Option<&'a Change> {
        active(self.cue, self.byte, attr)
    }

    pub fn style_name(self) -> Option<&'a str> {
        match self.explicit(Attribute::Style) {
            Some(Change::ResetStyle(Some(name))) => Some(name),
            _ => None,
        }
    }

    pub fn font_weight(self) -> u16 {
        match self.explicit(Attribute::Weight) {
            Some(Change::FontWeight(weight)) => *weight,
            _ if Emphasis::Bold.active(self) => 700,
            _ => 400,
        }
    }

    pub fn font(self) -> &'a str {
        match self.explicit(Attribute::Font) {
            Some(Change::Font(font)) => font,
            _ => self.style.map_or(&self.cue.font, |style| &style.font),
        }
    }

    pub fn track(self, property: Property, time: f64) -> super::Track {
        match self.explicit(Attribute::Property(property)) {
            Some(Change::Animated { track, .. }) => return track.clone(),
            None if self.style.is_none() => {
                if let Some(track) = self.cue.tracks.get(&property) {
                    return track.clone();
                }
            }
            _ => {}
        }
        super::Track {
            value: self.value(property, time),
            keys: vec![],
        }
    }

    pub fn value(self, property: Property, time: f64) -> Value {
        match self.explicit(Attribute::Property(property)) {
            Some(Change::Property { value, .. }) => *value,
            Some(Change::Animated { track, .. }) => track.sample(self.cue.local(time)),
            _ => match self.style {
                Some(style) => style
                    .value(property)
                    .unwrap_or_else(|| property.default_value()),
                None if property.is_color() => self.cue.value(property, time),
                None => Value::Scalar(self.cue.sample(property, time)),
            },
        }
    }
}

fn active(cue: &Cue, byte: usize, attr: Attribute) -> Option<&Change> {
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

pub fn set_font_weight(cue: &mut Cue, bytes: Range<usize>, weight: u16) {
    apply(cue, bytes, Change::FontWeight(weight));
}

pub fn set_font(cue: &mut Cue, bytes: Range<usize>, value: &str) {
    apply(cue, bytes, Change::Font(value.to_owned()));
}

pub(crate) fn mixed(
    cue: &Cue,
    bytes: &Range<usize>,
    property: Property,
    time: f64,
    styles: &Styles,
) -> bool {
    let first = Run::at(cue, bytes.start, styles).value(property, time);
    run_boundaries(cue, bytes, property)
        .any(|at| Run::at(cue, at, styles).value(property, time) != first)
}

fn run_boundaries<'a>(
    cue: &'a Cue,
    bytes: &'a Range<usize>,
    property: Property,
) -> impl Iterator<Item = usize> + 'a {
    let attr = Attribute::Property(property);
    let mut positions = cue.text.char_indices().enumerate().peekable();
    let mut previous = bytes.start;
    cue.layout
        .formatting
        .iter()
        .filter_map(move |block| {
            if !block
                .changes
                .iter()
                .any(|op| matches!(Attribute::of(op), Some(a) if a==attr || a==Attribute::Style))
            {
                return None;
            }
            while positions.peek().is_some_and(|(i, _)| *i < block.character) {
                positions.next();
            }
            let &(_, (at, _)) = positions.peek()?;
            if at <= previous {
                return None;
            }
            previous = at;
            Some(at)
        })
        .take_while(|&at| at < bytes.end)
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
    if bytes.is_empty() || cue.text.get(bytes.clone()).is_none() {
        return false;
    }
    // Preserve each run's own keys and easing when a drag crosses run boundaries.
    let attr = Attribute::Property(property);
    let mut edges = vec![bytes.start];
    edges.extend(run_boundaries(cue, &bytes, property));
    edges.push(bytes.end);
    for pair in edges.windows(2).rev() {
        let change = match active(cue, pair[0], attr) {
            Some(Change::Animated { track, .. }) => {
                let mut track = track.clone();
                track.edit(cue.local(time), value);
                Change::Animated { property, track }
            }
            _ => Change::Property { property, value },
        };
        apply(cue, pair[0]..pair[1], change);
    }
    true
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
    if attr == Attribute::Style {
        return Some(apply_style(cue, start, end, change));
    }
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

// A style replaces all local appearance attributes. Restore the entire previous
// run before processing any changes anchored to the first unselected character.
fn apply_style(cue: &mut Cue, start: usize, end: usize, change: Change) -> usize {
    let blocks = &mut cue.layout.formatting;
    let appearance = |op: &Change| Attribute::of(op).filter(|a| *a != Attribute::Highlight);
    let mut restore = vec![Change::Inherit(Attribute::Style)];
    let mut seen = std::collections::BTreeSet::new();
    let limit = blocks.partition_point(|b| b.character < end);
    let resets_at_end = blocks[limit..]
        .iter()
        .take_while(|b| b.character == end)
        .flat_map(|b| &b.changes)
        .any(|op| appearance(op) == Some(Attribute::Style));
    if !resets_at_end && end < cue.text.chars().count() {
        for op in blocks[..limit]
            .iter()
            .rev()
            .flat_map(|b| b.changes.iter().rev())
        {
            let Some(attr) = appearance(op) else { continue };
            if attr == Attribute::Style {
                restore[0] = op.clone();
                break;
            }
            if seen.insert(attr) && !matches!(op, Change::Inherit(_)) {
                restore.push(op.clone());
            }
        }
        restore[1..].reverse();
        blocks.insert(
            limit,
            FormatChange {
                character: end,
                changes: restore,
            },
        );
    }
    for block in blocks
        .iter_mut()
        .filter(|b| (start..end).contains(&b.character))
    {
        block.changes.retain(|op| appearance(op).is_none());
    }
    blocks.retain(|b| !b.changes.is_empty());
    let index = blocks.partition_point(|b| b.character <= start);
    blocks.insert(
        index,
        FormatChange {
            character: start,
            changes: vec![change],
        },
    );
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(cue: &Cue, byte: usize) -> Run<'_> {
        Run {
            cue,
            byte,
            style: None,
        }
    }

    #[test]
    fn applying_a_shared_style_restores_local_overrides_after_the_selection() {
        let mut cue = Cue::new(1, 0., 2., "abcd");
        let mut title = Cue::new(2, 0., 2., "");
        title.font = "Serif".into();
        title.bold = true;
        title.track_mut(Property::Size).value = Value::Scalar(88.);
        let styles = Styles::from([("Title".into(), CueStyle::from_cue(&title, 0.))]);
        set_font_weight(&mut cue, 0..4, 450);
        set_font(&mut cue, 0..4, "Sans");
        apply(&mut cue, 1..3, Change::ResetStyle(Some("Title".into())));
        let blocks = cue.layout.formatting.len();
        apply(&mut cue, 1..3, Change::ResetStyle(Some("Title".into())));
        assert_eq!(cue.layout.formatting.len(), blocks);
        set_value(&mut cue, 1..2, Property::Size, Value::Scalar(60.), 0.);
        let at = |i| Run::at(&cue, i, &styles);
        assert_eq!(at(1).font(), "Serif");
        assert_eq!(at(1).font_weight(), 700);
        assert_eq!(at(1).value(Property::Size, 0.), Value::Scalar(60.));
        assert_eq!(at(2).value(Property::Size, 0.), Value::Scalar(88.));
        assert_eq!(at(2).track(Property::Size, 0.).value, Value::Scalar(88.));
        assert_eq!(at(3).font(), "Sans");
        assert_eq!(at(3).font_weight(), 450);
        assert!(mixed(&cue, &(1..3), Property::Size, 0., &styles));
    }

    #[test]
    fn weight_edits_keep_the_exact_weight_after_the_selection() {
        let mut cue = Cue::new(1, 0.0, 1.0, "αβγ");
        set_font_weight(&mut cue, 0.."αβγ".len(), 650);
        let selection = "α".len().."αβ".len();
        Emphasis::Bold.set(&mut cue, selection.clone(), false);
        assert_eq!(run(&cue, selection.start).font_weight(), 400);
        assert_eq!(run(&cue, selection.end).font_weight(), 650);
        let count = cue.layout.formatting.len();
        set_font_weight(&mut cue, selection.clone(), 500);
        assert_eq!(cue.layout.formatting.len(), count);
        assert_eq!(run(&cue, selection.start).font_weight(), 500);
        assert_eq!(run(&cue, selection.end).font_weight(), 650);
    }

    #[test]
    fn mixed_indicators_follow_the_range_and_restore_animated_values() {
        let mut cue = Cue::new(1, 0., 2., "abé");
        let p = Property::Size;
        let track = cue.track_mut(p);
        track.set_key(0., Value::Scalar(30.));
        track.set_key(2., Value::Scalar(70.));
        set_value(&mut cue, 1..2, p, Value::Scalar(50.), 0.);
        assert!(mixed(&cue, &(0..4), p, 0., &Styles::new()));
        assert!(!mixed(&cue, &(0..4), p, 1., &Styles::new()));
        assert_eq!(run(&cue, 2).value(p, 1.5), Value::Scalar(60.));
    }

    #[test]
    fn editing_across_independent_ranges_preserves_both_animations() {
        let mut cue = Cue::new(1, 2., 4., "éabc");
        let p = Property::Size;
        for (range, n) in [(0..2, 20.), (2..3, 40.)] {
            let mut track = super::super::Track {
                value: Value::Scalar(n),
                keys: vec![],
            };
            track.set_key(0., Value::Scalar(n));
            track.set_key(2., Value::Scalar(n + 10.));
            apply(&mut cue, range, Change::Animated { property: p, track });
        }
        assert!(set_value(&mut cue, 0..4, p, Value::Scalar(66.), 3.));
        for (at, n) in [(0, 20.), (2, 40.)] {
            assert_eq!(run(&cue, at).value(p, 2.), Value::Scalar(n));
            assert_eq!(run(&cue, at).value(p, 3.), Value::Scalar(66.));
            assert_eq!(run(&cue, at).value(p, 4.), Value::Scalar(n + 10.));
        }
        assert_eq!(run(&cue, 3).value(p, 2.), Value::Scalar(66.));
        assert_eq!(run(&cue, 4).value(p, 2.), p.default_value());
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
        assert_eq!(run(&cue, 0).font(), "Sans");
        assert_eq!(run(&cue, selection.start).font(), "Serif");
        assert_eq!(run(&cue, selection.end).font(), "Sans");
        assert_eq!(
            run(&cue, selection.start).value(Property::Size, 0.0),
            Value::Scalar(28.0)
        );
        assert_eq!(
            run(&cue, selection.end).value(Property::Size, 0.0),
            cue.value(Property::Size, 0.0)
        );
        assert_eq!(
            run(&cue, selection.start).value(Property::FillColor, 0.0),
            Value::Rgb([10., 20., 200.])
        );
        assert_eq!(
            run(&cue, selection.end).value(Property::FillColor, 0.0),
            cue.value(Property::FillColor, 0.0)
        );
    }

    #[test]
    fn styles_only_the_selection_and_keeps_offsets_on_edit() {
        let mut cue = Cue::new(1, 0.0, 1.0, "αβγ");
        Emphasis::Bold.set(&mut cue, "α".len().."αβ".len(), true);
        assert!(!Emphasis::Bold.active(run(&cue, 0)));
        assert!(Emphasis::Bold.active(run(&cue, "α".len())));
        assert!(!Emphasis::Bold.active(run(&cue, "αβ".len())));
        cue.replace_text("extra αβγ");
        assert!(Emphasis::Bold.active(run(&cue, "extra α".len())));
        assert!(!Emphasis::Bold.active(run(&cue, "extra αβ".len())));
    }
}
