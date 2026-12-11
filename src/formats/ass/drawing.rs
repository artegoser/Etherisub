use std::borrow::Cow;
use std::ops::Range;

use super::tags_iter;
use crate::formats::ass::source::AssOverride;
use crate::model::{
    Cue,
    formatting::{Change, FormatChange},
};

pub use crate::model::vector::point_bounds;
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
                let scaled = coordinate * multiplier;
                let whole = scaled.round();
                if (scaled - whole).abs() < 1e-8 {
                    whole
                } else {
                    scaled
                }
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
    let geometry = mask.path_at(time);
    let bits = coordinate_bits(&geometry);
    let path = compile(&geometry, 2.0_f64.powi(bits));
    let tag = if mask.inverse { "iclip" } else { "clip" };
    if bits == 0 {
        format!(r"\{tag}({path})")
    } else {
        format!(r"\{tag}({},{path})", bits + 1)
    }
}

#[derive(Clone, Debug)]
pub struct Vertex {
    pub position: [f64; 2],
    pub control: bool,
    coordinates: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct Path {
    pub vertices: Vec<Vertex>,
    pub commands: Vec<(Command, Range<usize>)>,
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

impl Path {
    pub fn parse(source: &str) -> Option<Self> {
        let mut remaining = source;
        let mut tokens = std::iter::from_fn(|| next_token(&mut remaining))
            .map(|token| {
                let at = token.as_ptr() as usize - source.as_ptr() as usize;
                (at, token)
            })
            .peekable();
        let mut vertices = Vec::new();
        let mut commands = Vec::new();
        while let Some((_, name)) = tokens.next() {
            let command = parse_command(name)?;
            let from = vertices.len();
            while tokens
                .peek()
                .is_some_and(|(_, next)| parse_command(next).is_none())
            {
                let (start, x) = tokens.next()?;
                let (end, y) = tokens.next()?;
                let position = [x.parse::<f64>().ok()?, y.parse::<f64>().ok()?];
                if !position
                    .iter()
                    .all(|v| v.is_finite() && v.abs() <= 16_000_000.0)
                {
                    return None;
                }
                let index = vertices.len() - from;
                vertices.push(Vertex {
                    position,
                    control: command.is_control(index),
                    coordinates: start..end + y.len(),
                });
            }
            if !command.accepts(vertices.len() - from) {
                return None;
            }
            commands.push((command, from..vertices.len()));
        }
        let starts_path = matches!(commands.first()?.0, Command::Move | Command::MoveOpen);
        (starts_path && vertices.len() >= 2).then_some(Self { commands, vertices })
    }

    pub(in crate::formats) fn into_geometry(self) -> Geometry {
        Geometry(
            self.commands
                .into_iter()
                .map(|(command, range)| Segment {
                    command,
                    points: self.vertices[range]
                        .iter()
                        .map(|vertex| vertex.position)
                        .collect(),
                })
                .collect(),
        )
    }

    fn from_geometry(geometry: &Geometry) -> Self {
        let mut vertices = Vec::new();
        let commands = geometry
            .0
            .iter()
            .map(|segment| {
                let from = vertices.len();
                vertices.extend(segment.points.iter().enumerate().map(|(index, &position)| {
                    Vertex {
                        position,
                        control: segment.command.is_control(index),
                        coordinates: 0..0,
                    }
                }));
                (segment.command, from..vertices.len())
            })
            .collect();
        Self { vertices, commands }
    }

    pub fn bounds(&self) -> [[f64; 2]; 2] {
        point_bounds(self.vertices.iter().map(|vertex| vertex.position))
    }

    pub fn with_positions(&self, source: &str, points: &[[f64; 2]]) -> String {
        let mut text = source.to_owned();
        for (vertex, position) in self.vertices.iter().zip(points).rev() {
            if vertex.position != *position {
                let [x, y] = position.map(|v| {
                    let v = (v.clamp(-16_000_000.0, 16_000_000.0) * 64.0).round() / 64.0;
                    if v == 0.0 { 0.0 } else { v }
                });
                text.replace_range(vertex.coordinates.clone(), &format!("{x} {y}"));
            }
        }
        text
    }
}

#[derive(Clone, Debug)]
pub struct Drawing {
    pub bytes: Range<usize>,
    pub scale: u8,
    pub baseline: f64,
    pub path: Path,
    pub clip: Option<usize>,
    native: bool,
    formatting: Option<(usize, usize)>,
}

impl Drawing {
    pub fn edit_polygon(&self, cue: &mut Cue, edit: crate::model::vector::PolygonEdit) -> bool {
        use crate::model::vector::{Kind, PolygonEdit};
        let shape = if let Some((block, index)) = self.formatting {
            match &mut cue.layout.formatting[block].changes[index] {
                Change::Mask(mask) => return mask.edit_polygon(edit),
                Change::Graphic(shape) => Some(shape),
                _ => None,
            }
        } else if let Some(block) = self.clip {
            return cue
                .layout
                .ass_overrides
                .get_mut(block)
                .and_then(|b| b.mask.as_mut())
                .is_some_and(|mask| mask.edit_polygon(edit));
        } else if self.native {
            cue.shape.as_mut()
        } else {
            None
        };
        let Some(shape) = shape else {
            return false;
        };
        if !shape.geometry.edit_polygon(edit) {
            return false;
        }
        shape.kind = if matches!(edit, PolygonEdit::Curves) {
            Kind::Path
        } else {
            Kind::Polygon
        };
        true
    }

    pub fn edit(&self, cue: &mut Cue, points: &[[f64; 2]], time: f64, auto_key: bool) {
        if let Some((block, change)) = self.formatting {
            let local = cue.local(time);
            let mut points = points.iter().copied();
            let map = |original| points.next().unwrap_or(original);
            match &mut cue.layout.formatting[block].changes[change] {
                change @ (Change::Mask(_) | Change::Graphic(_)) => {
                    let shape = change.path_mut().unwrap();
                    let mut path = shape.path_at(local).into_owned();
                    path.map_points(map);
                    shape.edit_path(local, path, auto_key);
                }
                _ => {}
            }
            return;
        }
        if self.native {
            let mut points = points.iter().copied();
            if let Some(block) = self.clip {
                if let Some(mask) = cue.layout.ass_overrides[block].mask.as_mut() {
                    mask.path
                        .map_points(|original| points.next().unwrap_or(original));
                }
            } else {
                let local = cue.local(time);
                if let Some(shape) = cue.shape.as_mut() {
                    let current = shape.path_at(local);
                    let mut path = current.clone().into_owned();
                    path.map_points(|original| points.next().unwrap_or(original));
                    if path != *current {
                        shape.edit_path(local, path, auto_key);
                    }
                }
            }
        } else if let Some(block) = self.clip {
            let code = &mut cue.layout.ass_overrides[block].code;
            let result = self.path.with_positions(&code[self.bytes.clone()], points);
            code.replace_range(self.bytes.clone(), &result);
        } else {
            let result = self
                .path
                .with_positions(&cue.text[self.bytes.clone()], points);
            cue.replace_text_span(self.bytes.clone(), &result);
        }
    }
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

pub fn drawings_at(cue: &Cue, time: f64) -> impl Iterator<Item = Drawing> + '_ {
    let native = cue.shape.as_ref().map(|shape| Drawing {
        bytes: 0..0,
        scale: 1,
        baseline: shape.baseline,
        path: Path::from_geometry(&shape.path_at(cue.local(time))),
        clip: None,
        native: true,
        formatting: None,
    });
    native
        .into_iter()
        .chain(
            cue.layout
                .formatting
                .iter()
                .enumerate()
                .flat_map(move |(block, markup)| {
                    markup
                        .changes
                        .iter()
                        .enumerate()
                        .filter_map(move |(index, change)| {
                            let Change::Graphic(shape) = change else {
                                return None;
                            };
                            Some(Drawing {
                                bytes: 0..0,
                                scale: 1,
                                baseline: shape.baseline,
                                path: Path::from_geometry(&shape.path_at(cue.local(time))),
                                clip: None,
                                native: true,
                                formatting: Some((block, index)),
                            })
                        })
                }),
        )
        .chain(spans(cue).filter_map(|(bytes, scale, baseline)| {
            let path = Path::parse(&cue.text[bytes.clone()])?;
            Some(Drawing {
                bytes,
                scale,
                baseline,
                path,
                clip: None,
                native: false,
                formatting: None,
            })
        }))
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
    let Some(path) = Path::parse(&cue.text[bytes.clone()]) else {
        return;
    };
    let precision = scale - 1;
    let divisor = 2.0_f64.powi(i32::from(precision));
    let mut path = path.into_geometry();
    path.map_points(|point| point.map(|coordinate| coordinate / divisor));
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
            let Some((_, scale, path)) = vector_clip(name, value) else {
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
            let precision = scale - 1;
            let unit = 2.0_f64.powi(-i32::from(precision));
            let mut path = path.into_geometry();
            path.map_points(|point| point.map(|coordinate| coordinate * unit));
            promoted.push(AssOverride {
                character: tag.character,
                code: String::new(),
                mask: Some(Mask {
                    geometry: path.into(),
                    inverse: name == "iclip",
                }),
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

pub(in crate::formats) fn vector_clip<'a>(
    name: &str,
    value: &'a str,
) -> Option<(&'a str, u8, Path)> {
    if !matches!(name, "clip" | "iclip") {
        return None;
    }
    let content = value.trim().strip_prefix('(')?.strip_suffix(')')?;
    let (path, scale) = if let Some((scale, path)) = content.split_once(',') {
        (path, scale.trim().parse::<u8>().ok()?)
    } else {
        (content, 1)
    };
    (1..=31)
        .contains(&scale)
        .then_some((path, scale, Path::parse(path)?))
}

#[cfg(test)]
pub fn clip_drawings(cue: &Cue) -> impl Iterator<Item = Drawing> + '_ {
    clip_drawings_at(cue, cue.start)
}
pub fn clip_drawings_at(cue: &Cue, time: f64) -> impl Iterator<Item = Drawing> + '_ {
    let local = cue.local(time);
    let formatting = cue
        .layout
        .formatting
        .iter()
        .enumerate()
        .flat_map(move |(block, markup)| {
            markup
                .changes
                .iter()
                .enumerate()
                .filter_map(move |(index, change)| {
                    let Change::Mask(mask) = change else {
                        return None;
                    };
                    Some(Drawing {
                        bytes: 0..0,
                        scale: 1,
                        baseline: 0.0,
                        path: Path::from_geometry(&mask.path_at(local)),
                        clip: Some(block),
                        native: true,
                        formatting: Some((block, index)),
                    })
                })
        });
    formatting.chain(
        cue.layout
            .ass_overrides
            .iter()
            .enumerate()
            .flat_map(|(block, tag)| {
                let native = tag.mask.as_ref().map(|mask| Drawing {
                    bytes: 0..0,
                    scale: 1,
                    baseline: 0.0,
                    path: Path::from_geometry(&mask.path),
                    clip: Some(block),
                    native: true,
                    formatting: None,
                });
                native
                    .into_iter()
                    .chain(tags_iter(&tag.code).filter_map(move |(name, value)| {
                        let (source, scale, path) = vector_clip(name, value)?;
                        let bytes = source.as_ptr() as usize - tag.code.as_ptr() as usize;
                        Some(Drawing {
                            bytes: bytes..bytes + source.len(),
                            scale,
                            baseline: 0.0,
                            path,
                            clip: Some(block),
                            native: false,
                            formatting: None,
                        })
                    }))
            }),
    )
}

pub fn clip_inverse(cue: &Cue) -> Option<bool> {
    cue.layout
        .formatting
        .iter()
        .flat_map(|block| &block.changes)
        .find_map(|change| match change {
            Change::Mask(mask) => Some(mask.inverse),
            _ => None,
        })
        .or_else(|| {
            cue.layout.ass_overrides.iter().find_map(|tag| {
                tag.mask.as_ref().map(|mask| mask.inverse).or_else(|| {
                    tags_iter(&tag.code)
                        .find_map(|(name, value)| vector_clip(name, value).map(|_| name == "iclip"))
                })
            })
        })
}

pub fn set_mask(cue: &mut Cue, path: Geometry, at: f64, auto_key: bool) -> bool {
    if let Some(mask) = cue
        .layout
        .formatting
        .iter_mut()
        .flat_map(|b| &mut b.changes)
        .find_map(|op| match op {
            Change::Mask(mask) => Some(mask),
            _ => None,
        })
        .or_else(|| {
            cue.layout
                .ass_overrides
                .iter_mut()
                .find_map(|tag| tag.mask.as_mut())
        })
    {
        if !mask.keys.is_empty() && !mask.path.matches_topology(&path) {
            return false;
        }
        let animate = auto_key && mask.path.matches_topology(&path);
        mask.edit_path(at, path, animate);
        return true;
    }
    let inverse = clip_inverse(cue).unwrap_or(cue.layout.inverse_clip);
    change_clip(cue, None);
    cue.layout.inverse_clip = false;
    for property in crate::model::Property::CLIP {
        cue.tracks.remove(property);
    }
    let mask = Mask {
        geometry: path.into(),
        inverse,
    };
    if cue.ass_event.is_some() {
        cue.layout.ass_overrides.insert(
            0,
            AssOverride {
                character: 0,
                code: String::new(),
                mask: Some(mask),
            },
        );
    } else {
        cue.layout.formatting.insert(
            0,
            FormatChange {
                character: 0,
                changes: vec![Change::Mask(mask)],
            },
        );
    }
    true
}

pub fn change_clip(cue: &mut Cue, inverse: Option<bool>) {
    for block in &mut cue.layout.formatting {
        block.changes.retain_mut(|change| {
            let Change::Mask(mask) = change else {
                return true;
            };
            if let Some(inverse) = inverse {
                mask.inverse = inverse;
                true
            } else {
                false
            }
        });
    }
    cue.layout
        .formatting
        .retain(|block| !block.changes.is_empty());
    for tag in &mut cue.layout.ass_overrides {
        if let Some(mask) = &mut tag.mask {
            if let Some(inverse) = inverse {
                mask.inverse = inverse;
            } else {
                tag.mask = None;
            }
        }
        let edits: Vec<_> = tags_iter(&tag.code)
            .filter_map(|(name, value)| {
                vector_clip(name, value)?;
                let at = name.as_ptr() as usize - tag.code.as_ptr() as usize;
                Some(match inverse {
                    Some(inverse) => (at..at + name.len(), if inverse { "iclip" } else { "clip" }),
                    None => (at - 1..at + name.len() + value.len(), ""),
                })
            })
            .collect();
        for (range, code) in edits.into_iter().rev() {
            tag.code.replace_range(range, code);
        }
    }
    cue.layout
        .ass_overrides
        .retain(|tag| tag.mask.is_some() || !tag.code.is_empty());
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
    fn parses_every_drawing_command_and_rewrites_only_coordinates() {
        let source = "m 0 0 l 10 0 b 13 0 20 1 20 8 n 13 9 s 0 4 2 4 2 7 p 0 8 c";
        let path = Path::parse(source).unwrap();
        assert_eq!(path.commands.len(), 7);
        let mut points: Vec<_> = path.vertices.iter().map(|v| v.position).collect();
        points[1] = [11.5, 0.0];
        assert_eq!(
            path.with_positions(source, &points),
            source.replacen("10 0", "11.5 0", 1)
        );
        assert!(Path::parse("m0 0l100-10 2.5e1 1").is_some());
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
        let drawing = drawings_at(&cue, cue.start).next().unwrap();
        assert_eq!(drawing.scale, 2);
        assert_eq!(drawing.baseline, 3.0);
        assert_eq!(&cue.text[drawing.bytes], "m 0 0 l 10 0 10 10");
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
        let drawing = drawings_at(&cue, cue.start).next().unwrap();
        drawing.edit(
            &mut cue,
            &[[1.5, 2.0], [25.0, 0.0], [25.0, 20.0], [0.0, 20.0]],
            0.0,
            false,
        );
        assert_eq!(cue.shape.unwrap().path.points().next(), Some([1.5, 2.0]));
        assert!(cue.text.is_empty());
    }

    #[test]
    fn redrawing_an_animated_mask_preserves_the_other_keys() {
        let mut cue = Cue::new(1, 0.0, 2.0, "Text");
        let triangle = |x| Geometry::polygon(&[[x, 0.], [10., 0.], [10., 10.]]);
        assert!(set_mask(&mut cue, triangle(0.), 0., false));
        assert!(set_mask(&mut cue, triangle(4.), 1., true));
        let before = cue.clone();
        let quad = Geometry::polygon(&[[0., 0.], [10., 0.], [10., 10.], [0., 10.]]);
        assert!(!set_mask(&mut cue, quad, 1., true));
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
        let drawing = clip_drawings(&cue).next().unwrap();
        let mask = cue.layout.ass_overrides[1].mask.as_ref().unwrap();
        assert_eq!(mask_code(mask), r"\iclip(m 0 0 l 5 0 5 5)");
        assert_eq!(mask.path.points().nth(1), Some([5.0, 0.0]));
        drawing.edit(&mut cue, &[[2.0, 3.0], [5.0, 0.0], [5.0, 5.0]], 0.0, false);
        change_clip(&mut cue, Some(false));
        let mask = cue.layout.ass_overrides[1].mask.as_ref().unwrap();
        assert_eq!(mask_code(mask), r"\clip(m 2 3 l 5 0 5 5)");
        change_clip(&mut cue, None);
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
        let clip = clip_drawings(&cue).next().unwrap();
        assert_eq!(clip.scale, 2);
        clip.edit(
            &mut cue,
            &[[1.0, 1.0], [10.0, 0.0], [10.0, 10.0]],
            0.0,
            false,
        );
        assert!(cue.layout.ass_overrides[0].code.contains("m 1 1"));
        assert_eq!(clip_inverse(&cue), Some(true));
        change_clip(&mut cue, Some(false));
        assert_eq!(clip_inverse(&cue), Some(false));
        change_clip(&mut cue, None);
        assert_eq!(cue.layout.ass_overrides[0].code, "\\pos(10,20)\\b1");
    }
}
