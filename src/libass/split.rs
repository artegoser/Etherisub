use unicode_segmentation::UnicodeSegmentation;

use super::{IMAGE_TYPE_CHARACTER, Image, Overlay, Renderer};
use crate::formats::ass::drawing as ass_drawing;
use crate::formats::ass::source::AssOverride;
use crate::model::{
    Project, Property, Value,
    formatting::{Change, FormatChange},
};

const MARKER_BLUE: u8 = 250;

pub(crate) struct Line {
    pub bounds: [u32; 4],
    pub stops: Vec<(usize, f32)>,
}

pub(crate) struct CueLines {
    pub id: u64,
    pub lines: Vec<Line>,
}

struct Glyph {
    id: u64,
    byte: usize,
    end: usize,
    bounds: Option<[u32; 4]>,
}

pub(crate) fn measure(
    renderer: &mut Renderer,
    project: &Project,
    time: f64,
    dimensions: (u32, u32),
    reference: &Overlay,
    cue_id: Option<u64>,
) -> Vec<CueLines> {
    let mut project = project.clone();
    super::sample_paths(&mut project, time);
    let mut glyphs = Vec::new();
    for cue in &mut project.cues {
        if cue_id.is_some_and(|id| id != cue.id)
            || cue.shape.is_some()
            || ass_drawing::spans(cue).next().is_some()
        {
            continue;
        }
        let mut character = 0;
        for (byte, cluster) in cue.text.grapheme_indices(true) {
            if cluster
                .chars()
                .any(|ch| !ch.is_whitespace() && !ch.is_control())
            {
                let Ok(index) = u16::try_from(glyphs.len() + 1) else {
                    return Vec::new();
                };
                let bgr = u32::from(index) | (u32::from(MARKER_BLUE) << 16);
                if character == 0 {
                    // The initial native formatting is emitted after raw ASS overrides.
                    cue.layout.formatting.insert(
                        cue.layout
                            .formatting
                            .partition_point(|block| block.character == 0),
                        FormatChange {
                            character,
                            changes: [Property::FillColor, Property::SecondaryColor]
                                .map(|property| Change::Property {
                                    property,
                                    value: Value::Rgb(
                                        [index as u8, (index >> 8) as u8, MARKER_BLUE]
                                            .map(f64::from),
                                    ),
                                })
                                .into(),
                        },
                    );
                } else {
                    cue.layout.ass_overrides.push(AssOverride {
                        character,
                        code: format!(r"\1c&H{bgr:06X}&\2c&H{bgr:06X}&"),
                        mask: None,
                    });
                }
                glyphs.push(Glyph {
                    id: cue.id,
                    byte,
                    end: byte + cluster.len(),
                    bounds: None,
                });
            }
            character += cluster.chars().count();
        }
        cue.layout.ass_overrides.sort_by_key(|tag| tag.character);
    }
    if glyphs.is_empty() {
        return Vec::new();
    }
    if renderer
        .render_inspecting(&project, time, dimensions, |image| {
            // SAFETY: libass owns the images and their bitmaps until the render call returns.
            unsafe { collect(image, &mut glyphs) };
        })
        .is_err()
    {
        return Vec::new();
    }
    // Color changes can alter shaping runs. Use the measured positions only
    // when the marked copy retained the ordinary renderer's line geometry.
    if !renderer.overlay().is_some_and(|marked| {
        marked.ink_bands.len() == reference.ink_bands.len()
            && marked
                .ink_bands
                .iter()
                .zip(&reference.ink_bands)
                .all(|(a, b)| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1))
    }) {
        return Vec::new();
    }
    glyphs
        .chunk_by(|a, b| a.id == b.id)
        .filter_map(lines)
        .collect()
}

// SAFETY: The images must still be owned by libass and valid until this function returns.
unsafe fn collect(image: *const Image, glyphs: &mut [Glyph]) {
    let images = std::iter::successors(unsafe { image.as_ref() }, |image| unsafe {
        image.next.as_ref()
    });
    for image in images {
        let [red, green, blue, alpha] = image.color.to_be_bytes();
        let marker = u16::from_le_bytes([red, green]);
        if image.kind != IMAGE_TYPE_CHARACTER
            || blue != MARKER_BLUE
            || alpha == 255
            || marker == 0
            || image.bitmap.is_null()
            || image.width <= 0
            || image.height <= 0
            || image.x < 0
            || image.y < 0
        {
            continue;
        }
        let Some(glyph) = glyphs.get_mut(usize::from(marker - 1)) else {
            continue;
        };
        for row in 0..image.height as usize {
            // SAFETY: libass supplies width visible bytes on every row.
            let mask = unsafe {
                std::slice::from_raw_parts(
                    image.bitmap.add(row * image.stride as usize),
                    image.width as usize,
                )
            };
            if let Some(first) = mask.iter().position(|&value| value >= 32) {
                let last = mask.iter().rposition(|&value| value >= 32).unwrap();
                let y = image.y as u32 + row as u32;
                let bounds = [
                    image.x as u32 + first as u32,
                    y,
                    image.x as u32 + last as u32 + 1,
                    y + 1,
                ];
                glyph.bounds = Some(glyph.bounds.map_or(bounds, |old| union(old, bounds)));
            }
        }
    }
}

