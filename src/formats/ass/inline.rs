use std::ops::Range;

use super::markup;
use super::{tags_iter, values};
use crate::formats::ass::source::AssOverride;
use crate::model::{
    Cue, Property, Value,
    formatting::{Change, FormatChange},
};

#[derive(Clone, Copy)]
pub enum Emphasis {
    Bold,
    Italic,
    Underline,
    Strike,
}

impl Emphasis {
    pub fn name(self) -> (&'static str, &'static str) {
        match self {
            Self::Bold => ("b", "bold"),
            Self::Italic => ("i", "italic"),
            Self::Underline => ("u", "underline"),
            Self::Strike => ("s", "strikethrough"),
        }
    }

    fn base(self, cue: &Cue) -> bool {
        match self {
            Self::Bold => cue.bold,
            Self::Italic => cue.italic,
            Self::Underline => cue.underline,
            Self::Strike => cue.strike,
        }
    }

    fn at(self, cue: &Cue, character: usize) -> bool {
        if matches!(self, Self::Bold) {
            return weight_at(cue, character) >= 600;
        }
        let base = self.base(cue);
        tags_iter(&formatting_at(cue, character, cue.start)).fold(base, |active, (name, value)| {
            if name == self.name().0 {
                value.trim().parse::<i32>().map_or(base, |value| value != 0)
            } else if name == "r" {
                base
            } else {
                active
            }
        })
    }

    pub fn active(self, cue: &Cue, byte: usize) -> bool {
        self.at(cue, cue.text[..byte].chars().count())
    }

    pub fn toggle(self, cue: &mut Cue, bytes: Range<usize>) {
        if bytes.is_empty() || cue.text.get(bytes.clone()).is_none() {
            return;
        }
        let apply_value = !self.active(cue, bytes.start);
        if matches!(self, Self::Bold) {
            set_font_weight(cue, bytes, if apply_value { 700 } else { 400 });
            return;
        }
        let restore = self.active(cue, bytes.end);
        let name = self.name().0;
        apply(
            cue,
            bytes,
            |tag| tag == name,
            format!(r"\{name}{}", u8::from(apply_value)),
            format!(r"\{name}{}", u8::from(restore)),
        );
    }
}

fn weight_at(cue: &Cue, character: usize) -> u16 {
    let base = if cue.bold { 700 } else { 400 };
    tags_iter(&formatting_at(cue, character, cue.start)).fold(
        base,
        |weight, (tag, value)| match tag {
            "b" => match value.trim().parse::<u16>() {
                Ok(0) => 400,
                Ok(1) => 700,
                Ok(value) => value,
                Err(_) if value.trim().is_empty() => base,
                Err(_) => weight,
            },
            "r" => base,
            _ => weight,
        },
    )
}

pub fn font_weight_at(cue: &Cue, byte: usize) -> u16 {
    weight_at(cue, cue.text[..byte].chars().count())
}

pub fn set_font_weight(cue: &mut Cue, bytes: Range<usize>, weight: u16) {
    if bytes.is_empty() || cue.text.get(bytes.clone()).is_none() {
        return;
    }
    let code = |weight| format!(r"\b{weight}");
    let restore = font_weight_at(cue, bytes.end);
    apply(cue, bytes, |tag| tag == "b", code(weight), code(restore));
}

