use std::fmt::Write as _;

use super::{self as ass, arguments, number, tags_iter};
use crate::model::{
    Property, Value,
    formatting::{Change, Highlight, MotionEffect},
};

pub(in crate::formats) fn motion(effect: &str) -> Option<MotionEffect> {
    let mut fields = effect.split(';');
    let name = fields.next()?.trim();
    let mut number_at = || number(fields.next()?);
    if name.eq_ignore_ascii_case("banner") {
        Some(MotionEffect::Marquee {
            step_time: number_at()? / 1000.0,
            left_to_right: number_at().unwrap_or_default() != 0.0,
            edge_fade: number_at().unwrap_or_default(),
        })
    } else if name.eq_ignore_ascii_case("scroll up") || name.eq_ignore_ascii_case("scroll down") {
        Some(MotionEffect::Scroll {
            region: [number_at()?, number_at()?],
            step_time: number_at()? / 1000.0,
            down: name.eq_ignore_ascii_case("scroll down"),
            edge_fade: number_at().unwrap_or_default(),
        })
    } else {
        None
    }
}

pub(in crate::formats) fn effect(motion: &MotionEffect) -> String {
    match motion {
        MotionEffect::Marquee {
            step_time,
            left_to_right,
            edge_fade,
        } => {
            format!(
                "Banner;{};{};{edge_fade}",
                (step_time * 1000.0).round(),
                u8::from(*left_to_right)
            )
        }
        MotionEffect::Scroll {
            region: [top, bottom],
            step_time,
            down,
            edge_fade,
        } => {
            let direction = if *down { "down" } else { "up" };
            format!(
                "Scroll {direction};{top};{bottom};{};{edge_fade}",
                (step_time * 1000.0).round()
            )
        }
    }
}

fn array<const N: usize>(value: &str) -> Option<[f64; N]> {
    arguments(value)
        .map(number)
        .collect::<Option<Vec<_>>>()?
        .try_into()
        .ok()
}

pub(in crate::formats) fn parse(tag: &str, value: &str, depth: u8) -> Option<Change> {
    use Change::*;
    let value = value.trim();
    let result = match tag {
        "fn" => Font(value.to_owned()),
        "b" => FontWeight(match value.parse().ok()? {
            0 => 400,
            1 => 700,
            weight => weight,
        }),
        "i" => Italic(value != "0"),
        "u" => Underline(value != "0"),
        "s" => Strikethrough(value != "0"),
        "fe" => Encoding(value.parse().ok()?),
        "r" => ResetStyle((!value.is_empty()).then(|| value.to_owned())),
        "an" | "a" => Alignment(ass::alignment(tag, value)?),
        "q" => Wrapping(value.parse().ok()?),
        "fs" if value.starts_with(['+', '-']) => FontSizeFactor(1.0 + number(value)? / 10.0),
        "pos" => Position(array(value)?),
        "org" => Origin(array(value)?),
        "move" => {
            let args = arguments(value).map(number).collect::<Option<Vec<_>>>()?;
            let (start, end, interval) = match args.as_slice() {
                &[x, y, a, b] => ([x, y], [a, b], None),
                &[x, y, a, b, t1, t2] => ([x, y], [a, b], Some([t1 / 1000.0, t2 / 1000.0])),
                _ => return None,
            };
            Motion {
                start,
                end,
                interval,
            }
        }
        "clip" | "iclip" => {
            let inverse = tag == "iclip";
            if let Some(bounds) = array(value) {
                RectangleClip { bounds, inverse }
            } else {
                let (_, scale, path) = super::drawing::vector_clip(tag, value)?;
                let precision = scale - 1;
                let mut path = path.into_geometry();
                let unit = 2.0_f64.powi(-i32::from(precision));
                path.map_points(|point| point.map(|coordinate| coordinate * unit));
                Mask(crate::model::vector::Mask {
                    path,
                    inverse,
                    precision,
                })
            }
        }
        "fad" => {
            let [enter, exit] = array(value)?;
            Fade {
                enter: enter / 1000.0,
                exit: exit / 1000.0,
            }
        }
        "fade" => {
            let [a, b, c, t1, t2, t3, t4] = array(value)?;
            OpacityEnvelope {
                values: [a, b, c].map(|v| 1.0 - v / 255.0),
                times: [t1, t2, t3, t4].map(|v| v / 1000.0),
            }
        }
        "t" if depth < 8 => {
            let (params, changes) = value
                .strip_prefix('(')?
                .strip_suffix(')')?
                .split_once('\\')?;
            let params: Vec<_> = params
                .trim_end_matches(',')
                .split(',')
                .filter_map(number)
                .collect();
            let (interval, exponent) = match params.as_slice() {
                &[a, b, exponent] => (Some([a / 1000.0, b / 1000.0]), exponent),
                &[a, b] => (Some([a / 1000.0, b / 1000.0]), 1.0),
                &[exponent] => (None, exponent),
                [] => (None, 1.0),
                _ => return None,
            };
            let changes = format!("\\{changes}");
            let target: Vec<_> = tags_iter(&changes)
                .flat_map(|(tag, value)| parse_all(tag, value, depth + 1))
                .collect();
            if target.is_empty() {
                return None;
            }
            Transition {
                interval,
                exponent,
                target,
            }
        }
        "k" | "kf" | "K" | "ko" | "kt" => Highlight {
            mode: match tag {
                "kf" | "K" => self::Highlight::Sweep,
                "ko" => self::Highlight::Outline,
                "kt" => self::Highlight::Offset,
                _ => self::Highlight::Instant,
            },
            duration: number(value)? / 100.0,
        },
        _ => {
            if value.is_empty() {
                return property_for_tag(tag).map(ResetProperty);
            }
            let (property, value) = ass::values(tag, value)?.into_iter().next()?;
            Property { property, value }
        }
    };
    Some(result)
}

