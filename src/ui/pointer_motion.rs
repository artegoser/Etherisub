#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod recenter;
#[cfg(target_os = "linux")]
mod wayland;

use gpui::{Pixels, Point, Window};

#[derive(Default)]
pub(super) struct PointerMotion {
    last: Point<Pixels>,
    #[cfg(target_os = "linux")]
    wayland: Option<wayland::Pointer>,
    #[cfg(target_os = "linux")]
    wayland_checked: bool,
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    recenter: Option<recenter::Drag>,
}

impl PointerMotion {
    pub fn start(&mut self, window: &Window, position: Point<Pixels>) -> bool {
        self.last = position;
        #[cfg(target_os = "linux")]
        if gpui::guess_compositor() == "Wayland" {
            if !self.wayland_checked {
                self.wayland_checked = true;
                match wayland::Pointer::new(window) {
                    Ok(pointer) => self.wayland = Some(pointer),
                    Err(error) => {
                        crate::debug_log::event("scrub.pointer", format_args!("{error:#}"))
                    }
                }
            }
            return self
                .wayland
                .as_mut()
                .is_some_and(|pointer| pointer.lock().is_ok());
        }
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        {
            self.recenter = recenter::Drag::new(window, position).ok();
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        let _ = window;
        false
    }

    pub fn motion(&mut self, position: Point<Pixels>) -> f64 {
        let previous = std::mem::replace(&mut self.last, position);
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        if let Some(drag) = &mut self.recenter {
            return drag.motion(position, previous, &mut self.last);
        }
        #[cfg(target_os = "linux")]
        if self
            .wayland
            .as_ref()
            .is_some_and(|pointer| pointer.locked())
        {
            return 0.0;
        }
        f64::from(f32::from(position.x - previous.x))
    }

    pub fn poll(&mut self) -> Option<f64> {
        #[cfg(target_os = "linux")]
        if let Some(pointer) = &mut self.wayland {
            return pointer.poll().ok();
        }
        None
    }

    pub fn finish(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        self.recenter.take();
        #[cfg(target_os = "linux")]
        if let Some(pointer) = &mut self.wayland {
            pointer.unlock();
        }
    }

    pub fn hides_cursor(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        if self.recenter.is_some() {
            return true;
        }
        false
    }
}