fn apply(
    cue: &mut Cue,
    bytes: Range<usize>,
    affects: impl Fn(&str) -> bool,
    code: String,
    restore: String,
) {
    if bytes.is_empty() || cue.text.get(bytes.clone()).is_none() {
        return;
    }
    let start = cue.text[..bytes.start].chars().count();
    let end = start + cue.text[bytes].chars().count();
    if cue.ass_event.is_none() && cue.layout.ass_overrides.is_empty() {
        let parse = |code: &str| {
            tags_iter(code)
                .flat_map(|(tag, value)| markup::parse_all(tag, value))
                .collect::<Vec<_>>()
        };
        let replacement = parse(&code);
        let restore = parse(&restore);
        let mut compiled = String::new();
        let mut changes_style = |change: &Change| {
            compiled.clear();
            markup::write(change, &mut compiled);
            tags_iter(&compiled).any(|(tag, _)| tag == "r" || affects(tag))
        };
        let formatting = &mut cue.layout.formatting;
        let from = formatting.partition_point(|block| block.character <= start);
        let replace_latest = |changes: &mut [Change]| {
            // Repeated clicks and scrubs on the same range update the effective value.
            if let ([next], Some(last)) = (replacement.as_slice(), changes.last_mut()) {
                let same = match (&*last, next) {
                    (
                        Change::Property { property: a, .. },
                        Change::Property { property: b, .. },
                    ) => a == b,
                    (Change::Font(_), Change::Font(_))
                    | (Change::FontWeight(_), Change::FontWeight(_))
                    | (Change::Italic(_), Change::Italic(_))
                    | (Change::Underline(_), Change::Underline(_))
                    | (Change::Strikethrough(_), Change::Strikethrough(_)) => true,
                    _ => false,
                };
                if same {
                    *last = next.clone();
                    return true;
                }
            }
            false
        };
        let mut next = from;
        if !(from > 0
            && formatting[from - 1].character == start
            && replace_latest(&mut formatting[from - 1].changes))
        {
            formatting.insert(
                from,
                FormatChange {
                    character: start,
                    changes: replacement.clone(),
                },
            );
            next += 1;
        }
        for block in formatting
            .iter_mut()
            .skip(next)
            .take_while(|block| block.character < end)
        {
            if block.changes.iter().any(&mut changes_style) && !replace_latest(&mut block.changes) {
                block.changes.extend(replacement.iter().cloned());
            }
        }
        let until = formatting.partition_point(|block| block.character < end);
        let after = formatting.partition_point(|block| block.character <= end);
        if end < cue.text.chars().count()
            && !formatting[until..after]
                .iter()
                .flat_map(|block| &block.changes)
                .any(changes_style)
        {
            formatting.insert(
                after,
                FormatChange {
                    character: end,
                    changes: restore,
                },
            );
        }
        return;
    }
    let tags = &mut cue.layout.ass_overrides;
    let primary = tags_iter(&code).next().map(|(tag, _)| tag);
    let merge = |block: &mut AssOverride| {
        let last = tags_iter(&block.code).last();
        if let Some((tag, _)) = last
            && Some(tag) == primary
        {
            let at = tag.as_ptr() as usize - block.code.as_ptr() as usize - 1;
            block.code.truncate(at);
            block.code.push_str(&code);
            true
        } else {
            false
        }
    };
    let mut from = tags.partition_point(|tag| tag.character <= start);
    if from > 0 && tags[from - 1].character == start && merge(&mut tags[from - 1]) {
        from -= 1;
    } else {
        tags.insert(
            from,
            AssOverride {
                character: start,
                code: code.clone(),
                mask: None,
            },
        );
    }
    let changes_style =
        |block: &AssOverride| tags_iter(&block.code).any(|(tag, _)| tag == "r" || affects(tag));
    let until = tags.partition_point(|tag| tag.character < end);
    for tag in &mut tags[from + 1..until] {
        if changes_style(tag) && !merge(tag) {
            tag.code.push_str(&code);
        }
    }
    let after = tags.partition_point(|tag| tag.character <= end);
    if end < cue.text.chars().count() && !tags[until..after].iter().any(changes_style) {
        tags.insert(
            after,
            AssOverride {
                character: end,
                code: restore,
                mask: None,
            },
        );
    }
}

fn raw_tags_at(cue: &Cue, character: usize) -> impl Iterator<Item = (&str, &str)> {
    cue.layout
        .ass_overrides
        .iter()
        .take_while(move |tag| tag.character <= character)
        .flat_map(|tag| tags_iter(&tag.code))
}

