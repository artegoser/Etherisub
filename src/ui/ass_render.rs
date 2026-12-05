use std::{
    borrow::Cow,
    sync::{Arc, mpsc},
};

use gpui::{Bounds, ContentMask, Corners, Pixels, Point, RenderImage, Window, point, size};

use crate::libass::{self, has_ink};
use crate::model::Project;
use crate::subtitle_tracks::Font;

pub use crate::libass::snapshot_active as snapshot;

const TEXTURE_GUARD: usize = 2;

#[derive(PartialEq)]
struct Scene {
    time: f64,
    project: Project,
    dimensions: (u32, u32),
    invert: bool,
    pick: bool,
}

impl Scene {
    fn cue_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.project.cues.iter().map(|cue| cue.id)
    }

    fn same_cues(&self, other: &Self) -> bool {
        self.dimensions == other.dimensions && self.cue_ids().eq(other.cue_ids())
    }

    fn same_overlay(&self, other: &Self) -> bool {
        self.dimensions == other.dimensions
            && self.invert == other.invert
            && (self.time == other.time || !self.project.cues.iter().any(changes_over_time))
            && self.project == other.project
    }
}

pub(super) fn changes_over_time(cue: &crate::model::Cue) -> bool {
    !cue.layout.effect.is_empty()
        || cue.tracks.values().any(|track| track.keys.len() > 1)
        || cue.shape.as_ref().is_some_and(|shape| shape.keys.len() > 1)
        || cue.layout.ass_overrides.iter().any(|block| {
            [r"\move", r"\t", r"\fad", r"\k", r"\K"]
                .iter()
                .any(|tag| block.code.contains(tag))
        })
}

enum Request {
    Fonts(Vec<Font>),
    Render(u64, Vec<Arc<Scene>>),
}

struct Frame {
    epoch: u64,
    scene: Arc<Scene>,
    raster: Option<Arc<Raster>>,
    inverted: Option<Arc<RenderImage>>,
    available: bool,
}

struct Raster {
    dimensions: (u32, u32),
    bounds: [u32; 4],
    image: Arc<RenderImage>,
    ink: Vec<[u32; 4]>,
    hits: Option<Vec<(u64, HitMask)>>,
}

pub(super) struct PreviewOverlay {
    pub image: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
}

impl PreviewOverlay {
    pub fn paint(&self, image: &Arc<RenderImage>, window: &mut Window) {
        let scale = window.scale_factor();
        let dimensions = image.size(0);
        // Match paint_image's device pixel snapping when clipping the atlas tile edge.
        let origin = (self.bounds.origin * scale).map(|p| p.floor() / scale);
        let width = (self.bounds.size.width * scale).ceil() / scale;
        let height = (self.bounds.size.height * scale).ceil() / scale;
        let dx = width / dimensions.width.0 as f32;
        let dy = height / dimensions.height.0 as f32;
        let clip = Bounds::new(
            origin + point(dx, dy),
            size(width - dx * 2.0, height - dy * 2.0),
        );
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            let _ = window.paint_image(self.bounds, Corners::default(), image.clone(), 0, false);
        });
    }
}

struct HitMask {
    bounds: [u32; 4],
    alpha: Vec<u8>,
    ink: Vec<[u32; 4]>,
}

