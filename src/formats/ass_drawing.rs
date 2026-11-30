use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::ops::Range;

use super::ass::tags_iter;
use crate::model::Cue;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    Move,
    MoveOpen,
    Line,
    Bezier,
    Spline,
    Extend,
    Close,
}

impl Command {
    pub(super) fn token(self) -> char {
        match self {
            Self::Move => 'm',
            Self::MoveOpen => 'n',
            Self::Line => 'l',
            Self::Bezier => 'b',
            Self::Spline => 's',
            Self::Extend => 'p',
            Self::Close => 'c',
        }
    }

    fn parse(token: &str) -> Option<Self> {
        Some(match token {
            "m" => Self::Move,
            "n" => Self::MoveOpen,
            "l" => Self::Line,
            "b" => Self::Bezier,
            "s" => Self::Spline,
            "p" => Self::Extend,
            "c" => Self::Close,
            _ => return None,
        })
    }

    fn accepts(self, points: usize) -> bool {
        match self {
            Self::Move | Self::MoveOpen => points == 1,
            Self::Line | Self::Extend => points >= 1,
            Self::Bezier => points >= 3 && points.is_multiple_of(3),
            Self::Spline => points >= 3,
            Self::Close => points == 0,
        }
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
            let command = Command::parse(name)?;
            let from = vertices.len();
            while tokens
                .peek()
                .is_some_and(|(_, next)| Command::parse(next).is_none())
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
                    control: match command {
                        Command::Bezier => index % 3 != 2,
                        Command::Spline | Command::Extend => true,
                        _ => false,
                    },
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

pub fn point_bounds(points: impl Iterator<Item = [f64; 2]>) -> [[f64; 2]; 2] {
    points.fold(
        [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]],
        |[mut min, mut max], position| {
            for axis in 0..2 {
                min[axis] = min[axis].min(position[axis]);
                max[axis] = max[axis].max(position[axis]);
            }
            [min, max]
        },
    )
}

#[derive(Clone, Debug)]
pub struct Drawing {
    pub bytes: Range<usize>,
    pub scale: u8,
    pub baseline: f64,
    pub path: Path,
    pub clip: Option<usize>,
}

impl Drawing {
    pub fn edit(&self, cue: &mut Cue, points: &[[f64; 2]]) {
        if let Some(block) = self.clip {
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

pub fn drawings(cue: &Cue) -> impl Iterator<Item = Drawing> + '_ {
    spans(cue).filter_map(|(bytes, scale, baseline)| {
        let path = Path::parse(&cue.text[bytes.clone()])?;
        Some(Drawing {
            bytes,
            scale,
            baseline,
            path,
            clip: None,
        })
    })
}

fn vector_clip<'a>(name: &str, value: &'a str) -> Option<(&'a str, u8, Path)> {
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

pub fn clip_drawings(cue: &Cue) -> impl Iterator<Item = Drawing> + '_ {
    cue.layout
        .ass_overrides
        .iter()
        .enumerate()
        .flat_map(|(block, tag)| {
            tags_iter(&tag.code).filter_map(move |(name, value)| {
                let (source, scale, path) = vector_clip(name, value)?;
                let bytes = source.as_ptr() as usize - tag.code.as_ptr() as usize;
                Some(Drawing {
                    bytes: bytes..bytes + source.len(),
                    scale,
                    baseline: 0.0,
                    path,
                    clip: Some(block),
                })
            })
        })
}

pub fn clip_inverse(cue: &Cue) -> Option<bool> {
    cue.layout
        .ass_overrides
        .iter()
        .flat_map(|tag| tags_iter(&tag.code))
        .find_map(|(name, value)| vector_clip(name, value).map(|_| name == "iclip"))
}

pub fn change_clip(cue: &mut Cue, inverse: Option<bool>) {
    for tag in &mut cue.layout.ass_overrides {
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
    cue.layout.ass_overrides.retain(|tag| !tag.code.is_empty());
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
    spans(cue).next().is_some() && without_drawings(cue).trim().is_empty()
}

pub fn display_text(cue: &Cue) -> Cow<'_, str> {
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
    use crate::model::AssOverride;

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
            },
            AssOverride {
                character: cue.text.chars().count() - 1,
                code: "\\p0".into(),
            },
        ];
        let drawing = drawings(&cue).next().unwrap();
        assert_eq!(drawing.scale, 2);
        assert_eq!(drawing.baseline, 3.0);
        assert_eq!(&cue.text[drawing.bytes], "m 0 0 l 10 0 10 10");
        assert_eq!(without_drawings(&cue), "αβ");
    }

    #[test]
    fn edits_scaled_vector_clips_without_changing_neighboring_tags() {
        let mut cue = Cue::new(1, 0.0, 1.0, "Text");
        cue.layout.ass_overrides.push(AssOverride {
            character: 0,
            code: "\\pos(10,20)\\iclip(2,m 0 0 l 10 0 10 10)\\b1".into(),
        });
        let clip = clip_drawings(&cue).next().unwrap();
        assert_eq!(clip.scale, 2);
        clip.edit(&mut cue, &[[1.0, 1.0], [10.0, 0.0], [10.0, 10.0]]);
        assert!(cue.layout.ass_overrides[0].code.contains("m 1 1"));
        assert_eq!(clip_inverse(&cue), Some(true));
        change_clip(&mut cue, Some(false));
        assert_eq!(clip_inverse(&cue), Some(false));
        change_clip(&mut cue, None);
        assert_eq!(cue.layout.ass_overrides[0].code, "\\pos(10,20)\\b1");
    }
}