fn formatting_at(cue: &Cue, character: usize, time: f64) -> String {
    let mut code = String::new();
    for block in cue
        .layout
        .formatting
        .iter()
        .take_while(|block| block.character <= character)
    {
        for change in &block.changes {
            let base;
            let change = if let Change::Inherit(attr) = change {
                base = attr.base(cue);
                &base
            } else {
                change
            };
            let sampled = change.sample_inline(cue.local(time));
            markup::write(sampled.as_ref().unwrap_or(change), &mut code);
        }
    }
    for block in cue
        .layout
        .ass_overrides
        .iter()
        .take_while(|block| block.character <= character)
    {
        code.push_str(&block.code);
    }
    code
}

pub fn font_at(cue: &Cue, byte: usize) -> &str {
    let character = cue.text[..byte].chars().count();
    let font =
        cue.layout
            .formatting
            .iter()
            .take_while(|block| block.character <= character)
            .flat_map(|block| &block.changes)
            .fold(cue.font.as_str(), |font, change| match change {
                Change::Font(value) => value,
                Change::ResetStyle(_)
                | Change::Inherit(crate::model::document::Attribute::Font) => cue.font.as_str(),
                _ => font,
            });
    raw_tags_at(cue, character).fold(font, |active, (tag, value)| match tag {
        "r" => cue.font.as_str(),
        "fn" => value.trim(),
        _ => active,
    })
}

pub fn set_font(cue: &mut Cue, bytes: Range<usize>, value: &str) {
    let code = |font: &str| format!(r"\fn{}", font.replace(['\\', '{', '}', '\n', '\r'], ""));
    let restore = code(font_at(cue, bytes.end));
    apply(cue, bytes, |tag| tag == "fn", code(value), restore);
}

fn property_tag(property: Property) -> Option<&'static str> {
    use Property::*;
    Some(match property {
        Size => "fs",
        Spacing => "fsp",
        Outline => "bord",
        OutlineX => "xbord",
        OutlineY => "ybord",
        ShadowX => "xshad",
        ShadowY => "yshad",
        Blur => "blur",
        EdgeBlur => "be",
        FillColor => "1c",
        SecondaryColor => "2c",
        StrokeColor => "3c",
        ShadowColor => "4c",
        Opacity => "alpha",
        FillOpacity => "1a",
        SecondaryOpacity => "2a",
        StrokeOpacity => "3a",
        ShadowOpacity => "4a",
        _ => return None,
    })
}

pub fn supports(property: Property) -> bool {
    property_tag(property).is_some()
}

pub fn value_at(cue: &Cue, byte: usize, property: Property, time: f64) -> Value {
    if matches!(property, Property::OutlineX | Property::OutlineY) {
        return Value::Scalar(effective_outline(cue, byte, property, time));
    }
    if matches!(
        property,
        Property::FillOpacity
            | Property::SecondaryOpacity
            | Property::StrokeOpacity
            | Property::ShadowOpacity
    ) {
        return Value::Scalar(effective_opacity(cue, byte, property, time));
    }
    let base = cue.value(property, time);
    tags_iter(&formatting_at(cue, cue.text[..byte].chars().count(), time)).fold(
        base,
        |active, (tag, raw)| {
            if tag == "r" {
                return base;
            }
            let raw = raw.trim();
            if property == Property::Size && tag == "fs" && raw.starts_with(['+', '-']) {
                return raw.parse::<f64>().ok().map_or(active, |factor| {
                    Value::Scalar(Property::Size.clamp(active.scalar() * (1.0 + factor / 10.0)))
                });
            }
            if raw.is_empty()
                && property_tag(property).is_some_and(|name| affects(property, name, tag))
            {
                return base;
            }
            values(tag, raw)
                .and_then(|values| values.into_iter().find(|&(key, _)| key == property))
                .map_or(active, |(_, value)| value)
        },
    )
}

