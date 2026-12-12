mod animation;
pub(crate) mod drawing;
pub(super) mod fonts;
pub(super) mod markup;
mod mask;
pub(crate) mod source;
mod ssa;

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};

use super::note;
use crate::formats::ass::source::{AssDocument, AssEvent, AssField, AssLine, AssOverride};
use crate::model::{
    Cue, Project, Property, Track, Value,
    formatting::{Change, ColorMatrix},
    timecode,
    track_tools::CueStyle,
};

pub(super) const EVENT_FIELDS: [&str; 10] = [
    "Layer", "Start", "End", "Style", "Name", "MarginL", "MarginR", "MarginV", "Effect", "Text",
];

fn alpha_byte(opacity: f64) -> u8 {
    ((1. - opacity) * 255.).round() as u8
}
fn opacity_from_alpha(alpha: u8) -> f64 {
    1. - f64::from(alpha) / 255.
}

pub fn decode(text: &str) -> Result<(Project, Vec<&'static str>)> {
    let mut project = Project::default();
    let mut warnings = Vec::new();
    let mut section = "";
    let mut style_fields = Vec::new();
    let mut event_fields = EVENT_FIELDS.to_vec();
    let mut styles = HashMap::new();
    let mut events = Vec::new();
    let mut lines = Vec::new();

    for source in text.lines() {
        let line = source.trim();
        if line.starts_with('[') {
            section = line;
        }
        if section == "[Events]"
            && let Some(value) = line.strip_prefix("Dialogue:")
        {
            events.push((source, value.trim_start(), event_fields.clone()));
            lines.push(AssLine::Dialogue(events.len() as u64));
            continue;
        }
        lines.push(AssLine::Source(source.to_owned()));
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match (section, key) {
            ("[Script Info]", "PlayResX") => project.width = value.parse()?,
            ("[Script Info]", "PlayResY") => project.height = value.parse()?,
            ("[V4+ Styles]" | "[V4 Styles]", "Format") => {
                style_fields = value.split(',').map(str::trim).collect()
            }
            ("[V4+ Styles]" | "[V4 Styles]", "Style") => {
                let row = style_row(&style_fields, value);
                if let Some(name) = row.get("Name") {
                    styles.insert(*name, row);
                }
            }
            ("[Events]", "Format") => event_fields = value.split(',').map(str::trim).collect(),
            _ => {}
        }
    }

    ensure!(
        project.width > 0 && project.height > 0,
        "Invalid ASS canvas size"
    );
    let width = f64::from(project.width);
    let height = f64::from(project.height);
    let empty_style = HashMap::new();
    for (line, event, event_fields) in events {
        let event_values: Vec<_> = event.splitn(event_fields.len(), ',').collect();
        let row: HashMap<_, _> = event_fields
            .iter()
            .copied()
            .zip(event_values.iter().copied())
            .collect();
        let start = row
            .get("Start")
            .and_then(|s| crate::model::parse_time(s))
            .context("Invalid ASS cue start")?;
        let end = row
            .get("End")
            .and_then(|s| crate::model::parse_time(s))
            .context("Invalid ASS cue end")?;
        ensure!(end > start, "ASS cue ends before or at its start");
        project.add(start, end, "");
        let cue = project.cues.last_mut().unwrap();
        let style = row.get("Style").and_then(|name| styles.get(name.trim()));
        let style = style.unwrap_or(&empty_style);
        let [left, right, vertical] = margins(style, |key| row.get(key).copied());
        let margin = |key| match key {
            "MarginL" => left,
            "MarginR" => right,
            _ => vertical,
        };
        cue.layer = row
            .get("Layer")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or_default();
        apply_style(cue, style);
        cue.layout.actor = row.get("Name").unwrap_or(&"").trim().to_owned();
        cue.layout.effect = row.get("Effect").unwrap_or(&"").trim().to_owned();
        cue.set_value(Property::Width, start, (width - left - right) / width);
        let alignment = style_alignment(style);
        let mut positioned = false;
        let mut fade = None;
        let mut content = String::new();
        let mut remainder = row.get("Text").copied().unwrap_or("");
        while let Some((before, after)) = remainder.split_once('{') {
            content.push_str(before);
            let Some((tags, rest)) = after.split_once('}') else {
                content.push('{');
                remainder = after;
                break;
            };
            remainder = rest;
            let character = plain_text(&content).chars().count();
            if !tags.is_empty() {
                cue.layout.ass_overrides.push(AssOverride {
                    character,
                    code: tags.to_owned(),
                    mask: None,
                });
            }
            for (tag, value) in tags_iter(tags) {
                if !content.is_empty() && !matches!(tag, "pos" | "move" | "fad" | "fade") {
                    continue;
                }
                match tag {
                    "pos" | "move" => {
                        let args: Vec<_> = arguments(value).filter_map(number).collect();
                        if args.len() >= 2 {
                            positioned = true;
                            cue.set_value(Property::X, start, args[0] / width);
                            cue.set_value(Property::Y, start, args[1] / height);
                        }
                        if tag == "move" && matches!(args.len(), 4 | 6) {
                            let (a, b) = if args.len() == 6 && (args[4] != 0.0 || args[5] != 0.0) {
                                (args[4] / 1000.0, args[5] / 1000.0)
                            } else {
                                (0.0, end - start)
                            };
                            for (property, first, last) in [
                                (Property::X, args[0] / width, args[2] / width),
                                (Property::Y, args[1] / height, args[3] / height),
                            ] {
                                if b > a && a >= 0.0 {
                                    let track = cue.track_mut(property);
                                    track.set_key(a, Value::Scalar(property.clamp(first)));
                                    track.set_key(b, Value::Scalar(property.clamp(last)));
                                }
                            }
                        }
                    }
                    "org" => {
                        if let [Some(x), Some(y)] =
                            arguments(value).map(number).collect::<Vec<_>>().as_slice()
                        {
                            cue.set_value(Property::OriginX, start, x / width);
                            cue.set_value(Property::OriginY, start, y / height);
                        }
                    }
                    "clip" | "iclip" => {
                        if let [Some(l), Some(t), Some(r), Some(b)] =
                            arguments(value).map(number).collect::<Vec<_>>().as_slice()
                        {
                            cue.layout.inverse_clip = tag == "iclip";
                            for (&property, value) in Property::CLIP.iter().zip([
                                l / width,
                                t / height,
                                r / width,
                                b / height,
                            ]) {
                                cue.set_value(property, start, value);
                            }
                        }
                    }
                    "t" => {
                        for (property, track) in transform_tracks(
                            cue,
                            value,
                            [width, height],
                            &[],
                            &project.styles,
                            &mut warnings,
                        ) {
                            cue.tracks.insert(property, track);
                        }
                    }
                    "fade" | "fad" => {
                        fade.get_or_insert((tag, value));
                    }
                    "fs" if value.starts_with(['+', '-']) => {
                        if let Some(delta) = number(value) {
                            cue.set_value(
                                Property::Size,
                                start,
                                cue.sample(Property::Size, start) * (1.0 + delta / 10.0),
                            );
                        }
                    }
                    "fn" => cue.font = value.to_owned(),
                    "b" => {
                        cue.bold =
                            value == "1" || value.parse::<u16>().is_ok_and(|weight| weight >= 600)
                    }
                    "i" => cue.italic = value != "0",
                    "u" => cue.underline = value != "0",
                    "s" => cue.strike = value != "0",
                    "q" => {
                        cue.layout.wrap = value.parse::<u8>().unwrap_or(1).min(3);
                        cue.layout.wrap_from_project = false;
                    }
                    "alpha" => {
                        if let Some(value) = color(value) {
                            cue.set_value(
                                Property::Opacity,
                                start,
                                opacity_from_alpha(value as u8),
                            );
                            for property in [
                                Property::FillOpacity,
                                Property::SecondaryOpacity,
                                Property::StrokeOpacity,
                                Property::ShadowOpacity,
                            ] {
                                cue.set_value(property, start, 1.0);
                            }
                        }
                    }
                    _ => {
                        if matches!(tag, "1a" | "2a" | "3a" | "4a")
                            && let Some(global) = cue.tracks.remove(&Property::Opacity)
                        {
                            for channel in [
                                Property::FillOpacity,
                                Property::SecondaryOpacity,
                                Property::StrokeOpacity,
                                Property::ShadowOpacity,
                            ] {
                                cue.tracks.insert(channel, global.clone());
                            }
                        }
                        if let Some(properties) = values(tag, value) {
                            for (property, value) in properties {
                                cue.set(property, start, value);
                            }
                        }
                    }
                }
            }
        }
        // Fades multiply the final alpha, independently of override order.
        if let Some((tag, value)) = fade {
            match tag {
                "fade" => {
                    if let Some([a, b, c, t1, t2, t3, t4]) = markup::array(value) {
                        let base = cue.sample(Property::Opacity, start);
                        let track = cue.track_mut(Property::Opacity);
                        for (at, alpha) in [(t1, a), (t2, b), (t3, b), (t4, c)] {
                            let opacity = base * (1.0 - alpha.clamp(0.0, 255.0) / 255.0);
                            track.set_key((at / 1000.0).max(0.0), Value::Scalar(opacity));
                        }
                    }
                }
                "fad" => {
                    if let [Some(a), Some(b)] =
                        arguments(value).map(number).collect::<Vec<_>>().as_slice()
                    {
                        let duration = end - start;
                        let fade_in = (a / 1000.0).clamp(0.0, duration);
                        let fade_out = (duration - b / 1000.0).clamp(fade_in, duration);
                        let opaque = cue.sample(Property::Opacity, start);
                        let track = cue.track_mut(Property::Opacity);
                        if fade_in > 0.0 {
                            track.set_key(0.0, Value::Scalar(0.0));
                            track.set_key(fade_in, Value::Scalar(opaque));
                        }
                        if fade_out < duration {
                            track.set_key(fade_out, Value::Scalar(opaque));
                            track.set_key(duration, Value::Scalar(0.0));
                        }
                    }
                }
                _ => unreachable!(),
            }
        }
        content.push_str(remainder);
        cue.text = plain_text(&content);
        let alignment = cue
            .layout
            .ass_overrides
            .iter()
            .flat_map(|tag| tags_iter(&tag.code))
            .find(|(name, _)| matches!(*name, "an" | "a"))
            .and_then(|(tag, value)| self::alignment(tag, value))
            .unwrap_or(alignment.clamp(1, 9));
        cue.layout.alignment = alignment;
        if !positioned {
            let x = match alignment % 3 {
                1 => margin("MarginL"),
                0 => width - margin("MarginR"),
                _ => width * 0.5,
            };
            let y = match alignment {
                7..=9 => margin("MarginV"),
                4..=6 => height * 0.5,
                _ => height - margin("MarginV"),
            };
            cue.set_value(Property::X, start, x / width);
            cue.set_value(Property::Y, start, y / height);
        }
        cue.remember_placement();
        drawing::promote(cue);
        drawing::promote_masks(cue);
        cue.ass_event = Some(Arc::new(AssEvent {
            line: line.to_owned(),
            format: event_fields.into_iter().map(str::to_owned).collect(),
            values: event_values.into_iter().map(str::to_owned).collect(),
            baseline: Box::new(cue.clone()),
        }));
    }
    project.ass = Some(Arc::new(AssDocument { lines }));
    Ok((project, warnings))
}

