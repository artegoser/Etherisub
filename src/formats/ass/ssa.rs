//! SSA v4 has a different style schema, alignment codes and event prefix.
use super::{Cue, CueStyle, Property};
use anyhow::Result;
use std::io::Write;

pub(super) fn alignment(n: u8) -> u8 {
    match n {
        4..=6 => n + 5,
        7..=9 => n - 2,
        _ => n,
    }
}

pub(super) fn styles<'a>(
    out: &mut impl Write,
    styles: impl Iterator<Item = (&'a String, &'a CueStyle)>,
    fallbacks: impl Iterator<Item = (&'a str, u8)>,
) -> Result<()> {
    writeln!(
        out,
        "[V4 Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, TertiaryColour, BackColour, Bold, Italic, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, AlphaLevel, Encoding"
    )?;
    for (name, border) in fallbacks {
        writeln!(
            out,
            "Style: {name},sans-serif,54,16777215,16777215,1184274,0,0,0,{border},3,0,10,0,0,0,0,1"
        )?;
    }
    for (name, style) in styles {
        use Property::*;
        let mut cue = Cue::new(0, 0., 1., "");
        style.apply(&mut cue);
        let color = |p| {
            let [r, g, b] = cue.color(p, 0.);
            u32::from_le_bytes([r, g, b, 0])
        };
        let [left, right, vertical] = style.margins.unwrap_or_default();
        let alpha =
            ((1. - cue.sample(FillOpacity, 0.) * cue.sample(Opacity, 0.)) * 255.).round() as u8;
        let clean = |s: &str| s.replace([',', '\n', '\r'], "");
        writeln!(
            out,
            "Style: {},{},{},{},{},{},{},{},{},{},{},{},{},{left:.0},{right:.0},{vertical:.0},{alpha},1",
            clean(name),
            clean(&cue.font),
            cue.sample(Size, 0.),
            color(FillColor),
            color(SecondaryColor),
            color(StrokeColor),
            color(ShadowColor),
            -i32::from(cue.bold),
            -i32::from(cue.italic),
            cue.layout.border_style,
            cue.sample(Outline, 0.),
            cue.sample(ShadowX, 0.),
            alignment(cue.layout.alignment)
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{
        formats::{self, Format},
        model::{Project, Property},
    };
    #[test]
    fn v4_styles_and_dialogues_round_trip_all_nine_anchors() -> anyhow::Result<()> {
        let mut p = Project::default();
        for n in 1..=9 {
            let id = p.add(f64::from(n), f64::from(n) + 1., "Line, with comma");
            let cue = p.cues.last_mut().unwrap();
            cue.layout.alignment = n;
            cue.italic = true;
            cue.set_value(Property::FillOpacity, cue.start, 0.6);
            p.save_style(id, &format!("Style {n}"), 0.);
        }
        let mut bytes = Vec::new();
        formats::encode(&p, Format::Ssa, &mut bytes)?;
        let text = std::str::from_utf8(&bytes)?;
        assert!(text.contains("ScriptType: v4.00\n"));
        assert!(text.contains("[V4 Styles]"));
        assert!(text.contains("TertiaryColour"));
        assert_eq!(text.matches("Dialogue: Marked=0,").count(), 9);
        let restored = formats::decode(Format::Ssa, text)?.0;
        assert_eq!(restored.styles.len(), 9);
        for (i, cue) in restored.cues.iter().enumerate() {
            assert_eq!(cue.layout.alignment, i as u8 + 1);
            assert_eq!(
                restored.styles[&format!("Style {}", i + 1)].alignment,
                cue.layout.alignment
            );
            assert_eq!(cue.text, "Line, with comma");
            assert!(cue.italic);
            assert!((cue.sample(Property::FillOpacity, cue.start) - 0.6).abs() < 0.01);
        }
        Ok(())
    }
}