fn affects(property: Property, name: &str, tag: &str) -> bool {
    tag == name
        || matches!(
            (property, tag),
            (Property::FillColor, "c")
                | (Property::OutlineX | Property::OutlineY, "bord")
                | (Property::Outline, "xbord" | "ybord")
                | (Property::ShadowX | Property::ShadowY, "shad")
                | (Property::Opacity, "1a" | "2a" | "3a" | "4a")
                | (
                    Property::FillOpacity
                        | Property::SecondaryOpacity
                        | Property::StrokeOpacity
                        | Property::ShadowOpacity,
                    "alpha"
                )
        )
}

pub fn set_value(
    cue: &mut Cue,
    bytes: Range<usize>,
    property: Property,
    value: Value,
    time: f64,
) -> bool {
    let Some(name) = property_tag(property) else {
        return false;
    };
    let is_alpha = matches!(
        property,
        Property::Opacity
            | Property::FillOpacity
            | Property::SecondaryOpacity
            | Property::StrokeOpacity
            | Property::ShadowOpacity
    );
    let code = |value| match value {
        Value::Rgb([r, g, b]) => format!(
            r"\{name}&H{:02X}{:02X}{:02X}&",
            b.round() as u8,
            g.round() as u8,
            r.round() as u8
        ),
        Value::Scalar(value) if is_alpha => {
            format!(r"\{name}&H{:02X}&", ((1.0 - value) * 255.0).round() as u8)
        }
        Value::Scalar(value) => format!(r"\{name}{value}"),
    };
    let mut restore = code(value_at(cue, bytes.end, property, time));
    let restore_channels: &[_] = match property {
        Property::Outline => &[(Property::OutlineX, "xbord"), (Property::OutlineY, "ybord")],
        Property::Opacity => &[
            (Property::FillOpacity, "1a"),
            (Property::SecondaryOpacity, "2a"),
            (Property::StrokeOpacity, "3a"),
            (Property::ShadowOpacity, "4a"),
        ],
        _ => &[],
    };
    if !restore_channels.is_empty() {
        use std::fmt::Write as _;
        for &(channel, tag) in restore_channels {
            if is_alpha {
                let opacity = effective_opacity(cue, bytes.end, channel, time);
                let _ = write!(
                    restore,
                    r"\{tag}&H{:02X}&",
                    ((1.0 - opacity) * 255.0).round() as u8
                );
            } else {
                let value = effective_outline(cue, bytes.end, channel, time);
                let _ = write!(restore, r"\{tag}{value}");
            }
        }
    }
    apply(
        cue,
        bytes,
        |tag| affects(property, name, tag),
        code(value),
        restore,
    );
    true
}

fn effective_opacity(cue: &Cue, byte: usize, channel: Property, time: f64) -> f64 {
    let base = cue.sample(Property::Opacity, time) * cue.sample(channel, time);
    tags_iter(&formatting_at(cue, cue.text[..byte].chars().count(), time)).fold(
        base,
        |active, (tag, raw)| {
            if tag == "r" {
                return base;
            }
            values(tag, raw)
                .and_then(|items| {
                    items
                        .into_iter()
                        .find(|&(key, _)| key == channel || key == Property::Opacity)
                })
                .map_or(active, |(_, value)| value.scalar())
        },
    )
}

fn effective_outline(cue: &Cue, byte: usize, channel: Property, time: f64) -> f64 {
    let base = if cue.tracks.contains_key(&channel) {
        cue.sample(channel, time)
    } else {
        cue.sample(Property::Outline, time)
    };
    tags_iter(&formatting_at(cue, cue.text[..byte].chars().count(), time)).fold(
        base,
        |active, (tag, raw)| {
            if tag == "r" {
                return base;
            }
            values(tag, raw)
                .and_then(|items| {
                    items
                        .into_iter()
                        .find(|&(key, _)| key == channel || key == Property::Outline)
                })
                .map_or(active, |(_, value)| value.scalar())
        },
    )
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
