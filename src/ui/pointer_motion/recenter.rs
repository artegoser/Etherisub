use anyhow::Result;
use gpui::{Bounds, Pixels, Point, Window, point, px};
use screen::Screen;

pub(super) struct Drag {
    screen: Screen,
    origin: Point<f32>,
    target: Point<f32>,
    center: Point<Pixels>,
    recentered: bool,
}

impl Drag {
    pub fn new(window: &Window, position: Point<Pixels>) -> Result<Self> {
        let (screen, origin, bounds) = Screen::under_pointer()?;
        let scale = if cfg!(target_os = "macos") {
            1.0
        } else {
            window.scale_factor()
        };
        let viewport = window.viewport_size();
        let target = point(
            (origin.x + f32::from(viewport.width / 2.0 - position.x) * scale)
                .clamp(bounds.left(), bounds.right() - 1.0)
                .round(),
            (origin.y + f32::from(viewport.height / 2.0 - position.y) * scale)
                .clamp(bounds.top(), bounds.bottom() - 1.0)
                .round(),
        );
        let offset = (target - origin) / scale;
        Ok(Self {
            screen,
            origin,
            target,
            center: position + point(px(offset.x), px(offset.y)),
            recentered: false,
        })
    }

    pub fn motion(
        &mut self,
        position: Point<Pixels>,
        previous: Point<Pixels>,
        last: &mut Point<Pixels>,
    ) -> f64 {
        let offset = position - self.center;
        let delta = f64::from(f32::from(position.x - previous.x));
        if delta != 0.0
            && (!self.recentered || offset.magnitude() >= 32.0)
            && offset.magnitude() >= 1.5
            && self.screen.move_to(self.target).is_ok()
        {
            self.recentered = true;
            // Some backends do not send a motion event for an app's warp.
            *last = self.center;
        }
        delta
    }
}

impl Drop for Drag {
    fn drop(&mut self) {
        if self.recentered {
            let _ = self.screen.move_to(self.origin);
        }
    }
}

type Location = (Screen, Point<f32>, Bounds<f32>);

#[cfg(target_os = "linux")]
mod screen {
    use anyhow::{Result, ensure};
    use gpui::{Bounds, Point, point, size};
    use x11rb::{
        connection::Connection, protocol::xproto::ConnectionExt, rust_connection::RustConnection,
    };

    pub(super) struct Screen {
        connection: RustConnection,
        root: u32,
    }

    impl Screen {
        pub fn under_pointer() -> Result<super::Location> {
            let (connection, screen) = x11rb::connect(None)?;
            let screen = &connection.setup().roots[screen];
            let root = screen.root;
            let pointer = connection.query_pointer(root)?.reply()?;
            ensure!(pointer.same_screen, "Pointer is on another X11 screen");
            let bounds = Bounds::new(
                point(0.0, 0.0),
                size(
                    f32::from(screen.width_in_pixels),
                    f32::from(screen.height_in_pixels),
                ),
            );
            Ok((
                Self { connection, root },
                point(f32::from(pointer.root_x), f32::from(pointer.root_y)),
                bounds,
            ))
        }

        pub fn move_to(&self, position: Point<f32>) -> Result<()> {
            self.connection
                .warp_pointer(
                    x11rb::NONE,
                    self.root,
                    0,
                    0,
                    0,
                    0,
                    position.x as i16,
                    position.y as i16,
                )?
                .ignore_error();
            self.connection.flush()?;
            Ok(())
        }
    }
}

#[cfg(target_os = "windows")]
mod screen {
    use anyhow::{Result, ensure};
    use gpui::{Bounds, Point, point};
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
        UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos},
    };

    pub(super) struct Screen;

    impl Screen {
        pub fn under_pointer() -> Result<super::Location> {
            let mut cursor = POINT::default();
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // Both calls write to initialized structs on the UI thread.
            unsafe {
                ensure!(GetCursorPos(&mut cursor) != 0, "Read cursor position");
                let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
                ensure!(
                    GetMonitorInfoW(monitor, &mut info) != 0,
                    "Read monitor bounds"
                );
            }
            let bounds = info.rcMonitor;
            Ok((
                Self,
                point(cursor.x as f32, cursor.y as f32),
                Bounds::from_corners(
                    point(bounds.left as f32, bounds.top as f32),
                    point(bounds.right as f32, bounds.bottom as f32),
                ),
            ))
        }

        pub fn move_to(&self, position: Point<f32>) -> Result<()> {
            // Windows takes global device coordinates for the current desktop.
            ensure!(
                unsafe { SetCursorPos(position.x as i32, position.y as i32) } != 0,
                "Move cursor"
            );
            Ok(())
        }
    }
}

#[cfg(target_os = "macos")]
mod screen {
    use anyhow::{Result, anyhow};
    use core_graphics::{
        display::CGDisplay,
        event::CGEvent,
        event_source::{CGEventSource, CGEventSourceStateID},
        geometry::CGPoint,
    };
    use gpui::{Bounds, Point, point, size};

    pub(super) struct Screen;

    impl Screen {
        pub fn under_pointer() -> Result<super::Location> {
            let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
                .map_err(|_| anyhow!("Open cursor event source"))?;
            let cursor = CGEvent::new(source)
                .map_err(|_| anyhow!("Read cursor position"))?
                .location();
            let bounds = CGDisplay::active_displays()
                .map_err(|_| anyhow!("Find active displays"))?
                .into_iter()
                .map(|id| CGDisplay::new(id).bounds())
                .find(|rect| {
                    cursor.x >= rect.origin.x
                        && cursor.y >= rect.origin.y
                        && cursor.x < rect.origin.x + rect.size.width
                        && cursor.y < rect.origin.y + rect.size.height
                })
                .ok_or_else(|| anyhow!("Find display under the cursor"))?;
            Ok((
                Self,
                point(cursor.x as f32, cursor.y as f32),
                Bounds::new(
                    point(bounds.origin.x as f32, bounds.origin.y as f32),
                    size(bounds.size.width as f32, bounds.size.height as f32),
                ),
            ))
        }

        pub fn move_to(&self, position: Point<f32>) -> Result<()> {
            CGDisplay::warp_mouse_cursor_position(CGPoint::new(
                f64::from(position.x),
                f64::from(position.y),
            ))
            .map_err(|error| anyhow!("Move cursor: {error:?}"))
        }
    }
}
