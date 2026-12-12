use super::{self as ass, drawing, markup, note};
use crate::model::{
    Cue, Property,
    formatting::{Change, ColorMatrix, FormatChange},
    track_tools::CueStyle,
    vector::Shape,
};
use std::collections::BTreeMap;

pub(super) struct AssOverride {
    pub character: usize,
    pub code: String,
}

pub(super) fn formatting(
    cue: &mut Cue,
    overrides: Vec<AssOverride>,
    canvas: [f64; 2],
    styles: &BTreeMap<String, CueStyle>,
    warnings: &mut Vec<&'static str>,
) {
    let drawings: Vec<_> = drawing::spans(cue, &overrides).collect();
    for (bytes, scale, baseline) in &drawings {
        let Some(path) = drawing::parse_geometry(&cue.text[bytes.clone()], *scale) else {
            note(warnings, "An invalid vector drawing was omitted");
            continue;
        };
        let precision = scale - 1;
        let unit = 2.0_f64.powi(-i32::from(precision));
        cue.layout.formatting.push(FormatChange {
            character: cue.text[..bytes.start].chars().count(),
            changes: vec![Change::Graphic(Shape {
                kind: path.kind(),
                geometry: path.into(),
                baseline: baseline * unit,
            })],
        });
    }
    let mut first_mask = true;
    let mut word_time = 0.0;
    let mut word_anchor = None;
    for block in overrides {
        let mut changes = Vec::new();
        let leading = block.character == 0;
        for (tag, value) in ass::tags_iter(&block.code) {
            if tag == "kt" {
                if let Some(at) = ass::number(value) {
                    word_anchor = Some(at / 100.0);
                }
                continue;
            }
            if matches!(tag, "p" | "pbo" | "fe") {
                continue;
            }
            if matches!(tag, "pos" | "move" | "fade" | "fad") {
                continue;
            }
            if tag == "t" {
                if !leading {
                    let tracks =
                        ass::transform_tracks(cue, value, canvas, &changes, styles, warnings);
                    for (property, track) in tracks {
                        if Property::CLIP.contains(&property) {
                            cue.tracks.insert(property, track);
                            continue;
                        }
                        changes.retain(|c| !matches!(c, Change::Property{property:p,..} | Change::Animated{property:p,..} if *p==property));
                        changes.push(Change::Animated { property, track });
                    }
                }
                continue;
            }
            if tag == "fs" && value.starts_with(['+', '-']) {
                if !leading && let Some(delta) = ass::number(value) {
                    let size = ass::active_track(cue, Property::Size, &changes, styles);
                    let base = size.sample(0.).scalar();
                    changes.push(Change::Property {
                        property: Property::Size,
                        value: crate::model::Value::Scalar(
                            Property::Size.clamp(base * (1.0 + delta / 10.0)),
                        ),
                    });
                }
                continue;
            }
            if tag == "r" {
                let style = styles
                    .get_key_value(value)
                    .map(|(name, _)| name.clone())
                    .or_else(|| cue.style.clone());
                changes.push(Change::ResetStyle(style));
                continue;
            }
            if !leading
                && let Some(Change::RectangleClip { bounds, inverse }) = markup::parse(tag, value)
            {
                cue.layout.inverse_clip = inverse;
                for (i, &property) in Property::CLIP.iter().enumerate() {
                    cue.set_value(property, cue.start, bounds[i] / canvas[i % 2]);
                }
                continue;
            }
            let operations = markup::parse_all(tag, value);
            if operations.is_empty() {
                note(
                    warnings,
                    "Some source-only formatting has no native equivalent",
                );
            }
            changes.extend(operations.into_iter().filter_map(|change| match change {
                Change::Highlight { mode, end, .. } => {
                    // A zero-duration reset ends a timed text range. It is
                    // not a syllable and must not rewind the karaoke clock.
                    if end == 0. && word_anchor == Some(0.) {
                        word_anchor = None;
                        return Some(Change::Inherit(
                            crate::model::document::Attribute::Highlight,
                        ));
                    }
                    let start = word_anchor.take().unwrap_or(word_time);
                    word_time = start + end;
                    Some(Change::Highlight {
                        mode,
                        start,
                        end: word_time,
                    })
                }
                Change::Property { property, .. }
                    if leading
                        && (property == Property::Opacity
                            || cue.tracks.contains_key(&property)) =>
                {
                    None
                }
                Change::Origin(_)
                | Change::RectangleClip { .. }
                | Change::Alignment(_)
                | Change::Wrapping(_)
                    if leading =>
                {
                    None
                }
                Change::Font(_)
                | Change::FontWeight(400 | 700)
                | Change::Italic(_)
                | Change::Underline(_)
                | Change::Strikethrough(_)
                    if leading =>
                {
                    None
                }
                Change::Mask(mut mask) if first_mask => {
                    first_mask = false;
                    cue.layout.inverse_clip = std::mem::take(&mut mask.inverse);
                    Some(Change::Mask(mask))
                }
                other => Some(other),
            }));
        }
        if !changes.is_empty() {
            cue.layout.formatting.push(FormatChange {
                character: block.character,
                changes,
            });
        }
    }
    cue.layout.formatting.sort_by_key(|format| {
        (
            format.character,
            matches!(format.changes.as_slice(), [Change::Graphic(_)]),
        )
    });
    for (bytes, _, _) in drawings.into_iter().rev() {
        cue.replace_text_span(bytes, "");
    }
}

