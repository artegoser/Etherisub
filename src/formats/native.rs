use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::ass::{self, drawing, fonts, markup};
use super::note;
use crate::formats::ass::source::{AssEvent, AssField, AssLine};
use crate::model::{
    Cue, Project, Property,
    formatting::{Change, ColorMatrix, FontResource, FormatChange},
    track_tools::CueStyle,
    vector::Shape,
};

pub(super) fn project(project: &Project) -> (Cow<'_, Project>, Vec<&'static str>) {
    if project.ass.is_none()
        && project.cues.iter().all(|cue| {
            cue.ass_event.is_none()
                && cue.layout.ass_overrides.is_empty()
                && cue.layout.effect.is_empty()
        })
    {
        return (Cow::Borrowed(project), Vec::new());
    }

    let mut project = project.clone();
    let mut warnings = Vec::new();
    let mut styles = BTreeMap::new();
    if let Some(document) = project.ass.take() {
        let render = Arc::make_mut(&mut project.rendering);
        render.scale_outline_and_shadow.get_or_insert(false);
        let mut section = "";
        let mut columns = Vec::new();
        let mut reference = [None, None];
        let mut lines = document
            .lines
            .iter()
            .filter_map(|line| match line {
                AssLine::Source(text) => Some(text.trim()),
                AssLine::Dialogue(_) => None,
            })
            .peekable();
        while let Some(line) = lines.next() {
            if line.starts_with('[') && line.ends_with(']') {
                section = line;
                columns.clear();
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
                ("[Script Info]", "YCbCr Matrix") => render.color_matrix = color_matrix(value),
                ("[V4+ Styles]" | "[V4 Styles]" | "[V4++ Styles]", "Format") => {
                    columns = value.split(',').map(str::trim).collect();
                }
                ("[V4+ Styles]" | "[V4 Styles]" | "[V4++ Styles]", "Style") => {
                    let row = ass::style_row(&columns, value);
                    if let Some(&name) = row.get("Name") {
                        let mut reference = Cue::new(0, 0.0, 1.0, "");
                        ass::apply_style(&mut reference, &row);
                        let margins = ass::margins(&row, |_| None);
                        styles.insert(name, margins);
                        reference.layout.margins = Some(margins);
                        reference.layout.alignment = row
                            .get("Alignment")
                            .and_then(|v| v.parse().ok())
                            .filter(|v| (1..=9).contains(v))
                            .unwrap_or(2);
                        project
                            .styles
                            .entry(name.to_owned())
                            .or_insert_with(|| CueStyle::from_cue(&reference, 0.0));
                    }
                }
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
                _ => {}
            }
        }
        if let [Some(width), Some(height)] = reference {
            render.reference_size = Some([width, height]);
        }
        render.wrapping.get_or_insert(0);
        // The names are borrowed from the input document.
        convert_cues(&mut project, &styles, &mut warnings);
    } else {
        convert_cues(&mut project, &styles, &mut warnings);
    }
    (Cow::Owned(project), warnings)
}

