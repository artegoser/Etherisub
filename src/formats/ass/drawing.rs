use std::borrow::Cow;
use std::ops::Range;

use super::tags_iter;
use crate::formats::ass::source::AssOverride;
use crate::model::Cue;
#[cfg(test)]
use crate::model::formatting::Change;

use crate::model::vector::{Command, Geometry, Mask, Segment, Shape};

fn command_token(command: Command) -> char {
    match command {
        Command::Move => 'm',
        Command::MoveOpen => 'n',
        Command::Line => 'l',
        Command::Bezier => 'b',
        Command::Spline => 's',
        Command::Extend => 'p',
        Command::Close => 'c',
    }
}

fn parse_command(token: &str) -> Option<Command> {
    Some(match token {
        "m" => Command::Move,
        "n" => Command::MoveOpen,
        "l" => Command::Line,
        "b" => Command::Bezier,
        "s" => Command::Spline,
        "p" => Command::Extend,
        "c" => Command::Close,
        _ => return None,
    })
}

pub(in crate::formats) fn compile(path: &Geometry, multiplier: f64) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    for segment in &path.0 {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push(command_token(segment.command));
        for [x, y] in &segment.points {
            let [x, y] = [*x, *y].map(|coordinate| {
                // Keep subpixel precision without emitting floating-point noise.
                (coordinate * multiplier * 1_000_000.).round() / 1_000_000.
            });
            let _ = write!(text, " {x} {y}");
        }
    }
    text
}

#[cfg(test)]
pub(in crate::formats) fn shape_text(shape: &Shape) -> String {
    shape_text_at(shape, 0.0, false)
}

pub(in crate::formats) fn shape_text_at(shape: &Shape, time: f64, rotated: bool) -> String {
    let geometry = shape.path_at(time);
    // Retain a fractional bit for edges that libass rounds before rotation.
    // Native 26.6 fixed-point coordinates already fit the base scale.
    // Avoid another round of scaling for fractional, axis-aligned shapes.
    let precision = if geometry
        .points()
        .flatten()
        .all(|v| (v * 64. - (v * 64.).round()).abs() < 1e-8)
    {
        i32::from(rotated)
    } else {
        6
    };
    let scale = precision + 1;
    let path = compile(&geometry, 2.0_f64.powi(precision));
    let baseline = if shape.baseline == 0.0 {
        String::new()
    } else {
        format!(r"\pbo{}", shape.baseline * 2.0_f64.powi(precision))
    };
    format!(r"{{\p{scale}{baseline}}}{path}")
}

// Select the smallest exact ASS drawing scale, with subpixel precision for curves.
fn coordinate_bits(path: &Geometry) -> i32 {
    (0..=12)
        .find(|bits| {
            let unit = 2.0_f64.powi(*bits);
            path.points()
                .flatten()
                .all(|v| (v * unit - (v * unit).round()).abs() < 1e-8)
        })
        .unwrap_or(6)
}

pub(in crate::formats) fn mask_code(mask: &Mask) -> String {
    mask_code_at(mask, 0.0)
}
pub(in crate::formats) fn mask_code_at(mask: &Mask, time: f64) -> String {
    clip_code(&mask.path_at(time), mask.inverse)
}

pub(super) fn clip_code(geometry: &Geometry, inverse: bool) -> String {
    let bits = coordinate_bits(geometry);
    let path = compile(geometry, 2.0_f64.powi(bits));
    let tag = if inverse { "iclip" } else { "clip" };
    if bits == 0 {
        format!(r"\{tag}({path})")
    } else {
        format!(r"\{tag}({},{path})", bits + 1)
    }
}

fn next_token<'a>(input: &mut &'a str) -> Option<&'a str> {
    let text = input.trim_start();
    let first = text.chars().next()?;
    let end = if matches!(first, '+' | '-' | '.' | '0'..='9') {
        let bytes = text.as_bytes();
        let mut end = usize::from(matches!(first, '+' | '-'));
        let digits = |end: &mut usize| {
            while bytes.get(*end).is_some_and(u8::is_ascii_digit) {
                *end += 1;
            }
        };
        digits(&mut end);
        if bytes.get(end) == Some(&b'.') {
            end += 1;
            digits(&mut end);
        }
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            end += 1;
            end += usize::from(matches!(bytes.get(end), Some(b'+' | b'-')));
            digits(&mut end);
        }
        end
    } else {
        first.len_utf8()
    };
    let (token, rest) = text.split_at(end);
    *input = rest;
    Some(token)
}