pub(super) fn convert_scroll(
    effect: &str,
    cue: &mut Cue,
    canvas: [f64; 2],
    warnings: &mut Vec<&'static str>,
) {
    let mut fields = effect.split(';').map(str::trim);
    let name = fields.next().unwrap_or_default().to_ascii_lowercase();
    let mut number = || fields.next().and_then(ass::number);
    let (property, from, sign, delay, length) = match name.as_str() {
        "banner" => {
            let delay = number();
            let right = number().unwrap_or_default() != 0.0;
            cue.layout.alignment = 3 * ((cue.layout.alignment - 1) / 3) + if right { 3 } else { 1 };
            (
                Property::X,
                if right { 0.0 } else { 1.0 },
                if right { 1.0 } else { -1.0 },
                delay,
                canvas[0],
            )
        }
        "scroll up" | "scroll down" => {
            let top = number().unwrap_or(0.0) / canvas[1];
            let bottom = number().filter(|v| *v != 0.0).unwrap_or(canvas[1]) / canvas[1];
            let down = name == "scroll down";
            let column = (cue.layout.alignment - 1) % 3 + 1;
            cue.layout.alignment = column + if down { 0 } else { 6 };
            cue.set_value(Property::ClipTop, cue.start, top);
            cue.set_value(Property::ClipBottom, cue.start, bottom);
            (
                Property::Y,
                if down { top } else { bottom },
                if down { 1.0 } else { -1.0 },
                number(),
                canvas[1],
            )
        }
        _ => {
            note(
                warnings,
                "A source-only event effect has no native equivalent",
            );
            return;
        }
    };
    let duration = cue.end - cue.start;
    let distance = duration * 1000.0 / delay.unwrap_or(1.0).max(1.0) / length;
    cue.layout.automatic_placement = Some(false);
    let track = cue.track_mut(property);
    track.set_key(0.0, crate::model::Value::Scalar(from));
    track.set_key(
        duration,
        crate::model::Value::Scalar(from + sign * distance),
    );
    note(
        warnings,
        "ASS scrolling was approximated with position keys and clipping",
    );
}

pub(super) fn color_matrix(value: &str) -> Option<ColorMatrix> {
    use ColorMatrix::*;
    Some(match value {
        "None" => Identity,
        "TV.601" => Bt601Limited,
        "PC.601" => Bt601Full,
        "TV.709" => Bt709Limited,
        "PC.709" => Bt709Full,
        "TV.240M" => Smpte240mLimited,
        "PC.240M" => Smpte240mFull,
        "TV.FCC" => FccLimited,
        "PC.FCC" => FccFull,
        _ => return None,
    })
}
