use std::sync::{Arc, mpsc};

use gpui::{Bounds, Pixels, Point, RenderImage, Window, point, size};

use crate::libass::{self, has_ink};
use crate::model::Project;
use crate::subtitle_tracks::Font;

pub use crate::libass::snapshot;

#[derive(PartialEq)]
struct Scene {
    project: Project,
    time: f64,
    dimensions: (u32, u32),
    invert: bool,
    pick: bool,
}

enum Request {
    Fonts(Vec<Font>),
    Render(u64, Arc<Scene>),
}

struct Frame {
    epoch: u64,
    raster: Option<Arc<Raster>>,
    inverted: Option<Arc<RenderImage>>,
    available: bool,
}

struct Raster {
    dimensions: (u32, u32),
    bounds: [u32; 4],
    image: Arc<RenderImage>,
    cue_ids: Vec<u64>,
    ink: Vec<[u32; 4]>,
    hits: Option<Vec<(u64, HitMask)>>,
}

struct HitMask {
    bounds: [u32; 4],
    alpha: Vec<u8>,
}

impl HitMask {
    fn new(overlay: &libass::Overlay) -> Self {
        Self {
            bounds: [overlay.x, overlay.y, overlay.width, overlay.height],
            alpha: overlay
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[3])
                .collect(),
        }
    }

    fn hits(&self, x: i32, y: i32, radius: i32) -> bool {
        has_ink(self.bounds, x, y, radius, |pixel| self.alpha[pixel])
    }
}

pub struct Renderer {
    requests: mpsc::Sender<Request>,
    frames: mpsc::Receiver<Frame>,
    epoch: u64,
    running: bool,
    queued: bool,
    latest: Option<Arc<Scene>>,
    frame: Option<Frame>,
}