fn property_for_tag(tag: &str) -> Option<Property> {
    ass::values(tag, "0").and_then(|values| values.first().map(|(property, _)| *property))
}

pub(in crate::formats) fn parse_all(tag: &str, value: &str, depth: u8) -> Vec<Change> {
    if matches!(tag, "shad" | "fsc") {
        let Some(value) = number(value) else {
            return Vec::new();
        };
        let (properties, value) = if tag == "fsc" {
            ([Property::ScaleX, Property::ScaleY], value / 100.0)
        } else {
            ([Property::ShadowX, Property::ShadowY], value)
        };
        return properties
            .map(|property| Change::Property {
                property,
                value: Value::Scalar(value),
            })
            .to_vec();
    }
    parse(tag, value, depth).into_iter().collect()
}

fn property_tag(property: Property) -> Option<&'static str> {
    use Property::*;
    Some(match property {
        Size => "fs",
        Spacing => "fsp",
        ScaleX => "fscx",
        ScaleY => "fscy",
        RotationX => "frx",
        RotationY => "fry",
        RotationZ => "frz",
        ShearX => "fax",
        ShearY => "fay",
        Outline => "bord",
        OutlineX => "xbord",
        OutlineY => "ybord",
        ShadowX => "xshad",
        ShadowY => "yshad",
        Blur => "blur",
        EdgeBlur => "be",
        FillColor => "1c",
        SecondaryColor => "2c",
        StrokeColor => "3c",
        ShadowColor => "4c",
        Opacity => "alpha",
        FillOpacity => "1a",
        SecondaryOpacity => "2a",
        StrokeOpacity => "3a",
        ShadowOpacity => "4a",
        _ => return None,
    })
}

pub(super) fn needs_retiming(change: &Change) -> bool {
    matches!(
        change,
        Change::Motion { .. }
            | Change::Fade { .. }
            | Change::OpacityEnvelope { .. }
            | Change::Transition { .. }
    )
}

// Each sampled dialogue starts a new ASS clock. Keep animation times relative
// to the original cue, including implicit intervals that span the whole cue.
pub(super) fn write_sample(change: &Change, out: &mut String, local: f64, duration: f64) {
    let relative = |time: f64| time - local;
    match change {
        Change::Motion { .. } => {
            if let Some(position) = change.position_at(local, duration) {
                write(&Change::Position(position), out);
            }
        }
        Change::Fade { enter, exit } => write(
            &Change::OpacityEnvelope {
                values: [0.0, 1.0, 0.0],
                times: [0.0, *enter, duration - exit, duration].map(relative),
            },
            out,
        ),
        Change::OpacityEnvelope { values, times } => write(
            &Change::OpacityEnvelope {
                values: *values,
                times: times.map(relative),
            },
            out,
        ),
        Change::Transition {
            interval,
            exponent,
            target,
        } => {
            let [from, to] = interval.unwrap_or([0.0, duration]).map(relative);
            // ASS treats a zero end time as the duration of this dialogue.
            let end = if millis(to) == 0.0 { -1.0 } else { millis(to) };
            let _ = write!(out, r"\t({},{end},{exponent},", millis(from).min(end));
            for change in target {
                write_sample(change, out, local, duration);
            }
            out.push(')');
        }
        _ => write(change, out),
    }
}