pub(in crate::formats) fn parse_geometry(source: &str, scale: u8) -> Option<Geometry> {
    let divisor = 2.0_f64.powi(i32::from(scale) - 1);
    let mut remaining = source;
    let mut tokens = std::iter::from_fn(|| next_token(&mut remaining)).peekable();
    let mut segments = Vec::new();
    let mut count = 0;
    while let Some(name) = tokens.next() {
        let command = parse_command(name)?;
        let mut points = Vec::new();
        while tokens
            .peek()
            .is_some_and(|next| parse_command(next).is_none())
        {
            let position = [
                tokens.next()?.parse::<f64>().ok()?,
                tokens.next()?.parse::<f64>().ok()?,
            ];
            if !position
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 16_000_000.)
            {
                return None;
            }
            points.push(position.map(|v| v / divisor));
        }
        if !command.accepts(points.len()) {
            return None;
        }
        count += points.len();
        segments.push(Segment { command, points });
    }
    (matches!(segments.first()?.command, Command::Move | Command::MoveOpen) && count >= 2)
        .then_some(Geometry(segments))
}

pub fn spans(cue: &Cue) -> impl Iterator<Item = (Range<usize>, u8, f64)> + '_ {
    let mut tags = cue.layout.ass_overrides.iter().peekable();
    let mut boundaries = cue
        .text
        .char_indices()
        .map(|(index, _)| index)
        .chain([cue.text.len()])
        .enumerate();
    let mut scale = 0;
    let mut baseline = 0.0;
    let mut start = 0;
    std::iter::from_fn(move || {
        for (character, index) in boundaries.by_ref() {
            if tags.peek().is_some_and(|tag| tag.character <= character) || index == cue.text.len()
            {
                let previous = (start..index, scale, baseline);
                while let Some(tag) = tags.next_if(|tag| tag.character <= character) {
                    for (name, value) in tags_iter(&tag.code) {
                        match name {
                            "p" => {
                                scale = value.trim().parse::<i32>().unwrap_or_default().clamp(0, 31)
                                    as u8
                            }
                            "pbo" => {
                                baseline = value
                                    .trim()
                                    .parse::<f64>()
                                    .ok()
                                    .filter(|v| v.is_finite())
                                    .unwrap_or_default()
                            }
                            _ => {}
                        }
                    }
                }
                start = index;
                if !previous.0.is_empty() && previous.1 != 0 {
                    return Some(previous);
                }
            }
        }
        None
    })
}

/// Decode a standalone drawing into local coordinates, retaining its paint
/// and layout overrides. A trailing override uses boundary 1, after the shape.
pub(in crate::formats) fn promote(cue: &mut Cue) {
    if cue.shape.is_some() {
        return;
    }
    let Some((bytes, scale, baseline)) = ({
        let mut spans = spans(cue);
        spans.next().filter(|(bytes, _, _)| {
            spans.next().is_none()
                && cue.text[..bytes.start].trim().is_empty()
                && cue.text[bytes.end..].trim().is_empty()
        })
    }) else {
        return;
    };
    let Some(path) = parse_geometry(&cue.text[bytes.clone()], scale) else {
        return;
    };
    let precision = scale - 1;
    let divisor = 2.0_f64.powi(i32::from(precision));
    cue.shape = Some(Shape {
        kind: path.kind(),
        geometry: path.into(),
        baseline: baseline / divisor,
    });
    let end = cue.text[..bytes.end].chars().count();
    for tag in &mut cue.layout.ass_overrides {
        tag.character = usize::from(tag.character >= end);
        if tags_iter(&tag.code).any(|(name, _)| matches!(name, "p" | "pbo")) {
            tag.code = tags_iter(&tag.code)
                .filter(|(name, _)| !matches!(*name, "p" | "pbo"))
                .map(|(name, value)| format!(r"\{name}{value}"))
                .collect();
        }
    }
    cue.layout
        .ass_overrides
        .retain(|tag| tag.mask.is_some() || !tag.code.is_empty());
    cue.text.clear();
}