impl HitMask {
    fn new(overlay: &libass::Overlay) -> Self {
        Self {
            bounds: [overlay.x, overlay.y, overlay.width, overlay.height],
            ink: overlay.ink_bands.clone(),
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
    frames: mpsc::Receiver<(Frame, bool)>,
    epoch: u64,
    running: bool,
    latest: Option<Arc<Scene>>,
    frame: Option<Frame>,
    prefetch: Vec<Arc<Scene>>,
    prefetched: Vec<Frame>,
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
                    Request::Render(epoch, scenes) => {
                        let count = scenes.len();
                        for (index, scene) in scenes.into_iter().enumerate() {
                            let frame = worker.render(epoch, scene);
                            if send.send((frame, index + 1 == count)).is_err() {
                                return;
                            }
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
            latest: None,
            frame: None,
            prefetch: Vec::new(),
            prefetched: Vec::new(),
        }
    }

    pub fn reset(&mut self, window: &mut Window) {
        self.epoch += 1;
        self.latest = None;
        self.prefetch.clear();
        let prefetched = std::mem::take(&mut self.prefetched);
        for frame in prefetched.into_iter().chain(self.frame.take()) {
            self.release_frame(frame, window);
        }
    }

    pub fn use_fonts(&mut self, fonts: Vec<Font>, window: &mut Window) {
        self.reset(window);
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
    }

    pub fn prefetch(&mut self, snapshots: Vec<(Project, f64)>, dimensions: (u32, u32)) {
        self.prefetch = snapshots
            .into_iter()
            .filter(|(project, _)| !project.cues.is_empty())
            .map(|(project, time)| {
                Arc::new(Scene {
                    time,
                    project,
                    dimensions,
                    invert: false,
                    pick: false,
                })
            })
            .collect();
        self.start();
    }

    fn cached_for(&self, scene: &Scene, pick: bool) -> Option<&Frame> {
        self.frame.iter().chain(&self.prefetched).find(|frame| {
            frame.epoch == self.epoch
                && (!pick || !scene.pick || frame.scene.pick)
                && frame.scene.same_overlay(scene)
        })
    }

    fn start(&mut self) {
        if self.running {
            return;
        }
        let mut scenes: Vec<Arc<Scene>> = Vec::new();
        for scene in self.latest.iter().chain(&self.prefetch) {
            if !scene.project.cues.is_empty()
                && self.cached_for(scene, true).is_none()
                && !scenes.iter().any(|queued| queued.same_overlay(scene))
            {
                scenes.push(scene.clone());
            }
        }
        if !scenes.is_empty() {
            self.running = self
                .requests
                .send(Request::Render(self.epoch, scenes))
                .is_ok();
        }
    }

    pub fn busy(&self) -> bool {
        self.running
    }

    pub fn poll(&mut self, window: &mut Window, exact: bool) -> bool {
        let mut changed = false;
        let mut received = false;
        loop {
            let (frame, last) = match self.frames.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.running = false;
                    break;
                }
            };
            received = true;
            self.running = !last;
            if self.matches_current_scene(&frame)
                && (!exact
                    || self
                        .latest
                        .as_ref()
                        .is_some_and(|latest| frame.scene.same_overlay(latest)))
            {
                changed |= (exact && !self.video_ready())
                    || self.frame.as_ref().is_none_or(|old| {
                        !old.scene.same_cues(&frame.scene)
                            || old.available != frame.available
                            || old.raster.as_ref().map(|raster| raster.image.id)
                                != frame.raster.as_ref().map(|raster| raster.image.id)
                            || old.inverted != frame.inverted
                    });
                if let Some(old) = self.frame.replace(frame) {
                    self.release_frame(old, window);
                }
            } else if frame.epoch == self.epoch
                && self
                    .prefetch
                    .iter()
                    .any(|scene| frame.scene.same_overlay(scene))
            {
                self.prefetched.push(frame);
            }
        }
        if received {
            let mut retained = Vec::new();
            let mut expired = Vec::new();
            for frame in self.prefetched.drain(..) {
                if self
                    .latest
                    .iter()
                    .chain(&self.prefetch)
                    .any(|scene| frame.scene.same_overlay(scene))
                {
                    retained.push(frame);
                } else {
                    expired.push(frame);
                }
            }
            self.prefetched = retained;
            for frame in expired {
                self.release_frame(frame, window);
            }
            self.start();
        }
        changed
    }

    pub fn video_ready(&self) -> bool {
        self.latest.as_ref().is_some_and(|latest| {
            latest.project.cues.is_empty() || self.cached_for(latest, false).is_some()
        })
    }

