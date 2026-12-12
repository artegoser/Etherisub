//! TTML text interchange. Use cell units so font sizes follow the viewport.
use super::{
    Report, note,
    timed_text::{self, escape},
};
use crate::model::{
    Cue, Project, Property, Value,
    formatting::Change,
    inline::{self, Emphasis},
    parse_time, timecode,
};
use anyhow::{Context, Result, ensure};
use roxmltree::Node;
use std::{collections::HashMap, io::Write};

const VERTICAL: [&str; 3] = ["after", "center", "before"];
const HORIZONTAL: [&str; 3] = ["left", "center", "right"];
const ROWS: f64 = 15.;

fn approximates_style(cue: &Cue) -> bool {
    let supported = |p: &Property| {
        matches!(
            p,
            Property::FillColor | Property::FillOpacity | Property::Opacity | Property::Size
        )
    };
    cue.layer != 0
        || !cue.layout.actor.is_empty()
        || cue.style.is_some()
        || cue
            .tracks
            .iter()
            .any(|(p, t)| !t.keys.is_empty() || !supported(p))
        || cue
            .layout
            .formatting
            .iter()
            .flat_map(|b| &b.changes)
            .any(|c| match c {
                Change::Animated { .. }
                | Change::Mask(_)
                | Change::RectangleClip { .. }
                | Change::Origin(_)
                | Change::ResetStyle(_) => true,
                Change::Property { property, .. } => !supported(property),
                Change::FontWeight(weight) => !matches!(weight, 400 | 700),
                _ => false,
            })
}

