use std::sync::Arc;

use gpui::{Bounds, Pixels, Point, RenderImage, Window, point, px, size};

use crate::libass;
use crate::model::Project;

pub use crate::libass::snapshot;

pub struct Renderer {
    ass: libass::Renderer,
    picker: Option<libass::Renderer>,
    texture: Option<Arc<RenderImage>>,
    inverted: Option<Arc<RenderImage>>,
}

impl Renderer {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            ass: libass::Renderer::new(&[])?,
            picker: None,
            texture: None,
            inverted: None,
        })
    }

    pub fn use_fonts(
        &mut self,
        fonts: &[crate::subtitle_tracks::Font],
        window: &mut Window,
    ) -> anyhow::Result<()> {
        self.ass = libass::Renderer::new(fonts)?;
        self.picker = None;
        self.clear_textures(window);
        Ok(())
    }

    fn clear_textures(&mut self, window: &mut Window) {
        if let Some(previous) = self.texture.take() {
            let _ = window.drop_image(previous);
        }
        if let Some(previous) = self.inverted.take() {
            let _ = window.drop_image(previous);
        }
    }

    pub fn inverted_image(&mut self) -> Option<Arc<RenderImage>> {
        let overlay = self.ass.overlay()?;
        Some(
            self.inverted
                .get_or_insert_with(|| {
                    let mut pixels = overlay.bgra.clone();
                    for pixel in pixels.as_chunks_mut::<4>().0 {
                        for channel in &mut pixel[..3] {
                            *channel = 255 - *channel;
                        }
                    }
                    let frame = image::RgbaImage::from_raw(overlay.width, overlay.height, pixels)
                        .expect("libass overlay dimensions match its buffer");
                    Arc::new(RenderImage::new(vec![image::Frame::new(frame)]))
                })
                .clone(),
        )
    }

    pub fn ink_bands(&self, frame: Bounds<Pixels>, factor: f32) -> Vec<Bounds<Pixels>> {
        self.ass.overlay().map_or_else(Vec::new, |overlay| {
            overlay
                .ink_bands
                .iter()
                .map(|&[left, top, right, bottom]| {
                    Bounds::new(
                        frame.origin + point(px(left as f32 / factor), px(top as f32 / factor)),
                        size(
                            px((right - left) as f32 / factor),
                            px((bottom - top) as f32 / factor),
                        ),
                    )
                })
                .collect()
        })
    }

    pub fn pick(
        &mut self,
        mut snapshot: Project,
        time: f64,
        raster: Bounds<Pixels>,
        frame: Bounds<Pixels>,
        position: Point<Pixels>,
        scale: f32,
    ) -> Option<u64> {
        let dims = raster_dimensions(raster, scale);
        if snapshot.cues.is_empty() || dims.0 == 0 || dims.1 == 0 {
            return None;
        }
        let from = position - frame.origin;
        let x = (from.x / frame.size.width * dims.0 as f32).floor() as i32;
        let y = (from.y / frame.size.height * dims.1 as f32).floor() as i32;
        let radius = (px(2.0) / frame.size.width * dims.0 as f32)
            .ceil()
            .clamp(1.0, 16.0) as i32;
        if !self
            .ass
            .overlay()
            .is_some_and(|overlay| overlay.hits(x, y, radius))
        {
            return None;
        }
        if self.picker.is_none() {
            self.picker = self.ass.fork().ok();
        }
        let picker = self.picker.as_mut()?;
        let mut cues = std::mem::take(&mut snapshot.cues);
        cues.sort_unstable_by_key(|cue| (cue.render_layer(), cue.id));
        for cue in cues.into_iter().rev() {
            let id = cue.id;
            snapshot.cues.clear();
            snapshot.cues.push(cue);
            if picker.render(&snapshot, time, dims).is_ok()
                && picker
                    .overlay()
                    .is_some_and(|overlay| overlay.hits(x, y, radius))
            {
                return Some(id);
            }
        }
        None
    }

    pub fn render(
        &mut self,
        project: &Project,
        time: f64,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) -> anyhow::Result<Option<(Arc<RenderImage>, Bounds<Pixels>)>> {
        let factor = window.scale_factor();
        let dims = raster_dimensions(bounds, factor);
        if self.ass.render(project, time, dims)? {
            self.clear_textures(window);
            if let Some(overlay) = self.ass.overlay() {
                let frame =
                    image::RgbaImage::from_raw(overlay.width, overlay.height, overlay.bgra.clone())
                        .expect("libass overlay dimensions match its buffer");
                self.texture = Some(Arc::new(RenderImage::new(vec![image::Frame::new(frame)])));
            }
        }
        Ok(self
            .texture
            .as_ref()
            .zip(self.ass.overlay())
            .map(|(texture, overlay)| {
                let bounds = Bounds::new(
                    bounds.origin
                        + point(px(overlay.x as f32 / factor), px(overlay.y as f32 / factor)),
                    size(
                        px(overlay.width as f32 / factor),
                        px(overlay.height as f32 / factor),
                    ),
                );
                (texture.clone(), bounds)
            }))
    }
}

fn raster_dimensions(bounds: Bounds<Pixels>, factor: f32) -> (u32, u32) {
    (
        (f32::from(bounds.size.width) * factor).ceil() as u32,
        (f32::from(bounds.size.height) * factor).ceil() as u32,
    )
}