    fn release_frame(&self, frame: Frame, window: &mut Window) {
        for image in frame
            .raster
            .iter()
            .map(|raster| &raster.image)
            .chain(frame.inverted.iter())
        {
            if !self.frame.iter().chain(&self.prefetched).any(|frame| {
                frame
                    .raster
                    .as_ref()
                    .is_some_and(|raster| raster.image.id == image.id)
                    || frame
                        .inverted
                        .as_ref()
                        .is_some_and(|next| next.id == image.id)
            }) {
                let _ = window.drop_image(image.clone());
            }
        }
    }

    pub fn overlay(&self, frame: Bounds<Pixels>) -> Option<Option<PreviewOverlay>> {
        Some(self.display_raster()?.map(|raster| {
            let bounds = display_bounds(frame, raster.dimensions, raster.bounds);
            let dx = frame.size.width * TEXTURE_GUARD as f32 / raster.dimensions.0 as f32;
            let dy = frame.size.height * TEXTURE_GUARD as f32 / raster.dimensions.1 as f32;
            PreviewOverlay {
                image: raster.image.clone(),
                bounds: Bounds::new(
                    bounds.origin - point(dx, dy),
                    bounds.size + size(dx * 2.0, dy * 2.0),
                ),
            }
        }))
    }

    fn matches_current_scene(&self, rendered: &Frame) -> bool {
        rendered.epoch == self.epoch
            && self
                .latest
                .as_ref()
                .is_some_and(|latest| rendered.scene.same_cues(latest))
    }

    fn display_raster(&self) -> Option<Option<&Raster>> {
        let latest = self.latest.as_ref()?;
        if latest.project.cues.is_empty() {
            return Some(None);
        }
        let matched = self.cached_for(latest, false);
        if matched.is_none() && self.running && self.frame.is_none() {
            return Some(None);
        }
        let rendered = matched
            .or(self.frame.as_ref())
            .filter(|frame| frame.available)?;
        // Keep the last complete overlay while the worker renders the new cues.
        // Selection and ink measurements still require the current cue set.
        Some(
            rendered
                .raster
                .as_deref()
                .filter(|raster| raster.dimensions == latest.dimensions),
        )
    }

    pub fn inverted_image(&self) -> Option<Arc<RenderImage>> {
        let frame = self.frame.as_ref()?;
        self.raster(frame)?;
        frame.inverted.clone()
    }

