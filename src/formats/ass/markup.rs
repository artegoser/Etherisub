use std::fmt::Write as _;

use super::{self as ass, arguments, number};
use crate::model::{
    Property, Value,
    formatting::{Change, Highlight},
};

pub(super) fn array<const N: usize>(value: &str) -> Option<[f64; N]> {
    arguments(value)
        .map(number)
        .collect::<Option<Vec<_>>>()?
        .try_into()
        .ok()
}

pub(super) fn parse(tag: &str, value: &str) -> Option<Change> {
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
        "org" => Origin(array(value)?),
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
        "k" | "kf" | "K" | "ko" => Highlight {
            mode: match tag {
                "kf" | "K" => self::Highlight::Sweep,
                "ko" => self::Highlight::Outline,
                _ => self::Highlight::Instant,
            },
            start: 0.0,
            end: number(value)?.max(0.0) / 100.0,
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

pub(in crate::formats) fn parse_all(tag: &str, value: &str) -> Vec<Change> {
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
    parse(tag, value).into_iter().collect()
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
        Origin([x, y]) => write!(out, r"\org({x},{y})"),
        RectangleClip {
            bounds: [l, t, r, b],
            inverse,
        } => {
            let tag = if *inverse { "iclip" } else { "clip" };
            write!(out, r"\{tag}({l},{t},{r},{b})")
        }
        Mask(mask) => write!(out, "{}", super::drawing::mask_code(mask)),
        Graphic(_) => return,
        Animated { property, track } => {
            return super::animation::write_inline(*property, track, out);
        }
        Highlight { mode, start, end } => {
            let tag = match mode {
                self::Highlight::Instant => "k",
                self::Highlight::Sweep => "kf",
                self::Highlight::Outline => "ko",
            };
            write!(
                out,
                r"\{tag}{}",
                (end * 100.0).round() - (start * 100.0).round()
            )
        }
    };
}
