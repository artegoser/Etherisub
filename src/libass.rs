use std::ffi::{CString, c_char, c_int, c_longlong, c_uint, c_void};
use std::path::PathBuf;
use std::ptr::{NonNull, null};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use libloading::Library;

use crate::formats;
use crate::formats::ass::source::{AssDocument, AssLine};
use crate::model::{
    Project, Value,
    formatting::{Change, ColorMatrix, FontResource},
};

pub(crate) mod color;
pub(crate) mod split;

#[repr(C)]
struct Image {
    width: c_int,
    height: c_int,
    stride: c_int,
    bitmap: *const u8,
    color: c_uint,
    x: c_int,
    y: c_int,
    next: *const Image,
    kind: c_int,
}

const IMAGE_TYPE_CHARACTER: c_int = 0;

type Object = *mut c_void;

struct Api {
    library_init: unsafe extern "C" fn() -> Object,
    library_done: unsafe extern "C" fn(Object),
    renderer_init: unsafe extern "C" fn(Object) -> Object,
    renderer_done: unsafe extern "C" fn(Object),
    set_frame_size: unsafe extern "C" fn(Object, c_int, c_int),
    set_storage_size: unsafe extern "C" fn(Object, c_int, c_int),
    set_extract_fonts: unsafe extern "C" fn(Object, c_int),
    set_fonts:
        unsafe extern "C" fn(Object, *const c_char, *const c_char, c_int, *const c_char, c_int),
    read_memory: unsafe extern "C" fn(Object, *mut c_char, usize, *mut c_char) -> Object,
    free_track: unsafe extern "C" fn(Object),
    add_font: unsafe extern "C" fn(Object, *const c_char, *const c_char, c_int),
    render_frame: unsafe extern "C" fn(Object, Object, c_longlong, *mut c_int) -> *const Image,
    _library: Library,
}