impl Renderer {
    pub fn new() -> Self {
        let (requests, receive) = mpsc::channel();
        let (send, frames) = mpsc::channel();
        std::thread::spawn(move || {
            let mut worker = Worker::new(&[]);
            while let Ok(request) = receive.recv() {
                match request {
                    Request::Fonts(fonts) => worker = Worker::new(&fonts),
                    Request::Render(epoch, scene) => {
                        if send.send(worker.render(epoch, &scene)).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Self {
            requests,
            frames,
            epoch: 0,
            running: false,
            queued: false,
            latest: None,
            frame: None,
        }
    }

    pub fn use_fonts(&mut self, fonts: Vec<Font>, window: &mut Window) {
        self.epoch += 1;
        self.latest = None;
        self.queued = false;
        self.replace_frame(None, window);
        let _ = self.requests.send(Request::Fonts(fonts));
    }

    pub fn request(
        &mut self,
        project: Project,
        time: f64,
        dimensions: (u32, u32),
        invert: bool,
        pick: bool,
    ) {
        let time = if project.cues.is_empty() { 0.0 } else { time };
        let scene = Scene {
            project,
            time,
            dimensions,
            invert,
            pick,
        };
        if self.latest.as_deref() == Some(&scene) {
            return;
        }
        self.latest = Some(Arc::new(scene));
        self.queued = true;
        self.start();
    }

    fn start(&mut self) {
        if self.queued
            && !self.running
            && let Some(scene) = self.latest.clone()
        {
            self.queued = false;
            self.running = self
                .requests
                .send(Request::Render(self.epoch, scene))
                .is_ok();
        }
    }

    pub fn busy(&self) -> bool {
        self.running
    }

    pub fn poll(&mut self, window: &mut Window) -> bool {
        let frame = match self.frames.try_recv() {
            Ok(frame) => frame,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.running = false;
                return false;
            }
        };
        self.running = false;
        self.start();
        if frame.epoch != self.epoch {
            return false;
        }
        let changed = self.frame.as_ref().is_none_or(|old| {
            old.available != frame.available
                || old.raster.as_ref().map(|raster| raster.image.id)
                    != frame.raster.as_ref().map(|raster| raster.image.id)
                || old.inverted != frame.inverted
        });
        self.replace_frame(Some(frame), window);
        changed
    }

    fn replace_frame(&mut self, frame: Option<Frame>, window: &mut Window) {
        if let Some(old) = &self.frame {
            let image = |frame: &Frame| frame.raster.as_ref().map(|raster| raster.image.clone());
            let next_image = frame.as_ref().and_then(image);
            if let Some(previous) = image(old)
                && Some(&previous) != next_image.as_ref()
            {
                let _ = window.drop_image(previous);
            }
            if let Some(previous) = &old.inverted
                && Some(previous) != frame.as_ref().and_then(|frame| frame.inverted.as_ref())
            {
                let _ = window.drop_image(previous.clone());
            }
        }
        self.frame = frame;
    }

    pub fn overlay(
        &self,
        frame: Bounds<Pixels>,
    ) -> Option<Option<(Arc<RenderImage>, Bounds<Pixels>)>> {
        if self.running && self.frame.is_none() {
            return Some(None);
        }
        let rendered = self.frame.as_ref().filter(|frame| frame.available)?;
        Some(self.raster(rendered).map(|raster| {
            (
                raster.image.clone(),
                display_bounds(frame, raster.dimensions, raster.bounds),
            )
        }))
    }

    pub fn inverted_image(&self) -> Option<Arc<RenderImage>> {
        let frame = self.frame.as_ref()?;
        self.raster(frame)?;
        frame.inverted.clone()
    }

    fn raster<'a>(&self, frame: &'a Frame) -> Option<&'a Raster> {
        let latest = self.latest.as_ref()?;
        if latest.project.cues.is_empty() {
            return None;
        }
        frame.raster.as_deref().filter(|raster| {
            raster.dimensions == latest.dimensions
                && raster
                    .cue_ids
                    .iter()
                    .copied()
                    .eq(latest.project.cues.iter().map(|cue| cue.id))
        })
    }

    pub fn ink_bands(&self, frame: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
        self.frame
            .as_ref()
            .and_then(|rendered| self.raster(rendered))
            .map_or_else(Vec::new, |raster| {
                raster
                    .ink
                    .iter()
                    .map(|&[left, top, right, bottom]| {
                        display_bounds(
                            frame,
                            raster.dimensions,
                            [left, top, right - left, bottom - top],
                        )
                    })
                    .collect()
            })
    }

    pub fn pick(&self, frame: Bounds<Pixels>, position: Point<Pixels>) -> Option<u64> {
        let raster = self.raster(self.frame.as_ref()?)?;
        let (width, height) = raster.dimensions;
        let from = position - frame.origin;
        let x = (from.x / frame.size.width * width as f32).floor() as i32;
        let y = (from.y / frame.size.height * height as f32).floor() as i32;
        let radius = (2.0 / f32::from(frame.size.width) * width as f32)
            .ceil()
            .clamp(1.0, 16.0) as i32;
        let pixels = raster.image.as_bytes(0)?;
        if !has_ink(raster.bounds, x, y, radius, |pixel| pixels[pixel * 4 + 3]) {
            return None;
        }
        raster
            .hits
            .as_ref()?
            .iter()
            .find_map(|(id, hit)| hit.hits(x, y, radius).then_some(*id))
    }
}

struct Worker {
    ass: Option<libass::Renderer>,
    picker: Option<libass::Renderer>,
    raster: Option<Arc<Raster>>,
    inverted: Option<Arc<RenderImage>>,
    cue_ids: Vec<u64>,
}

impl Worker {
    fn new(fonts: &[Font]) -> Self {
        Self {
            ass: libass::Renderer::new(fonts).ok(),
            picker: None,
            raster: None,
            inverted: None,
            cue_ids: Vec::new(),
        }
    }

    fn render(&mut self, epoch: u64, scene: &Scene) -> Frame {
        let available = self.rasterize(scene);
        Frame {
            epoch,
            available,
            raster: available.then(|| self.raster.clone()).flatten(),
            inverted: (available && scene.invert)
                .then(|| self.inverted.clone())
                .flatten(),
        }
    }

    fn rasterize(&mut self, scene: &Scene) -> bool {
        let Some(ass) = &mut self.ass else {
            return false;
        };
        let Ok(changed) = ass.render(&scene.project, scene.time, scene.dimensions) else {
            return false;
        };
        let ids = scene.project.cues.iter().map(|cue| cue.id);
        let new_cues = !self.cue_ids.iter().copied().eq(ids);
        let missing_hits = scene.pick
            && self
                .raster
                .as_ref()
                .is_some_and(|raster| raster.hits.is_none());
        if changed || new_cues || missing_hits {
            self.cue_ids = scene.project.cues.iter().map(|cue| cue.id).collect();
            if changed {
                self.inverted = None;
            }
            self.raster = ass.overlay().map(|overlay| {
                let hits = scene
                    .pick
                    .then(|| hit_masks(&mut self.picker, ass, overlay, scene));
                let image = if !changed && let Some(raster) = &self.raster {
                    raster.image.clone()
                } else {
                    texture(overlay, false)
                };
                Arc::new(Raster {
                    dimensions: scene.dimensions,
                    bounds: [overlay.x, overlay.y, overlay.width, overlay.height],
                    image,
                    cue_ids: self.cue_ids.clone(),
                    ink: overlay.ink_bands.clone(),
                    hits,
                })
            });
        }
        if scene.invert && self.inverted.is_none() {
            self.inverted = ass.overlay().map(|overlay| texture(overlay, true));
        }
        true
    }
}

fn hit_masks(
    picker: &mut Option<libass::Renderer>,
    ass: &libass::Renderer,
    overlay: &libass::Overlay,
    scene: &Scene,
) -> Vec<(u64, HitMask)> {
    if let [cue] = scene.project.cues.as_slice() {
        return vec![(cue.id, HitMask::new(overlay))];
    }
    if picker.is_none() {
        *picker = ass.fork().ok();
    }
    let Some(picker) = picker else {
        return Vec::new();
    };
    let mut project = scene.project.clone();
    let mut cues = std::mem::take(&mut project.cues);
    cues.sort_unstable_by_key(|cue| (cue.render_layer(), cue.id));
    cues.into_iter()
        .rev()
        .filter_map(|cue| {
            let id = cue.id;
            project.cues.clear();
            project.cues.push(cue);
            picker.render(&project, scene.time, scene.dimensions).ok()?;
            Some((id, HitMask::new(picker.overlay()?)))
        })
        .collect()
}

fn texture(overlay: &libass::Overlay, invert: bool) -> Arc<RenderImage> {
    let mut pixels = overlay.bgra.clone();
    if invert {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            for channel in &mut pixel[..3] {
                *channel = 255 - *channel;
            }
        }
    }
    let frame = image::RgbaImage::from_raw(overlay.width, overlay.height, pixels)
        .expect("libass overlay dimensions match its buffer");
    Arc::new(RenderImage::new(vec![image::Frame::new(frame)]))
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