pub(in crate::formats) fn promote_masks(cue: &mut Cue) {
    if !cue
        .layout
        .ass_overrides
        .iter()
        .any(|tag| tag.code.contains("clip"))
    {
        return;
    }
    let mut promoted = Vec::new();
    for tag in std::mem::take(&mut cue.layout.ass_overrides) {
        let mut start = 0;
        for (name, value) in tags_iter(&tag.code) {
            let Some(path) = vector_clip(name, value) else {
                continue;
            };
            let at = name.as_ptr() as usize - tag.code.as_ptr() as usize - 1;
            if start < at {
                promoted.push(AssOverride {
                    character: tag.character,
                    code: tag.code[start..at].to_owned(),
                    mask: None,
                });
            }
            start = at + 1 + name.len() + value.len();
            promoted.push(AssOverride {
                character: tag.character,
                code: String::new(),
                mask: Some(Mask::new(path.into(), name == "iclip")),
            });
        }
        if start == 0 {
            promoted.push(tag);
        } else if start < tag.code.len() {
            promoted.push(AssOverride {
                character: tag.character,
                code: tag.code[start..].to_owned(),
                mask: tag.mask,
            });
        }
    }
    cue.layout.ass_overrides = promoted;
}

pub(in crate::formats) fn vector_clip(name: &str, value: &str) -> Option<Geometry> {
    if !matches!(name, "clip" | "iclip") {
        return None;
    }
    let content = value.trim().strip_prefix('(')?.strip_suffix(')')?;
    let (path, scale) = if let Some((scale, path)) = content.split_once(',') {
        (path, scale.trim().parse::<u8>().ok()?)
    } else {
        (content, 1)
    };
    if !(1..=31).contains(&scale) {
        return None;
    }
    parse_geometry(path, scale)
}

pub fn clip_inverse(cue: &Cue) -> Option<bool> {
    cue.masks()
        .next()
        .map(|_| cue.layout.inverse_clip)
        .or_else(|| {
            cue.layout.ass_overrides.iter().find_map(|tag| {
                tag.mask.as_ref().map(|mask| mask.inverse).or_else(|| {
                    tags_iter(&tag.code)
                        .find_map(|(name, value)| vector_clip(name, value).map(|_| name == "iclip"))
                })
            })
        })
}

pub fn without_drawings(cue: &Cue) -> String {
    let mut text = String::new();
    let mut start = 0;
    for (bytes, _, _) in spans(cue) {
        text.push_str(&cue.text[start..bytes.start]);
        start = bytes.end;
    }
    text.push_str(&cue.text[start..]);
    text
}

pub fn is_drawing(cue: &Cue) -> bool {
    cue.shape.is_some() || spans(cue).next().is_some() && without_drawings(cue).trim().is_empty()
}