pub(super) fn write(
    project: &Project,
    out: &mut impl Write,
    mut report: Option<&mut Report>,
) -> Result<Vec<&'static str>> {
    let (project, mut warnings) = super::native::project(project);
    writeln!(
        out,
        r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:tts="http://www.w3.org/ns/ttml#styling" xml:lang="" xml:space="preserve"><head><layout>"#
    )?;
    for v in VERTICAL {
        writeln!(
            out,
            r#"<region xml:id="r-{v}" tts:origin="0% 0%" tts:extent="100% 100%" tts:displayAlign="{v}"/>"#
        )?;
    }
    writeln!(out, "</layout></head><body><div>")?;
    let mut issues = Vec::new();
    for cue in project.sorted() {
        let written = timed_text::has_text(cue, &mut issues);
        if written {
            if cue.has_karaoke() {
                note(
                    &mut issues,
                    "TTML exports the full text without karaoke highlighting",
                );
            }
            if approximates_style(cue) {
                note(
                    &mut issues,
                    "TTML samples text styles at cue start and omits exact placement, layers, actors, animation and effects",
                );
            }
            let a = usize::from(cue.layout.alignment - 1);
            let end = cue.end.max(((cue.start * 1000.).round() + 1.) / 1000.);
            write!(
                out,
                r#"<p begin="{}" end="{}" region="r-{}" tts:textAlign="{}">"#,
                timecode(cue.start, '.', 3),
                timecode(end, '.', 3),
                VERTICAL[a / 3],
                HORIZONTAL[a % 3]
            )?;
            for (part, run, _) in timed_text::runs(&project, cue) {
                let [r, g, b] = run.value(Property::FillColor, cue.start).rgb();
                let scalar = |p| run.value(p, cue.start).scalar();
                let alpha = (255. * scalar(Property::Opacity) * scalar(Property::FillOpacity))
                    .round() as u8;
                let size = scalar(Property::Size) * ROWS / f64::from(project.height);
                write!(
                    out,
                    r##"<span tts:color="#{r:02X}{g:02X}{b:02X}{alpha:02X}" tts:fontSize="{size:.6}c""##
                )?;
                if !run.font().is_empty() {
                    write!(
                        out,
                        r#" tts:fontFamily="{}""#,
                        escape(run.font()).replace('"', "&quot;")
                    )?;
                }
                if Emphasis::Bold.active(run) {
                    write!(out, r#" tts:fontWeight="bold""#)?;
                }
                if Emphasis::Italic.active(run) {
                    write!(out, r#" tts:fontStyle="italic""#)?;
                }
                let decoration = match (
                    Emphasis::Underline.active(run),
                    Emphasis::Strike.active(run),
                ) {
                    (true, true) => "underline lineThrough",
                    (true, false) => "underline",
                    (false, true) => "lineThrough",
                    _ => "",
                };
                if !decoration.is_empty() {
                    write!(out, r#" tts:textDecoration="{decoration}""#)?;
                }
                ensure!(
                    part.chars()
                        .chain(run.font().chars())
                        .all(|c| matches!(c, '\t' | '\n' | '\r')
                            || c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}')),
                    "Cue #{} contains characters invalid in XML",
                    cue.id
                );
                write!(out, ">{}</span>", escape(part).replace('\n', "<br/>"))?;
            }
            writeln!(out, "</p>")?;
        }
        timed_text::record(&mut report, &mut warnings, cue, written, &mut issues);
    }
    writeln!(out, "</div></body></tt>")?;
    Ok(warnings)
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

type Styles<'a, 'input> = HashMap<&'a str, Node<'a, 'input>>;

fn inherited<'a>(node: Node<'a, '_>, styles: &Styles<'a, '_>, key: &str) -> Option<&'a str> {
    node.ancestors().find_map(|n| {
        attr(n, key).or_else(|| {
            n.attribute("style")?
                .split_ascii_whitespace()
                .rev()
                .find_map(|id| attr(*styles.get(id)?, key))
        })
    })
}

fn clock(text: &str) -> Result<f64> {
    for (unit, factor) in [("ms", 0.001), ("s", 1.), ("m", 60.), ("h", 3600.)] {
        if let Some(number) = text.strip_suffix(unit) {
            return Ok(parse_time(number).context("Invalid TTML offset")? * factor);
        }
    }
    parse_time(text).with_context(|| format!("Unsupported TTML time {text:?}"))
}

fn interval(node: Node<'_, '_>) -> Result<(f64, f64)> {
    let mut start = 0.;
    let mut end = f64::INFINITY;
    for n in node
        .ancestors()
        .filter(Node::is_element)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        ensure!(
            n.attribute("timeContainer") != Some("seq"),
            "Sequential TTML timing is unsupported"
        );
        if let Some(value) = n.attribute("end") {
            end = end.min(start + clock(value)?);
        }
        if let Some(value) = n.attribute("begin") {
            start += clock(value)?;
        }
        if let Some(value) = n.attribute("dur") {
            end = end.min(start + clock(value)?);
        }
    }
    ensure!(
        end.is_finite() && end > start,
        "TTML paragraph requires a finite end or duration after its start"
    );
    Ok((start, end))
}

fn color(text: &str) -> Option<([u8; 3], u8)> {
    let hex = text.strip_prefix('#')?;
    let value = u32::from_str_radix(hex, 16).ok()?;
    let [a, b, c, d] = value.to_be_bytes();
    match hex.len() {
        6 => Some(([b, c, d], 255)),
        8 => Some(([a, b, c], d)),
        _ => None,
    }
}

pub(super) fn read(text: &str) -> Result<(Project, Vec<&'static str>)> {
    let doc = roxmltree::Document::parse(text)?;
    let root = doc.root_element();
    ensure!(root.has_tag_name("tt"), "Missing TTML root");
    let styles: Styles = doc
        .descendants()
        .filter(|n| n.has_tag_name("style") || n.has_tag_name("region"))
        .filter_map(|n| Some((attr(n, "id")?, n)))
        .collect();
    let mut project = Project::default();
    let mut warnings = Vec::new();
    let rows = attr(root, "cellResolution")
        .and_then(|v| v.split_whitespace().nth(1)?.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.)
        .unwrap_or(ROWS);
    let cell = f64::from(project.height) / rows;
    for p in doc.descendants().filter(|n| n.has_tag_name("p")) {
        let (start, end) = interval(p)?;
        let mut cue = Cue::new(project.cues.len() as u64 + 1, start, end, "");
        let v = inherited(p, &styles, "region")
            .and_then(|id| styles.get(id))
            .and_then(|n| inherited(*n, &styles, "displayAlign"))
            .unwrap_or("after");
        let h = match inherited(p, &styles, "textAlign") {
            Some("left" | "start") => 0,
            Some("right" | "end") => 2,
            _ => 1,
        };
        cue.layout.alignment =
            1 + h + 3 * VERTICAL.iter().position(|&s| s == v).unwrap_or_default() as u8;
        let mut parts = Vec::new();
        let mut space = false;
        for n in p.descendants() {
            if n.has_tag_name("br") {
                cue.text.push('\n');
                space = false;
                continue;
            }
            if n.has_tag_name("span") && ["begin", "end", "dur"].iter().any(|&a| n.has_attribute(a))
            {
                note(
                    &mut warnings,
                    "Timed TTML spans were merged into the parent paragraph",
                );
            }
            if !n.is_text() {
                continue;
            }
            let from = cue.text.len();
            let text = n.text().unwrap_or_default();
            if inherited(n, &styles, "space") == Some("preserve") {
                cue.text.push_str(text);
                space = false;
            } else {
                for c in text.chars() {
                    if matches!(c, ' ' | '\t' | '\r' | '\n') {
                        space = true;
                        continue;
                    }
                    if space && !cue.text.is_empty() && !cue.text.ends_with('\n') {
                        cue.text.push(' ');
                    }
                    space = false;
                    cue.text.push(c);
                }
            }
            if cue.text.len() > from {
                parts.push((from..cue.text.len(), n));
            }
        }
        for (range, n) in parts {
            let style = |key| inherited(n, &styles, key);
            let decor = style("textDecoration").unwrap_or_default();
            for (flag, enabled) in [
                (Emphasis::Bold, style("fontWeight") == Some("bold")),
                (
                    Emphasis::Italic,
                    matches!(style("fontStyle"), Some("italic" | "oblique")),
                ),
                (
                    Emphasis::Underline,
                    decor.split_whitespace().any(|v| v == "underline"),
                ),
                (
                    Emphasis::Strike,
                    decor.split_whitespace().any(|v| v == "lineThrough"),
                ),
            ] {
                if enabled {
                    flag.set(&mut cue, range.clone(), true);
                }
            }
            if let Some(font) = style("fontFamily") {
                inline::set_font(&mut cue, range.clone(), font);
            }
            let mut set = |p: Property, value| {
                if value != p.default_value() {
                    inline::set_value(&mut cue, range.clone(), p, value, start);
                }
            };
            if let Some(text) = style("color") {
                if let Some((rgb, a)) = color(text) {
                    set(Property::FillColor, Value::Rgb(rgb.map(f64::from)));
                    set(Property::FillOpacity, Value::Scalar(f64::from(a) / 255.));
                } else {
                    note(&mut warnings, "Unsupported TTML color values were skipped");
                }
            }
            if let Some(size) = style("fontSize") {
                let px = size
                    .strip_suffix('c')
                    .and_then(parse_time)
                    .map(|s| s * cell)
                    .or_else(|| size.strip_suffix("px").and_then(parse_time));
                if let Some(px) = px {
                    set(Property::Size, Value::Scalar(Property::Size.clamp(px)));
                } else {
                    note(&mut warnings, "Unsupported TTML font sizes were skipped");
                }
            }
        }
        if !cue.text.is_empty() {
            project.cues.push(cue);
        }
    }
    Ok((project, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn styled_text_keeps_unicode_breaks_and_nested_timing() -> Result<()> {
        let text = r##"<tt xmlns:tts="http://www.w3.org/ns/ttml#styling"><head><styling><style xml:id="red" tts:fontStyle="italic" tts:fontFamily="A &amp; B" tts:color="#FF0011" tts:fontSize="1c"/></styling></head><body begin="1s"><div><p begin="250ms" dur="2s" tts:textAlign="right">  Э <span style="red">あ&amp;&lt;</span><br/>done </p></div></body></tt>"##;
        let (p, w) = read(text)?;
        assert!(w.is_empty());
        let mut out = Vec::new();
        write(&p, &mut out, None)?;
        let (q, w) = read(std::str::from_utf8(&out)?)?;
        assert!(w.is_empty());
        q.validate()?;
        let cue = &q.cues[0];
        assert_eq!((cue.start, cue.end), (1.25, 3.25));
        assert_eq!(cue.text, "Э あ&<\ndone");
        assert_eq!(cue.layout.alignment, 3);
        let run = inline::Run::at(cue, 3, &q.styles);
        assert!(Emphasis::Italic.active(run));
        assert_eq!(
            run.value(Property::FillColor, cue.start).rgb(),
            [255, 0, 17]
        );
        assert_eq!(run.value(Property::Size, cue.start).scalar(), 72.);
        assert_eq!(run.font(), "A & B");
        assert!(!Emphasis::Italic.active(inline::Run::at(cue, 0, &q.styles)));
        assert!(read("<tt><body><p begin='1s'>unbounded</p></body></tt>").is_err());
        Ok(())
    }
}