fn millis(seconds: f64) -> f64 {
    (seconds * 1000.0).round()
}

pub(in crate::formats) fn write(change: &Change, out: &mut String) {
    use Change::*;
    let _ = match change {
        Property { property, value } => {
            let Some(tag) = property_tag(*property) else {
                return;
            };
            match value {
                Value::Rgb(_) => {
                    let [r, g, b] = value.rgb();
                    write!(out, r"\{tag}&H{b:02X}{g:02X}{r:02X}&")
                }
                Value::Scalar(value) if tag.ends_with('a') => {
                    write!(
                        out,
                        r"\{tag}&H{:02X}&",
                        ((1.0 - value) * 255.0).round() as u8
                    )
                }
                Value::Scalar(value) if tag.starts_with("fsc") => {
                    write!(out, r"\{tag}{}", value * 100.0)
                }
                Value::Scalar(value) => write!(out, r"\{tag}{value}"),
            }
        }
        ResetProperty(property) => {
            let Some(tag) = property_tag(*property) else {
                return;
            };
            write!(out, r"\{tag}")
        }
        Font(font) => write!(
            out,
            r"\fn{}",
            font.replace(['\\', '{', '}', '\n', '\r'], "")
        ),
        FontWeight(weight) => write!(
            out,
            r"\b{}",
            match weight {
                400 => 0,
                700 => 1,
                weight => *weight,
            }
        ),
        Italic(value) => write!(out, r"\i{}", u8::from(*value)),
        Underline(value) => write!(out, r"\u{}", u8::from(*value)),
        Strikethrough(value) => write!(out, r"\s{}", u8::from(*value)),
        FontSizeFactor(factor) => write!(out, r"\fs{:+.6}", (factor - 1.0) * 10.0),
        Encoding(value) => write!(out, r"\fe{value}"),
        ResetStyle(name) => write!(
            out,
            r"\r{}",
            name.as_deref()
                .unwrap_or("")
                .replace(['\\', '{', '}', '\n', '\r'], "")
        ),
        Alignment(value) => write!(out, r"\an{value}"),
        Wrapping(value) => write!(out, r"\q{value}"),
        Position([x, y]) => write!(out, r"\pos({x},{y})"),
        Origin([x, y]) => write!(out, r"\org({x},{y})"),
        Motion {
            start: [x, y],
            end: [a, b],
            interval,
        } => {
            if let Some([t1, t2]) = interval {
                write!(
                    out,
                    r"\move({x},{y},{a},{b},{},{})",
                    millis(*t1),
                    millis(*t2)
                )
            } else {
                write!(out, r"\move({x},{y},{a},{b})")
            }
        }
        RectangleClip {
            bounds: [l, t, r, b],
            inverse,
        } => {
            let tag = if *inverse { "iclip" } else { "clip" };
            write!(out, r"\{tag}({l},{t},{r},{b})")
        }
        Mask(mask) => write!(out, "{}", super::drawing::mask_code(mask)),
        Graphic(_) => return,
        Fade { enter, exit } => write!(out, r"\fad({},{})", millis(*enter), millis(*exit)),
        OpacityEnvelope { values, times } => {
            let [a, b, c] = values.map(|v| ((1.0 - v) * 255.0).round() as u8);
            let [t1, t2, t3, t4] = times.map(millis);
            write!(out, r"\fade({a},{b},{c},{t1},{t2},{t3},{t4})")
        }
        Transition {
            interval,
            exponent,
            target,
        } => {
            out.push_str(r"\t(");
            if let Some([t1, t2]) = interval {
                let _ = write!(out, "{},{},", millis(*t1), millis(*t2));
            }
            if *exponent != 1.0 {
                let _ = write!(out, "{exponent},");
            }
            for change in target {
                write(change, out);
            }
            out.write_char(')')
        }
        Highlight { mode, duration } => {
            let tag = match mode {
                self::Highlight::Instant => "k",
                self::Highlight::Sweep => "kf",
                self::Highlight::Outline => "ko",
                self::Highlight::Offset => "kt",
            };
            write!(out, r"\{tag}{}", (duration * 100.0).round())
        }
    };
}
