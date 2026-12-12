use crate::model::Property;
use std::collections::BTreeSet;

/// Fields that share a unit switch. Each axis uses its own frame dimension.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub(in crate::ui) enum Length {
    Position,
    Origin,
    Clip,
    Width,
    Shape,
    Baseline,
    Point,
    Margin,
    Font,
    Spacing,
    Outline,
    Shadow,
    Blur,
    Feather,
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct FrameUnits<'a> {
    pub size: [u32; 2],
    pub percent: &'a BTreeSet<Length>,
}

impl FrameUnits<'_> {
    pub fn pixels(self, group: Length, axis: usize) -> NumberFormat {
        self.length(group, axis, false)
    }

    fn length(self, group: Length, axis: usize, normalized: bool) -> NumberFormat {
        let extent = f64::from(self.size[axis]);
        let px = if normalized { extent } else { 1. };
        let percent = if normalized { 100. } else { 100. / extent };
        if self.percent.contains(&group) {
            NumberFormat {
                scale: percent,
                alternate: Some((group, px)),
                ..NumberFormat::fixed("%", 3, 0.025 / percent)
            }
        } else {
            NumberFormat {
                scale: px,
                alternate: Some((group, percent)),
                ..NumberFormat::fixed("px", 2, if normalized { 1. / px } else { 0.25 })
            }
        }
    }

    pub fn property(self, property: Property) -> NumberFormat {
        use Property::*;
        let mut format = match property {
            X | Y => self.length(Length::Position, usize::from(property == Y), true),
            OriginX | OriginY => {
                self.length(Length::Origin, usize::from(property == OriginY), true)
            }
            Width => self.length(Length::Width, 0, true),
            ClipLeft | ClipTop | ClipRight | ClipBottom => self.length(
                Length::Clip,
                usize::from(matches!(property, ClipTop | ClipBottom)),
                true,
            ),
            Size | Spacing | Outline | OutlineX | OutlineY | ShadowX | ShadowY | Blur | Feather => {
                let group = match property {
                    Size => Length::Font,
                    Spacing => Length::Spacing,
                    ShadowX | ShadowY => Length::Shadow,
                    Blur => Length::Blur,
                    Feather => Length::Feather,
                    _ => Length::Outline,
                };
                self.pixels(group, property.pixel_axis().unwrap())
            }
            RotationX | RotationY | RotationZ => NumberFormat::fixed("°", 2, 0.25),
            ShearX | ShearY => NumberFormat::fixed("", 2, 0.01),
            p if p.is_percent() => NumberFormat::percent(),
            _ => NumberFormat::fixed("", 2, 0.25),
        };
        format.limits = property.limits();
        format
    }
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct NumberFormat {
    pub unit: &'static str,
    pub scale: f64,
    pub decimals: usize,
    pub step: f64,
    pub limits: (f64, f64),
    alternate: Option<(Length, f64)>,
}

impl NumberFormat {
    pub const fn fixed(unit: &'static str, decimals: usize, step: f64) -> Self {
        Self {
            unit,
            scale: 1.,
            decimals,
            step,
            limits: (f64::NEG_INFINITY, f64::INFINITY),
            alternate: None,
        }
    }

    pub fn percent() -> Self {
        Self {
            scale: 100.,
            ..Self::fixed("%", 2, 0.0025)
        }
    }

    pub fn switch(self) -> Option<Length> {
        self.alternate.map(|(group, _)| group)
    }

    pub fn parse(self, text: &str) -> Option<f64> {
        let text = text.trim();
        let other = if self.unit == "px" { "%" } else { "px" };
        let (number, scale) = if let Some((_, alternate)) = self.alternate
            && let Some(number) = text.strip_suffix(other)
        {
            (number, alternate)
        } else {
            (text.strip_suffix(self.unit).unwrap_or(text), self.scale)
        };
        let value = number.trim().replace(',', ".").parse::<f64>().ok()? / scale;
        (value.is_finite() && (self.decimals != 0 || value.fract() == 0.0)).then_some(value)
    }

