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
    dimensions: (u32, u32),
}

impl Renderer {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            ass: libass::Renderer::new(&[])?,
            picker: None,
            texture: None,
            inverted: None,
            dimensions: (0, 0),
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

    pub fn ink_bands(&self, frame: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
        self.ass.overlay().map_or_else(Vec::new, |overlay| {
            overlay
                .ink_bands
                .iter()
                .map(|&[left, top, right, bottom]| {
                    display_bounds(
                        frame,
                        self.dimensions,
                        [left, top, right - left, bottom - top],
                    )
                })
                .collect()
        })
    }

    pub fn pick(
        &mut self,
        mut snapshot: Project,
        time: f64,
        frame: Bounds<Pixels>,
        position: Point<Pixels>,
    ) -> Option<u64> {
        let dims = self.dimensions;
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
        dimensions: (u32, u32),
        frame: Bounds<Pixels>,
        window: &mut Window,
    ) -> anyhow::Result<Option<(Arc<RenderImage>, Bounds<Pixels>)>> {
        // ASS outlines and shadows can use output pixels independently of PlayRes.
        // Rasterize at source resolution and scale the result with the video.
        let changed = self.ass.render(project, time, dimensions)?;
        self.dimensions = dimensions;
        if changed {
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
                let bounds = display_bounds(
                    frame,
                    dimensions,
                    [overlay.x, overlay.y, overlay.width, overlay.height],
                );
                (texture.clone(), bounds)
            }))
    }
}

fn display_bounds(
    frame: Bounds<Pixels>,
    dimensions: (u32, u32),
    [x, y, width, height]: [u32; 4],
) -> Bounds<Pixels> {
    let sx = frame.size.width / dimensions.0 as f32;
    let sy = frame.size.height / dimensions.1 as f32;
    Bounds::new(
        frame.origin + point(sx * x as f32, sy * y as f32),
        size(sx * width as f32, sy * height as f32),
    )
}
