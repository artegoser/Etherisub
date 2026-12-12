mod animation;
mod drawing;
mod fonts;
mod import;
mod markup;
mod mask;
mod ssa;

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};

use super::note;
use crate::model::{
    Cue, Project, Property, Track, Value,
    formatting::{Change, ColorMatrix, FontResource},
    timecode,
    track_tools::CueStyle,
};
use import::AssOverride;

pub(super) const EVENT_FIELDS: [&str; 10] = [
    "Layer", "Start", "End", "Style", "Name", "MarginL", "MarginR", "MarginV", "Effect", "Text",
];

fn alpha_byte(opacity: f64) -> u8 {
    ((1. - opacity) * 255.).round() as u8
}
fn opacity_from_alpha(alpha: u8) -> f64 {
    1. - f64::from(alpha) / 255.
}

pub(super) fn dialogue_lines(text: &str) -> Vec<&str> {
    let mut events = false;
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter(|line| {
            let line = line.trim();
            if line.starts_with('[') {
                events = line == "[Events]";
            }
            events && line.starts_with("Dialogue:")
        })
        .collect()
}

/// Direct copies retain raw event tags, comments, line endings and script sections.
pub(super) fn copy_used_styles(text: &str, project: &Project, out: &mut impl Write) -> Result<()> {
    let used = project.style_usage();
    let needs_default = project.cues.iter().any(|cue| cue.style.is_none());
    let mut in_styles = false;
    let mut name_column = None;
    for raw in text.split_inclusive('\n') {
        let line = raw.trim_start_matches('\u{feff}').trim();
        if line.starts_with('[') {
            in_styles = matches!(line, "[V4+ Styles]" | "[V4 Styles]" | "[V4++ Styles]");
            name_column = None;
        } else if in_styles && let Some(fields) = line.strip_prefix("Format:") {
            name_column = fields.split(',').position(|key| key.trim() == "Name");
        } else if in_styles
            && let Some(index) = name_column
            && let Some(row) = line.strip_prefix("Style:")
            && let Some(name) = row.split(',').nth(index).map(str::trim)
            && let Some((key, _)) = project.styles.get_key_value(name)
            && !used.contains_key(key)
            && !(needs_default && name == "Default")
        {
            continue;
        }
        out.write_all(raw.as_bytes())?;
    }
    Ok(())
}