pub(super) fn style_row<'a>(fields: &[&'a str], line: &'a str) -> HashMap<&'a str, &'a str> {
    fields
        .iter()
        .copied()
        .zip(line.split(',').map(str::trim))
        .collect()
}

pub(super) fn margins<'a>(
    style: &HashMap<&str, &str>,
    field: impl Fn(&str) -> Option<&'a str>,
) -> [f64; 3] {
    ["MarginL", "MarginR", "MarginV"].map(|key| {
        field(key)
            .and_then(number)
            .filter(|v| *v != 0.0)
            .or_else(|| style.get(key).copied().and_then(number))
            .unwrap_or(10.0)
    })
}

pub(super) fn style_alignment(row: &HashMap<&str, &str>) -> u8 {
    let tag = if row.contains_key("TertiaryColour") {
        "a"
    } else {
        "an"
    };
    row.get("Alignment")
        .and_then(|v| alignment(tag, v))
        .unwrap_or(2)
}

pub(super) fn apply_style(cue: &mut Cue, style: &HashMap<&str, &str>) {
    let style_value = |key| style.get(key).copied();
    let start = cue.start;
    cue.font = style_value("Fontname").unwrap_or_default().to_owned();
    cue.bold = style_value("Bold")
        .and_then(number)
        .is_some_and(|v| v != 0.0);
    cue.italic = style_value("Italic")
        .and_then(number)
        .is_some_and(|v| v != 0.0);
    for (key, property) in [("Fontsize", Property::Size), ("Outline", Property::Outline)] {
        if let Some(value) = style_value(key).and_then(number) {
            cue.set_value(property, start, value);
        }
    }
    cue.underline = style_value("Underline")
        .and_then(number)
        .is_some_and(|v| v != 0.0);
    cue.strike = style_value("StrikeOut")
        .and_then(number)
        .is_some_and(|v| v != 0.0);
    cue.layout.border_style = style_value("BorderStyle")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    for (name, property, factor) in [
        ("ScaleX", Property::ScaleX, 0.01),
        ("ScaleY", Property::ScaleY, 0.01),
        ("Spacing", Property::Spacing, 1.0),
        ("Angle", Property::RotationZ, 1.0),
        ("Shadow", Property::ShadowX, 1.0),
        ("Shadow", Property::ShadowY, 1.0),
    ] {
        if let Some(value) = style_value(name).and_then(number) {
            cue.set_value(property, start, value * factor);
        }
    }
    for (name, channel, opacity) in [
        ("PrimaryColour", Property::FillColor, Property::FillOpacity),
        (
            "SecondaryColour",
            Property::SecondaryColor,
            Property::SecondaryOpacity,
        ),
        (
            "OutlineColour",
            Property::StrokeColor,
            Property::StrokeOpacity,
        ),
        ("BackColour", Property::ShadowColor, Property::ShadowOpacity),
    ] {
        if let Some(value) = style_value(name)
            .or_else(|| {
                (name == "OutlineColour")
                    .then(|| style_value("TertiaryColour"))
                    .flatten()
            })
            .and_then(color)
        {
            cue.set(channel, start, Value::Rgb(components(value)));
            let alpha = if style.contains_key("TertiaryColour") {
                if name == "BackColour" {
                    128
                } else {
                    style_value("AlphaLevel")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or_default()
                }
            } else {
                (value >> 24) as u8
            };
            cue.set_value(opacity, start, opacity_from_alpha(alpha));
        }
    }
}

pub(super) fn alignment(tag: &str, value: &str) -> Option<u8> {
    let value: u8 = value.trim().parse().ok()?;
    if tag == "an" {
        return (1..=9).contains(&value).then_some(value);
    }
    match value {
        1..=3 => Some(value),
        4 | 5 | 8 => Some(7),
        6 | 7 => Some(value + 2),
        9..=11 => Some(value - 5),
        _ => None,
    }
}

fn plain_text(text: &str) -> String {
    text.replace("\\N", "\n")
        .replace("\\n", "\n")
        .replace("\\h", "\u{a0}")
}

pub(super) fn number(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

pub(super) fn color(code: &str) -> Option<u32> {
    let code = code.trim().trim_end_matches('&');
    if let Some(hex) = code.strip_prefix('&') {
        let hex = hex.strip_prefix(['H', 'h']).unwrap_or(hex);
        u32::from_str_radix(hex, 16).ok()
    } else {
        code.parse::<i64>().ok().map(|value| value as u32)
    }
}

fn components(bgr: u32) -> [f64; 3] {
    [bgr as u8, (bgr >> 8) as u8, (bgr >> 16) as u8].map(f64::from)
}

pub(super) fn arguments(value: &str) -> impl Iterator<Item = &str> {
    value
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .split(',')
        .map(str::trim)
}

pub(super) fn tags_iter(mut text: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        let (_, rest) = text.split_once('\\')?;
        let mut depth = 0_i32;
        let end = rest
            .char_indices()
            .find_map(|(index, c)| {
                match c {
                    '(' => depth += 1,
                    ')' => depth = (depth - 1).max(0),
                    '\\' if depth == 0 => return Some(index),
                    _ => {}
                }
                None
            })
            .unwrap_or(rest.len());
        let tag = &rest[..end];
        text = &rest[end..];
        let prefix = [
            "alpha", "iclip", "clip", "org", "fscx", "fscy", "xbord", "ybord", "xshad", "yshad",
            "move", "bord", "shad", "blur", "pos", "fad", "fax", "fay", "frx", "fry", "frz", "fsp",
            "1c", "2c", "3c", "4c", "1a", "2a", "3a", "4a", "an", "fs", "fn", "be", "fr", "q", "t",
            "pbo", "p", "r", "i", "c", "b", "u", "s", "fade", "fe", "fsc", "kf", "ko", "kt", "K",
            "k", "a",
        ]
        .into_iter()
        .find(|name| {
            tag.starts_with(name)
                && (matches!(*name, "fn" | "r")
                    || !tag[name.len()..].starts_with(|c: char| c.is_ascii_alphabetic()))
        })
        .unwrap_or(tag);
        Some((&tag[..prefix.len()], &tag[prefix.len()..]))
    })
}

pub(super) fn values(tag: &str, value: &str) -> Option<Vec<(Property, Value)>> {
    use Property::*;
    let pair = match tag {
        "fs" => (Size, number(value)?),
        "fsp" => (Spacing, number(value)?),
        "fscx" => (ScaleX, number(value)? / 100.0),
        "fscy" => (ScaleY, number(value)? / 100.0),
        "frx" => (RotationX, number(value)?),
        "fry" => (RotationY, number(value)?),
        "frz" | "fr" => (RotationZ, number(value)?),
        "fax" => (ShearX, number(value)?),
        "fay" => (ShearY, number(value)?),
        "bord" => (Outline, number(value)?),
        "xbord" => (OutlineX, number(value)?),
        "ybord" => (OutlineY, number(value)?),
        "xshad" => (ShadowX, number(value)?),
        "yshad" => (ShadowY, number(value)?),
        "blur" => (Blur, number(value)?),
        "be" => (EdgeBlur, number(value)?),
        "shad" => {
            return Some(
                [ShadowX, ShadowY]
                    .map(|p| (p, Value::Scalar(number(value).unwrap_or_default())))
                    .to_vec(),
            );
        }
        "alpha" | "1a" | "2a" | "3a" | "4a" => (
            match tag {
                "1a" => FillOpacity,
                "2a" => SecondaryOpacity,
                "3a" => StrokeOpacity,
                "4a" => ShadowOpacity,
                _ => Opacity,
            },
            opacity_from_alpha(color(value)? as u8),
        ),
        "c" | "1c" | "2c" | "3c" | "4c" => {
            let property = match tag {
                "2c" => SecondaryColor,
                "3c" => StrokeColor,
                "4c" => ShadowColor,
                _ => FillColor,
            };
            return Some(vec![(property, Value::Rgb(components(color(value)?)))]);
        }
        _ => return None,
    };
    Some(vec![(pair.0, Value::Scalar(pair.0.clamp(pair.1)))])
}

