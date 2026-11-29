use std::collections::HashMap;
use std::io::Write;

use anyhow::{Context, Result, ensure};

use super::note;
use crate::model::{AssOverride, Cue, Project, Property, Value, timecode};

pub fn decode(text: &str) -> Result<(Project, Vec<&'static str>)> {
    let mut project = Project::default();
    let mut warnings = Vec::new();
    let mut section = "";
    let mut style_fields = Vec::new();
    let mut event_fields = Vec::new();
    let mut styles = HashMap::new();
    let mut events = Vec::new();

    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
        }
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
                let row: HashMap<_, _> = style_fields
                    .iter()
                    .copied()
                    .zip(value.split(',').map(str::trim))
                    .collect();
                if let Some(name) = row.get("Name") {
                    styles.insert(*name, row);
                }
            }
            ("[Events]", "Format") => event_fields = value.split(',').map(str::trim).collect(),
            ("[Events]", "Dialogue") => events.push(value),
            _ => {}
        }
    }

    if event_fields.is_empty() {
        event_fields = vec![
            "Layer", "Start", "End", "Style", "Name", "MarginL", "MarginR", "MarginV", "Effect",
            "Text",
        ];
    }
    ensure!(
        project.width > 0 && project.height > 0,
        "Invalid ASS canvas size"
    );
    let width = f64::from(project.width);
    let height = f64::from(project.height);
    for event in events {
        let row: HashMap<_, _> = event_fields
            .iter()
            .copied()
            .zip(event.splitn(event_fields.len(), ','))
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
        let style_value = |key| style.and_then(|style| style.get(key)).copied();
        let margin = |key| {
            row.get(key)
                .and_then(|v| number(v))
                .filter(|v| *v != 0.0)
                .or_else(|| style_value(key).and_then(number))
                .unwrap_or(10.0)
        };
        cue.layer = row
            .get("Layer")
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        cue.font = style_value("Fontname").unwrap_or_default().to_owned();
        cue.bold = style_value("Bold")
            .and_then(number)
            .is_some_and(|v| v != 0.0);
        cue.italic = style_value("Italic")
            .and_then(number)
            .is_some_and(|v| v != 0.0);
        for (key, property) in [("Fontsize", Property::Size), ("Outline", Property::Outline)] {
            if let Some(value) = style_value(key).and_then(number) {
                cue.set_value(property, start, value, false);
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
        cue.layout.actor = row.get("Name").unwrap_or(&"").trim().to_owned();
        cue.layout.effect = row.get("Effect").unwrap_or(&"").trim().to_owned();
        for (name, property, factor) in [
            ("ScaleX", Property::ScaleX, 0.01),
            ("ScaleY", Property::ScaleY, 0.01),
            ("Spacing", Property::Spacing, 1.0),
            ("Angle", Property::RotationZ, 1.0),
            ("Shadow", Property::ShadowX, 1.0),
            ("Shadow", Property::ShadowY, 1.0),
        ] {
            if let Some(value) = style_value(name).and_then(number) {
                cue.set_value(property, start, value * factor, false);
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
                cue.set(channel, start, Value::Rgb(components(value)), false);
                cue.set_value(
                    opacity,
                    start,
                    1.0 - f64::from((value >> 24) as u8) / 255.0,
                    false,
                );
            }
        }
        cue.set_value(
            Property::Width,
            start,
            (width - margin("MarginL") - margin("MarginR")) / width,
            false,
        );
        let mut alignment = style_value("Alignment")
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(2);
        if style.is_some_and(|style| style.contains_key("TertiaryColour")) {
            alignment = match alignment {
                5..=7 => alignment + 2,
                9..=11 => alignment - 5,
                _ => alignment,
            };
        }
        let mut positioned = false;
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
            if !content.is_empty() && tags.contains('\\') {
                cue.layout.ass_overrides.push(AssOverride {
                    character,
                    code: tags.to_owned(),
                });
                continue;
            }
            for (tag, value) in tags_iter(tags) {
                match tag {
                    "an" => alignment = value.parse::<u8>().unwrap_or(alignment),
                    "pos" | "move" => {
                        let args: Vec<_> = arguments(value).filter_map(number).collect();
                        if args.len() >= 2 {
                            positioned = true;
                            cue.set_value(Property::X, start, args[0] / width, false);
                            cue.set_value(Property::Y, start, args[1] / height, false);
                        }
                        if tag == "move" && matches!(args.len(), 4 | 6) {
                            let (a, b) = if args.len() == 6 {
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
                            cue.set_value(Property::OriginX, start, x / width, false);
                            cue.set_value(Property::OriginY, start, y / height, false);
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
                                cue.set_value(property, start, value, false);
                            }
                        } else {
                            cue.layout.ass_overrides.push(AssOverride {
                                character,
                                code: format!("\\{tag}{value}"),
                            });
                        }
                    }
                    "t" => animate(cue, value, &mut warnings),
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
                    "fn" => cue.font = value.to_owned(),
                    "b" => cue.bold = value != "0",
                    "i" => cue.italic = value != "0",
                    "u" => cue.underline = value != "0",
                    "s" => cue.strike = value != "0",
                    "q" => cue.layout.wrap = value.parse::<u8>().unwrap_or(1).min(3),
                    "alpha" => {
                        if let Some(value) = color(value) {
                            cue.set_value(
                                Property::Opacity,
                                start,
                                1.0 - f64::from(value as u8) / 255.0,
                                false,
                            );
                            for property in [
                                Property::FillOpacity,
                                Property::SecondaryOpacity,
                                Property::StrokeOpacity,
                                Property::ShadowOpacity,
                            ] {
                                cue.set_value(property, start, 1.0, false);
                            }
                        }
                    }
                    _ => {
                        if let Some(properties) = values(tag, value) {
                            for (property, value) in properties {
                                cue.set(property, start, value, false);
                            }
                        } else {
                            cue.layout.ass_overrides.push(AssOverride {
                                character,
                                code: format!("\\{tag}{value}"),
                            });
                        }
                    }
                }
            }
        }
        content.push_str(remainder);
        cue.text = plain_text(&content);
        cue.layout.alignment = alignment.clamp(1, 9);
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
            cue.set_value(Property::X, start, x / width, false);
            cue.set_value(Property::Y, start, y / height, false);
        }
        cue.remember_placement();
    }
    Ok((project, warnings))
}

