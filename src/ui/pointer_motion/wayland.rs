use anyhow::{Result, bail};
use gpui::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_pointer, wl_registry, wl_seat, wl_surface},
};
use wayland_protocols::wp::{
    pointer_constraints::zv1::client::{zwp_locked_pointer_v1, zwp_pointer_constraints_v1},
    relative_pointer::zv1::client::{zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1},
};

pub(super) struct Pointer {
    connection: Connection,
    queue: EventQueue<Motion>,
    globals: Option<GlobalList>,
    surface: wl_surface::WlSurface,
    seat: wl_seat::WlSeat,
    pointer: wl_pointer::WlPointer,
    constraints: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
    relative: zwp_relative_pointer_v1::ZwpRelativePointerV1,
    lock: Option<zwp_locked_pointer_v1::ZwpLockedPointerV1>,
    motion: Motion,
}

#[derive(Default)]
struct Motion {
    delta: f64,
    locked: bool,
    unlocked: bool,
}

impl Pointer {
    pub fn new(window: &Window) -> Result<Self> {
        let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) = (
            window
                .display_handle()
                .map_err(|error| anyhow::anyhow!("{error:?}"))?
                .as_raw(),
            HasWindowHandle::window_handle(window)
                .map_err(|error| anyhow::anyhow!("{error:?}"))?
                .as_raw(),
        ) else {
            bail!("Expected a Wayland window");
        };

        // GPUI owns this display for the lifetime of the application. The guest backend
        // uses a separate event queue and does not disconnect GPUI's display.
        let connection = Connection::from_backend(unsafe {
            Backend::from_foreign_display(display.display.as_ptr().cast())
        });
        let surface = unsafe {
            ObjectId::from_ptr(
                wl_surface::WlSurface::interface(),
                surface.surface.as_ptr().cast(),
            )
        }?;
        let surface = wl_surface::WlSurface::from_id(&connection, surface)?;
        let (globals, queue) = registry_queue_init::<Motion>(&connection)?;
        let handle = queue.handle();
        let constraints = globals
            .bind::<zwp_pointer_constraints_v1::ZwpPointerConstraintsV1, _, _>(
                &handle,
                1..=1,
                (),
            )?;
        let manager = globals
            .bind::<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1, _, _>(
                &handle,
                1..=1,
                (),
            )?;
        let seat = globals
            .contents()
            .with_list(|list| {
                list.iter()
                    .rev()
                    .find(|global| global.interface == "wl_seat" && global.version >= 5)
                    .map(|global| {
                        globals.registry().bind::<wl_seat::WlSeat, _, _>(
                            global.name,
                            5,
                            &handle,
                            (),
                        )
                    })
            })
            .ok_or_else(|| anyhow::anyhow!("No Wayland pointer seat"))?;
        let pointer = seat.get_pointer(&handle, ());
        let relative = manager.get_relative_pointer(&pointer, &handle, ());
        manager.destroy();
        Ok(Self {
            connection,
            queue,
            globals: Some(globals),
            surface,
            seat,
            pointer,
            constraints,
            relative,
            lock: None,
            motion: Motion::default(),
        })
    }

    pub fn lock(&mut self) -> Result<()> {
        self.unlock();
        self.motion = Motion::default();
        self.lock = Some(self.constraints.lock_pointer(
            &self.surface,
            &self.pointer,
            None,
            zwp_pointer_constraints_v1::Lifetime::Oneshot,
            &self.queue.handle(),
            (),
        ));
        self.connection.flush()?;
        Ok(())
    }

    pub fn locked(&self) -> bool {
        self.motion.locked
    }

    pub fn poll(&mut self) -> Result<f64> {
        self.queue.dispatch_pending(&mut self.motion)?;
        if self.motion.unlocked {
            bail!("The compositor released the pointer lock");
        }
        Ok(std::mem::take(&mut self.motion.delta))
    }

    pub fn unlock(&mut self) {
        if let Some(lock) = self.lock.take() {
            lock.destroy();
            let _ = self.connection.flush();
        }
        self.motion = Motion::default();
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        self.unlock();
        self.relative.destroy();
        self.constraints.destroy();
        self.pointer.release();
        self.seat.release();
        if let Some(globals) = self.globals.take() {
            globals.destroy();
        }
        let _ = self.connection.flush();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Motion {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Motion: ignore wl_seat::WlSeat);
delegate_noop!(Motion: ignore wl_pointer::WlPointer);
delegate_noop!(Motion: ignore zwp_pointer_constraints_v1::ZwpPointerConstraintsV1);
delegate_noop!(Motion: ignore zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1);

impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for Motion {
    fn event(
        state: &mut Self,
        _: &zwp_locked_pointer_v1::ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_locked_pointer_v1::Event::Locked => state.locked = true,
            zwp_locked_pointer_v1::Event::Unlocked => {
                state.unlocked = true;
                state.locked = false;
            }
            _ => {}
        }
    }
}

impl Dispatch<zwp_relative_pointer_v1::ZwpRelativePointerV1, ()> for Motion {
    fn event(
        state: &mut Self,
        _: &zwp_relative_pointer_v1::ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, .. } = event
            && state.locked
        {
            state.delta += dx;
        }
    }
}