fn convert_cues(
    project: &mut Project,
    styles: &BTreeMap<&str, [f64; 3]>,
    warnings: &mut Vec<&'static str>,
) {
    let wrap = project.rendering.wrapping.unwrap_or(0);
    let canvas = project.canvas_size().map(f64::from);
    for cue in &mut project.cues {
        if !cue.layout.effect.is_empty() {
            convert_scroll(cue, canvas, warnings);
        }
        let automatic = ass::automatic_placement(cue);
        if let Some(event) = &cue.ass_event {
            let name = event_field(event, "Style").trim();
            let saved = styles.get(name);
            if project.styles.contains_key(name) && cue.shape.is_none() {
                cue.style = Some(name.to_owned());
            }
            let margins = ["MarginL", "MarginR", "MarginV"].map(|field| {
                ass::number(event_field(event, field))
                    .filter(|&v| v != 0.0)
                    .unwrap_or_else(|| {
                        let index = match field {
                            "MarginL" => 0,
                            "MarginR" => 1,
                            _ => 2,
                        };
                        saved.map_or(10.0, |margins| margins[index])
                    })
            });
            cue.layout.margins = Some(margins);
            if !event.field_changed(cue, AssField::Wrap)
                && !cue.layout.ass_overrides.iter().any(|block| {
                    block.character == 0 && ass::tags_iter(&block.code).any(|(tag, _)| tag == "q")
                })
            {
                cue.layout.wrap = wrap;
                cue.layout.wrap_from_project = true;
            } else {
                cue.layout.wrap_from_project = false;
            }
            cue.layout.automatic_placement = Some(automatic);
            if let Some(reset) = &mut cue.original_placement {
                reset.automatic = Some(automatic);
            }
        }

        cue.layout.soft_breaks.extend(
            ass::source_spacing(cue)
                .into_iter()
                .filter_map(|(character, spacing)| (spacing == "\\n").then_some(character)),
        );
        drawing::promote(cue);
        drawing::promote_masks(cue);
        let drawings: Vec<_> = drawing::spans(cue).collect();
        for (bytes, scale, baseline) in &drawings {
            let Some(path) = drawing::Path::parse(&cue.text[bytes.clone()]) else {
                note(warnings, "An invalid vector drawing was omitted");
                continue;
            };
            let precision = scale - 1;
            let unit = 2.0_f64.powi(-i32::from(precision));
            let mut path = path.into_geometry();
            path.map_points(|point| point.map(|coordinate| coordinate * unit));
            cue.layout.formatting.push(FormatChange {
                character: cue.text[..bytes.start].chars().count(),
                changes: vec![Change::Graphic(Shape {
                    kind: path.kind(),
                    geometry: path.into(),
                    baseline: baseline * unit,
                })],
            });
        }
        let source = cue.ass_event.take();
        let edited: BTreeSet<_> = source.as_ref().map_or_else(BTreeSet::new, |event| {
            cue.tracks
                .keys()
                .chain(event.baseline.tracks.keys())
                .copied()
                .filter(|&property| event.track_changed(&cue.tracks, property))
                .collect()
        });
        let mut word_time = 0.0;
        let mut word_anchor = None;
        for block in std::mem::take(&mut cue.layout.ass_overrides) {
            let mut changes = Vec::new();
            let leading = block.character == 0 && source.is_some();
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
                        let tracks = ass::transform_tracks(
                            cue,
                            value,
                            canvas,
                            &changes,
                            &project.styles,
                            warnings,
                        );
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
                        let size =
                            ass::active_track(cue, Property::Size, &changes, &project.styles);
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
                    let style = project
                        .styles
                        .get_key_value(value)
                        .map(|(name, _)| name.clone())
                        .or_else(|| cue.style.clone());
                    changes.push(Change::ResetStyle(style));
                    continue;
                }
                if !leading
                    && let Some(Change::RectangleClip { bounds, inverse }) =
                        markup::parse(tag, value)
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
                    Change::Mask(_) if Property::CLIP.iter().any(|p| edited.contains(p)) => None,
                    other => Some(other),
                }));
            }
            if let Some(mut mask) = block.mask {
                if cue.masks().next().is_none() {
                    cue.layout.inverse_clip = std::mem::take(&mut mask.inverse);
                }
                changes.push(Change::Mask(mask));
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
}

fn convert_scroll(cue: &mut Cue, canvas: [f64; 2], warnings: &mut Vec<&'static str>) {
    let effect = std::mem::take(&mut cue.layout.effect);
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

fn event_field<'a>(event: &'a AssEvent, key: &str) -> &'a str {
    event
        .format
        .iter()
        .zip(&event.values)
        .find_map(|(column, value)| (column == key).then_some(value.as_str()))
        .unwrap_or_default()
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