fn plain_text(text: &str) -> String {
    text.replace("\\N", "\n")
        .replace("\\n", "\n")
        .replace("\\h", "\u{a0}")
}

fn number(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

fn color(code: &str) -> Option<u32> {
    let code = code.trim().trim_end_matches('&');
    if let Some(hex) = code.strip_prefix("&H").or_else(|| code.strip_prefix("&h")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        code.parse::<i64>().ok().map(|value| value as u32)
    }
}

fn components(bgr: u32) -> [f64; 3] {
    [bgr as u8, (bgr >> 8) as u8, (bgr >> 16) as u8].map(f64::from)
}

fn arguments(value: &str) -> impl Iterator<Item = &str> {
    value
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .split(',')
        .map(str::trim)
}

fn tags_iter(mut text: &str) -> impl Iterator<Item = (&str, &str)> {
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
            "i", "c", "b", "u", "s",
        ]
        .into_iter()
        .find(|name| {
            tag.starts_with(name)
                && (matches!(*name, "fn")
                    || !tag[name.len()..].starts_with(|c: char| c.is_ascii_alphabetic()))
        })
        .unwrap_or(tag);
        Some((prefix, &tag[prefix.len()..]))
    })
}

fn values(tag: &str, value: &str) -> Option<Vec<(Property, Value)>> {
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
            1.0 - f64::from(color(value)? as u8) / 255.0,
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

fn animate(cue: &mut Cue, value: &str, warnings: &mut Vec<&'static str>) {
    let value = value
        .trim()
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(value);
    let Some(index) = value.find('\\') else {
        return;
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
    if start < 0.0 || end <= start {
        return;
    }
    for (tag, arg) in tags_iter(&value[index..]) {
        if let Some(properties) = values(tag, arg) {
            for (property, value) in properties {
                let from = cue.value(property, cue.start + start);
                let track = cue.track_mut(property);
                track.set_key(start, from);
                let pieces = if power > 0.0 && power != 1.0 { 12 } else { 1 };
                for i in 1..=pieces {
                    let progress = f64::from(i) / f64::from(pieces);
                    let weight = if pieces == 1 {
                        progress
                    } else {
                        progress.powf(power)
                    };
                    track.set_key(
                        start + (end - start) * progress,
                        from.interpolate(value, weight),
                    );
                }
            }
        } else {
            note(warnings, "Some ASS animation targets were omitted");
        }
    }
}

pub fn encode(project: &Project, out: &mut impl Write, preview: bool) -> Result<Vec<&'static str>> {
    writeln!(
        out,
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {}\nPlayResY: {}\nWrapStyle: 1\nScaledBorderAndShadow: yes\n",
        project.width, project.height
    )?;
    writeln!(
        out,
        "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding"
    )?;
    writeln!(
        out,
        "Style: Default, sans-serif,54,&H00FFFFFF,&H00FFFFFF,&H00121212,&H00000000,0,0,0,0,100,100,0,0,1,3,0,5,0,0,0,1"
    )?;
    writeln!(
        out,
        "Style: Box, sans-serif,54,&H00FFFFFF,&H00FFFFFF,&H00121212,&H00000000,0,0,0,0,100,100,0,0,3,3,0,5,0,0,0,1\n"
    )?;
    writeln!(
        out,
        "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"
    )?;
    let mut warnings = Vec::new();
    if project.media.is_some() {
        note(
            &mut warnings,
            "The media reference is only stored in the project format",
        );
    }
    for cue in project.sorted() {
        let dynamic = cue.tracks.values().any(|track| track.keys.len() > 1);
        let (start, end) = if preview {
            // The snapshot already filters exact cue times. Keep its active cues
            // visible across ASS's coarser timing grid.
            (
                (cue.start * 100.0 + 1e-7).floor(),
                (cue.end * 100.0 - 1e-7).ceil(),
            )
        } else {
            ((cue.start * 100.0).round(), (cue.end * 100.0).round())
        };
        let start = start as u64;
        let end = (end as u64).max(start.saturating_add(1));
        let text = ass_text(cue);
        if cue.text.contains(['{', '}'])
            || ["\\N", "\\n", "\\h"]
                .iter()
                .any(|tag| cue.text.contains(tag))
        {
            note(
                &mut warnings,
                "Some literal characters may be rendered differently by ASS",
            );
        }
        let mut at = start;
        if dynamic {
            note(
                &mut warnings,
                "ASS animation was sampled at the project frame rate",
            );
            ensure!(
                end - start <= 8_640_000,
                "Animated ASS cue exceeds 24 hours"
            );
        }
        while at < end {
            let sample = (at as f64 / 100.0).max(cue.start);
            let next = if dynamic {
                let fps = project.fps.min(100.0);
                let frame = (at as f64 / 100.0 * fps).round() + 1.0;
                ((frame / fps * 100.0).round() as u64).clamp(at + 1, end)
            } else {
                end
            };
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
                let alpha =
                    ((1.0 - value(Property::Opacity) * value(opacity)) * 255.0).round() as u8;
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
            if cue.tracks.contains_key(&Property::OriginX)
                || cue.tracks.contains_key(&Property::OriginY)
            {
                let x = value(Property::OriginX) * f64::from(project.width);
                let y = value(Property::OriginY) * f64::from(project.height);
                write!(effects, "\\org({x:.2},{y:.2})")?;
            }
            if Property::CLIP
                .iter()
                .any(|property| cue.tracks.contains_key(property))
                || cue.layout.inverse_clip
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
            let margin =
                ((1.0 - value(Property::Width)) * f64::from(project.width) * 0.5).round() as u32;
            let x = value(Property::X) * f64::from(project.width);
            let y = value(Property::Y) * f64::from(project.height);
            let size = value(Property::Size);
            let border = value(Property::Outline);
            let from = timecode(at as f64 / 100.0, '.', 2);
            let to = timecode(next as f64 / 100.0, '.', 2);
            let font = cue.font.replace(['\n', '\r', '\\', '{', '}'], "");
            let font = if font.is_empty() {
                String::new()
            } else {
                format!("\\fn{font}")
            };
            let actor = cue.layout.actor.replace([',', '\n', '\r'], "");
            let effect = cue.layout.effect.replace([',', '\n', '\r'], "");
            let style = if cue.layout.border_style == 3 {
                "Box"
            } else {
                "Default"
            };
            writeln!(
                out,
                "Dialogue: {},{from},{to},{style},{actor},{margin},{margin},0,{effect},{{\\an{}\\pos({x:.2},{y:.2})\\q{}{font}\\b{}\\i{}\\u{}\\s{}\\fs{size:.2}\\bord{border:.2}{effects}{colors}}}{text}",
                cue.layer,
                cue.layout.alignment,
                cue.layout.wrap,
                u8::from(cue.bold),
                u8::from(cue.italic),
                u8::from(cue.underline),
                u8::from(cue.strike)
            )?;
            at = next;
        }
    }
    Ok(warnings)
}

fn ass_text(cue: &Cue) -> String {
    let mut output = String::new();
    let mut tags = cue.layout.ass_overrides.iter().peekable();
    for (index, character) in cue.text.chars().enumerate() {
        while let Some(tag) = tags.next_if(|tag| tag.character <= index) {
            output.push('{');
            output.push_str(&tag.code.replace(['{', '}', '\n', '\r'], ""));
            output.push('}');
        }
        match character {
            '{' => output.push('｛'),
            '}' => output.push('｝'),
            '\n' => output.push_str("\\N"),
            _ => output.push(character),
        }
    }
    for tag in tags {
        output.push('{');
        output.push_str(&tag.code.replace(['{', '}', '\n', '\r'], ""));
        output.push('}');
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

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
        cue.center_in_frame(0.0, false);
        assert_eq!(cue.sample(Property::X, 0.0), 0.5);
        let mut reopened: Project =
            serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
        let cue = &mut reopened.cues[0];
        cue.reset_placement();
        assert_eq!(cue.tracks, original);
        assert_eq!(cue.layout.alignment, original_alignment);
        assert!(!cue.layout.ass_overrides.is_empty());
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
    fn reads_position_animation_and_samples_it_into_ass_cues() {
        let (mut project, warnings) = decode("[Script Info]\nPlayResX: 1000\nPlayResY: 500\n[Events]\nDialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,{\\an5\\move(200,250,800,250)\\c&HFF0000&}hi").unwrap();
        let cue = &project.cues[0];
        assert!(warnings.is_empty());
        assert!((cue.sample(Property::X, 2.0) - 0.5).abs() < 0.001);
        assert_eq!(cue.color(Property::FillColor, 2.0), [0, 0, 255]);
        project.fps = 10.0;
        let mut output = Vec::new();
        encode(&project, &mut output, false).unwrap();
        let (samples, _) = decode(std::str::from_utf8(&output).unwrap()).unwrap();
        assert_eq!(samples.cues.len(), 20);
        assert!((samples.cues[10].sample(Property::X, 2.0) - 0.5).abs() < 0.001);
    }
}