    /// Blurring a rounded display must not write it back over a precise key.
    pub fn changed(self, old: f64, text: &str, value: f64) -> bool {
        value != old && self.format(old) != text.trim()
    }

    pub fn clamp(self, value: f64) -> f64 {
        value.clamp(self.limits.0, self.limits.1)
    }

    pub fn format(self, value: f64) -> String {
        let text = format!("{:.*}", self.decimals, value * self.scale);
        if self.switch().is_some() && text.contains('.') {
            let short = text.trim_end_matches('0').trim_end_matches('.');
            if short == "-0" {
                "0".into()
            } else {
                short.into()
            }
        } else {
            text
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Property::*;

    #[test]
    fn positions_follow_the_frame_and_accept_explicit_units_in_either_mode() {
        let percent = BTreeSet::new();
        for size in [[1280, 720], [1920, 1080], [3840, 2160], [1080, 1920]] {
            let frame = FrameUnits {
                size,
                percent: &percent,
            };
            for (p, axis) in [
                (X, 0),
                (Y, 1),
                (Width, 0),
                (OriginX, 0),
                (OriginY, 1),
                (ClipLeft, 0),
                (ClipRight, 0),
                (ClipTop, 1),
                (ClipBottom, 1),
            ] {
                let pixels = frame.property(p);
                let half = (size[axis] / 2).to_string();
                assert_eq!(pixels.unit, "px");
                assert_eq!(pixels.format(0.5), half);
                assert_eq!(pixels.parse("50 %"), Some(0.5));
                assert_eq!(pixels.parse(&half), Some(0.5));
                let selected = BTreeSet::from([pixels.switch().unwrap()]);
                let relative = FrameUnits {
                    size,
                    percent: &selected,
                }
                .property(p);
                assert_eq!(relative.format(0.5), "50");
                assert_eq!(relative.parse("50,0"), Some(0.5));
                assert_eq!(relative.parse(&format!("{half}px")), Some(0.5));
            }
        }
    }

    #[test]
    fn lengths_convert_on_their_own_axis_and_dimensionless_values_stay_fixed() {
        let percent = BTreeSet::from([Length::Font, Length::Point, Length::Outline]);
        let frame = FrameUnits {
            size: [1920, 1080],
            percent: &percent,
        };
        for p in [Size, Outline, OutlineY, ShadowY, Blur, Feather] {
            assert_eq!(frame.property(p).parse("5%"), Some(54.));
        }
        for p in [Spacing, OutlineX, ShadowX] {
            assert_eq!(frame.property(p).parse("5%"), Some(96.));
        }
        assert_eq!(frame.property(Size).format(54.), "5");
        assert_eq!(frame.property(Outline).format(3.), "0.278");
        assert_eq!(frame.pixels(Length::Point, 0).parse("-192px"), Some(-192.));
        assert_eq!(frame.pixels(Length::Point, 1).parse("25%"), Some(270.));
        assert_eq!(frame.property(ScaleX).parse("120%"), Some(1.2));
        for p in [Opacity, FillOpacity, ScaleY, RotationZ, ShearX, EdgeBlur] {
            assert_eq!(frame.property(p).switch(), None);
            assert_eq!(frame.property(p).parse("40px"), None);
        }
        assert_eq!(frame.property(RotationX).parse("-45°"), Some(-45.));
        for text in ["10px%", "5%px", "4%%", "NaN", "inf", "1e308%"] {
            assert_eq!(frame.property(Size).parse(text), None);
        }
    }

    #[test]
    fn switching_units_cannot_round_a_key_or_hide_a_precise_edit() {
        let selected = BTreeSet::from([Length::Position]);
        let format = FrameUnits {
            size: [1920, 1080],
            percent: &selected,
        }
        .property(X);
        let old = 1. / 3.;
        let text = format.format(old);
        assert_eq!(text, "33.333");
        assert!(!format.changed(old, &text, format.parse(&text).unwrap()));
        assert!(format.changed(old, "33.3334", format.parse("33.3334").unwrap()));
    }
}
