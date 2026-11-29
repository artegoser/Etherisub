use std::ffi::{c_char, c_int, c_longlong, c_uint, c_void};
use std::path::PathBuf;
use std::ptr::{NonNull, null};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use gpui::{Bounds, Pixels, RenderImage, Window, point, px, size};
use libloading::Library;

use crate::formats;
use crate::model::{Project, Value};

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
}

type Object = *mut c_void;

struct Api {
    library_init: unsafe extern "C" fn() -> Object,
    library_done: unsafe extern "C" fn(Object),
    renderer_init: unsafe extern "C" fn(Object) -> Object,
    renderer_done: unsafe extern "C" fn(Object),
    set_frame_size: unsafe extern "C" fn(Object, c_int, c_int),
    set_fonts:
        unsafe extern "C" fn(Object, *const c_char, *const c_char, c_int, *const c_char, c_int),
    read_memory: unsafe extern "C" fn(Object, *mut c_char, usize, *mut c_char) -> Object,
    free_track: unsafe extern "C" fn(Object),
    render_frame: unsafe extern "C" fn(Object, Object, c_longlong, *mut c_int) -> *const Image,
    _library: Library,
}

impl Api {
    fn load() -> Result<Self> {
        let candidates: &[&str] = if cfg!(target_os = "macos") {
            &["libass.9.dylib", "libass.dylib"]
        } else if cfg!(target_os = "windows") {
            &["libass-9.dll", "ass.dll"]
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
                set_fonts: *library.get(b"ass_set_fonts\0")?,
                read_memory: *library.get(b"ass_read_memory\0")?,
                free_track: *library.get(b"ass_free_track\0")?,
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
    image: Option<(Arc<RenderImage>, [i32; 4])>,
}

impl Renderer {
    pub fn new() -> Result<Self> {
        let api = Api::load()?;
        // SAFETY: The library is live and each successful constructor is matched by its destructor.
        unsafe {
            let library = NonNull::new((api.library_init)()).context("Initialize libass")?;
            let Some(renderer) = NonNull::new((api.renderer_init)(library.as_ptr())) else {
                (api.library_done)(library.as_ptr());
                anyhow::bail!("Initialize libass renderer");
            };
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if let Ok(set_messages) = api
                ._library
                .get::<SetMessageCallback>(b"ass_set_message_cb\0")
            {
                set_messages(library.as_ptr(), discard_log, std::ptr::null_mut());
            }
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
                image: None,
            })
        }
    }

    pub fn render(
        &mut self,
        project: &Project,
        time: f64,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) -> Result<Option<(Arc<RenderImage>, Bounds<Pixels>)>> {
        let mut script = Vec::new();
        formats::write_preview(project, &mut script)?;
        let factor = window.scale_factor();
        let dims = (
            (f32::from(bounds.size.width) * factor).ceil() as i32,
            (f32::from(bounds.size.height) * factor).ceil() as i32,
        );
        if dims.0 <= 0 || dims.1 <= 0 || project.cues.is_empty() {
            self.invalidate(window);
            return Ok(None);
        }
        // SAFETY: libass objects are owned by this Renderer. Rendering and copying happen synchronously.
        unsafe {
            let resize = self.size != dims;
            if resize {
                (self.api.set_frame_size)(self.renderer.as_ptr(), dims.0, dims.1);
                self.size = dims;
            }
            let changed = script != self.script || self.track.is_none();
            if changed {
                if let Some(track) = self.track.take() {
                    (self.api.free_track)(track.as_ptr());
                }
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
            if resize || changed || change != 0 {
                self.invalidate(window);
                self.image = composite(image, dims);
            }
        }
        Ok(self.image.as_ref().map(|(image, [x, y, width, height])| {
            let bounds = Bounds::new(
                bounds.origin + point(px(*x as f32 / factor), px(*y as f32 / factor)),
                size(px(*width as f32 / factor), px(*height as f32 / factor)),
            );
            (image.clone(), bounds)
        }))
    }

    fn invalidate(&mut self, window: &mut Window) {
        if let Some((image, _)) = self.image.take() {
            let _ = window.drop_image(image);
        }
    }
}

// SAFETY: The linked list and each visible row of each bitmap are valid until
// the next libass API call. The final row need not include stride padding.
unsafe fn composite(
    image: *const Image,
    (width, height): (i32, i32),
) -> Option<(Arc<RenderImage>, [i32; 4])> {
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
                let dst = ((y - top) as usize * w + (x - left) as usize) * 4;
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
    let bytes = image::RgbaImage::from_raw(w as u32, h as u32, out)?;
    Some((
        Arc::new(RenderImage::new(vec![image::Frame::new(bytes)])),
        [left, top, w as i32, h as i32],
    ))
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

pub fn snapshot(project: &Project, time: f64) -> Project {
    let cues = project
        .cues
        .iter()
        .filter(|cue| cue.contains(time))
        .map(|cue| {
            let mut snapshot = cue.clone();
            for (&property, track) in &mut snapshot.tracks {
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
        version: project.version,
        width: project.width,
        height: project.height,
        fps: project.fps,
        cues,
        media: None,
    }
}