    fn raster<'a>(&self, frame: &'a Frame) -> Option<&'a Raster> {
        frame
            .raster
            .as_deref()
            .filter(|_| self.matches_current_scene(frame))
    }

    pub fn ink_bands(&self, frame: Bounds<Pixels>, cue_id: u64) -> Vec<Bounds<Pixels>> {
        let Some(rendered) = &self.frame else {
            return Vec::new();
        };
        let Some(raster) = self.raster(rendered) else {
            return Vec::new();
        };
        let ink = match rendered.scene.project.cues.as_slice() {
            [cue] if cue.id == cue_id => raster.ink.as_slice(),
            _ => raster
                .hits
                .as_ref()
                .and_then(|hits| {
                    hits.iter()
                        .find(|(id, _)| *id == cue_id)
                        .map(|(_, hit)| hit.ink.as_slice())
                })
                .unwrap_or_default(),
        };
        ink.iter()
            .map(|&[left, top, right, bottom]| {
                display_bounds(
                    frame,
                    raster.dimensions,
                    [left, top, right - left, bottom - top],
                )
            })
            .collect()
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
        let width = raster.bounds[2] as usize;
        if !has_ink(raster.bounds, x, y, radius, |pixel| {
            let column = pixel % width + TEXTURE_GUARD;
            let row = pixel / width + TEXTURE_GUARD;
            let index = row * (width + 2 * TEXTURE_GUARD) + column;
            pixels[index * 4 + 3]
        }) {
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

    fn render(&mut self, epoch: u64, scene: Arc<Scene>) -> Frame {
        let available = self.rasterize(&scene);
        let invert = scene.invert;
        Frame {
            epoch,
            scene,
            available,
            raster: available.then(|| self.raster.clone()).flatten(),
            inverted: (available && invert)
                .then(|| self.inverted.clone())
                .flatten(),
        }
    }

    fn rasterize(&mut self, scene: &Scene) -> bool {
        let Some(ass) = &mut self.ass else {
            return false;
        };
        let mut project = Cow::Borrowed(&scene.project);
        if scene.project.cues.iter().any(|cue| {
            cue.shape
                .as_ref()
                .is_some_and(|shape| !shape.keys.is_empty())
        }) {
            libass::sample_paths(project.to_mut(), scene.time);
        }
        let Ok(changed) = ass.render(&project, scene.time, scene.dimensions) else {
            return false;
        };
        let new_cues = !self.cue_ids.iter().copied().eq(scene.cue_ids());
        let missing_hits = scene.pick
            && self
                .raster
                .as_ref()
                .is_some_and(|raster| raster.hits.is_none());
        if changed || new_cues || missing_hits {
            self.cue_ids = scene.cue_ids().collect();
            if changed {
                self.inverted = None;
            }
            self.raster = ass.overlay().map(|overlay| {
                let hits = scene
                    .pick
                    .then(|| hit_masks(&mut self.picker, ass, overlay, scene, &project));
                let image = if !changed && let Some(raster) = &self.raster {
                    raster.image.clone()
                } else {
                    texture(overlay, false)
                };
                Arc::new(Raster {
                    dimensions: scene.dimensions,
                    bounds: [overlay.x, overlay.y, overlay.width, overlay.height],
                    image,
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
    project: &Project,
) -> Vec<(u64, HitMask)> {
    if let [cue] = project.cues.as_slice() {
        return vec![(cue.id, HitMask::new(overlay))];
    }
    if picker.is_none() {
        *picker = ass.fork().ok();
    }
    let Some(picker) = picker else {
        return Vec::new();
    };
    let mut project = project.clone();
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
    let width = overlay.width as usize;
    let height = overlay.height as usize;
    let stride = width + 2 * TEXTURE_GUARD;
    let rows = height + 2 * TEXTURE_GUARD;
    let mut pixels = vec![0; stride * rows * 4];
    let texels = pixels.as_chunks_mut::<4>().0;
    for (row, source) in overlay
        .bgra
        .as_chunks::<4>()
        .0
        .chunks_exact(width)
        .enumerate()
    {
        let first = (row + TEXTURE_GUARD) * stride + TEXTURE_GUARD;
        let dest = &mut texels[first..first + width];
        dest.copy_from_slice(source);
        if invert {
            for pixel in dest {
                for channel in &mut pixel[..3] {
                    *channel = 255 - *channel;
                }
            }
        }
    }

    // GPUI filters straight alpha. Extend the visible color into transparent neighbors
    // so interpolation across an edge doesn't mix the subtitle with transparent black.
    for row in TEXTURE_GUARD..TEXTURE_GUARD + height {
        let first = row * stride + TEXTURE_GUARD;
        for index in first..first + width {
            let [b, g, r, a] = texels[index];
            if a == 0
                || [index - 1, index + 1, index - stride, index + stride]
                    .into_iter()
                    .all(|neighbor| texels[neighbor][3] != 0)
            {
                continue;
            }
            for start in [index - stride - 1, index - 1, index + stride - 1] {
                for neighbor in &mut texels[start..start + 3] {
                    if neighbor[3] == 0 {
                        neighbor[..3].copy_from_slice(&[b, g, r]);
                    }
                }
            }
        }
    }

    let frame = image::RgbaImage::from_raw(stride as u32, rows as u32, pixels)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_waits_for_matching_subtitles_and_can_use_a_prefetched_overlay() {
        let scene = |time, text, effect: &str| {
            let mut project = Project::default();
            project.add(0.0, 3.0, text);
            project.cues[0].layout.effect = effect.to_owned();
            Arc::new(Scene {
                time,
                project,
                dimensions: (640, 360),
                invert: false,
                pick: false,
            })
        };
        let frame = |scene| Frame {
            epoch: 0,
            scene,
            raster: None,
            inverted: None,
            available: true,
        };
        let mut renderer = Renderer::new();
        renderer.frame = Some(frame(scene(1.0, "Previous caption", "")));
        let upcoming = scene(2.0, "Next caption", "");
        renderer.latest = Some(upcoming.clone());
        assert!(!renderer.video_ready());
        renderer.prefetched = vec![frame(upcoming)];
        assert!(renderer.video_ready());
        renderer.latest = Some(scene(2.04, "Next caption", ""));
        assert!(renderer.video_ready());

        renderer.prefetched = vec![frame(scene(2.0, "Next caption", "Scroll up;0;360;40"))];
        renderer.latest = Some(scene(2.04, "Next caption", "Scroll up;0;360;40"));
        assert!(!renderer.video_ready());
    }

    #[test]
    fn a_pending_cue_transition_keeps_the_last_overlay_visible() {
        let scene = |cue_id| {
            let mut project = Project::default();
            if let Some(id) = cue_id {
                project.add(0.0, 1.0, "Caption");
                project.cues[0].id = id;
            }
            Arc::new(Scene {
                project,
                time: 0.0,
                dimensions: (640, 360),
                invert: false,
                pick: false,
            })
        };
        let old_scene = scene(Some(1));
        let gap = Frame {
            epoch: 0,
            scene: scene(None),
            raster: None,
            inverted: None,
            available: true,
        };
        let overlay = libass::Overlay {
            bgra: vec![255; 4],
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            ink_bands: Vec::new(),
        };
        let mut renderer = Renderer::new();
        renderer.running = true;
        renderer.frame = Some(Frame {
            epoch: 0,
            scene: old_scene,
            raster: Some(Arc::new(Raster {
                dimensions: (640, 360),
                bounds: [0, 0, 1, 1],
                image: texture(&overlay, false),
                ink: Vec::new(),
                hits: None,
            })),
            inverted: None,
            available: true,
        });

        renderer.latest = Some(scene(Some(2)));
        assert!(
            renderer
                .display_raster()
                .is_some_and(|raster| raster.is_some())
        );
        assert!(renderer.raster(renderer.frame.as_ref().unwrap()).is_none());
        assert!(!renderer.matches_current_scene(&gap));

        renderer.latest = Some(gap.scene.clone());
        assert!(matches!(renderer.display_raster(), Some(None)));
        assert!(renderer.matches_current_scene(&gap));
    }

    #[test]
    fn preview_texture_extends_edge_color_without_extending_alpha() {
        let overlay = libass::Overlay {
            bgra: vec![30, 60, 90, 128, 0, 0, 0, 0],
            x: 0,
            y: 0,
            width: 2,
            height: 1,
            ink_bands: Vec::new(),
        };
        for (inverted, color) in [(false, [30, 60, 90]), (true, [225, 195, 165])] {
            let image = texture(&overlay, inverted);
            let stride = image.size(0).width.0 as usize;
            let texels = image.as_bytes(0).unwrap().as_chunks::<4>().0;
            for (index, pixel) in texels.iter().enumerate() {
                let column = index % stride;
                let row = index / stride;
                assert_eq!(
                    pixel[3],
                    if (column, row) == (TEXTURE_GUARD, TEXTURE_GUARD) {
                        128
                    } else {
                        0
                    }
                );
                if column.abs_diff(TEXTURE_GUARD) <= 1 && row.abs_diff(TEXTURE_GUARD) <= 1 {
                    assert_eq!(pixel[..3], color);
                }
            }
        }
    }
}