pub fn decode(text: &str) -> Result<(Project, Vec<&'static str>)> {
    let mut project = Project::default();
    let mut warnings = Vec::new();
    let mut section = "";
    let mut style_fields = Vec::new();
    let mut event_fields = EVENT_FIELDS.to_vec();
    let mut styles = HashMap::new();
    let mut events = Vec::new();
    let render = Arc::make_mut(&mut project.rendering);
    render.scale_outline_and_shadow = Some(false);
    let mut reference = [None, None];
    let mut lines = text.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if line.starts_with('[') {
            section = line;
        }
        if section == "[Events]"
            && let Some(value) = line.strip_prefix("Dialogue:")
        {
            events.push((value.trim_start(), event_fields.clone()));
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match (section, key) {
            ("[Script Info]", "Title") => render.title = value.to_owned(),
            ("[Script Info]", "LayoutResX") => reference[0] = value.parse().ok(),
            ("[Script Info]", "LayoutResY") => reference[1] = value.parse().ok(),
            ("[Script Info]", "WrapStyle") => render.wrapping = value.parse().ok(),
            ("[Script Info]", "ScaledBorderAndShadow") => {
                render.scale_outline_and_shadow = Some(value.eq_ignore_ascii_case("yes"));
            }
            ("[Script Info]", "YCbCr Matrix") => render.color_matrix = import::color_matrix(value),
            ("[Fonts]", "fontname") => {
                let mut data = String::new();
                while let Some(next) = lines.next_if(|next| {
                    !next.is_empty()
                        && next.bytes().all(|b| (33..=96).contains(&b))
                        && !(next.starts_with('[') && next.ends_with(']'))
                        && !next.starts_with("fontname:")
                }) {
                    data.push_str(next);
                }
                let bytes = fonts::unpack_resource(&data);
                if !bytes.is_empty() {
                    Arc::make_mut(&mut render.fonts)
                        .push(FontResource::new(value.to_owned(), bytes));
                }
            }
            ("[Script Info]", "PlayResX") => project.width = value.parse()?,
            ("[Script Info]", "PlayResY") => project.height = value.parse()?,
            ("[V4+ Styles]" | "[V4 Styles]" | "[V4++ Styles]", "Format") => {
                style_fields = value.split(',').map(str::trim).collect()
            }
            ("[V4+ Styles]" | "[V4 Styles]" | "[V4++ Styles]", "Style") => {
                let row = style_row(&style_fields, value);
                if let Some(name) = row.get("Name") {
                    let mut reference = Cue::new(0, 0.0, 1.0, "");
                    apply_style(&mut reference, &row);
                    reference.layout.margins = Some(margins(&row, |_| None));
                    reference.layout.alignment = style_alignment(&row);
                    project
                        .styles
                        .insert((*name).to_owned(), CueStyle::from_cue(&reference, 0.0));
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
    if let [Some(width), Some(height)] = reference {
        render.reference_size = Some([width, height]);
    }
    let wrap = *render.wrapping.get_or_insert(0);
    for (event, event_fields) in events {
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
        let id = project.cues.len() as u64 + 1;
        project.cues.push(project.new_cue(id, start, end, ""));
        let cue = project.cues.last_mut().unwrap();
        let mut overrides = Vec::new();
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
        cue.layout.margins = Some([left, right, vertical]);
        cue.layout.wrap = wrap;
        cue.set_value(Property::Width, start, (width - left - right) / width);
        let alignment = style_alignment(style);
        let mut positioned = false;
        let mut fade = None;
        let mut character = 0;
        let mut remainder = row.get("Text").copied().unwrap_or("");
        while let Some((before, after)) = remainder.split_once('{') {
            append_text(cue, before, &mut character);
            let Some((tags, rest)) = after.split_once('}') else {
                append_text(cue, "{", &mut character);
                remainder = after;
                break;
            };
            remainder = rest;
            if !tags.is_empty() {
                overrides.push(AssOverride {
                    character,
                    code: tags.to_owned(),
                });
            }
            for (tag, value) in tags_iter(tags) {
                if character != 0 && !matches!(tag, "pos" | "move" | "fad" | "fade") {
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
                        if let Some(value) = override_color(value) {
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
        append_text(cue, remainder, &mut character);
        let alignment = overrides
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
        drawing::promote(cue, &mut overrides);
        if let Some(name) = row.get("Style").map(|name| name.trim())
            && project.styles.contains_key(name)
        {
            cue.style = Some(name.to_owned());
        }
        cue.layout.automatic_placement = Some(!positioned && cue.shape.is_none());
        if let Some(effect) = row
            .get("Effect")
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
        {
            import::convert_scroll(effect, cue, [width, height], &mut warnings);
        }
        import::formatting(
            cue,
            overrides,
            [width, height],
            &project.styles,
            &mut warnings,
        );
        cue.remember_placement();
    }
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
            .and_then(style_color)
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

fn append_text(cue: &mut Cue, text: &str, character: &mut usize) {
    let mut chars = text.chars().peekable();
    while let Some(mut ch) = chars.next() {
        if ch == '\\'
            && let Some(escape) = chars.next_if(|c| matches!(c, 'n' | 'N' | 'h'))
        {
            if escape == 'n' {
                cue.layout.soft_breaks.insert(*character);
            }
            ch = if escape == 'h' { '\u{a0}' } else { '\n' };
        }
        cue.text.push(ch);
        *character += 1;
    }
}

pub(super) fn number(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

fn style_color(code: &str) -> Option<u32> {
    let code = code.trim().trim_end_matches('&');
    if code.starts_with('&') {
        override_color(code)
    } else {
        code.parse::<i64>().ok().map(|value| value as u32)
    }
}

// ASS overrides are hexadecimal even when the optional &H and & are absent.
fn override_color(code: &str) -> Option<u32> {
    let hex = code.trim().trim_matches('&');
    let hex = hex.strip_prefix(['H', 'h']).unwrap_or(hex);
    u32::from_str_radix(hex, 16).ok()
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
            tag.strip_prefix(name).is_some_and(|value| {
                matches!(*name, "fn" | "r")
                    || !value.starts_with(|c: char| c.is_ascii_alphabetic())
                    || (matches!(
                        *name,
                        "alpha" | "1a" | "2a" | "3a" | "4a" | "c" | "1c" | "2c" | "3c" | "4c"
                    ) && override_color(value).is_some())
            })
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
            opacity_from_alpha(override_color(value)? as u8),
        ),
        "c" | "1c" | "2c" | "3c" | "4c" => {
            let property = match tag {
                "2c" => SecondaryColor,
                "3c" => StrokeColor,
                "4c" => ShadowColor,
                _ => FillColor,
            };
            return Some(vec![(
                property,
                Value::Rgb(components(override_color(value)?)),
            )]);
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
    Source,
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
    let mut warnings = Vec::new();
    if project.media.is_some() {
        note(
            &mut warnings,
            "The media reference is only stored in the project format",
        );
    }
    writeln!(
        out,
        "[Script Info]\nScriptType: v4.00{}\nPlayResX: {}\nPlayResY: {}",
        if ssa { "" } else { "+" },
        project.width,
        project.height,
    )?;
    write_render_settings(out, project, preview)?;
    let mut needed = [false; 2];
    let mut used = std::collections::BTreeSet::new();
    for cue in &project.cues {
        if let Some((name, _)) = linked_style(project, cue) {
            used.insert(name);
        } else {
            needed[fallback_index(cue)] = true;
        }
        used.extend(cue.inline_styles().map(String::as_str));
    }
    let include = |name: &str| mode == Mode::Source || used.contains(name);
    let styles = project.styles.iter().filter(|(name, _)| include(name));
    let fallback_styles = ["Default", "Box"].map(|name| {
        let available =
            |candidate: &str| !include(candidate) || !project.styles.contains_key(candidate);
        if available(name) {
            return name.to_owned();
        }
        (0..)
            .map(|index| format!("Etherisub {name} {index}"))
            .find(|candidate| available(candidate))
            .expect("finite style catalog")
    });
    let fallback_styles = fallback_styles.each_ref().map(String::as_str);
    let fallbacks = fallback_styles
        .into_iter()
        .zip([1, 3])
        .zip(needed)
        .filter_map(|(style, used)| used.then_some(style));
    if ssa {
        ssa::styles(out, styles, fallbacks)?;
    } else {
        write_editor_styles(out, fallbacks)?;
        for (name, style) in styles {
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
                || !cue.automatic_placement()
            {
                note(
                    &mut issues,
                    "Motion, positioning and drawings require an ASS-capable SSA renderer",
                );
            }
        }
        let sampling = record_cue(
            out,
            &mut report.as_deref_mut().map(|r| &mut r.groups),
            cue.id,
            |out| encode_cue(project, cue, out, mode, &mut issues, fallback_styles),
        )?;
        if let Some(sampling) = sampling
            && let Some(report) = &mut report
        {
            report.explain(cue.id, sampling.message, sampling.reason);
        }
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

fn record_cue<W: Write, T>(
    out: &mut W,
    groups: &mut Option<&mut Vec<(u64, usize)>>,
    id: u64,
    write: impl FnOnce(&mut EventWriter<'_, W>) -> Result<T>,
) -> Result<T> {
    let mut writer = EventWriter {
        out,
        count: groups.is_some().then_some(0),
    };
    let result = write(&mut writer)?;
    if let Some(groups) = groups {
        groups.push((id, writer.count.unwrap_or_default()));
    }
    Ok(result)
}

fn linked_style<'a>(project: &'a Project, cue: &'a Cue) -> Option<(&'a str, &'a CueStyle)> {
    let name = cue.style.as_deref()?;
    let style = project.styles.get(name)?;
    (style.border_style == cue.layout.border_style && !name.contains([',', '\n', '\r']))
        .then_some((name, style))
}

fn fallback_index(cue: &Cue) -> usize {
    usize::from(cue.layout.border_style == 3)
}

fn write_editor_styles<'a>(
    out: &mut impl Write,
    fallbacks: impl Iterator<Item = (&'a str, u8)>,
) -> Result<()> {
    writeln!(
        out,
        "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding"
    )?;
    for (name, border) in fallbacks {
        writeln!(
            out,
            "Style: {name}, sans-serif,54,&H00FFFFFF,&H00FFFFFF,&H00121212,&H00000000,0,0,0,0,100,100,0,0,{border},3,0,5,0,0,0,1"
        )?;
    }
    writeln!(out)?;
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

struct Sampling {
    message: &'static str,
    reason: String,
}

fn encode_cue(
    project: &Project,
    cue: &Cue,
    out: &mut impl Write,
    mode: Mode,
    warnings: &mut Vec<&'static str>,
    fallback_styles: [&str; 2],
) -> Result<Option<Sampling>> {
    let preview = mode == Mode::Preview;
    let ssa = mode == Mode::Ssa;
    let simplified = (!preview).then(|| animation::simplified(cue)).flatten();
    let cue = simplified.as_ref().unwrap_or(cue);
    let animated_path = cue.paths().any(|shape| !shape.keys.is_empty());
    let animated = cue.layout.formatting.iter().flat_map(|block| &block.changes)
        .any(|change| matches!(change,Change::Animated{track,..} if !animation::inline_supported(track))) || cue.paths().any(|shape| shape.keys.len() > 1)
        || cue.tracks.values().any(|track| track.keys.len() > 1);
    let mut sampling = None;
    let animation = if !animated {
        animation::Animation::default()
    } else {
        match animation::compile(project, cue) {
            Ok(animation) => animation,
            Err(_) if preview => animation::Animation::default(),
            Err(reason) => {
                if let Some(times) = animation::linear_segments(cue) {
                    let mut segment = cue.clone();
                    for pair in times.windows(2) {
                        animation::rebase_segment(&mut segment, cue, pair[0], pair[1]);
                        let result =
                            encode_cue(project, &segment, out, mode, warnings, fallback_styles)?;
                        sampling = sampling.or(result);
                    }
                    return Ok(sampling);
                }
                let message = if project.frames.starts().is_empty() {
                    "ASS animation was sampled at the project frame rate"
                } else {
                    "ASS animation was sampled at video presentation times"
                };
                note(warnings, message);
                sampling = Some(Sampling { message, reason });
                animation::Animation::default()
            }
        }
    };
    let dynamic = sampling.is_some();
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
    let linked = linked_style(project, cue);
    let style = linked.map_or(fallback_styles[fallback_index(cue)], |(name, _)| name);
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
    let automatic = cue.automatic_placement();
    let restores_cue_style = changes().any(|change| {
        matches!(
            change,
            Change::ResetStyle(None) | Change::Inherit(crate::model::document::Attribute::Style)
        )
    });
    let timed = dynamic
        && changes()
            .any(|change| matches!(change, Change::Animated { .. } | Change::Highlight { .. }));
    let static_text =
        (!animated_path && !restores_cue_style && !timed).then(|| ass_text(project, cue, None, ""));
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
            && cue.mask_inverse().is_none()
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
                    dynamic.then(|| cue.local(sample)),
                    &appearance,
                ))
            },
            std::borrow::Cow::Borrowed,
        );
        let tags = format!("{alignment}{position}{wrap}{appearance}{}", animation.tags);
        let mut body = format!("{style},{actor},{left:.0},{right:.0},{vertical:.0},,");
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
    Ok(sampling)
}

fn ass_text(project: &Project, cue: &Cue, sample: Option<f64>, appearance: &str) -> String {
    let mut output = String::new();
    let mut formatting = cue.layout.formatting.iter().peekable();
    let push_tags = |output: &mut String, code: &str| {
        if !code.is_empty() {
            output.push('{');
            output.push_str(&code.replace(['{', '}', '\n', '\r'], ""));
            output.push('}');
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
                    } else if let Some(style) = current_style {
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
        match character {
            '{' => output.push('｛'),
            '}' => output.push('｝'),
            '\n' if cue.layout.soft_breaks.contains(&index) => output.push_str("\\n"),
            '\n' => output.push_str("\\N"),
            '\u{a0}' => output.push_str("\\h"),
            _ => output.push(character),
        }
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
    fn ass_round_trips_only_export_referenced_styles_without_growing_the_catalog() -> Result<()> {
        let mut project = Project::default();
        let id = project.add(0., 2., "Sign");
        assert!(project.save_style(id, "Default", 0.));
        assert!(project.save_style(id, "Caption", 0.));
        assert!(
            crate::formats::ass_source(&project)?
                .text
                .contains("Style: Default,")
        );
        for _ in 0..3 {
            let mut bytes = vec![];
            encode(&project, &mut bytes, false)?;
            project = decode(std::str::from_utf8(&bytes)?)?.0;
            assert_eq!(project.styles.len(), 1);
            assert!(!project.styles.contains_key("Default"));
            assert_eq!(project.cues[0].style.as_deref(), Some("Caption"));
        }
        Ok(())
    }

    #[test]
    fn ass_only_adds_the_required_fallback_without_shadowing_a_named_style() -> Result<()> {
        for (border, name) in [(1, "Default"), (3, "Box")] {
            let mut project = Project::default();
            let id = project.add(0., 1., "Linked");
            assert!(project.save_style(id, name, 0.));
            project.add(1., 2., "Local");
            project.cues[1].layout.border_style = border;
            let mut bytes = vec![];
            encode(&project, &mut bytes, false)?;
            let restored = decode(std::str::from_utf8(&bytes)?)?.0;
            assert_eq!(restored.styles.len(), 2);
            assert_eq!(restored.cues[0].style.as_deref(), Some(name));
            let fallback = restored.cues[1].style.as_ref().unwrap();
            assert_ne!(fallback, name);
            assert_eq!(restored.styles[fallback].border_style, border);
        }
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
        assert!(!cue.layout.formatting.is_empty());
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
    fn drawing_keeps_its_track_style_and_local_paint() -> Result<()> {
        let input = r"[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour
Style: Paint,Arial,20,&HFFFFFF
[Events]
Dialogue: 0,0:00:01.00,0:00:03.00,Paint,,0,0,0,,{\p1\c&H0848E9&}m 0 0 l 20 0 20 20 0 20";
        let (project, _) = decode(input)?;
        assert_eq!(project.style_usage().values().copied().sum::<usize>(), 1);
        let mut output = Vec::new();
        encode(&project, &mut output, false)?;
        let (restored, _) = decode(std::str::from_utf8(&output)?)?;
        let cue = &restored.cues[0];
        assert!(cue.shape.is_some());
        assert_eq!(cue.style.as_deref(), Some("Paint"));
        assert_eq!(cue.color(Property::FillColor, 2.), [0xe9, 0x48, 0x08]);
        Ok(())
    }

    #[test]
    fn bare_override_colors_and_alpha_are_hex_even_with_decimal_style_colors() -> Result<()> {
        let input = r"[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour
Style: Title,Arial,40,255
[Events]
Dialogue: 0,0:00:01.00,0:00:03.00,Title,,0,0,0,,{\3a57\1aA1\2cFFA010\fnBrushType}Title";
        let (project, _) = decode(input)?;
        let cue = &project.cues[0];
        assert_eq!(cue.font, "BrushType");
        assert_eq!(cue.color(Property::FillColor, 2.), [255, 0, 0]);
        assert_eq!(cue.color(Property::SecondaryColor, 2.), [16, 160, 255]);
        assert_eq!(
            cue.sample(Property::StrokeOpacity, 2.),
            opacity_from_alpha(0x57)
        );
        assert_eq!(
            cue.sample(Property::FillOpacity, 2.),
            opacity_from_alpha(0xA1)
        );
        let mut output = Vec::new();
        encode(&project, &mut output, false)?;
        let output = std::str::from_utf8(&output)?;
        assert!(output.contains(r"\3a&H57&"));
        assert!(output.contains(r"\1a&HA1&"));
        Ok(())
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
    fn preserves_imported_motion_and_compiles_edited_segments() {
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
        assert_eq!(samples.cues.len(), 2);
        for time in [1.0, 1.5, 2.0, 2.5] {
            let cue = samples.cues.iter().find(|c| c.contains(time)).unwrap();
            assert!(
                (cue.sample(Property::X, time) - project.cues[0].sample(Property::X, time)).abs()
                    < 0.001
            );
        }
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
    fn scrolling_is_imported_as_editable_keys_and_a_clip() -> Result<()> {
        let (p, warnings) = decode(
            "[Script Info]\nPlayResY: 400\n[Events]\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,Scroll up;40;360;10,Hello",
        )?;
        let cue = &p.cues[0];
        assert!(!cue.automatic_placement());
        assert_eq!(cue.sample(Property::ClipTop, 0.), 0.1);
        assert_eq!(cue.sample(Property::ClipBottom, 0.), 0.9);
        assert_eq!(cue.sample(Property::Y, 1.), 0.65);
        assert!(warnings.iter().any(|w| w.contains("scrolling")));
        let mut out = Vec::new();
        encode(&p, &mut out, false)?;
        let text = String::from_utf8(out)?;
        assert!(!text.contains("Scroll up"));
        assert!(text.contains(r"\move("));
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
        assert!(!project.cues[0].automatic_placement());
        assert!(project.cues[1].automatic_placement());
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
            let (reopened, _) = decode(&output).unwrap();
            assert_eq!(reopened.cues[0].text, "Manual");
            assert!(reopened.cues[0].italic);
        }
        project.cues[0].layout.automatic_placement = Some(false);
        project.cues[1].layout.automatic_placement = Some(false);
        let output = script(&project, true);
        assert_eq!(output.matches("\\pos(").count(), 2);
        let (reopened, _) = decode(&output).unwrap();
        assert_eq!(
            reopened.cues[0].canvas_position(1., [640., 360.]),
            [100., 300.]
        );
    }
}
