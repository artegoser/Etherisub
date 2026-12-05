use std::ffi::{CString, c_char, c_int, c_longlong, c_uint, c_void};
use std::path::PathBuf;
use std::ptr::{NonNull, null};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use libloading::Library;

use crate::formats;
use crate::model::{AssDocument, AssLine, Project, Value};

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
            &["ass-9.dll", "libass-9.dll", "ass.dll"]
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
    has_document_fonts: bool,
}

impl Renderer {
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
                has_document_fonts: false,
            })
        }
    }

    pub fn render(
        &mut self,
        project: &Project,
        time: f64,
        (width, height): (u32, u32),
    ) -> Result<bool> {
        let dims = (width as i32, height as i32);
        if width == 0 || height == 0 || project.cues.is_empty() {
            return Ok(self.overlay.take().is_some());
        }
        let extract_fonts = self.prepare_document_fonts(project.ass.as_ref())?;
        let mut script = Vec::new();
        formats::write_preview(project, &mut script)?;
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
            // A gap clears our texture without advancing the libass frame cache.
            if resize || changed || change != 0 || (self.overlay.is_none() && !image.is_null()) {
                self.overlay = composite(image, dims);
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn fork(&self) -> Result<Self> {
        Self::new(&self.attached_fonts)
    }

    pub fn overlay(&self) -> Option<&Overlay> {
        self.overlay.as_ref()
    }

    pub(crate) fn take_overlay(&mut self) -> Option<Overlay> {
        self.overlay.take()
    }

    fn prepare_document_fonts(&mut self, document: Option<&Arc<AssDocument>>) -> Result<bool> {
        let changed = match (&self.document, document) {
            (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
            (None, None) => false,
            _ => true,
        };
        if !changed {
            return Ok(false);
        }
        let has_fonts = document.is_some_and(|doc| {
            doc.lines.iter().any(|line| matches!(line, AssLine::Source(text) if text.trim().eq_ignore_ascii_case("[Fonts]")))
        });
        if self.has_document_fonts {
            // Embedded fonts are owned by libass's library, across track reloads.
            *self = Self::new(&self.attached_fonts)?;
        }
        self.document = document.cloned();
        self.has_document_fonts = has_fonts;
        Ok(has_fonts)
    }
}

pub struct Overlay {
    pub bgra: Vec<u8>,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub ink_bands: Vec<[u32; 4]>,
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
        let width = self.width as usize * 4;
        for (index, row) in self.bgra.chunks_exact(width).enumerate() {
            let offset = (self.y as usize + index) * stride + self.x as usize * 4;
            let output = &mut buffer[offset..offset + width];
            for (src, dst) in row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(output.as_chunks_mut::<4>().0)
            {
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

// SAFETY: The linked list and each visible row of each bitmap are valid until
// the next libass API call. The final row need not include stride padding.
unsafe fn composite(image: *const Image, (width, height): (i32, i32)) -> Option<Overlay> {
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
    for i in images().filter(|i| !i.bitmap.is_null() && i.width > 0 && i.height > 0) {
        let rgb = i.color.to_be_bytes();
        let opacity = u32::from(255 - rgb[3]);
        let bgr = [rgb[2], rgb[1], rgb[0]];
        for y in i.y.max(top)..(i.y + i.height).min(bottom) {
            for x in i.x.max(left)..(i.x + i.width).min(right) {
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
        || cue.shape.as_ref().is_some_and(|shape| shape.keys.len() > 1)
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
        if let Some(shape) = cue.shape.as_mut().filter(|shape| !shape.keys.is_empty()) {
            shape.path = shape.path_at(local).into_owned();
            shape.keys = Default::default();
        }
    }
}

pub fn snapshot_active(project: &Project, time: f64) -> Project {
    let cues = project
        .cues
        .iter()
        .filter(|cue| cue.contains(time))
        .map(|cue| {
            let mut snapshot = cue.clone();
            for (&property, track) in &mut snapshot.tracks {
                if cue
                    .ass_event
                    .as_ref()
                    .is_some_and(|event| event.baseline.tracks.get(&property) == Some(track))
                {
                    continue;
                }
                track.value = if property.is_color() {
                    Value::Rgb(cue.color(property, time).map(f64::from))
                } else {
                    Value::Scalar(cue.sample(property, time))
                };
                track.keys.clear();
                track.offset = 0.0;
            }
            snapshot
        })
        .collect();
    Project {
        width: project.width,
        height: project.height,
        fps: project.fps,
        cues,
        ass: project.ass.clone(),
        ..Project::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