fn union(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

fn lines(glyphs: &[Glyph]) -> Option<CueLines> {
    let first = glyphs.first()?;
    let mut previous = first.bounds?;
    let mut row = Line {
        bounds: previous,
        stops: vec![(first.byte, previous[0] as f32)],
    };
    let mut lines = Vec::new();
    let mut rightward = None;
    let mut previous_end = first.end;
    for glyph in &glyphs[1..] {
        let at = glyph.bounds?;
        let down = at[1].saturating_sub(row.bounds[3]);
        if down > (row.bounds[3] - row.bounds[1]) / 5 {
            let rtl = rightward == Some(false);
            row.stops
                .push((previous_end, previous[if rtl { 0 } else { 2 }] as f32));
            lines.push(row);
            row = Line {
                bounds: at,
                stops: vec![(glyph.byte, at[0] as f32)],
            };
            rightward = None;
        } else {
            let right = at[0] + at[2] >= previous[0] + previous[2];
            // At a mixed-direction boundary there are two visual caret
            // locations. Leave that boundary to the native text input.
            if rightward.is_none_or(|old| old == right) {
                let (a, b) = if right {
                    (previous[2], at[0])
                } else {
                    (previous[0], at[2])
                };
                if previous_end < glyph.byte {
                    row.stops.push((previous_end, a as f32));
                    row.stops.push((glyph.byte, b as f32));
                } else {
                    row.stops.push((glyph.byte, (a as f32 + b as f32) / 2.0));
                }
            }
            if rightward.is_none() && !right {
                row.stops[0].1 = previous[2] as f32;
            }
            rightward = Some(right);
            row.bounds = union(row.bounds, at);
        }
        previous = at;
        previous_end = glyph.end;
    }
    let last = glyphs.last()?;
    let end = if rightward == Some(false) {
        previous[0]
    } else {
        previous[2]
    };
    row.stops.push((last.end, end as f32));
    lines.push(row);
    Some(CueLines {
        id: first.id,
        lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendered_stops_survive_color_changes_at_the_start_and_inside_the_cue() -> anyhow::Result<()>
    {
        let Ok(mut original) = Renderer::new(&[]) else {
            return Ok(());
        };
        let text = "Она захочет нам помочь";
        let mut cue = crate::model::Cue::new(1, 0.0, 3.0, text);
        cue.layout.formatting = [0, 4]
            .map(|character| FormatChange {
                character,
                changes: vec![Change::Property {
                    property: Property::FillColor,
                    value: Value::Rgb([21.0, 255.0, 0.0]),
                }],
            })
            .into();
        let mut project = Project::default();
        project.cues.push(cue);
        let mut marked = original.fork()?;
        let dimensions = (1920, 1080);
        original.render(&project, 1.0, dimensions)?;
        let rendered = measure(
            &mut marked,
            &project,
            1.0,
            dimensions,
            original.overlay().unwrap(),
            Some(1),
        );
        let [cue] = rendered.as_slice() else {
            panic!("expected measurements for the colored cue");
        };
        let stops = &cue.lines[0].stops;
        let stop = |byte| stops.iter().find(|&&(at, _)| byte == at).unwrap().1;
        assert!(stop("Она".len()) < stop("Она ".len()));
        assert!(stop("Она ".len()) < stop("Она захочет".len()));
        Ok(())
    }

    #[test]
    fn wrapped_cyrillic_split_stops_follow_the_rendered_letters() -> anyhow::Result<()> {
        let Ok(mut original) = Renderer::new(&[]) else {
            return Ok(());
        };
        let mut marked = original.fork()?;
        let fixture = tempfile::Builder::new().suffix(".ass").tempfile()?;
        let text = "По-хорошему говорю: хорош отсрачивать неизбежное и кайфовать от этого!";
        std::fs::write(
            fixture.path(),
            format!(
                concat!(
                    "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\nWrapStyle: 0\n",
                    "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n",
                    "Style: Default,Tahoma,22,&H00FFFFFF,&H000000FF,&H00000000,&H96000000,0,0,0,0,100,100,0,0,1,2,1,2,10,10,25,204\n",
                    "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
                    "Dialogue: 0,0:00:00.00,0:00:04.00,Default,,74,74,0,,{{\\pos(320,335)}}{}\n",
                ),
                text
            ),
        )?;
        let (project, _) = crate::formats::read(fixture.path())?;
        let dimensions = (1920, 1080);
        original.render(&project, 1.0, dimensions)?;
        let reference = original.overlay().expect("rendered text");
        let measured = measure(&mut marked, &project, 1.0, dimensions, reference, None);
        let [cue] = measured.as_slice() else {
            panic!("expected one measured cue")
        };
        assert!(cue.lines.len() >= 2);
        let boundary = text.find("вать от").unwrap();
        let row = cue.lines.last().unwrap();
        let x = row
            .stops
            .iter()
            .find(|&&(byte, _)| byte == boundary)
            .unwrap()
            .1;
        assert!((row.bounds[0] as f32) < x && x < row.bounds[2] as f32);
        assert_eq!(
            &text[..boundary],
            "По-хорошему говорю: хорош отсрачивать неизбежное и кайфо"
        );
        Ok(())
    }
}