pub(super) fn active_track(
    cue: &Cue,
    property: Property,
    inline: &[Change],
    styles: &std::collections::BTreeMap<String, CueStyle>,
) -> Track {
    let constant = |value| Track {
        value,
        keys: Vec::new(),
    };
    let base = || {
        cue.tracks
            .get(&property)
            .cloned()
            .unwrap_or_else(|| constant(cue.value(property, cue.start)))
    };
    for op in inline.iter().rev().chain(
        cue.layout
            .formatting
            .iter()
            .rev()
            .flat_map(|b| b.changes.iter().rev()),
    ) {
        match op {
            Change::Property { property: p, value } if *p == property => return constant(*value),
            Change::Animated { property: p, track } if *p == property => return track.clone(),
            Change::ResetStyle(name) => {
                return name
                    .as_ref()
                    .and_then(|n| styles.get(n))
                    .and_then(|style| style.value(property))
                    .map_or_else(base, constant);
            }
            Change::ResetProperty(p) if *p == property => return base(),
            _ => {}
        }
    }
    base()
}

pub(super) fn transform_tracks(
    cue: &Cue,
    value: &str,
    canvas: [f64; 2],
    inline: &[Change],
    styles: &std::collections::BTreeMap<String, CueStyle>,
    warnings: &mut Vec<&'static str>,
) -> Vec<(Property, crate::model::Track)> {
    let Some(value) = value
        .trim()
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
    else {
        return Vec::new();
    };
    let Some(index) = value.find('\\') else {
        return Vec::new();
    };
    let params: Vec<_> = value[..index]
        .trim_end_matches(',')
        .split(',')
        .filter_map(number)
        .collect();
    let duration = cue.end - cue.start;
    let (start, end, power) = match params.as_slice() {
        [start, end, power] => (start / 1000.0, end / 1000.0, *power),
        [start, end] => (start / 1000.0, end / 1000.0, 1.0),
        [power] => (0.0, duration, *power),
        _ => (0.0, duration, 1.0),
    };
    let end = if end == 0.0 { duration } else { end };
    if start < 0.0 || end <= start {
        return Vec::new();
    }
    let mut tracks = Vec::new();
    for (tag, arg) in tags_iter(&value[index..]) {
        let properties = match markup::parse(tag, arg) {
            Some(Change::RectangleClip { bounds, inverse })
                if inverse == cue.layout.inverse_clip =>
            {
                Property::CLIP
                    .iter()
                    .enumerate()
                    .map(|(i, &p)| (p, Value::Scalar(bounds[i] / canvas[i % 2])))
                    .collect()
            }
            _ if tag == "fs" && arg.starts_with(['+', '-']) => vec![(
                Property::Size,
                Value::Scalar(
                    active_track(cue, Property::Size, inline, styles)
                        .sample(start)
                        .scalar()
                        * (1.0 + number(arg).unwrap_or_default() / 10.0),
                ),
            )],
            _ => markup::parse_all(tag, arg)
                .into_iter()
                .filter_map(|c| match c {
                    Change::Property { property, value } => Some((property, value)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        };
        if properties.is_empty() {
            note(warnings, "An unsupported ASS transform target was omitted");
        }
        for (property, target) in properties {
            let mut track = active_track(cue, property, inline, styles);
            let from = track.sample(start);
            if track.keys.last().is_some_and(|k| k.at > start) {
                let composed =
                    animation::compose_transform(track, property, start, end, power, target);
                tracks.push((property, composed));
                continue;
            }
            let first = track.set_key(start, from);
            if matches!(power, 2.0 | 3.0) && end - start >= 0.00001 {
                track.set_key(end, target);
                let curve = &mut track.keys[first].curve;
                curve.out = [1.0 / 3.0, 0.0];
                curve.incoming = [2.0 / 3.0, if power == 2.0 { 1.0 / 3.0 } else { 0.0 }];
                curve.tangents = None;
                tracks.push((property, track));
                continue;
            }
            // Subdivide only where the chord visibly diverges from the power curve.
            // ASS transform times have millisecond resolution.
            let mut intervals = vec![(0.0_f64, 1.0_f64)];
            let exponent = if power > 0.0 { power } else { 1.0 };
            while let Some((a, b)) = intervals.pop() {
                let mid = (a + b) * 0.5;
                let weight = b.powf(exponent);
                let error = (mid.powf(exponent) - (a.powf(exponent) + weight) * 0.5).abs();
                if mid > a && mid < b && (b - a) * (end - start) > 0.001 && error > 1.0 / 1024.0 {
                    intervals.extend([(mid, b), (a, mid)]);
                } else {
                    track.set_key(start + (end - start) * b, from.interpolate(target, weight));
                }
            }
            tracks.push((property, track));
        }
    }
    tracks
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Ass,
    Ssa,
    Preview,
}

impl Mode {
    fn ass(preview: bool) -> Self {
        if preview { Self::Preview } else { Self::Ass }
    }
}

pub fn encode(project: &Project, out: &mut impl Write, preview: bool) -> Result<Vec<&'static str>> {
    encode_mapped(project, out, Mode::ass(preview), None)
}

pub(super) fn encode_mapped(
    project: &Project,
    out: &mut impl Write,
    mode: Mode,
    mut report: Option<&mut super::Report>,
) -> Result<Vec<&'static str>> {
    let preview = mode == Mode::Preview;
    let ssa = mode == Mode::Ssa;
    let (native, mut warnings) = if ssa {
        super::native::project(project)
    } else {
        (std::borrow::Cow::Borrowed(project), Vec::new())
    };
    let project = native.as_ref();
    if project.media.is_some() {
        note(
            &mut warnings,
            "The media reference is only stored in the project format",
        );
    }
    if let Some(document) = &project.ass {
        encode_document(
            project,
            document,
            out,
            preview,
            &mut warnings,
            report.map(|r| &mut r.groups),
        )?;
        return Ok(warnings);
    }
    writeln!(
        out,
        "[Script Info]\nScriptType: v4.00{}\nPlayResX: {}\nPlayResY: {}",
        if ssa { "" } else { "+" },
        project.width,
        project.height,
    )?;
    write_render_settings(out, project, preview)?;
    let fallback_styles = ["Default", "Box"].map(|name| {
        if !project.styles.contains_key(name) {
            return name.to_owned();
        }
        (0..)
            .map(|index| format!("Etherisub {name} {index}"))
            .find(|candidate| !project.styles.contains_key(candidate))
            .expect("finite style catalog")
    });
    let fallback_styles = fallback_styles.each_ref().map(String::as_str);
    if ssa {
        ssa::styles(out, project, fallback_styles)?;
    } else {
        write_editor_styles(out, fallback_styles)?;
        for (name, style) in &project.styles {
            write_native_style(out, name, style)?;
        }
    }
    let field = if ssa { "Marked" } else { "Layer" };
    writeln!(
        out,
        "\n[Events]\nFormat: {field}, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"
    )?;
    let mut issues = Vec::new();
    let mut ordered: Vec<&Cue> = Vec::new();
    if ssa {
        ordered.extend(&project.cues);
        ordered.sort_by_key(|cue| cue.render_layer());
    }
    for (index, source) in project.cues.iter().enumerate() {
        let cue = if ssa { ordered[index] } else { source };
        if ssa {
            if cue.render_layer() != 0 {
                note(
                    &mut issues,
                    "SSA preserves drawing order but has no numbered layers",
                );
            }
            if cue.shape.is_some()
                || cue.tracks.values().any(|t| !t.keys.is_empty())
                || cue.masks().next().is_some()
                || !automatic_placement(cue)
            {
                note(
                    &mut issues,
                    "Motion, positioning and drawings require an ASS-capable SSA renderer",
                );
            }
        }
        record_cue(
            out,
            &mut report.as_deref_mut().map(|r| &mut r.groups),
            cue.id,
            |out| encode_cue(project, cue, out, mode, &mut issues, fallback_styles),
        )?;
        for issue in issues.drain(..) {
            if let Some(report) = &mut report {
                report.issue(cue.id, issue);
            }
            note(&mut warnings, issue);
        }
    }
    if !preview && !project.rendering.fonts.is_empty() {
        writeln!(out, "\n[Fonts]")?;
        for font in project.rendering.fonts.iter() {
            writeln!(out, "fontname: {}", font.name.replace(['\n', '\r'], ""))?;
            let data = fonts::pack_resource(&font.bytes);
            for record in data.as_bytes().chunks(80) {
                out.write_all(record)?;
                writeln!(out)?;
            }
        }
    }
    Ok(warnings)
}

fn write_render_settings(out: &mut impl Write, project: &Project, preview: bool) -> Result<()> {
    use ColorMatrix::*;
    let render = &project.rendering;
    if !render.title.is_empty() {
        writeln!(out, "Title: {}", render.title.replace(['\n', '\r'], ""))?;
    }
    let reference = render
        .reference_size
        .or_else(|| (!preview || project.canvas_from_video).then(|| project.canvas_size()));
    if let Some([width, height]) = reference {
        writeln!(out, "LayoutResX: {width}\nLayoutResY: {height}")?;
    }
    if let Some(matrix) = render.color_matrix {
        let value = match matrix {
            Identity => "None",
            Bt601Limited => "TV.601",
            Bt601Full => "PC.601",
            Bt709Limited => "TV.709",
            Bt709Full => "PC.709",
            Smpte240mLimited => "TV.240M",
            Smpte240mFull => "PC.240M",
            FccLimited => "TV.FCC",
            FccFull => "PC.FCC",
        };
        writeln!(out, "YCbCr Matrix: {value}")?;
    }
    writeln!(
        out,
        "WrapStyle: {}\nScaledBorderAndShadow: {}\n",
        render.wrapping.unwrap_or(1),
        if render.scale_outline_and_shadow.unwrap_or(true) {
            "yes"
        } else {
            "no"
        },
    )?;
    Ok(())
}

fn write_native_style(
    out: &mut impl Write,
    name: &str,
    style: &crate::model::track_tools::CueStyle,
) -> Result<()> {
    let mut cue = Cue::new(0, 0.0, 1.0, "");
    style.apply(&mut cue);
    let color = |property, opacity| {
        let [r, g, b] = cue.color(property, 0.0);
        let alpha = alpha_byte(cue.sample(opacity, 0.) * cue.sample(Property::Opacity, 0.));
        format!("&H{alpha:02X}{b:02X}{g:02X}{r:02X}")
    };
    writeln!(
        out,
        "Style: {},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{:.0},{:.0},{:.0},1",
        name.replace([',', '\n', '\r'], ""),
        cue.font.replace([',', '\n', '\r'], ""),
        cue.sample(Property::Size, 0.0),
        color(Property::FillColor, Property::FillOpacity),
        color(Property::SecondaryColor, Property::SecondaryOpacity),
        color(Property::StrokeColor, Property::StrokeOpacity),
        color(Property::ShadowColor, Property::ShadowOpacity),
        -i32::from(cue.bold),
        -i32::from(cue.italic),
        -i32::from(cue.underline),
        -i32::from(cue.strike),
        cue.sample(Property::ScaleX, 0.0) * 100.0,
        cue.sample(Property::ScaleY, 0.0) * 100.0,
        cue.sample(Property::Spacing, 0.0),
        cue.sample(Property::RotationZ, 0.0),
        cue.layout.border_style,
        cue.sample(Property::Outline, 0.0),
        cue.sample(Property::ShadowX, 0.0),
        cue.layout.alignment,
        cue.layout.margins.unwrap_or_default()[0],
        cue.layout.margins.unwrap_or_default()[1],
        cue.layout.margins.unwrap_or_default()[2],
    )?;
    Ok(())
}

struct EventWriter<'a, W> {
    out: &'a mut W,
    count: Option<usize>,
}