pub fn display_text(cue: &Cue) -> Cow<'_, str> {
    if let Some(shape) = &cue.shape {
        return Cow::Borrowed(shape.kind.label());
    }
    if spans(cue).next().is_none() {
        return Cow::Borrowed(&cue.text);
    }
    let text = without_drawings(cue);
    if text.trim().is_empty() {
        Cow::Borrowed("Vector drawing")
    } else {
        Cow::Owned(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_commands_directly_into_native_geometry() {
        let source = "m 0 0 l 10 0 b 13 0 20 1 20 8 n 13 9 s 0 4 2 4 2 7 p 0 8 c";
        let mut path = parse_geometry(source, 1).unwrap();
        assert_eq!(path.0.len(), 7);
        path.0[1].points[0] = [11.5, 0.];
        assert_eq!(parse_geometry(&compile(&path, 1.), 1), Some(path));
        assert!(parse_geometry("m0 0l100-10 2.5e1 1", 1).is_some());
    }

    #[test]
    fn finds_drawing_modes_in_mixed_unicode_text() {
        let mut cue = Cue::new(1, 0.0, 1.0, "αm 0 0 l 10 0 10 10β");
        cue.layout.ass_overrides = vec![
            AssOverride {
                character: 1,
                code: "\\pbo3\\p2".into(),
                mask: None,
            },
            AssOverride {
                character: cue.text.chars().count() - 1,
                code: "\\p0".into(),
                mask: None,
            },
        ];
        let (bytes, scale, baseline) = spans(&cue).next().unwrap();
        assert_eq!(scale, 2);
        assert_eq!(baseline, 3.);
        assert_eq!(&cue.text[bytes], "m 0 0 l 10 0 10 10");
        assert_eq!(without_drawings(&cue), "αβ");
    }

    #[test]
    fn promotes_and_edits_scaled_geometry_without_drawing_text() {
        let path = "m 0 0 l 50 0 50 40 0 40";
        let mut cue = Cue::new(1, 0.0, 2.0, path);
        cue.layout.ass_overrides.push(AssOverride {
            character: 0,
            code: r"\p2\pbo6\1c&HFFFFFF&".into(),
            mask: None,
        });
        promote(&mut cue);
        assert!(cue.text.is_empty());
        assert_eq!(cue.layout.ass_overrides[0].code, r"\1c&HFFFFFF&");
        let shape = cue.shape.as_ref().unwrap();
        assert_eq!(shape.kind, crate::model::vector::Kind::Rectangle);
        assert_eq!(shape.dimension(0, 0.0), 25.0);
        assert_eq!(shape.baseline, 3.0);
        assert_eq!(shape_text(shape), r"{\p1\pbo3}m 0 0 l 25 0 25 20 0 20");
        let mut geometry = shape.path.clone();
        geometry.0[0].points[0] = [1.5, 2.];
        cue.shape.as_mut().unwrap().edit_path(0., geometry);
        assert_eq!(cue.shape.unwrap().path.points().next(), Some([1.5, 2.0]));
        assert!(cue.text.is_empty());
    }

    #[test]
    fn redrawing_an_animated_mask_preserves_the_other_keys() {
        let mut cue = Cue::new(1, 0.0, 2.0, "Text");
        let triangle = |x| Geometry::polygon(&[[x, 0.], [10., 0.], [10., 10.]]);
        assert!(cue.set_mask(0, triangle(0.), 0.));
        cue.paths_mut().next().unwrap().add_key(0.);
        assert!(cue.set_mask(0, triangle(4.), 1.));
        let before = cue.clone();
        let quad = Geometry::polygon(&[[0., 0.], [10., 0.], [10., 10.], [0., 10.]]);
        assert!(!cue.set_mask(0, quad, 1.));
        assert_eq!(cue, before);
        let change = &mut cue.layout.formatting[0].changes[0];
        assert!(change.remove_key(1));
        assert!(!change.remove_key(1));
        assert_eq!(
            change.path_mut().unwrap().path_at(0.).as_ref(),
            &triangle(0.)
        );
    }

    #[test]
    fn edits_native_mask_without_touching_neighboring_overrides() {
        let mut cue = Cue::new(1, 0.0, 2.0, "Text");
        cue.layout.ass_overrides.push(AssOverride {
            character: 0,
            code: r"\pos(10,20)\iclip(2,m 0 0 l 10 0 10 10)\b1".into(),
            mask: None,
        });
        promote_masks(&mut cue);
        let mask = cue.layout.ass_overrides[1].mask.as_ref().unwrap();
        assert_eq!(mask_code(mask), r"\iclip(m 0 0 l 5 0 5 5)");
        assert_eq!(mask.path.points().nth(1), Some([5.0, 0.0]));
        let mask = cue.layout.ass_overrides[1].mask.as_mut().unwrap();
        mask.path.0[0].points[0] = [2., 3.];
        mask.inverse = false;
        assert_eq!(mask_code(mask), r"\clip(m 2 3 l 5 0 5 5)");
        cue.layout.ass_overrides.retain(|tag| tag.mask.is_none());
        let remaining: Vec<_> = cue
            .layout
            .ass_overrides
            .iter()
            .map(|tag| tag.code.as_str())
            .collect();
        assert_eq!(remaining, [r"\pos(10,20)", r"\b1"]);
    }

    #[test]
    fn edits_scaled_vector_clips_without_changing_neighboring_tags() {
        let mut cue = Cue::new(1, 0.0, 1.0, "Text");
        cue.layout.ass_overrides.push(AssOverride {
            character: 0,
            code: "\\pos(10,20)\\iclip(2,m 0 0 l 10 0 10 10)\\b1".into(),
            mask: None,
        });
        let p = crate::model::Project {
            cues: vec![cue],
            ..Default::default()
        };
        let (mut native, _) = crate::formats::for_editing(p, Vec::new());
        let cue = &mut native.cues[0];
        assert_eq!(cue.mask_inverse(), Some(true));
        let mask = cue.masks_mut().next().unwrap();
        assert_eq!(mask.path.points().nth(1), Some([5., 0.]));
        mask.path.0[0].points[0] = [0.5, 0.5];
        cue.layout.inverse_clip = false;
        assert_eq!(cue.mask_inverse(), Some(false));
        cue.clear_clip();
        assert_eq!(cue.mask_inverse(), None);
        assert!(
            cue.layout
                .formatting
                .iter()
                .flat_map(|b| &b.changes)
                .any(|op| matches!(op, Change::FontWeight(_)))
        );
    }
}
