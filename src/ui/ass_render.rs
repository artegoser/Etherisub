use std::{
    borrow::Cow,
    collections::BTreeMap,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use gpui::{Bounds, ContentMask, Corners, Pixels, Point, RenderImage, Window, point, px, size};

use crate::libass::{self, has_ink};
use crate::model::{Cue, Project, Property, Track, Value, formatting::Change};
use crate::subtitle_tracks::Font;

pub(super) use crate::libass::cue_changes_over_time as changes_over_time;
pub use crate::libass::snapshot_active as snapshot;

const TEXTURE_GUARD: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sync {
    Canvas,
    Video,
    PausedVideo,
}

impl Sync {
    fn accepts(self, rendered: &Scene, requested: &Scene) -> bool {
        match self {
            Self::Canvas => rendered.same_cues(requested),
            Self::Video => rendered.same_overlay(requested),
            Self::PausedVideo => {
                rendered.same_overlay(requested)
                    || (rendered.time == requested.time && rendered.same_cues(requested))
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TextGeometry {
    None,
    Cue(u64),
    All,
}

impl TextGeometry {
    fn covers(self, requested: Self) -> bool {
        requested == Self::None || self == Self::All || self == requested
    }
}

#[derive(PartialEq)]
struct Scene {
    time: f64,
    project: Project,
    dimensions: (u32, u32),
    pick: bool,
    geometry: TextGeometry,
    invert: bool,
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
            && (self.time == other.time || !self.project.cues.iter().any(changes_over_time))
            && self.project == other.project
    }
}

enum Request {
    VideoAssets(Vec<Font>, Option<crate::model::formatting::ColorMatrix>),
    Render(u64, Vec<Arc<Scene>>),
}

#[derive(Clone)]
struct Frame {
    epoch: u64,
    scene: Arc<Scene>,
    raster: Option<Arc<Raster>>,
    inverted: Option<Arc<RenderImage>>,
    available: bool,
    cuts: Option<Arc<Vec<libass::split::CueLines>>>,
}

pub(super) struct VideoPresentation {
    pub image: Arc<RenderImage>,
    pub time: f64,
    scene: Arc<Scene>,
    subtitles: Option<Frame>,
}

// Display only. The incoming episode owns all hit testing and subtitle requests.
struct HeldPreview {
    video: VideoPresentation,
    bounds: Bounds<Pixels>,
    overlay: Option<PreviewOverlay>,
    since: Instant,
}

impl VideoPresentation {
    pub fn project(&self) -> &Project {
        &self.scene.project
    }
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
        let aligned = |size: Pixels, pixels: i32| {
            let size = f32::from(size) * scale / pixels as f32;
            (size - size.round()).abs() < 1e-5
        };
        let bounds = if aligned(self.bounds.size.width, dimensions.width.0)
            && aligned(self.bounds.size.height, dimensions.height.0)
        {
            image_on_pixels(self.bounds, scale)
        } else {
            self.bounds
        };
        let origin = (bounds.origin * scale).map(|p| p.floor() / scale);
        let width = (bounds.size.width * scale).ceil() / scale;
        let height = (bounds.size.height * scale).ceil() / scale;
        let dx = width / dimensions.width.0 as f32;
        let dy = height / dimensions.height.0 as f32;
        let clip = Bounds::new(
            origin + point(dx, dy),
            size(width - dx * 2.0, height - dy * 2.0),
        );
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            let _ = window.paint_image(bounds, Corners::default(), image.clone(), 0, false);
        });
    }
}

pub(super) fn image_on_pixels(bounds: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    // GPUI floors origins and ceils sizes. Keep floating-point division from
    // rounding a device-aligned edge onto the neighboring pixel.
    Bounds::new(
        bounds
            .origin
            .map(|edge| ((edge * scale).round() + px(0.01)) / scale),
        bounds
            .size
            .map(|edge| ((edge * scale).round() - px(0.01)) / scale),
    )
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
    video: Option<VideoPresentation>,
    held: Option<HeldPreview>,
}

impl Renderer {
    pub fn new() -> Self {
        let (requests, receive) = mpsc::channel();
        let (send, frames) = mpsc::channel();
        std::thread::spawn(move || {
            let mut worker = Worker::new(&[]);
            while let Ok(request) = receive.recv() {
                match request {
                    Request::VideoAssets(fonts, matrix) => {
                        worker = Worker::new(&fonts);
                        if let Some(renderer) = &mut worker.ass {
                            renderer.set_video_matrix(matrix);
                        }
                    }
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
            video: None,
            held: None,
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

    pub fn use_video_assets(
        &mut self,
        fonts: Vec<Font>,
        matrix: Option<crate::model::formatting::ColorMatrix>,
        window: &mut Window,
    ) {
        self.reset(window);
        let _ = self.requests.send(Request::VideoAssets(fonts, matrix));
    }

    pub fn request(
        &mut self,
        project: Project,
        time: f64,
        dimensions: (u32, u32),
        pick: bool,
        geometry: TextGeometry,
        invert: bool,
    ) {
        let time = if project.cues.is_empty() { 0.0 } else { time };
        let scene = Scene {
            project,
            time,
            dimensions,
            pick,
            geometry,
            invert,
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
                    pick: false,
                    geometry: TextGeometry::None,
                    invert: false,
                })
            })
            .collect();
        self.start();
    }

    fn cached_for(&self, scene: &Scene, pick: bool) -> Option<&Frame> {
        self.frame.iter().chain(&self.prefetched).find(|frame| {
            frame.epoch == self.epoch
                && (!pick || !scene.pick || frame.scene.pick)
                && (!pick || frame.scene.geometry.covers(scene.geometry))
                && (!pick || !scene.invert || frame.scene.invert)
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

    pub fn poll(&mut self, window: &mut Window, sync: Sync) -> bool {
        let mut changed = self.finish_hold(true, window);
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
            if frame.epoch == self.epoch
                && self
                    .latest
                    .as_ref()
                    .is_some_and(|latest| sync.accepts(&frame.scene, latest))
            {
                changed |= (sync != Sync::Canvas && !self.video_ready(sync))
                    || self.frame.as_ref().is_none_or(|old| {
                        !old.scene.same_cues(&frame.scene)
                            || old.available != frame.available
                            || old.raster.as_ref().map(|raster| raster.image.id)
                                != frame.raster.as_ref().map(|raster| raster.image.id)
                            || old.scene.geometry != frame.scene.geometry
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

    pub fn video_ready(&self, sync: Sync) -> bool {
        self.latest.as_ref().is_some_and(|latest| {
            latest.project.cues.is_empty() || self.current_frame(latest, sync).is_some()
        })
    }

    fn ready_video(
        &self,
        image: Arc<RenderImage>,
        time: f64,
        sync: Sync,
    ) -> Option<VideoPresentation> {
        let latest = self.latest.as_ref()?;
        let subtitles = if latest.project.cues.is_empty() {
            None
        } else {
            Some(self.current_frame(latest, sync)?.clone())
        };
        // A paused edit can display an intermediate raster at the same time.
        // Use the scene that produced it for the selection and other geometry.
        let scene = subtitles.as_ref().map_or_else(
            || latest.clone(),
            |frame| {
                if frame.scene.same_overlay(latest) {
                    latest.clone()
                } else {
                    frame.scene.clone()
                }
            },
        );
        Some(VideoPresentation {
            image,
            time,
            scene,
            subtitles,
        })
    }

    pub fn present_video(
        &mut self,
        image: Arc<RenderImage>,
        time: f64,
        sync: Sync,
        window: &mut Window,
    ) -> Option<Arc<RenderImage>> {
        let old = self.replace_ready_video(image, time, sync)?;
        self.release_presentation(old, window)
    }

    fn replace_ready_video(
        &mut self,
        image: Arc<RenderImage>,
        time: f64,
        sync: Sync,
    ) -> Option<VideoPresentation> {
        let ready = self.ready_video(image, time, sync)?;
        self.video.replace(ready)
    }

    pub fn presented_video(&self) -> Option<&VideoPresentation> {
        self.video.as_ref()
    }

    pub fn hold_for_switch(&mut self, bounds: Bounds<Pixels>, now: Instant) {
        if self.video.is_some() {
            let overlay = self.overlay(bounds, Sync::PausedVideo).flatten();
            self.held = self.video.take().map(|video| HeldPreview {
                video,
                bounds,
                overlay,
                since: now,
            });
        } else if let Some(held) = &mut self.held {
            held.since = now;
        }
    }

    pub fn holding(&self) -> bool {
        self.held.is_some()
    }

    pub fn retains_image(&self, image: &RenderImage) -> bool {
        self.video
            .iter()
            .chain(self.held.iter().map(|held| &held.video))
            .any(|video| video.image.id == image.id)
    }

    pub fn paint_held(&self, window: &mut Window) {
        if let Some(held) = &self.held {
            let _ = window.paint_image(
                image_on_pixels(held.bounds, window.scale_factor()),
                Corners::default(),
                held.video.image.clone(),
                0,
                false,
            );
            if let Some(overlay) = &held.overlay {
                overlay.paint(&overlay.image, window);
            }
        }
    }

    fn take_finished_hold(&mut self, pending: bool, now: Instant) -> Option<VideoPresentation> {
        let held = self.held.as_ref()?;
        if pending
            && self.video.is_none()
            && now.duration_since(held.since) < Duration::from_millis(650)
        {
            return None;
        }
        self.held.take().map(|held| held.video)
    }

    pub fn finish_hold(&mut self, pending: bool, window: &mut Window) -> bool {
        let Some(old) = self.take_finished_hold(pending, Instant::now()) else {
            return false;
        };
        if let Some(image) = self.release_presentation(old, window) {
            let _ = window.drop_image(image);
        }
        true
    }

    pub fn clear_video(&mut self, window: &mut Window) -> Option<Arc<RenderImage>> {
        let old = self.video.take()?;
        self.release_presentation(old, window)
    }

    fn release_presentation(
        &self,
        old: VideoPresentation,
        window: &mut Window,
    ) -> Option<Arc<RenderImage>> {
        if let Some(frame) = old.subtitles {
            self.release_frame(frame, window);
        }
        self.video
            .as_ref()
            .is_none_or(|current| current.image.id != old.image.id)
            .then_some(old.image)
    }

    fn current_frame(&self, latest: &Scene, sync: Sync) -> Option<&Frame> {
        self.cached_for(latest, false).or_else(|| {
            self.frame
                .as_ref()
                .into_iter()
                .chain(
                    self.video
                        .iter()
                        .filter_map(|video| video.subtitles.as_ref()),
                )
                .find(|frame| frame.epoch == self.epoch && sync.accepts(&frame.scene, latest))
        })
    }

    fn release_frame(&self, frame: Frame, window: &mut Window) {
        for image in frame
            .raster
            .iter()
            .map(|raster| &raster.image)
            .chain(frame.inverted.iter())
        {
            if !self
                .frame
                .iter()
                .chain(&self.prefetched)
                .chain(
                    self.held
                        .iter()
                        .filter_map(|held| held.video.subtitles.as_ref()),
                )
                .chain(
                    self.video
                        .iter()
                        .filter_map(|video| video.subtitles.as_ref()),
                )
                .any(|frame| {
                    frame
                        .raster
                        .as_ref()
                        .is_some_and(|raster| raster.image.id == image.id)
                        || frame
                            .inverted
                            .as_ref()
                            .is_some_and(|next| next.id == image.id)
                })
            {
                let _ = window.drop_image(image.clone());
            }
        }
    }

    pub fn overlay(&self, frame: Bounds<Pixels>, sync: Sync) -> Option<Option<PreviewOverlay>> {
        Some(self.display_raster(sync)?.map(|raster| {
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

    fn display_raster(&self, sync: Sync) -> Option<Option<&Raster>> {
        if sync != Sync::Canvas {
            let video = self.video.as_ref()?;
            return match video.subtitles.as_ref() {
                Some(frame) if frame.available => Some(frame.raster.as_deref()),
                Some(_) => None,
                None => Some(None),
            };
        }
        let latest = self.latest.as_ref()?;
        if latest.project.cues.is_empty() {
            return Some(None);
        }
        if self.running && self.frame.is_none() && self.current_frame(latest, sync).is_none() {
            return Some(None);
        }
        // Keep the last complete overlay while the worker renders the new cues.
        // Selection and ink measurements still require the current cue set.
        Some(
            self.display_frame(sync)?
                .raster
                .as_deref()
                .filter(|raster| raster.dimensions == latest.dimensions),
        )
    }

    fn display_frame(&self, sync: Sync) -> Option<&Frame> {
        let frame = if sync == Sync::Canvas {
            let latest = self.latest.as_ref()?;
            if latest.project.cues.is_empty() {
                return None;
            }
            self.current_frame(latest, sync).or(self.frame.as_ref())
        } else {
            self.video.as_ref()?.subtitles.as_ref()
        };
        frame.filter(|frame| frame.available)
    }

    pub fn inverted_image(&self, sync: Sync) -> Option<Arc<RenderImage>> {
        self.display_frame(sync)?.inverted.clone()
    }

    fn geometry_frame(&self, sync: Sync) -> Option<&Frame> {
        if sync == Sync::Canvas {
            self.current_frame(self.latest.as_ref()?, sync)
        } else {
            self.video.as_ref()?.subtitles.as_ref()
        }
    }

    pub fn ink_bands(&self, frame: Bounds<Pixels>, cue_id: u64, sync: Sync) -> Vec<Bounds<Pixels>> {
        let Some(rendered) = self.geometry_frame(sync) else {
            return Vec::new();
        };
        let Some(raster) = rendered.raster.as_deref() else {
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

    pub fn text_lines(
        &self,
        cue: &Cue,
        frame: Bounds<Pixels>,
        sync: Sync,
    ) -> Option<impl Iterator<Item = super::inline_text::RenderedLine> + '_> {
        let rendered = self.geometry_frame(sync)?;
        let source = rendered
            .scene
            .project
            .cues
            .iter()
            .find(|source| source.id == cue.id)?;
        if source.text != cue.text {
            return None;
        }
        let dimensions = rendered.scene.dimensions;
        let cuts = rendered
            .cuts
            .as_ref()?
            .iter()
            .find(|cuts| cuts.id == cue.id)?;
        Some(cuts.lines.iter().map(move |row| {
            let [left, top, right, bottom] = row.bounds;
            super::inline_text::RenderedLine {
                bounds: display_bounds(frame, dimensions, [left, top, right - left, bottom - top]),
                stops: row
                    .stops
                    .iter()
                    .map(|&(byte, x)| {
                        (
                            byte,
                            frame.left() + frame.size.width * (x / dimensions.0 as f32),
                        )
                    })
                    .collect(),
            }
        }))
    }

    pub fn split_hit(
        &self,
        cue: &Cue,
        frame: Bounds<Pixels>,
        position: Point<Pixels>,
        sync: Sync,
    ) -> Option<(usize, Point<Pixels>, Pixels)> {
        let row = self
            .text_lines(cue, frame, sync)?
            .filter(|row| row.bounds.dilate(gpui::px(4.0)).contains(&position))
            .min_by_key(|row| (row.bounds.center().y - position.y).abs())?;
        let (byte, x) = row
            .stops
            .into_iter()
            .min_by_key(|(_, x)| (*x - position.x).abs())?;
        let height = row.bounds.size.height + gpui::px(4.0);
        Some((byte, point(x, row.bounds.center().y - height * 0.5), height))
    }

    pub fn has_rendered_text(&self, sync: Sync) -> bool {
        self.geometry_frame(sync)
            .is_some_and(|frame| frame.available)
    }

    pub fn pick(&self, frame: Bounds<Pixels>, position: Point<Pixels>, sync: Sync) -> Option<u64> {
        let raster = self.geometry_frame(sync)?.raster.as_deref()?;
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
        let cuts = if scene.geometry != TextGeometry::None && available {
            self.ass.as_ref().and_then(|ass| {
                let reference = ass.overlay()?;
                if self.picker.is_none() {
                    self.picker = ass.fork().ok();
                }
                Some(Arc::new(libass::split::measure(
                    self.picker.as_mut()?,
                    &scene.project,
                    scene.time,
                    scene.dimensions,
                    reference,
                    match scene.geometry {
                        TextGeometry::Cue(id) => Some(id),
                        _ => None,
                    },
                )))
            })
        } else {
            None
        };
        let inverted = (available && scene.invert)
            .then(|| self.inverted.clone())
            .flatten();
        Frame {
            epoch,
            scene,
            inverted,
            available,
            cuts,
            raster: available.then(|| self.raster.clone()).flatten(),
        }
    }

    fn rasterize(&mut self, scene: &Scene) -> bool {
        let Some(ass) = &mut self.ass else {
            return false;
        };
        let mut project = Cow::Borrowed(&scene.project);
        if scene
            .project
            .cues
            .iter()
            .any(|cue| cue.paths().any(|shape| !shape.keys.is_empty()))
        {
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
        if changed {
            self.inverted = None;
        }
        if changed || new_cues || missing_hits {
            self.cue_ids = scene.cue_ids().collect();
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
    let mut automatic = BTreeMap::<_, Vec<_>>::new();
    for cue in &project.cues {
        if cue.automatic_placement() {
            automatic.entry(cue.render_layer()).or_default().push(cue);
        }
    }
    let mut cues: Vec<_> = project.cues.iter().collect();
    cues.sort_unstable_by_key(|cue| (cue.render_layer(), cue.id));
    let mut sample = project.clone();
    cues.into_iter()
        .rev()
        .filter_map(|cue| {
            sample.cues.clear();
            if cue.automatic_placement() {
                // Keep the other automatic cues in their original order so
                // libass places this cue as it did in the full scene.
                for &other in &automatic[&cue.render_layer()] {
                    let mut other = other.clone();
                    if other.id != cue.id {
                        hide_pick_context(&mut other);
                    }
                    sample.cues.push(other);
                }
            } else {
                sample.cues.push(cue.clone());
            }
            picker.render(&sample, scene.time, scene.dimensions).ok()?;
            Some((cue.id, HitMask::new(picker.overlay()?)))
        })
        .collect()
}

fn hide_pick_context(cue: &mut Cue) {
    let transparent = Value::Scalar(0.0);
    cue.tracks.insert(
        Property::Opacity,
        Track {
            value: transparent,
            keys: Vec::new(),
        },
    );
    let hide = Change::Property {
        property: Property::Opacity,
        value: transparent,
    };
    for block in &mut cue.layout.formatting {
        // A style reset can restore opacity, and graphics emit ink inside a block.
        for index in (0..block.changes.len()).rev() {
            if matches!(block.changes[index], Change::Graphic(_)) {
                block.changes.insert(index, hide.clone());
            }
        }
        block.changes.push(hide.clone());
    }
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
    fn automatically_stacked_cues_are_pickable_where_they_render() -> anyhow::Result<()> {
        let Ok(ass) = libass::Renderer::new(&[]) else {
            return Ok(());
        };
        let mut project = Project::default();
        project.add(0.0, 3.0, "Stacked caption");
        project.add(0.0, 3.0, "Stacked caption");
        for cue in &mut project.cues {
            cue.layout.automatic_placement = Some(true);
            cue.layout.alignment = 2;
            cue.layout
                .formatting
                .push(crate::model::formatting::FormatChange {
                    character: 2,
                    changes: vec![Change::Property {
                        property: Property::StrokeOpacity,
                        value: Value::Scalar(1.0),
                    }],
                });
            cue.layout
                .formatting
                .push(crate::model::formatting::FormatChange {
                    character: 4,
                    changes: vec![Change::Property {
                        property: Property::FillOpacity,
                        value: Value::Scalar(1.),
                    }],
                });
        }
        project.separate_layer_overlaps();
        let mut worker = Worker::new(&[]);
        worker.ass = Some(ass);
        let scene = Arc::new(Scene {
            time: 1.0,
            project,
            dimensions: (640, 360),
            pick: true,
            geometry: TextGeometry::None,
            invert: false,
        });
        let rendered = worker.render(0, scene.clone());
        let raster = rendered.raster.as_ref().unwrap();
        let hits = raster.hits.as_ref().unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(raster.ink.len(), 2);
        assert_ne!(hits[0].1.ink, hits[1].1.ink);
        for (_, mask) in hits {
            assert_eq!(mask.ink.len(), 1);
            assert!(raster.ink.contains(&mask.ink[0]));
        }
        Ok(())
    }

    #[test]
    fn moving_the_texture_crop_keeps_stationary_pixels_aligned() {
        let scale = 1.25;
        let frame = Bounds::new(point(px(-40.8), px(12.8)), size(px(1024.0), px(576.0)));
        let x = |crop: [u32; 4]| {
            let bounds = image_on_pixels(display_bounds(frame, (640, 360), crop), scale);
            let left = (bounds.left() * scale).floor();
            let width = (bounds.size.width * scale).ceil();
            left + width * ((301 - crop[0]) as f32 / crop[2] as f32)
        };
        assert!((x([241, 150, 300, 120]) - x([287, 155, 110, 75])).abs() < px(0.001));
        assert_eq!(x([301, 155, 110, 75]), px(551.0));
    }

    #[test]
    fn video_waits_for_matching_subtitles_and_can_use_a_prefetched_overlay() {
        let scene = |time, text, animated: bool| {
            let mut project = Project::default();
            project.add(0.0, 3.0, text);
            if animated {
                let track = project.cues[0].track_mut(crate::model::Property::Y);
                track.set_key(0., crate::model::Value::Scalar(1.));
                track.set_key(3., crate::model::Value::Scalar(0.));
            }
            Arc::new(Scene {
                time,
                project,
                dimensions: (640, 360),
                pick: false,
                geometry: TextGeometry::None,
                invert: false,
            })
        };
        let frame = |scene| Frame {
            epoch: 0,
            scene,
            raster: None,
            available: true,
            cuts: None,
            inverted: None,
        };
        let mut renderer = Renderer::new();
        renderer.frame = Some(frame(scene(1.0, "Previous caption", false)));
        let upcoming = scene(2.0, "Next caption", false);
        renderer.latest = Some(upcoming.clone());
        assert!(!renderer.video_ready(Sync::Video));
        renderer.prefetched = vec![frame(upcoming)];
        assert!(renderer.video_ready(Sync::Video));
        renderer.latest = Some(scene(2.04, "Next caption", false));
        assert!(renderer.video_ready(Sync::Video));

        renderer.prefetched = vec![frame(scene(2.0, "Next caption", true))];
        renderer.latest = Some(scene(2.04, "Next caption", true));
        assert!(!renderer.video_ready(Sync::Video));
    }

    #[test]
    fn preview_switches_video_and_subtitles_together_and_measures_the_displayed_caption() {
        let scene = |time, text| {
            let mut project = Project::default();
            project.add(0.0, 3.0, text);
            Arc::new(Scene {
                time,
                project,
                dimensions: (640, 360),
                pick: false,
                geometry: TextGeometry::None,
                invert: false,
            })
        };
        let rendered = |scene, ink| Frame {
            epoch: 0,
            scene,
            raster: Some(Arc::new(Raster {
                dimensions: (640, 360),
                bounds: [0, 0, 1, 1],
                image: Arc::new(RenderImage::new(vec![image::Frame::new(
                    image::RgbaImage::new(1, 1),
                )])),
                ink: vec![ink],
                hits: None,
            })),
            available: true,
            cuts: None,
            inverted: None,
        };
        let mut renderer = Renderer::new();
        let old = scene(1.0, "Caption");
        let id = old.project.cues[0].id;
        renderer.frame = Some(rendered(old, [100, 260, 210, 280]));
        let edited = scene(1.0, "Edited caption");
        renderer.latest = Some(edited.clone());
        let image = || {
            Arc::new(RenderImage::new(vec![image::Frame::new(
                image::RgbaImage::new(1, 1),
            )]))
        };
        let first = image();
        let next = image();

        renderer.replace_ready_video(first.clone(), 1.0, Sync::PausedVideo);
        assert_eq!(
            renderer.presented_video().unwrap().project().cues[0].text,
            "Caption"
        );
        let bounds = |y, height| {
            Bounds::new(
                point(gpui::px(100.0), gpui::px(y)),
                size(gpui::px(110.0), gpui::px(height)),
            )
        };
        let canvas = Bounds::new(
            point(gpui::px(0.0), gpui::px(0.0)),
            size(gpui::px(640.0), gpui::px(360.0)),
        );
        assert_eq!(
            renderer.ink_bands(canvas, id, Sync::PausedVideo),
            [bounds(260.0, 20.0)]
        );
        renderer.prefetched = vec![rendered(edited.clone(), [100, 240, 210, 280])];
        renderer.replace_ready_video(first.clone(), 1.0, Sync::PausedVideo);
        assert_eq!(
            renderer.ink_bands(canvas, id, Sync::PausedVideo),
            [bounds(240.0, 40.0)]
        );

        let pending = scene(2.0, "Another caption");
        renderer.latest = Some(pending.clone());
        renderer.replace_ready_video(next.clone(), 2.0, Sync::Video);
        let visible = renderer.presented_video().unwrap();
        assert_eq!(visible.image.id, first.id);
        assert_eq!(visible.project().cues[0].text, "Edited caption");
        assert_eq!(
            renderer.ink_bands(canvas, id, Sync::Video),
            [bounds(240.0, 40.0)]
        );

        renderer.prefetched = vec![rendered(pending, [100, 200, 210, 230])];
        renderer.replace_ready_video(next.clone(), 2.0, Sync::Video);
        let visible = renderer.presented_video().unwrap();
        assert_eq!(visible.image.id, next.id);
        assert_eq!(visible.project().cues[0].text, "Another caption");
        assert_eq!(
            renderer.ink_bands(canvas, id, Sync::PausedVideo),
            [bounds(200.0, 30.0)]
        );

        // A tab change may reuse the same cue id and timestamp. The previous
        // pair stays visible but must never supply the new tab's hit geometry.
        let now = Instant::now();
        renderer.hold_for_switch(canvas, now);
        renderer.epoch += 1;
        renderer.prefetched.clear();
        renderer.latest = Some(scene(2.0, "Different episode"));
        renderer.replace_ready_video(first.clone(), 2.0, Sync::PausedVideo);
        assert!(renderer.presented_video().is_none());
        assert!(renderer.ink_bands(canvas, id, Sync::PausedVideo).is_empty());
        renderer.hold_for_switch(canvas, now);
        assert!(renderer.take_finished_hold(true, now).is_none());
        let held = renderer.held.as_ref().unwrap();
        assert_eq!(held.video.image.id, next.id);
        assert_eq!(held.video.project().cues[0].text, "Another caption");
        renderer.frame = Some(Frame {
            epoch: renderer.epoch,
            ..rendered(renderer.latest.clone().unwrap(), [100, 220, 210, 250])
        });
        renderer.replace_ready_video(first.clone(), 2.0, Sync::PausedVideo);
        assert!(renderer.take_finished_hold(true, now).is_some());
        assert_eq!(renderer.presented_video().unwrap().image.id, first.id);

        renderer.hold_for_switch(canvas, now);
        assert!(
            renderer
                .take_finished_hold(true, now + Duration::from_secs(1))
                .is_some()
        );
        renderer.replace_ready_video(first, 2.0, Sync::PausedVideo);
        renderer.hold_for_switch(canvas, now);
        assert!(renderer.take_finished_hold(false, now).is_some());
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
                pick: false,
                geometry: TextGeometry::None,
                invert: false,
            })
        };
        let old_scene = scene(Some(1));
        let gap = Frame {
            epoch: 0,
            scene: scene(None),
            raster: None,
            available: true,
            cuts: None,
            inverted: None,
        };
        let overlay = libass::Overlay {
            bgra: vec![255; 4],
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            ink_bands: Vec::new(),
            coverage: None,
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
            available: true,
            cuts: None,
            inverted: None,
        });

        renderer.latest = Some(scene(Some(2)));
        assert!(
            renderer
                .display_raster(Sync::Canvas)
                .is_some_and(|raster| raster.is_some())
        );
        assert!(renderer.geometry_frame(Sync::Canvas).is_none());

        renderer.latest = Some(gap.scene.clone());
        assert!(matches!(renderer.display_raster(Sync::Canvas), Some(None)));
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
            coverage: None,
        };
        for (invert, color) in [(false, [30, 60, 90]), (true, [225, 195, 165])] {
            let image = texture(&overlay, invert);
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