impl<W: Write> Write for EventWriter<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let written = self.out.write(bytes)?;
        if let Some(count) = &mut self.count {
            *count += bytes[..written]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count();
        }
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

fn record_cue<W: Write>(
    out: &mut W,
    groups: &mut Option<&mut Vec<(u64, usize)>>,
    id: u64,
    write: impl FnOnce(&mut EventWriter<'_, W>) -> Result<()>,
) -> Result<()> {
    let mut writer = EventWriter {
        out,
        count: groups.is_some().then_some(0),
    };
    write(&mut writer)?;
    if let Some(groups) = groups {
        groups.push((id, writer.count.unwrap_or_default()));
    }
    Ok(())
}

fn write_editor_styles(out: &mut impl Write, names: [&str; 2]) -> Result<()> {
    writeln!(
        out,
        "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding"
    )?;
    for (name, border) in names.into_iter().zip([1, 3]) {
        writeln!(
            out,
            "Style: {name}, sans-serif,54,&H00FFFFFF,&H00FFFFFF,&H00121212,&H00000000,0,0,0,0,100,100,0,0,{border},3,0,5,0,0,0,1"
        )?;
    }
    writeln!(out)?;
    Ok(())
}

fn encode_document(
    project: &Project,
    document: &AssDocument,
    out: &mut impl Write,
    preview: bool,
    warnings: &mut Vec<&'static str>,
    mut groups: Option<&mut Vec<(u64, usize)>>,
) -> Result<()> {
    let mut cues: HashMap<_, _> = project.cues.iter().map(|cue| (cue.id, cue)).collect();
    let source = document.lines.iter().filter_map(|line| match line {
        AssLine::Source(line) => Some(line.as_str()),
        AssLine::Dialogue(_) => None,
    });
    let mut suffix = 0;
    let editor_styles = loop {
        let names = [
            format!("Etherisub Outline {suffix}"),
            format!("Etherisub Box {suffix}"),
        ];
        if !source
            .clone()
            .any(|line| names.iter().any(|name| line.contains(name)))
        {
            break names;
        }
        suffix += 1;
    };
    let mut style_header = project.cues.iter().any(|cue| {
        cue.ass_event
            .as_ref()
            .is_none_or(|event| event.field_changed(cue, AssField::BorderStyle))
    });
    let mut default_style = preview
        && !source.clone().any(|line| {
            matches!(
                line.trim(),
                "[V4 Styles]" | "[V4+ Styles]" | "[V4++ Styles]"
            )
        });
    for line in &document.lines {
        match line {
            AssLine::Source(line) => {
                if default_style && line.trim() == "[Events]" {
                    write_editor_styles(out, ["Default", "Box"])?;
                    default_style = false;
                }
                if style_header && line.trim() == "[Events]" {
                    write_editor_styles(out, editor_styles.each_ref().map(String::as_str))?;
                    style_header = false;
                }
                writeln!(out, "{line}")?;
            }
            AssLine::Dialogue(id) => {
                if let Some(cue) = cues.remove(id) {
                    record_cue(out, &mut groups, cue.id, |out| {
                        encode_source_cue(project, cue, out, preview, warnings, &editor_styles)
                    })?;
                }
            }
        }
    }
    if !cues.is_empty() {
        if style_header {
            write_editor_styles(out, editor_styles.each_ref().map(String::as_str))?;
        }
        writeln!(out, "\n[Events]\nFormat: {}", EVENT_FIELDS.join(", "))?;
        for cue in project
            .sorted()
            .into_iter()
            .filter(|cue| cues.contains_key(&cue.id))
        {
            let format = cue
                .ass_event
                .as_ref()
                .map(|event| &event.format)
                .filter(|format| format.as_slice() != EVENT_FIELDS);
            if let Some(format) = format {
                writeln!(out, "Format: {}", format.join(", "))?;
            }
            record_cue(out, &mut groups, cue.id, |out| {
                encode_source_cue(project, cue, out, preview, warnings, &editor_styles)
            })?;
            if format.is_some() {
                writeln!(out, "Format: {}", EVENT_FIELDS.join(", "))?;
            }
        }
    }
    Ok(())
}

pub(crate) fn uses_source_style(cue: &Cue) -> bool {
    cue.ass_event.as_ref().is_some_and(|event| {
        cue.tracks == event.baseline.tracks
            && AssField::ALL
                .into_iter()
                .all(|field| !event.field_changed(cue, field))
    })
}

fn position_tag(name: &str) -> bool {
    matches!(name, "pos" | "move")
}

fn has_position(cue: &Cue) -> bool {
    cue.layout
        .ass_overrides
        .iter()
        .any(|tag| tags_iter(&tag.code).any(|(name, _)| position_tag(name)))
}

pub(crate) fn automatic_placement(cue: &Cue) -> bool {
    !drawing::is_drawing(cue)
        && cue.layout.automatic_placement.unwrap_or_else(|| {
            cue.ass_event.as_ref().is_some_and(|event| {
                !has_position(cue)
                    && [Property::X, Property::Y]
                        .into_iter()
                        .all(|property| !event.track_changed(&cue.tracks, property))
            })
        })
}

fn dialogue_fields(line: &str, count: usize) -> Vec<String> {
    line.trim_start_matches("Dialogue: ")
        .splitn(count, ',')
        .map(str::to_owned)
        .collect()
}

fn encode_source_cue(
    project: &Project,
    cue: &Cue,
    out: &mut impl Write,
    preview: bool,
    warnings: &mut Vec<&'static str>,
    editor_styles: &[String; 2],
) -> Result<()> {
    let Some(event) = &cue.ass_event else {
        let mut generated = Vec::new();
        encode_cue(
            project,
            cue,
            &mut generated,
            Mode::ass(preview),
            warnings,
            ["Default", "Box"],
        )?;
        for line in String::from_utf8(generated)?.lines() {
            let mut fields = dialogue_fields(line, EVENT_FIELDS.len());
            fields[3].clone_from(&editor_styles[usize::from(cue.layout.border_style == 3)]);
            writeln!(out, "Dialogue: {}", fields.join(","))?;
        }
        return Ok(());
    };
    let base = &event.baseline;
    let body_unchanged = cue.text == base.text
        && cue.shape == base.shape
        && cue.layout.ass_overrides == base.layout.ass_overrides;
    let source_style = uses_source_style(cue);
    let automatic = automatic_placement(cue);
    let placement_changed = !drawing::is_drawing(cue) && automatic == has_position(base);
    let animated_path = !preview && cue.paths().any(|shape| shape.keys.len() > 1);
    if source_style
        && !animated_path
        && !placement_changed
        && body_unchanged
        && cue.start == base.start
        && cue.end == base.end
        && cue.render_layer() == base.render_layer()
        && cue.layout.actor == base.layout.actor
        && cue.layout.effect == base.layout.effect
    {
        writeln!(out, "{}", event.line)?;
        return Ok(());
    }

    let mut generated = Vec::new();
    if !source_style || animated_path || (!automatic && placement_changed) {
        encode_cue(
            project,
            cue,
            &mut generated,
            Mode::ass(preview),
            warnings,
            ["Default", "Box"],
        )?;
    }
    let generated = String::from_utf8(generated)?;
    let generated_lines: Vec<_> = generated.lines().collect();
    let changed = |property| event.track_changed(&cue.tracks, property);
    let field_changed = |field| event.field_changed(cue, field);
    let alignment_changed = field_changed(AssField::Alignment);
    let wrapping_changed = field_changed(AssField::Wrap);
    let position_changed = !automatic
        && (placement_changed
            || changed(Property::X)
            || changed(Property::Y)
            || ((alignment_changed || changed(Property::Width)) && !has_position(cue)));
    let origin_changed = changed(Property::OriginX) || changed(Property::OriginY);
    let clip_changed =
        field_changed(AssField::InverseClip) || Property::CLIP.iter().any(|&p| changed(p));
    let uses_editor_style = field_changed(AssField::BorderStyle);
    let source = event.format.iter().zip(&event.values);
    for line in generated_lines
        .iter()
        .copied()
        .map(Some)
        .chain(generated_lines.is_empty().then_some(None))
    {
        let generated = line.map(|line| dialogue_fields(line, EVENT_FIELDS.len()));
        let generated_field = |field: &str| {
            let columns = generated.as_ref()?;
            let index = EVENT_FIELDS.iter().position(|&name| name == field)?;
            columns.get(index).map(String::as_str)
        };
        let body = if source_style && body_unchanged && !animated_path && !placement_changed {
            None
        } else {
            let native = generated_field("Text")
                .and_then(|text| text.strip_prefix('{')?.split_once('}'))
                .map_or("", |(tags, _)| tags);
            let extra: String = tags_iter(native)
                .filter(|&(tag, value)| {
                    uses_editor_style
                        || match tag {
                            "an" => alignment_changed,
                            "q" => wrapping_changed,
                            "pos" => position_changed,
                            "org" => origin_changed,
                            "clip" | "iclip" => clip_changed,
                            "fn" => field_changed(AssField::Font),
                            "b" => field_changed(AssField::Bold),
                            "i" => field_changed(AssField::Italic),
                            "u" => field_changed(AssField::Underline),
                            "s" => field_changed(AssField::Strike),
                            "1a" | "2a" | "3a" | "4a" => {
                                changed(Property::Opacity)
                                    || values(tag, value)
                                        .is_some_and(|pairs| pairs.iter().any(|(p, _)| changed(*p)))
                            }
                            _ => values(tag, value)
                                .is_some_and(|pairs| pairs.iter().any(|(p, _)| changed(*p))),
                        }
                })
                .map(|(tag, value)| format!("\\{tag}{value}"))
                .collect();
            let mut extra = extra;
            if !source_style && cue.font.is_empty() && field_changed(AssField::Font) {
                extra.push_str("\\fn");
            }
            Some(ass_text(
                project,
                cue,
                |tag| {
                    ((automatic || position_changed) && position_tag(tag))
                        || (alignment_changed && matches!(tag, "an" | "a"))
                        || (wrapping_changed && tag == "q")
                        || (origin_changed && tag == "org")
                        || (clip_changed && matches!(tag, "clip" | "iclip"))
                },
                &extra,
                generated_field("Start")
                    .and_then(crate::model::parse_time)
                    .filter(|_| generated_lines.len() > 1)
                    .map(|time| cue.local(time)),
                "",
            ))
        };
        let fields =
            source
                .clone()
                .map(|(name, original)| {
                    match name.as_str() {
                        "Layer" if cue.render_layer() != base.render_layer() => {
                            Some(cue.render_layer().to_string())
                        }
                        "Start"
                            if event.line.is_empty()
                                || generated_lines.len() > 1
                                || cue.start != base.start =>
                        {
                            Some(generated_field("Start").map_or_else(
                                || event_timecode(cue.start, preview, true),
                                str::to_owned,
                            ))
                        }
                        "End"
                            if event.line.is_empty()
                                || generated_lines.len() > 1
                                || cue.end != base.end =>
                        {
                            Some(generated_field("End").map_or_else(
                                || event_timecode(cue.end, preview, false),
                                str::to_owned,
                            ))
                        }
                        "Name" if cue.layout.actor != base.layout.actor => {
                            Some(cue.layout.actor.replace([',', '\n', '\r'], ""))
                        }
                        "Effect" if cue.layout.effect != base.layout.effect => {
                            Some(cue.layout.effect.replace([',', '\n', '\r'], ""))
                        }
                        "Style" if uses_editor_style => {
                            Some(editor_styles[usize::from(cue.layout.border_style == 3)].clone())
                        }
                        "MarginL" | "MarginR" if changed(Property::Width) => {
                            generated_field(name).map(str::to_owned)
                        }
                        "Text" => body.clone(),
                        _ => None,
                    }
                    .unwrap_or_else(|| original.clone())
                })
                .collect::<Vec<_>>();
        writeln!(out, "Dialogue: {}", fields.join(","))?;
    }
    Ok(())
}

fn event_centiseconds(time: f64, preview: bool, start: bool) -> f64 {
    let centiseconds = time * 100.0;
    if !preview {
        centiseconds.round()
    } else if start {
        (centiseconds + 1e-7).floor()
    } else {
        (centiseconds - 1e-7).ceil()
    }
}

fn event_timecode(time: f64, preview: bool, start: bool) -> String {
    timecode(event_centiseconds(time, preview, start) / 100.0, '.', 2)
}

/// Return the source presentation time and the next distinct ASS timestamp.
fn sample_interval(project: &Project, at: u64, end: u64) -> (f64, u64) {
    let starts = project.frames.starts();
    let seconds = at as f64 / 100.;
    if !starts.is_empty() {
        let cs = |t: f64| (t * 100.).round() as u64;
        let next = starts.partition_point(|&t| cs(t) <= at);
        let sample = next
            .checked_sub(1)
            .map(|i| starts[i])
            .filter(|&t| cs(t) == at)
            .unwrap_or(seconds);
        if let Some(&next) = starts.get(next) {
            return (sample, cs(next).min(end));
        }
        let boundary = cs(project.frame_time(starts.len() as u64));
        if boundary > at {
            return (sample, boundary.min(end));
        }
    }
    let fps = project.fps.min(100.);
    let frame = (seconds * fps).round() + 1.;
    (
        seconds,
        ((frame / fps * 100.).round() as u64).clamp(at + 1, end),
    )
}

pub(super) fn sampling_reason(cue: &Cue) -> String {
    let mut reasons = Vec::new();
    if cue.paths().any(|path| path.keys.len() > 1) {
        reasons.push("animated vector geometry".to_owned());
    }
    for (&property, track) in &cue.tracks {
        if track.keys.len() < 2 {
            continue;
        }
        let why = if track.has_channels() {
            "independent channel timing"
        } else if property == Property::Feather {
            "animated feather"
        } else if track.keys.iter().any(|k| k.curve.hold) {
            "hold interpolation"
        } else if !animation::inline_supported(track) {
            "custom interpolation"
        } else if matches!(property, Property::X | Property::Y) {
            "motion interval"
        } else {
            "combined transform"
        };
        reasons.push(format!("{} ({why})", property.label()));
    }
    for change in cue.layout.formatting.iter().flat_map(|b| &b.changes) {
        if let Change::Animated { property, track } = change
            && !animation::inline_supported(track)
        {
            reasons.push(format!(
                "inline {} (custom interpolation)",
                property.label()
            ));
        }
    }
    if reasons.is_empty() {
        String::new()
    } else {
        format!(" · {}", reasons.join(", "))
    }
}

fn encode_cue(
    project: &Project,
    cue: &Cue,
    out: &mut impl Write,
    mode: Mode,
    warnings: &mut Vec<&'static str>,
    fallback_styles: [&str; 2],
) -> Result<()> {
    let preview = mode == Mode::Preview;
    let ssa = mode == Mode::Ssa;
    let simplified = (!preview).then(|| animation::simplified(cue)).flatten();
    let cue = simplified.as_ref().unwrap_or(cue);
    let animated_path = cue.paths().any(|shape| !shape.keys.is_empty());
    let animated = cue.layout.formatting.iter().flat_map(|block| &block.changes)
        .any(|change| matches!(change,Change::Animated{track,..} if !animation::inline_supported(track))) || cue.paths().any(|shape| shape.keys.len() > 1)
        || cue.tracks.iter().any(|(property, track)| {
            track.keys.len() > 1
                && cue
                    .ass_event
                    .as_ref()
                    .is_none_or(|event| !event.uses_native_track(*property, track))
        });
    let animation = animated.then(|| animation::compile(project, cue)).flatten();
    let dynamic = !preview && animated && animation.is_none();
    if dynamic && let Some(times) = animation::linear_segments(cue) {
        let mut segment = cue.clone();
        for pair in times.windows(2) {
            animation::rebase_segment(&mut segment, cue, pair[0], pair[1]);
            encode_cue(project, &segment, out, mode, warnings, fallback_styles)?;
        }
        return Ok(());
    }
    let animation = animation.unwrap_or_default();
    // The preview snapshot has already filtered exact cue times.
    let start = event_centiseconds(cue.start, preview, true) as u64;
    let end = (event_centiseconds(cue.end, preview, false) as u64).max(start.saturating_add(1));
    let changes = || {
        cue.layout
            .formatting
            .iter()
            .flat_map(|block| &block.changes)
    };
    let has_origin_override = changes().any(|change| matches!(change, Change::Origin(_)));
    let has_clip_override =
        changes().any(|change| matches!(change, Change::RectangleClip { .. } | Change::Mask(_)));
    let has_alignment_override = changes().any(|change| matches!(change, Change::Alignment(_)));
    let linked = cue.style.as_deref().and_then(|name| {
        project
            .styles
            .get(name)
            .filter(|s| {
                s.border_style == cue.layout.border_style && !name.contains([',', '\n', '\r'])
            })
            .map(|s| (name, s))
    });
    let style = linked.map_or(
        fallback_styles[usize::from(cue.layout.border_style == 3)],
        |(name, _)| name,
    );
    let compound = mask::compound(cue);
    let feathered = cue.feathered();
    let fixed_layers = (compound
        && cue
            .tracks
            .get(&Property::Feather)
            .is_none_or(|t| t.keys.len() <= 1)
        && cue.masks().all(|mask| mask.keys.len() <= 1))
    .then(|| mask::layers(cue, 0.));
    let inherited = linked
        .filter(|_| !feathered && !ssa)
        .map(|(_, s)| s)
        .filter(|s| !cue.layout.inverse_clip && s.matches_appearance(cue));
    let automatic = automatic_placement(cue);
    let omit = |tag: &str| automatic && position_tag(tag);
    let restores_cue_style = changes().any(|change| {
        matches!(
            change,
            Change::ResetStyle(None) | Change::Inherit(crate::model::document::Attribute::Style)
        )
    });
    let timed = dynamic
        && changes()
            .any(|change| matches!(change, Change::Animated { .. } | Change::Highlight { .. }));
    let static_text = (!animated_path && !restores_cue_style && !timed)
        .then(|| ass_text(project, cue, omit, "", None, ""));
    if cue.text.contains(['{', '}'])
        || ["\\N", "\\n", "\\h"]
            .iter()
            .any(|tag| cue.text.contains(tag))
    {
        note(
            warnings,
            "Some literal characters may be rendered differently by ASS",
        );
    }
    let mut at = start;
    let mut pending: Option<(u64, Vec<String>)> = None;
    let mut write_events = |from: u64, to: u64, bodies: &[String]| {
        let from = timecode(from as f64 / 100.0, '.', 2);
        let to = timecode(to as f64 / 100.0, '.', 2);
        bodies.iter().try_for_each(|body| {
            if ssa {
                writeln!(out, "Dialogue: Marked=0,{from},{to},{body}")
            } else {
                writeln!(out, "Dialogue: {},{from},{to},{body}", cue.render_layer())
            }
        })
    };
    if dynamic {
        note(
            warnings,
            if project.frames.starts().is_empty() {
                "ASS animation was sampled at the project frame rate"
            } else {
                "ASS animation was sampled at video presentation times"
            },
        );
        ensure!(
            end - start <= 8_640_000,
            "Animated ASS cue exceeds 24 hours"
        );
    }
    while at < end {
        let (sample, next) = if dynamic {
            sample_interval(project, at, end)
        } else {
            (at as f64 / 100., end)
        };
        let sample = sample.max(cue.start).min(cue.end);
        let value = |property| cue.sample(property, sample);
        let mut colors = String::new();
        use std::fmt::Write as _;
        for (channel, opacity, index) in [
            (Property::FillColor, Property::FillOpacity, 1),
            (Property::SecondaryColor, Property::SecondaryOpacity, 2),
            (Property::StrokeColor, Property::StrokeOpacity, 3),
            (Property::ShadowColor, Property::ShadowOpacity, 4),
        ] {
            let [r, g, b] = cue.color(channel, sample);
            let opacity_base = if animation.fade {
                1.0
            } else {
                value(Property::Opacity)
            };
            let alpha = alpha_byte(opacity_base * value(opacity));
            write!(
                colors,
                "\\{index}c&H{b:02X}{g:02X}{r:02X}&\\{index}a&H{alpha:02X}&"
            )?;
        }
        let mut effects = String::new();
        for (tag, property, factor) in [
            ("fscx", Property::ScaleX, 100.0),
            ("fscy", Property::ScaleY, 100.0),
            ("fsp", Property::Spacing, 1.0),
            ("frx", Property::RotationX, 1.0),
            ("fry", Property::RotationY, 1.0),
            ("frz", Property::RotationZ, 1.0),
            ("fax", Property::ShearX, 1.0),
            ("fay", Property::ShearY, 1.0),
            ("xshad", Property::ShadowX, 1.0),
            ("yshad", Property::ShadowY, 1.0),
            ("blur", Property::Blur, 1.0),
            ("be", Property::EdgeBlur, 1.0),
            ("xbord", Property::OutlineX, 1.0),
            ("ybord", Property::OutlineY, 1.0),
        ] {
            if cue.tracks.contains_key(&property) {
                write!(effects, "\\{tag}{:.3}", value(property) * factor)?;
            }
        }
        if !has_origin_override
            && (cue.tracks.contains_key(&Property::OriginX)
                || cue.tracks.contains_key(&Property::OriginY))
        {
            let x = value(Property::OriginX) * f64::from(project.width);
            let y = value(Property::OriginY) * f64::from(project.height);
            write!(effects, "\\org({x:.6},{y:.6})")?;
        }
        if !has_clip_override
            && drawing::clip_inverse(cue).is_none()
            && (Property::CLIP
                .iter()
                .any(|property| cue.tracks.contains_key(property))
                || cue.layout.inverse_clip)
        {
            let [l, t, r, b] = [
                Property::ClipLeft,
                Property::ClipTop,
                Property::ClipRight,
                Property::ClipBottom,
            ]
            .map(value);
            let tag = if cue.layout.inverse_clip {
                "iclip"
            } else {
                "clip"
            };
            let width = f64::from(project.width);
            let height = f64::from(project.height);
            write!(
                effects,
                "\\{tag}({:.0},{:.0},{:.0},{:.0})",
                l * width,
                t * height,
                r * width,
                b * height
            )?;
        }
        let canvas = f64::from(project.width);
        let margin = ((1.0 - value(Property::Width)) * canvas * 0.5).round();
        let [left, right, vertical] =
            cue.layout
                .margins
                .map_or([margin, margin, 0.0], |[left, right, vertical]| {
                    if ((canvas - left - right) / canvas - value(Property::Width)).abs()
                        <= 0.5 / canvas
                    {
                        [left, right, vertical]
                    } else {
                        [margin, margin, vertical]
                    }
                });
        let x = value(Property::X) * f64::from(project.width);
        let y = value(Property::Y) * f64::from(project.height);
        let position = if let Some(movement) = &animation.position {
            movement.clone()
        } else if automatic {
            String::new()
        } else {
            format!("\\pos({x:.6},{y:.6})")
        };
        let size = value(Property::Size);
        let border = value(Property::Outline);
        let font = cue.font.replace(['\n', '\r', '\\', '{', '}'], "");
        let font = if font.is_empty() {
            String::new()
        } else {
            format!("\\fn{font}")
        };
        let actor = cue.layout.actor.replace([',', '\n', '\r'], "");
        let effect = cue.layout.effect.replace([',', '\n', '\r'], "");
        let alignment = if has_alignment_override
            || linked.is_some_and(|(_, s)| s.alignment == cue.layout.alignment)
        {
            String::new()
        } else if ssa {
            format!("\\a{}", ssa::alignment(cue.layout.alignment))
        } else {
            format!("\\an{}", cue.layout.alignment)
        };
        let wrap = if cue.layout.wrap_from_project {
            String::new()
        } else {
            format!("\\q{}", cue.layout.wrap)
        };
        let appearance = if let Some(base) = inherited {
            let mut tags = String::new();
            write_style_effects(&mut tags, base);
            tags
        } else {
            format!(
                "{font}\\b{}\\i{}\\u{}\\s{}\\fs{size:.2}\\bord{border:.2}{effects}{colors}",
                u8::from(cue.bold),
                u8::from(cue.italic),
                u8::from(cue.underline),
                u8::from(cue.strike)
            )
        };
        let text = static_text.as_deref().map_or_else(
            || {
                std::borrow::Cow::Owned(ass_text(
                    project,
                    cue,
                    omit,
                    "",
                    dynamic.then(|| cue.local(sample)),
                    &appearance,
                ))
            },
            std::borrow::Cow::Borrowed,
        );
        let tags = format!("{alignment}{position}{wrap}{appearance}{}", animation.tags);
        let mut body = format!("{style},{actor},{left:.0},{right:.0},{vertical:.0},{effect},");
        let prefix = body.len();
        if !tags.is_empty() {
            write!(body, "{{{tags}}}")?;
        }
        body.push_str(&text);
        let bodies = if compound {
            let sampled;
            let layers = if let Some(layers) = &fixed_layers {
                layers
            } else {
                sampled = mask::layers(cue, cue.local(sample));
                &sampled
            };
            let (header, content) = body.split_at(prefix);
            layers
                .iter()
                .map(|layer| layer.apply(header, content))
                .collect()
        } else {
            vec![body]
        };
        if pending
            .as_ref()
            .is_none_or(|(_, previous)| *previous != bodies)
            && let Some((from, previous)) = pending.replace((at, bodies))
        {
            write_events(from, at, &previous)?;
        }
        at = next;
    }
    if let Some((from, bodies)) = pending {
        write_events(from, end, &bodies)?;
    }
    Ok(())
}

fn ass_text(
    project: &Project,
    cue: &Cue,
    omit: impl Fn(&str) -> bool,
    after_leading: &str,
    sample: Option<f64>,
    appearance: &str,
) -> String {
    let spacing = source_spacing(cue);
    ass_body(
        project,
        cue,
        omit,
        after_leading,
        sample,
        appearance,
        |index| spacing.get(&index).copied(),
    )
}

fn ass_body(
    project: &Project,
    cue: &Cue,
    omit: impl Fn(&str) -> bool,
    after_leading: &str,
    sample: Option<f64>,
    appearance: &str,
    spacing: impl Fn(usize) -> Option<&'static str>,
) -> String {
    let mut output = String::new();
    let mut tags = cue.layout.ass_overrides.iter().peekable();
    let mut formatting = cue.layout.formatting.iter().peekable();
    let push_tags = |output: &mut String, code: &str| {
        if !code.is_empty() {
            output.push('{');
            output.push_str(&code.replace(['{', '}', '\n', '\r'], ""));
            output.push('}');
        }
    };
    let code = |tag: &AssOverride| {
        if let Some(mask) = &tag.mask {
            return drawing::mask_code(mask);
        }
        if tags_iter(&tag.code).any(|(name, _)| omit(name)) {
            tags_iter(&tag.code)
                .filter(|(name, _)| !omit(name))
                .map(|(name, value)| format!("\\{name}{value}"))
                .collect::<String>()
        } else {
            tag.code.clone()
        }
    };
    let rotated = [
        Property::RotationX,
        Property::RotationY,
        Property::RotationZ,
    ]
    .into_iter()
    .any(|property| {
        cue.tracks
            .get(&property)
            .is_some_and(|track| !track.keys.is_empty() || track.value != Value::Scalar(0.0))
    });
    let compound = mask::compound(cue);
    let mut karaoke_cursor = 0_i64;
    let elapsed = (sample.unwrap_or_default() * 100.0).round() as i64;
    let mut current_style = None;
    let mut native = |output: &mut String, block: &crate::model::formatting::FormatChange| {
        let mut code = String::new();
        for change in &block.changes {
            let base;
            let change = if let Change::Inherit(attr) = change {
                base = attr.inherited(cue, current_style);
                &base
            } else {
                change
            };
            if let Change::Graphic(shape) = change {
                push_tags(output, &code);
                code.clear();
                output.push_str(&drawing::shape_text_at(
                    shape,
                    sample.unwrap_or_default(),
                    rotated,
                ));
                output.push_str(r"{\p0}");
            } else {
                if let Change::Mask(mask) = change {
                    if !compound {
                        code.push_str(&drawing::clip_code(
                            &mask.path_at(sample.unwrap_or_default()),
                            cue.layout.inverse_clip != mask.inverse,
                        ));
                    }
                    continue;
                }
                if let Change::Highlight { start, end, .. } = change {
                    use std::fmt::Write as _;
                    let at = ((*start * 100.0).round() as i64).saturating_sub(elapsed);
                    if at != karaoke_cursor {
                        let _ = write!(code, r"\kt{at}");
                    }
                    karaoke_cursor = ((*end * 100.0).round() as i64).saturating_sub(elapsed);
                }
                let sampled = sample.and_then(|local| change.sample_inline(local));
                markup::write(sampled.as_ref().unwrap_or(change), &mut code);
                if let Change::ResetStyle(name) = change {
                    current_style = name.as_ref().and_then(|n| project.styles.get(n));
                    if name.is_none() {
                        code.push_str(appearance);
                    } else if project.ass.is_none()
                        && let Some(style) = current_style
                    {
                        write_style_effects(&mut code, style);
                        if compound && cue.feathered() {
                            use Property::*;
                            let opacity = |p: Property| {
                                style.value(p).unwrap_or_else(|| p.default_value()).scalar()
                            };
                            for property in
                                [FillOpacity, SecondaryOpacity, StrokeOpacity, ShadowOpacity]
                            {
                                let value = Value::Scalar(opacity(property) * opacity(Opacity));
                                markup::write(&Change::Property { property, value }, &mut code);
                            }
                        }
                    }
                }
            }
        }
        push_tags(output, &code);
    };
    while let Some(tag) = tags.next_if(|tag| tag.character == 0) {
        push_tags(&mut output, &code(tag));
    }
    push_tags(&mut output, after_leading);
    for block in std::iter::from_fn(|| formatting.next_if(|block| block.character == 0)) {
        native(&mut output, block);
    }
    if let Some(shape) = &cue.shape {
        output.push_str(&drawing::shape_text_at(
            shape,
            sample.unwrap_or_default(),
            rotated,
        ));
    }
    for (index, character) in cue.text.chars().enumerate() {
        for block in std::iter::from_fn(|| formatting.next_if(|block| block.character <= index)) {
            native(&mut output, block);
        }
        while let Some(tag) = tags.next_if(|tag| tag.character <= index) {
            push_tags(&mut output, &code(tag));
        }
        if let Some(escape) = spacing(index) {
            output.push_str(escape);
            continue;
        }
        match character {
            '{' => output.push('｛'),
            '}' => output.push('｝'),
            '\n' if cue.layout.soft_breaks.contains(&index) => output.push_str("\\n"),
            '\n' => output.push_str("\\N"),
            '\u{a0}' => output.push_str("\\h"),
            _ => output.push(character),
        }
    }
    for tag in tags {
        push_tags(&mut output, &code(tag));
    }
    for block in formatting {
        native(&mut output, block);
    }
    output
}

fn write_style_effects(out: &mut String, style: &crate::model::track_tools::CueStyle) {
    use Property::*;
    // ASS style rows use one value for both border axes and one for both shadows.
    for (property, base) in [
        (OutlineX, Outline),
        (OutlineY, Outline),
        (ShadowY, ShadowX),
        (Blur, Blur),
        (EdgeBlur, EdgeBlur),
    ] {
        let fallback = if property == base {
            base.default_value()
        } else {
            style.value(base).unwrap_or_else(|| base.default_value())
        };
        if let Some(value) = style.value(property).filter(|&value| value != fallback) {
            markup::write(&Change::Property { property, value }, out);
        }
    }
}

pub(super) fn source_spacing(cue: &Cue) -> HashMap<usize, &'static str> {
    let mut spacing = HashMap::new();
    let Some(event) = &cue.ass_event else {
        return spacing;
    };
    let Some(original) = event
        .format
        .iter()
        .position(|name| name == "Text")
        .and_then(|index| event.values.get(index))
    else {
        return spacing;
    };
    let old_text = &event.baseline.text;
    let prefix = old_text
        .chars()
        .zip(cue.text.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let old_size = old_text.chars().count();
    let new_size = cue.text.chars().count();
    let suffix = old_text
        .chars()
        .rev()
        .zip(cue.text.chars().rev())
        .take(old_size.min(new_size) - prefix)
        .take_while(|(a, b)| a == b)
        .count();
    let mut index = 0;
    let mut rest = original.as_str();
    while let Some(character) = rest.chars().next() {
        if character == '{'
            && let Some((_, after)) = rest.split_once('}')
        {
            rest = after;
            continue;
        }
        if let Some(escape) = ["\\n", "\\N", "\\h"]
            .into_iter()
            .find(|code| rest.starts_with(code))
        {
            if index < prefix {
                spacing.insert(index, escape);
            } else if index >= old_size - suffix && index < old_size {
                spacing.insert(new_size - (old_size - index), escape);
            }
            rest = &rest[escape.len()..];
        } else {
            rest = &rest[character.len_utf8()..];
        }
        index += 1;
    }
    spacing
}

#[cfg(test)]
mod tests {
    #[test]
    fn vfr_sampling_uses_actual_times_and_advances_through_collisions() {
        let mut p = crate::model::Project::default();
        p.apply_frame_grid(crate::model::FrameGrid::new(
            vec![0., 0.021, 0.023, 0.1151],
            0.2,
            24.,
        ));
        assert_eq!(super::sample_interval(&p, 0, 20), (0., 2));
        assert_eq!(super::sample_interval(&p, 2, 20), (0.023, 12));
        assert_eq!(super::sample_interval(&p, 12, 20), (0.1151, 20));
    }

    use super::*;
    use crate::model::formatting::FormatChange;

    #[test]
    fn inline_graphic_keys_are_sampled_in_preview_and_ass() -> Result<()> {
        use crate::model::vector::{Kind, Shape};
        let mut project = Project {
            fps: 2.0,
            ..Project::default()
        };
        project.add(1.0, 3.0, "AB");
        let mut shape = Shape::primitive(Kind::Rectangle, 60.0, 30.0);
        let mut wider = shape.path.clone();
        wider.map_points(|[x, y]| [x * 2.0, y]);
        shape.add_key(0.);
        shape.edit_path(2.0, wider);
        project.cues[0].layout.formatting.push(FormatChange {
            character: 1,
            changes: vec![Change::Graphic(shape)],
        });
        assert!(crate::libass::cue_changes_over_time(&project.cues[0]));
        let snapshot = crate::libass::snapshot(&project, 2.0);
        let shape = snapshot.cues[0].paths().next().unwrap();
        assert_eq!(shape.dimension(0, 0.0), 90.0);
        let mut output = Vec::new();
        encode(&project, &mut output, false)?;
        let lines: Vec<_> = std::str::from_utf8(&output)?
            .lines()
            .filter(|line| line.starts_with("Dialogue:"))
            .collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[2].contains("90 30"), "{}", lines[2]);
        Ok(())
    }

    #[test]
    fn inline_overrides_return_to_the_named_style() -> Result<()> {
        use crate::model::{inline, track_tools::CueStyle};
        let mut project = Project::default();
        project.add(0., 2., "abcd");
        let mut title = Cue::new(0, 0., 1., "");
        title.track_mut(Property::Size).value = Value::Scalar(88.);
        project
            .styles
            .insert("Title".into(), CueStyle::from_cue(&title, 0.));
        let cue = &mut project.cues[0];
        inline::apply(cue, 1..4, Change::ResetStyle(Some("Title".into())));
        inline::set_value(cue, 1..2, Property::Size, Value::Scalar(60.), 0.);
        let mut native = vec![];
        crate::formats::ether::write(&project, &mut native)?;
        let project = crate::formats::ether::read(&native)?;
        let mut bytes = vec![];
        encode(&project, &mut bytes, false)?;
        let text = std::str::from_utf8(&bytes)?;
        assert!(text.contains(r"b{\fs88}cd"), "{text}");
        Ok(())
    }

    #[test]
    fn linked_styles_only_need_local_overrides_in_ass() -> Result<()> {
        let mut project = Project::default();
        let id = project.add(0., 2., "Hello");
        let cue = &mut project.cues[0];
        cue.font = "Serif".into();
        cue.layout.automatic_placement = Some(true);
        assert!(project.save_style(id, "Heading", 0.));
        let mut bytes = vec![];
        encode(&project, &mut bytes, false)?;
        let text = std::str::from_utf8(&bytes)?;
        let line = text
            .lines()
            .find(|line| line.starts_with("Dialogue:"))
            .unwrap();
        assert!(
            line.contains(",Heading,") && line.ends_with(",,Hello"),
            "{line}"
        );
        Ok(())
    }

    #[test]
    fn animated_masks_round_trip_and_hold_until_the_next_key() -> Result<()> {
        use crate::model::vector::{Geometry, Mask};
        let mut project = Project {
            fps: 4.0,
            ..Default::default()
        };
        project.add(0.0, 2.0, "Text");
        let path = Geometry::polygon(&[[0., 0.], [20., 0.], [20., 20.]]);
        let mut mask = Mask::new(path.into(), true);
        mask.add_key(0.);
        mask.resize(0, 60., 1.0);
        project.cues[0].layout.formatting.push(FormatChange {
            character: 0,
            changes: vec![Change::Mask(mask)],
        });
        let mut project: Project = serde_json::from_str(&serde_json::to_string(&project)?)?;
        let path = project.cues[0].paths_mut().next().unwrap();
        assert_eq!(path.dimension(0, 0.5), 40.);
        std::sync::Arc::make_mut(&mut path.keys)[0].curve.hold = true;
        assert_eq!(path.dimension(0, 0.999), 20.);
        assert_eq!(path.dimension(0, 1.), 60.);
        let mut output = Vec::new();
        encode(&project, &mut output, false)?;
        let lines: Vec<_> = std::str::from_utf8(&output)?
            .lines()
            .filter(|l| l.starts_with("Dialogue:"))
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains(r"\iclip(m 0 0 l 20 0 20 20)"));
        assert!(lines[1].contains(r"\iclip(m 0 0 l 60 0 60 20)"));
        Ok(())
    }

    #[test]
    fn native_reset_reapplies_the_current_cue_appearance() -> Result<()> {
        let mut project = Project::default();
        project.add(0.0, 2.0, "ABC");
        let cue = &mut project.cues[0];
        cue.font = "Serif".into();
        cue.set_value(Property::Size, 0.0, 37.0);
        cue.layout.formatting = vec![
            FormatChange {
                character: 1,
                changes: vec![Change::Font("Sans".into())],
            },
            FormatChange {
                character: 2,
                changes: vec![Change::ResetStyle(None)],
            },
        ];
        let mut reference = project.clone();
        reference.cues[0].layout.formatting[1].changes[0] = Change::Font("Serif".into());
        let Ok(mut renderer) = crate::libass::Renderer::new(&[]) else {
            return Ok(());
        };
        renderer.render(&project, 0.3, (640, 360))?;
        let actual = renderer.take_overlay().unwrap().bgra;
        renderer.render(&reference, 0.3, (640, 360))?;
        assert!(actual == renderer.overlay().unwrap().bgra);
        Ok(())
    }

    #[test]
    fn restores_imported_placement_without_warning_about_preserved_tags() {
        let source = r"[Script Info]
PlayResX: 640
PlayResY: 480
[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:00.00,0:00:02.00,Default,,20,30,40,,{\an7\move(50,60,110,120)\k20}Text
";
        let (mut project, warnings) = decode(source).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let cue = &mut project.cues[0];
        assert!(!cue.layout.ass_overrides.is_empty());
        let original = cue.tracks.clone();
        let original_alignment = cue.layout.alignment;
        cue.center_in_frame(0.0);
        assert_eq!(cue.sample(Property::X, 0.0), 0.5);
        let mut saved = Vec::new();
        super::super::ether::write(&project, &mut saved).unwrap();
        let mut reopened = super::super::ether::read(&saved).unwrap();
        let cue = &mut reopened.cues[0];
        cue.reset_placement();
        for property in [Property::X, Property::Y, Property::Width] {
            assert_eq!(cue.tracks.get(&property), original.get(&property));
        }
        assert_eq!(cue.layout.alignment, original_alignment);
        assert!(!cue.layout.formatting.is_empty());
    }

    #[test]
    fn layout_edits_move_rendered_ink_over_imported_alignment_tags() {
        let source = r"[Script Info]
PlayResX: 640
PlayResY: 480
[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:00.00,0:00:03.00,Default,,0,0,0,,{\a5\an3\pos(115,72)\fs38}Pivot
";
        let (mut project, _) = decode(source).unwrap();
        assert_eq!(project.cues[0].layout.alignment, 7);
        let Ok(mut renderer) = crate::libass::Renderer::new(&[]) else {
            return;
        };
        let bounds = |renderer: &mut crate::libass::Renderer, project: &Project| {
            renderer.render(project, 0.0, (640, 480)).unwrap();
            let overlay = renderer.overlay().unwrap();
            [
                overlay.x,
                overlay.y,
                overlay.x + overlay.width,
                overlay.y + overlay.height,
            ]
        };

        let original = bounds(&mut renderer, &project);
        project.cues[0].layout.alignment = 9;
        let aligned = bounds(&mut renderer, &project);
        // The visible glyphs and bitmap padding vary with the installed font and libass.
        let width = original[2] - original[0];
        assert!(
            aligned[2].abs_diff(115) <= width / 4 && aligned[0] + 25 < original[0],
            "{aligned:?} {original:?}"
        );

        project.cues[0].center_in_frame(0.0);
        let centered = bounds(&mut renderer, &project);
        assert!(
            ((centered[0] + centered[2]) / 2).abs_diff(320) <= width / 4,
            "{centered:?}"
        );
        assert!(
            ((centered[1] + centered[3]) / 2).abs_diff(240) <= 12,
            "{centered:?}"
        );

        project.cues[0].reset_placement();
        assert_eq!(bounds(&mut renderer, &project), original);
    }

    #[test]
    fn keeps_clip_origin_and_whole_colors_through_ass() {
        let (project, _) = decode("[Script Info]\nPlayResX: 1000\nPlayResY: 500\n[Events]\nDialogue: 1,0:00:01.00,0:00:03.00,Default,Actor,0,0,0,,{\\an5\\pos(500,250)\\org(200,400)\\iclip(200,100,800,400)\\2c&H123456&\\blur2.2}Hi").unwrap();
        let cue = &project.cues[0];
        assert!(cue.layout.inverse_clip);
        assert_eq!(cue.sample(Property::OriginY, 1.0), 0.8);
        assert_eq!(cue.sample(Property::ClipBottom, 1.0), 0.8);
        assert_eq!(cue.color(Property::SecondaryColor, 1.0), [0x56, 0x34, 0x12]);
        let mut output = Vec::new();
        encode(&project, &mut output, false).unwrap();
        let (restored, _) = decode(std::str::from_utf8(&output).unwrap()).unwrap();
        let cue = &restored.cues[0];
        assert!(cue.layout.inverse_clip);
        assert_eq!(cue.layout.actor, "Actor");
        assert_eq!(cue.sample(Property::Blur, 1.0), 2.2);
    }

    #[test]
    fn preserves_imported_motion_and_samples_native_edits() {
        let (mut project, warnings) = decode("[Script Info]\nPlayResX: 1000\nPlayResY: 500\n[Events]\nDialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,{\\an5\\move(200,250,800,250)\\c&HFF0000&}hi").unwrap();
        let cue = &project.cues[0];
        assert!(warnings.is_empty());
        assert!((cue.sample(Property::X, 2.0) - 0.5).abs() < 0.001);
        assert_eq!(cue.color(Property::FillColor, 2.0), [0, 0, 255]);
        project.fps = 10.0;
        let mut output = Vec::new();
        encode(&project, &mut output, false).unwrap();
        let (unchanged, _) = decode(std::str::from_utf8(&output).unwrap()).unwrap();
        assert_eq!(unchanged.cues.len(), 1);
        assert!(
            std::str::from_utf8(&output)
                .unwrap()
                .contains("\\move(200,250,800,250)")
        );
        project.cues[0].set_value(Property::X, 2.0, 0.6);
        output.clear();
        encode(&project, &mut output, false).unwrap();
        let (samples, _) = decode(std::str::from_utf8(&output).unwrap()).unwrap();
        assert_eq!(samples.cues.len(), 20);
        assert!((samples.cues[10].sample(Property::X, 2.0) - 0.6).abs() < 0.001);
    }

    #[test]
    fn path_keys_survive_project_save_and_export_imported_drawings() -> Result<()> {
        let source = r"[Script Info]
ScriptType: v4.00+
PlayResX: 640
PlayResY: 360
[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:04.00,Default,,0,0,0,,{\an7\pos(100,50)\p1}m 0 0 l 60 0 60 30 0 30
";
        let (mut project, _) = decode(source)?;
        let shape = project.cues[0].shape.as_mut().unwrap();
        let mut wider = shape.path.clone();
        wider.map_points(|[x, y]| [x * 2.0, y]);
        shape.add_key(0.);
        shape.edit_path(2.0, wider);
        assert_eq!(shape.keys.len(), 2);
        assert_eq!(shape.dimension(0, 1.0), 90.0);
        let mut binary = Vec::new();
        super::super::ether::write(&project, &mut binary)?;
        let reopened = super::super::ether::read(&binary)?;
        assert_eq!(reopened.cues[0].shape, project.cues[0].shape);

        let snapshot = crate::libass::snapshot(&reopened, 2.0);
        assert_eq!(
            snapshot.cues[0].shape.as_ref().unwrap().dimension(0, 0.0),
            90.0
        );

        let mut output = Vec::new();
        encode(&reopened, &mut output, false)?;
        let (exported, _) = decode(std::str::from_utf8(&output)?)?;
        assert!(exported.cues.len() > 2);
        let at = |time| {
            exported
                .cues
                .iter()
                .find(|cue| cue.contains(time))
                .and_then(|cue| cue.shape.as_ref())
                .unwrap()
                .dimension(0, 0.0)
        };
        assert_eq!(at(1.0), 60.0);
        assert!((at(2.0) - 90.0).abs() <= 2.0);
        assert_eq!(at(3.2), 120.0);
        Ok(())
    }

    #[test]
    fn placement_mode_survives_styling_and_keeps_manual_position_available() {
        let input = r"[Script Info]
PlayResX: 640
PlayResY: 360
[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,20,20,20,,{\pos(100,300)\i1}Manual
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,20,20,20,,Automatic";
        let (mut project, _) = decode(input).unwrap();
        assert!(!automatic_placement(&project.cues[0]));
        assert!(automatic_placement(&project.cues[1]));
        project.cues[0].layout.automatic_placement = Some(true);
        project.cues[1].set_value(Property::Width, 1.0, 0.5);
        let script = |project: &Project, preview| {
            let mut out = Vec::new();
            encode(project, &mut out, preview).unwrap();
            String::from_utf8(out).unwrap()
        };
        for preview in [true, false] {
            let output = script(&project, preview);
            assert!(!output.contains("\\pos("));
            assert!(output.contains("{\\i1}Manual"));
        }
        project.cues[0].layout.automatic_placement = Some(false);
        project.cues[1].layout.automatic_placement = Some(false);
        let output = script(&project, true);
        assert_eq!(output.matches("\\pos(").count(), 2);
        assert!(output.contains("\\pos(100,300)"));
    }
}
