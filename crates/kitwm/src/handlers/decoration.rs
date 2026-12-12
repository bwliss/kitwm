//! XDG decoration policy.
//!
//! Kit draws its own titlebars (like mango), so it advertises server-side
//! decorations. Until the titlebar renderer lands, clients that honour this
//! simply have no client-side titlebar, which is the intended final layout.

use smithay::{
    reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode,
    wayland::shell::xdg::{
        ToplevelSurface,
        decoration::{XdgDecorationHandler, XdgDecorationState},
    },
};

use crate::Kitwm;

impl XdgDecorationHandler for Kitwm {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: Mode) {
        // Honor the client generally (a client that draws its own
        // decorations must not get a second compositor titlebar), but
        // force server-side for Electron/Chromium-family apps: their
        // CSD drag regions and input break under Kit (no movable
        // titlebar, dead drag), while with server decorations they
        // behave like ordinary windows.
        let force_ssd = self
            .space
            .elements()
            .find(|window| window.toplevel() == Some(&toplevel))
            .map(|window| {
                let (title, app_id) = crate::state::window_title(window);
                let hay = format!("{app_id} {title}").to_ascii_lowercase();
                [
                    "electron",
                    "chromium",
                    "chrome",
                    "openchamber",
                    "discord",
                    "slack",
                    "visual studio code",
                    "code-oss",
                    "codium",
                    "spotify",
                    "obsidian",
                    "notion",
                    "figma",
                    "zed",
                    "dev.zed",
                ]
                .iter()
                .any(|needle| hay.contains(needle))
            })
            .unwrap_or(false);
        let mode = if force_ssd {
            Mode::ServerSide
        } else {
            match mode {
                Mode::ClientSide => Mode::ClientSide,
                _ => Mode::ServerSide,
            }
        };
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(mode);
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
        self.set_compositor_titlebar(&toplevel, mode != Mode::ClientSide);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn decoration_destroyed(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = None;
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
}

impl Kitwm {
    /// Shows or hides the compositor titlebar for a toplevel.
    ///
    /// An explicit `titlebar` rule wins over the client's decoration mode so
    /// users can force one or the other.
    pub fn set_compositor_titlebar(&mut self, toplevel: &ToplevelSurface, visible: bool) {
        let Some(window) = self
            .space
            .elements()
            .find(|window| window.toplevel() == Some(toplevel))
            .cloned()
        else {
            return;
        };
        let (title, app_id) = crate::state::window_title(&window);
        let forced = self
            .settings
            .rule_for(&app_id, &title)
            .and_then(|rule| rule.titlebar);
        let visible = forced.unwrap_or(visible);
        let mut changed = false;
        for view in &mut self.views {
            if let Some(client) = view
                .clients
                .iter_mut()
                .find(|client| client.window == window)
            {
                if client.titlebar_visible != visible {
                    client.titlebar_visible = visible;
                    changed = true;
                }
            }
        }
        if changed {
            self.arrange_views();
            self.titlebar_revision = self.titlebar_revision.wrapping_add(1);
        }
    }

    /// Returns the decoration global state.
    #[must_use]
    pub const fn decoration_state(&self) -> &XdgDecorationState {
        &self.xdg_decoration_state
    }
}
