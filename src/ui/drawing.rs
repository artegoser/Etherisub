use gpui::*;

use super::FONT;
use crate::model::Cue;

pub(super) fn cue_font(cue: &Cue) -> Font {
    let family: SharedString = if cue.font.is_empty() {
        "sans-serif".into()
    } else {
        cue.font.clone().into()
    };
    let mut font = font(family);
    if cue.bold {
        font.weight = FontWeight::BOLD;
    }
    if cue.italic {
        font.style = FontStyle::Italic;
    }
    font
}

pub fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(
        point(px(x), px(y)),
        size(px(width.max(0.0)), px(height.max(0.0))),
    )
}

pub fn fill_rect(window: &mut Window, bounds: Bounds<Pixels>, color: impl Into<Background>) {
    if bounds.size.width > px(0.0) && bounds.size.height > px(0.0) {
        window.paint_quad(fill(bounds, color));
    }
}

fn pixel_snap(position: Pixels, factor: f32) -> Pixels {
    px((f32::from(position) * factor).round() / factor)
}

pub fn snap_pixel(window: &Window, position: Pixels) -> Pixels {
    pixel_snap(position, window.scale_factor())
}

pub fn snap_bounds(window: &Window, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    let snap = |p: Point<Pixels>| p.map(|v| snap_pixel(window, v));
    Bounds::from_corners(snap(bounds.origin), snap(bounds.bottom_right()))
}

pub fn pixel_line(
    window: &mut Window,
    from: Point<Pixels>,
    to: Point<Pixels>,
    color: u32,
    width: f32,
) {
    let bounds = pixel_line_bounds(from, to, width, window.scale_factor());
    fill_rect(window, bounds, rgb(color));
}

fn pixel_line_bounds(
    from: Point<Pixels>,
    to: Point<Pixels>,
    width: f32,
    factor: f32,
) -> Bounds<Pixels> {
    let thickness = (width * factor).round().max(1.0);
    let width = px(thickness / factor);
    let edge = |position| pixel_snap(position - px((thickness - 1.0) / (2.0 * factor)), factor);
    let from = from.map(|p| pixel_snap(p, factor));
    let to = to.map(|p| pixel_snap(p, factor));
    if from.x == to.x {
        Bounds::new(
            point(edge(from.x), from.y.min(to.y)),
            size(width, (to.y - from.y).abs()),
        )
    } else {
        debug_assert_eq!(from.y, to.y);
        Bounds::new(
            point(from.x.min(to.x), edge(from.y)),
            size((to.x - from.x).abs(), width),
        )
    }
}

pub(super) fn edge_hit(
    a: Point<Pixels>,
    b: Point<Pixels>,
    at: Point<Pixels>,
) -> Option<(f64, f64)> {
    let v = b - a;
    let d = at - a;
    let [x, y, dx, dy] = [v.x, v.y, d.x, d.y].map(|n| f64::from(f32::from(n)));
    let len = x * x + y * y;
    if len < 1e-8 {
        return None;
    }
    let t = ((x * dx + y * dy) / len).clamp(0., 1.);
    let distance = (dx - x * t).hypot(dy - y * t);
    (distance <= 7.).then_some((distance, t))
}

pub fn line(window: &mut Window, from: Point<Pixels>, to: Point<Pixels>, color: u32, width: f32) {
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(from);
    path.line_to(to);
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(color));
    }
}

pub fn diamond(window: &mut Window, at: Point<Pixels>, radius: f32, color: u32) {
    let r = px(radius);
    let mut path = PathBuilder::fill();
    path.move_to(point(at.x, at.y - r));
    path.line_to(point(at.x + r, at.y));
    path.line_to(point(at.x, at.y + r));
    path.line_to(point(at.x - r, at.y));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(color));
    }
}

pub fn text_run(len: usize, font: Font, color: Hsla) -> TextRun {
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

pub fn label(
    window: &mut Window,
    cx: &mut App,
    origin: Point<Pixels>,
    content: impl Into<SharedString>,
    font_size: f32,
    color: u32,
    mono: bool,
) {
    let content = content.into();
    let run = text_run(
        content.len(),
        font(if mono { super::MONO } else { FONT }),
        rgb(color).into(),
    );
    let line = window
        .text_system()
        .shape_line(content, px(font_size), &[run], None);
    let _ = line.paint(origin, px(font_size + 4.0), window, cx);
}

pub fn offset(at: Point<Pixels>, x: f32, y: f32) -> Point<Pixels> {
    at + point(px(x), px(y))
}

pub fn contains(bounds: Bounds<Pixels>, at: Point<Pixels>) -> bool {
    bounds.contains(&at)
}

#[cfg(test)]
mod tests {
    use super::{pixel_line_bounds, point, px};

    #[test]
    fn timeline_rules_keep_integral_device_width_at_every_subpixel_phase() {
        for factor in [1.0, 1.25, 1.5, 2.0] {
            for width in [0.7_f32, 1.0, 1.7] {
                let expected = (width * factor).round().max(1.0);
                for step in 0..16 {
                    let at = px(10.0 + step as f32 / 16.0);
                    let vertical =
                        pixel_line_bounds(point(at, px(1.0)), point(at, px(31.0)), width, factor);
                    let horizontal =
                        pixel_line_bounds(point(px(1.0), at), point(px(31.0), at), width, factor);
                    for (origin, thickness) in [
                        (vertical.origin.x, vertical.size.width),
                        (horizontal.origin.y, horizontal.size.height),
                    ] {
                        let physical = f32::from(origin) * factor;
                        assert!((physical - physical.round()).abs() < 1e-5);
                        assert!((f32::from(thickness) * factor - expected).abs() < 1e-5);
                    }
                }
            }
        }
    }
}
