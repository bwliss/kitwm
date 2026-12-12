//! ext-session-lock policy.
//!
//! The lock screen is a trusted shell client. Kit covers the output in black
//! immediately, draws the client's surfaces on top, and keeps the session
//! covered if the client disconnects. The fallback password prompt is handled
//! by `crate::lock_screen`.

use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Size};

use smithay::wayland::session_lock::{
    LockSurface, LockSurfaceConfigure, SessionLockHandler, SessionLockManagerState, SessionLocker,
};

use crate::Kitwm;

impl SessionLockHandler for Kitwm {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        tracing::info!("session lock requested");
        self.session_locked = true;
        self.lock_started = std::time::Instant::now();
        self.lock_surfaces.clear();
        self.fallback_lock = None;
        self.lock_auth = None;
        self.pending_lock = Some(confirmation);
        self.focused = None;
    }

    fn unlock(&mut self) {
        tracing::info!("session unlocked by the lock client");
        self.session_locked = false;
        self.lock_surfaces.clear();
        self.fallback_lock = None;
        self.lock_auth = None;
        self.pending_lock = None;
        self.focused = None;
        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, None::<WlSurface>, serial);
        }
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(output) = Output::from_resource(&output) else {
            tracing::warn!("lock surface for an unknown output");
            return;
        };
        let mode = output.current_mode();
        if let Some(mode) = mode {
            surface.with_pending_state(|state| {
                state.size = Some(Size::<u32, Logical>::from((
                    mode.size.w.max(1) as u32,
                    mode.size.h.max(1) as u32,
                )));
            });
        }
        surface.send_configure();
        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, Some(surface.wl_surface().clone()), serial);
        }
        self.lock_surfaces
            .push(crate::lock_screen::LockEntry { surface, output });
    }

    fn ack_configure(&mut self, _surface: WlSurface, _configure: LockSurfaceConfigure) {}
}
