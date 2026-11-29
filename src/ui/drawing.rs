use gpui::*;

use super::FONT;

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