impl Api {
    fn load() -> Result<Self> {
        let candidates: &[&str] = if cfg!(target_os = "macos") {
            &["libass.9.dylib", "libass.dylib"]
        } else if cfg!(target_os = "windows") {
            &["ass-9.dll", "libass-9.dll", "ass.dll", "libass.dll"]
        } else {
            &["libass.so.9", "libass.so"]
        };
        let bundled = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|path| path.join("lib")));
        let paths = candidates
            .iter()
            .filter_map(|name| bundled.as_ref().map(|path| path.join(name)))
            .chain(candidates.iter().map(PathBuf::from));
        // SAFETY: This loads the public libass ABI from the application distribution or normal OS search path.
        let library = paths
            .filter_map(|path| unsafe { Library::new(path) }.ok())
            .next()
            .context("libass unavailable")?;
        // SAFETY: The types below mirror the signatures of the named libass ABI symbols.
        unsafe {
            Ok(Self {
                library_init: *library.get(b"ass_library_init\0")?,
                library_done: *library.get(b"ass_library_done\0")?,
                renderer_init: *library.get(b"ass_renderer_init\0")?,
                renderer_done: *library.get(b"ass_renderer_done\0")?,
                set_frame_size: *library.get(b"ass_set_frame_size\0")?,
                set_storage_size: *library.get(b"ass_set_storage_size\0")?,
                set_extract_fonts: *library.get(b"ass_set_extract_fonts\0")?,
                set_fonts: *library.get(b"ass_set_fonts\0")?,
                read_memory: *library.get(b"ass_read_memory\0")?,
                free_track: *library.get(b"ass_free_track\0")?,
                add_font: *library.get(b"ass_add_font\0")?,
                render_frame: *library.get(b"ass_render_frame\0")?,
                _library: library,
            })
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
type SetMessageCallback = unsafe extern "C" fn(
    Object,
    extern "C" fn(c_int, *const c_char, *mut c_void, *mut c_void),
    *mut c_void,
);

// The x86-64 Linux ABI passes the C va_list parameter as a pointer.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
extern "C" fn discard_log(_: c_int, _: *const c_char, _: *mut c_void, _: *mut c_void) {}

pub struct Renderer {
    api: Api,
    library: NonNull<c_void>,
    renderer: NonNull<c_void>,
    track: Option<NonNull<c_void>>,
    script: Vec<u8>,
    size: (i32, i32),
    overlay: Option<Overlay>,
    attached_fonts: Vec<crate::subtitle_tracks::Font>,
    document: Option<Arc<AssDocument>>,
    project_fonts: Option<Arc<Vec<FontResource>>>,
    has_document_fonts: bool,
    track_coverage: bool,
    video_matrix: Option<ColorMatrix>,
}

impl Renderer {
    pub(crate) fn set_video_matrix(&mut self, matrix: Option<ColorMatrix>) -> bool {
        if self.video_matrix == matrix {
            return false;
        }
        self.video_matrix = matrix;
        self.overlay = None;
        true
    }

    pub fn new(fonts: &[crate::subtitle_tracks::Font]) -> Result<Self> {
        let api = Api::load()?;
        // SAFETY: The library is live and each successful constructor is matched by its destructor.
        unsafe {
            let library = NonNull::new((api.library_init)()).context("Initialize libass")?;
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if let Ok(set_messages) = api
                ._library
                .get::<SetMessageCallback>(b"ass_set_message_cb\0")
            {
                set_messages(library.as_ptr(), discard_log, std::ptr::null_mut());
            }
            for font in fonts {
                let (Ok(name), Ok(size)) = (
                    CString::new(font.filename.as_str()),
                    c_int::try_from(font.data.len()),
                ) else {
                    continue;
                };
                (api.add_font)(
                    library.as_ptr(),
                    name.as_ptr(),
                    font.data.as_ptr().cast(),
                    size,
                );
            }
            let Some(renderer) = NonNull::new((api.renderer_init)(library.as_ptr())) else {
                (api.library_done)(library.as_ptr());
                anyhow::bail!("Initialize libass renderer");
            };
            (api.set_fonts)(
                renderer.as_ptr(),
                null(),
                c"sans-serif".as_ptr(),
                1,
                null(),
                1,
            );
            Ok(Self {
                api,
                library,
                renderer,
                track: None,
                script: Vec::new(),
                size: (0, 0),
                overlay: None,
                attached_fonts: fonts.to_vec(),
                document: None,
                project_fonts: None,
                has_document_fonts: false,
                track_coverage: false,
                video_matrix: None,
            })
        }
    }

    pub fn for_export(fonts: &[crate::subtitle_tracks::Font]) -> Result<Self> {
        let mut renderer = Self::new(fonts)?;
        renderer.track_coverage = true;
        Ok(renderer)
    }

    pub fn render(&mut self, project: &Project, time: f64, dimensions: (u32, u32)) -> Result<bool> {
        self.render_inspecting(project, time, dimensions, |_| {})
    }

    fn render_inspecting(
        &mut self,
        project: &Project,
        time: f64,
        (width, height): (u32, u32),
        inspect: impl FnOnce(*const Image),
    ) -> Result<bool> {
        if width == 0 || height == 0 || project.cues.is_empty() {
            return Ok(self.overlay.take().is_some());
        }
        let extract_fonts = self.prepare_document_fonts(project)?;
        let mut script = Vec::new();
        formats::write_preview(project, &mut script)?;
        self.render_script(
            project,
            time,
            (width, height),
            script,
            extract_fonts,
            inspect,
        )
    }

    pub(crate) fn render_ass(
        &mut self,
        script: &[u8],
        time: f64,
        size: (u32, u32),
    ) -> Result<bool> {
        self.render_script(
            &Project::default(),
            time,
            size,
            script.to_vec(),
            true,
            |_| {},
        )
    }

    fn render_script(
        &mut self,
        project: &Project,
        time: f64,
        (width, height): (u32, u32),
        mut script: Vec<u8>,
        extract_fonts: bool,
        inspect: impl FnOnce(*const Image),
    ) -> Result<bool> {
        let dims = (width as i32, height as i32);
        // SAFETY: libass objects are owned by this Renderer. Rendering and copying happen synchronously.
        unsafe {
            let resize = self.size != dims;
            if resize {
                (self.api.set_frame_size)(self.renderer.as_ptr(), dims.0, dims.1);
                (self.api.set_storage_size)(self.renderer.as_ptr(), dims.0, dims.1);
                self.size = dims;
            }
            let changed = script != self.script || self.track.is_none();
            if changed {
                if let Some(track) = self.track.take() {
                    (self.api.free_track)(track.as_ptr());
                }
                (self.api.set_extract_fonts)(self.library.as_ptr(), i32::from(extract_fonts));
                self.track = NonNull::new((self.api.read_memory)(
                    self.library.as_ptr(),
                    script.as_mut_ptr().cast(),
                    script.len(),
                    std::ptr::null_mut(),
                ));
                ensure!(self.track.is_some(), "Read subtitle preview");
                self.script = script;
            }
            let mut change = 0;
            let timestamp = (time * 1000.0 + 1e-6).floor() as i64;
            let image = (self.api.render_frame)(
                self.renderer.as_ptr(),
                self.track.unwrap().as_ptr(),
                timestamp,
                &mut change,
            );
            inspect(image);
            // A gap clears our texture without advancing the libass frame cache.
            if resize || changed || change != 0 || (self.overlay.is_none() && !image.is_null()) {
                self.overlay = composite(
                    image,
                    dims,
                    self.track_coverage,
                    (project.rendering.color_matrix, self.video_matrix),
                );
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn fork(&self) -> Result<Self> {
        let mut renderer = Self::new(&self.attached_fonts)?;
        renderer.video_matrix = self.video_matrix;
        Ok(renderer)
    }

    pub fn overlay(&self) -> Option<&Overlay> {
        self.overlay.as_ref()
    }

    pub(crate) fn take_overlay(&mut self) -> Option<Overlay> {
        self.overlay.take()
    }

    fn prepare_document_fonts(&mut self, project: &Project) -> Result<bool> {
        let document = project.ass.as_ref();
        let fonts = (!project.rendering.fonts.is_empty()).then_some(&project.rendering.fonts);
        let same = |old: Option<&Arc<Vec<FontResource>>>, new| match (old, new) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        let changed = !same(self.project_fonts.as_ref(), fonts)
            || match (&self.document, document) {
                (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
                (None, None) => false,
                _ => true,
            };
        if !changed {
            return Ok(false);
        }
        let has_source_fonts = document.is_some_and(|doc| {
            doc.lines.iter().any(|line| matches!(line, AssLine::Source(text) if text.trim().eq_ignore_ascii_case("[Fonts]")))
        });
        if self.has_document_fonts {
            // Embedded fonts are owned by libass's library, across track reloads.
            *self = self.fork()?;
        }
        if let Some(fonts) = fonts {
            for font in fonts.iter() {
                let (Ok(name), Ok(size)) = (
                    CString::new(font.name.as_str()),
                    c_int::try_from(font.bytes.len()),
                ) else {
                    continue;
                };
                // SAFETY: libass copies the font data while the project resource is live.
                unsafe {
                    (self.api.add_font)(
                        self.library.as_ptr(),
                        name.as_ptr(),
                        font.bytes.as_ptr().cast(),
                        size,
                    )
                };
            }
            // SAFETY: the live renderer and library now contain the new font set.
            unsafe {
                (self.api.set_fonts)(
                    self.renderer.as_ptr(),
                    null(),
                    c"sans-serif".as_ptr(),
                    1,
                    null(),
                    1,
                );
            }
        }
        self.document = document.cloned();
        self.project_fonts = fonts.cloned();
        self.has_document_fonts = has_source_fonts || fonts.is_some();
        Ok(has_source_fonts)
    }
}

pub struct Overlay {
    pub bgra: Vec<u8>,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub ink_bands: Vec<[u32; 4]>,
    pub(crate) coverage: Option<Vec<Region>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Region {
    pub left: usize,
    pub top: usize,
    pub right: usize,
    pub bottom: usize,
}

pub(crate) fn has_ink(
    bounds: [u32; 4],
    x: i32,
    y: i32,
    radius: i32,
    alpha: impl Fn(usize) -> u8,
) -> bool {
    let [left, top, width, height] = bounds;
    let x = x - left as i32;
    let y = y - top as i32;
    let columns = (x - radius).max(0)..=(x + radius).min(width as i32 - 1);
    let rows = (y - radius).max(0)..=(y + radius).min(height as i32 - 1);
    rows.into_iter().any(|row| {
        let start = row as usize * width as usize;
        columns
            .clone()
            .any(|column| alpha(start + column as usize) >= 24)
    })
}

impl Overlay {
    pub(crate) fn intersects(&self, other: &Self) -> bool {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        (top..bottom)
            .any(|y| (left..right).any(|x| self.alpha_at(x, y) >= 24 && other.alpha_at(x, y) >= 24))
    }

    pub(crate) fn has_ink_outside(&self, first: &Self, second: &Self) -> bool {
        (self.y..self.y + self.height).any(|y| {
            (self.x..self.x + self.width).any(|x| {
                self.alpha_at(x, y) >= 24 && first.alpha_at(x, y) == 0 && second.alpha_at(x, y) == 0
            })
        })
    }

    fn alpha_at(&self, x: u32, y: u32) -> u8 {
        let (x, y) = (x.wrapping_sub(self.x), y.wrapping_sub(self.y));
        if x >= self.width || y >= self.height {
            return 0;
        }
        self.bgra[(y as usize * self.width as usize + x as usize) * 4 + 3]
    }

    pub fn blend_onto(&self, buffer: &mut [u8], stride: usize) {
        for region in self.regions() {
            for (y, row) in (region.top..region.bottom).zip(self.rows(region)) {
                let offset = y * stride + region.left * 4;
                let output = &mut buffer[offset..offset + row.len() * 4];
                for (src, dst) in row.iter().zip(output.as_chunks_mut::<4>().0) {
                    let alpha = u32::from(src[3]);
                    if alpha == 0 {
                        continue;
                    }
                    for channel in 0..3 {
                        dst[channel] = ((u32::from(src[channel]) * alpha
                            + u32::from(dst[channel]) * (255 - alpha)
                            + 127)
                            / 255) as u8;
                    }
                }
            }
        }
    }

    pub(crate) fn regions(&self) -> impl Iterator<Item = Region> + '_ {
        let whole = self.coverage.is_none().then(|| Region {
            left: self.x as usize,
            top: self.y as usize,
            right: (self.x + self.width) as usize,
            bottom: (self.y + self.height) as usize,
        });
        whole
            .into_iter()
            .chain(self.coverage.iter().flatten().copied())
    }

    pub(crate) fn rows(&self, region: Region) -> impl Iterator<Item = &[[u8; 4]]> {
        let stride = self.width as usize;
        let column = region.left - self.x as usize;
        let width = region.right - region.left;
        let pixels = self.bgra.as_chunks::<4>().0;
        (region.top - self.y as usize..region.bottom - self.y as usize).map(move |row| {
            let start = row * stride + column;
            &pixels[start..start + width]
        })
    }
}

// Tile boundaries are aligned to the video origin so each 4:2:0 sample belongs
// to only one region, even when the overlay starts on an odd pixel.
const TILE_SIZE: usize = 32;

struct Coverage {
    bounds: Region,
    tiles: Vec<bool>,
    columns: usize,
}

impl Coverage {
    fn new(bounds: Region) -> Self {
        let columns = bounds.right.div_ceil(TILE_SIZE) - bounds.left / TILE_SIZE;
        let rows = bounds.bottom.div_ceil(TILE_SIZE) - bounds.top / TILE_SIZE;
        Self {
            bounds,
            tiles: vec![false; columns * rows],
            columns,
        }
    }

    fn mark(&mut self, bounds: Region) {
        let x = self.bounds.left / TILE_SIZE;
        let y = self.bounds.top / TILE_SIZE;
        let left = bounds.left / TILE_SIZE - x;
        let right = bounds.right.div_ceil(TILE_SIZE) - x;
        for row in bounds.top / TILE_SIZE - y..bounds.bottom.div_ceil(TILE_SIZE) - y {
            let start = row * self.columns;
            self.tiles[start + left..start + right].fill(true);
        }
    }

    fn regions(self) -> Vec<Region> {
        let x = self.bounds.left / TILE_SIZE;
        let y = self.bounds.top / TILE_SIZE;
        let mut regions = Vec::new();
        for (row, tiles) in self.tiles.chunks_exact(self.columns).enumerate() {
            let top = (y + row) * TILE_SIZE;
            let mut column = x;
            for run in tiles.chunk_by(|a, b| a == b) {
                let right = column + run.len();
                if run[0] {
                    regions.push(Region {
                        left: (column * TILE_SIZE).max(self.bounds.left),
                        top: top.max(self.bounds.top),
                        right: (right * TILE_SIZE).min(self.bounds.right),
                        bottom: (top + TILE_SIZE).min(self.bounds.bottom),
                    });
                }
                column = right;
            }
        }
        regions
    }
}

// SAFETY: The linked list and each visible row of each bitmap are valid until
// the next libass API call. The final row need not include stride padding.
unsafe fn composite(
    image: *const Image,
    (width, height): (i32, i32),
    track_coverage: bool,
    matrices: (Option<ColorMatrix>, Option<ColorMatrix>),
) -> Option<Overlay> {
    let images = || {
        std::iter::successors(unsafe { image.as_ref() }, |image| unsafe {
            image.next.as_ref()
        })
    };
    let (left, top, right, bottom) = images().filter(|i| i.width > 0 && i.height > 0).fold(
        (width, height, 0, 0),
        |(left, top, right, bottom), i| {
            (
                left.min(i.x.max(0)),
                top.min(i.y.max(0)),
                right.max((i.x + i.width).min(width)),
                bottom.max((i.y + i.height).min(height)),
            )
        },
    );
    if right <= left || bottom <= top {
        return None;
    }
    let (w, h) = ((right - left) as usize, (bottom - top) as usize);
    let mut out = vec![0_u8; w * h * 4];
    let mut ink = vec![(right, left); h];
    let mut coverage = track_coverage.then(|| {
        Coverage::new(Region {
            left: left as usize,
            top: top as usize,
            right: right as usize,
            bottom: bottom as usize,
        })
    });
    for i in images().filter(|i| !i.bitmap.is_null() && i.width > 0 && i.height > 0) {
        let x_start = i.x.max(left);
        let x_end = (i.x + i.width).min(right);
        let y_start = i.y.max(top);
        let y_end = (i.y + i.height).min(bottom);
        if x_start >= x_end || y_start >= y_end {
            continue;
        }
        let rgb = i.color.to_be_bytes();
        let opacity = u32::from(255 - rgb[3]);
        if opacity == 0 {
            continue;
        }
        if let Some(coverage) = &mut coverage {
            coverage.mark(Region {
                left: x_start as usize,
                top: y_start as usize,
                right: x_end as usize,
                bottom: y_end as usize,
            });
        }
        let [r, g, b] = color::convert([rgb[0], rgb[1], rgb[2]], matrices.0, matrices.1);
        let bgr = [b, g, r];
        for y in y_start..y_end {
            for x in x_start..x_end {
                let index = (y - i.y) as usize * i.stride as usize + (x - i.x) as usize;
                let mask = u32::from(unsafe { *i.bitmap.add(index) });
                let source_a = (mask * opacity + 127) / 255;
                if source_a == 0 {
                    continue;
                }
                if i.kind == IMAGE_TYPE_CHARACTER && mask >= 32 {
                    let (left, right) = &mut ink[(y - top) as usize];
                    *left = (*left).min(x);
                    *right = (*right).max(x + 1);
                }
                let dst = ((y - top) as usize * w + (x - left) as usize) * 4;
                if source_a == 255 || out[dst + 3] == 0 {
                    out[dst..dst + 3].copy_from_slice(&bgr);
                    out[dst + 3] = source_a as u8;
                    continue;
                }
                let target_a = (u32::from(out[dst + 3]) * (255 - source_a) + 127) / 255;
                let alpha = source_a + target_a;
                for channel in 0..3 {
                    let component = u32::from(bgr[channel]) * source_a
                        + u32::from(out[dst + channel]) * target_a;
                    out[dst + channel] = ((component + alpha / 2) / alpha) as u8;
                }
                out[dst + 3] = alpha as u8;
            }
        }
    }
    let mut ink_bands: Vec<[u32; 4]> = Vec::new();
    for (row, (left, right)) in ink.into_iter().enumerate() {
        if left >= right {
            continue;
        }
        let (left, right, y) = (left as u32, right as u32, top as u32 + row as u32);
        if let Some(band) = ink_bands.last_mut().filter(|band| band[3] == y) {
            band[0] = band[0].min(left);
            band[2] = band[2].max(right);
            band[3] = y + 1;
        } else {
            ink_bands.push([left, y, right, y + 1]);
        }
    }
    Some(Overlay {
        bgra: out,
        x: left as u32,
        y: top as u32,
        width: w as u32,
        height: h as u32,
        ink_bands,
        coverage: coverage.map(Coverage::regions),
    })
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // SAFETY: These pointers were created by the same api and are destroyed once in reverse order.
        unsafe {
            if let Some(track) = self.track.take() {
                (self.api.free_track)(track.as_ptr());
            }
            (self.api.renderer_done)(self.renderer.as_ptr());
            (self.api.library_done)(self.library.as_ptr());
        }
    }
}

pub(crate) fn cue_changes_over_time(cue: &crate::model::Cue) -> bool {
    !cue.layout.effect.is_empty()
        || cue.tracks.values().any(|track| track.keys.len() > 1)
        || cue.paths().any(|shape| shape.keys.len() > 1)
        || cue
            .layout
            .formatting
            .iter()
            .flat_map(|block| &block.changes)
            .any(|change| matches!(change, Change::Animated { .. } | Change::Highlight { .. }))
        || cue.layout.ass_overrides.iter().any(|block| {
            [r"\move", r"\t", r"\fad", r"\k", r"\K"]
                .iter()
                .any(|tag| block.code.contains(tag))
        })
}

pub fn snapshot(project: &Project, time: f64) -> Project {
    let mut snapshot = snapshot_active(project, time);
    sample_paths(&mut snapshot, time);
    snapshot
}

pub fn sample_paths(project: &mut Project, time: f64) {
    for cue in &mut project.cues {
        let local = cue.local(time);
        for shape in cue.paths_mut().filter(|path| !path.keys.is_empty()) {
            shape.path = shape.path_at(local).into_owned();
            shape.keys = Default::default();
        }
    }
}

pub fn snapshot_active(project: &Project, time: f64) -> Project {
    let cues: Vec<_> = project
        .cues
        .iter()
        .filter(|cue| cue.contains(time))
        .map(|cue| {
            let mut snapshot = cue.clone();
            snapshot.layout.automatic_placement = Some(formats::automatic_placement(cue));
            for change in snapshot
                .layout
                .formatting
                .iter_mut()
                .flat_map(|block| &mut block.changes)
            {
                if let Some(sample) = change.sample_inline(cue.local(time)) {
                    *change = sample;
                }
            }
            for (&property, track) in &mut snapshot.tracks {
                if cue
                    .ass_event
                    .as_ref()
                    .is_some_and(|event| event.uses_native_track(property, track))
                {
                    continue;
                }
                track.value = if property.is_color() {
                    Value::Rgb(cue.color(property, time).map(f64::from))
                } else {
                    Value::Scalar(cue.sample(property, time))
                };
                track.keys.clear();
            }
            snapshot
        })
        .collect();
    let needs_presets = cues.iter().any(|cue| {
        cue.layout
            .formatting
            .iter()
            .flat_map(|block| &block.changes)
            .any(|change| matches!(change, Change::ResetStyle(Some(_))))
    });
    Project {
        width: project.width,
        height: project.height,
        canvas_from_video: project.canvas_from_video,
        fps: project.fps,
        cues,
        ass: project.ass.clone(),
        rendering: project.rendering.clone(),
        styles: if needs_presets {
            project.styles.clone()
        } else {
            Default::default()
        },
        ..Project::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composed_masks_preserve_opacity_inside_holes_and_feather_both_directions() -> Result<()> {
        use crate::model::{
            Property,
            formatting::{Change, FormatChange},
            vector::{Geometry, Kind, Mask, MaskOperation, Shape},
        };
        let Ok(mut renderer) = Renderer::new(&[]) else {
            return Ok(());
        };
        let mut project = Project {
            width: 200,
            height: 100,
            ..Default::default()
        };
        project.add(0., 2., "");
        let cue = &mut project.cues[0];
        cue.layout.alignment = 7;
        cue.layout.automatic_placement = Some(false);
        cue.shape = Some(Shape::primitive(Kind::Rectangle, 200., 100.));
        for property in [Property::X, Property::Y, Property::Outline] {
            cue.set_value(property, 0., 0.);
        }
        cue.set_value(Property::Opacity, 0., 0.5);
        let rect = |x, y, w, h| {
            Mask::new(
                Geometry::polygon(&[[x, y], [x + w, y], [x + w, y + h], [x, y + h]]).into(),
                false,
            )
        };
        let base = rect(20., 10., 160., 80.);
        cue.set_value(Property::Feather, 0., 10.);
        let mut hole = rect(80., 30., 40., 40.);
        hole.operation = MaskOperation::Subtract;
        cue.layout.formatting.push(FormatChange {
            character: 0,
            changes: vec![Change::Mask(base), Change::Mask(hole)],
        });
        for inverse in [false, true] {
            project.cues[0].layout.inverse_clip = inverse;
            renderer.render(&project, 1., (200, 100))?;
            let ink = renderer.overlay().context("Render composed mask")?;
            let coordinates = if inverse {
                [40, 19, 15, 5, 85, 100]
            } else {
                [5, 20, 24, 40, 75, 100]
            };
            let [outside, edge, middle, inside, inner, center] =
                coordinates.map(|x| ink.alpha_at(x, 50));
            assert_eq!(outside, 0);
            assert!(edge < middle && middle < inside, "{edge} {middle} {inside}");
            assert!((120..=130).contains(&inside), "{inside}");
            assert!((40..=90).contains(&inner), "{inner}");
            assert_eq!(center, if inverse { inside } else { 0 });
        }
        use MaskOperation::*;
        let cue = &mut project.cues[0];
        cue.tracks.remove(&Property::Feather);
        cue.layout.inverse_clip = false;
        *cue.masks_mut().next().unwrap() = rect(10., 10., 100., 80.);
        for (operation, visible) in [
            (Add, [true, true, true]),
            (Subtract, [true, false, false]),
            (Intersect, [false, true, false]),
            (Exclude, [true, false, true]),
        ] {
            let mut operand = rect(80., 10., 100., 80.);
            operand.operation = operation;
            *project.cues[0].masks_mut().nth(1).unwrap() = operand;
            renderer.render(&project, 1., (200, 100))?;
            let ink = renderer.overlay().context("Render boolean operation")?;
            assert_eq!(
                [30, 90, 150].map(|x| ink.alpha_at(x, 50) > 0),
                visible,
                "{operation:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn resizing_a_manual_ass_caption_wraps_inside_its_box() -> Result<()> {
        let Ok(mut renderer) = Renderer::new(&[]) else {
            return Ok(());
        };
        let fixture = tempfile::Builder::new().suffix(".ass").tempfile()?;
        let text = "The subtitle should wrap within this edited box.";
        std::fs::write(
            fixture.path(),
            format!(
                concat!(
                    "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 400\n",
                    "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
                    "Dialogue: 0,0:00:00.00,0:00:05.00,Default,,30,30,0,,",
                    "{{\\an7\\pos(120,125)\\fs24\\q2}}{}\n",
                ),
                text,
            ),
        )?;
        let (mut project, _) = formats::read(fixture.path())?;
        renderer.render(&project, 1.0, (640, 400))?;
        let original = renderer.overlay().context("Render manual subtitle")?;
        assert_eq!(original.ink_bands.len(), 1);
        assert!(original.width > 220);

        let default_wrap = project.rendering.wrapping;
        let cue = &mut project.cues[0];
        cue.resize_wrap(1.0, 220.0 / 640.0, cue.wrap_center(1.0), default_wrap);
        assert_eq!(cue.text, text);
        renderer.render(&project, 1.0, (640, 400))?;
        let wrapped = renderer.overlay().context("Render resized subtitle")?;
        assert!(wrapped.ink_bands.len() >= 2);
        assert!(
            wrapped.width <= 222,
            "wrapped subtitle width: {}",
            wrapped.width
        );
        Ok(())
    }

    #[test]
    fn export_coverage_skips_gaps_between_distant_bitmaps() {
        let visible = [255, 128, 0, 64];
        let bitmap = |x, y, color, next| Image {
            width: 2,
            height: 2,
            stride: 2,
            bitmap: visible.as_ptr(),
            color,
            x,
            y,
            next,
            kind: IMAGE_TYPE_CHARACTER,
        };
        let bottom = bitmap(33, 66, 0x0000ff00, null());
        let right = bitmap(80, 1, 0x00ff0000, &bottom);
        let left = bitmap(1, 1, 0xff000000, &right);
        // SAFETY: All three linked images and their bitmap stay live here.
        let (dense, tiled) = unsafe {
            (
                composite(&left, (96, 80), false, (None, None)).unwrap(),
                composite(&left, (96, 80), true, (None, None)).unwrap(),
            )
        };
        let area: usize = tiled
            .regions()
            .map(|r| (r.right - r.left) * (r.bottom - r.top))
            .sum();
        assert!(area < (tiled.width * tiled.height / 2) as usize);
        let stride = 96 * 4;
        let mut reference = vec![32; stride * 80];
        let mut actual = reference.clone();
        dense.blend_onto(&mut reference, stride);
        tiled.blend_onto(&mut actual, stride);
        assert_eq!(actual, reference);
    }

    #[test]
    fn imported_unscaled_outline_uses_video_pixels() -> Result<()> {
        let Ok(mut renderer) = Renderer::new(&[]) else {
            return Ok(());
        };
        let fixture = tempfile::Builder::new().suffix(".ass").tempfile()?;
        std::fs::write(
            fixture.path(),
            concat!(
                "[Script Info]\nScriptType: v4.00+\nPlayResX: 320\nPlayResY: 180\n",
                "ScaledBorderAndShadow: no\n[Events]\n",
                "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
                "Dialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,",
                "{\\an7\\pos(100,50)\\p1\\bord6\\shad0}m 0 0 l 30 0 30 20 0 20\n",
            ),
        )?;
        let (project, _) = formats::read(fixture.path())?;
        renderer.render(&project, 0.0, (960, 540))?;
        let overlay = renderer.overlay().context("Render ASS drawing")?;
        let bounds = [overlay.x, overlay.y, overlay.width, overlay.height];
        let alpha = |pixel| overlay.bgra[pixel * 4 + 3];
        assert!(has_ink(bounds, 295, 175, 0, alpha));
        assert!(!has_ink(bounds, 291, 175, 0, alpha));
        Ok(())
    }
}
