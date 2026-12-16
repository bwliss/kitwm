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

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use smithay::wayland::xdg_toplevel_icon::XdgToplevelIconHandler;

use crate::Kitwm;

impl XdgToplevelIconHandler for Kitwm {
    fn set_icon(
        &mut self,
        _toplevel: smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::XdgToplevel,
        wl_surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) {
        use smithay::wayland::compositor::with_states;
        let buffers: Vec<(
            smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
            i32,
        )> = with_states(&wl_surface, |states| {
            states
                .cached_state
                .get::<smithay::wayland::xdg_toplevel_icon::ToplevelIconCachedState>()
                .current()
                .buffers()
                .to_vec()
        });
        let surface_id = wl_surface.id();
        self.protocol_icons.insert(surface_id.clone(), buffers);
        // Invalidate any cached titlebar icon for this surface so
        // the next refresh decodes the protocol icon.
        for view in &mut self.views {
            for client in &mut view.clients {
                use smithay::wayland::seat::WaylandFocus as _;
                let matches = client
                    .window
                    .wl_surface()
                    .is_some_and(|surface| surface.id() == surface_id);
                if matches {
                    client.titlebar.icon = None;
                    client.titlebar.icon_app_id.clear();
                }
            }
        }
    }
}

/// Apps that break under client-side decorations (drag regions,
/// input) and always get server-side decorations.
fn ssd_forced_list(hay: &str) -> bool {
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
        // Apps whose own headerbar/title strip must not double a Kit bar.
        "ghostty",
        "firefox",
        "librewolf",
        "waterfox",
        "floorp",
        "mullvad",
        "zen browser",
        "zen_browser",
        "zen-browser",
        "io.github.zen_browser.zen",
    ]
    .iter()
    .any(|needle| hay.contains(needle))
}

/// App ids that must always negotiate server-side decorations,
/// independent of the window title (Zen/Firefox change titles).
fn ssd_forced_app(app_id: &str) -> bool {
    matches!(
        app_id.to_ascii_lowercase().as_str(),
        "zen"
            | "firefox"
            | "librewolf"
            | "waterfox"
            | "floorp"
            | "mullvad"
            | "com.mitchellh.ghostty"
    )
}

/// GTK4-family apps: forced to server-side decorations while
/// titlebars are enabled, so Kit's bar is the only titlebar and
/// GTK draws square-topped content (no CSD headerbar, no baked-in
/// rounded top corners at the bar/content junction). The
/// compositor-side equivalent of the kit-gtk-nocsd preload shim;
/// toggling titlebars re-negotiates live for running apps.
fn is_gtk_app(app_id: &str) -> bool {
    let app_id = app_id.to_ascii_lowercase();
    app_id.contains("gtk")
        || app_id.starts_with("org.gnome.")
        || app_id.starts_with("org.gtk.")
}

impl smithay::wayland::shell::kde::decoration::KdeDecorationHandler for Kitwm {
    fn kde_decoration_state(
        &self,
    ) -> &smithay::wayland::shell::kde::decoration::KdeDecorationState {
        &self.kde_decoration_state
    }

    fn new_decoration(
        &mut self,
        _surface: &WlSurface,
        decoration: &smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::OrgKdeKwinServerDecoration,
    ) {
        let mode = if self.settings.titlebar.enabled {
            smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::Mode::Server
        } else {
            smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::Mode::Client
        };
        decoration.mode(mode);
    }

    fn request_mode(
        &mut self,
        _surface: &WlSurface,
        decoration: &smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::OrgKdeKwinServerDecoration,
        _mode: smithay::reexports::wayland_server::WEnum<
            smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::Mode,
        >,
    ) {
        let mode = if self.settings.titlebar.enabled {
            smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::Mode::Server
        } else {
            smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::Mode::Client
        };
        decoration.mode(mode);
    }
}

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
        // Remember the client's own preference so live titlebar
        // toggles can restore it when forcing turns off.
        let surface_id = toplevel.wl_surface().id();
        self.decoration_requested
            .insert(surface_id.clone(), mode != Mode::ClientSide);
        // Honor the client generally (a client that draws its own
        // decorations must not get a second compositor titlebar), but
        // force server-side for Electron/Chromium-family apps (their
        // CSD drag regions and input break under Kit) and for
        // GTK4-family apps while titlebars are enabled (Kit's bar
        // replaces their headerbar; square content tops).
        let force_ssd = self
            .space
            .elements()
            .find(|window| window.toplevel() == Some(&toplevel))
            .map(|window| {
                let (title, app_id) = crate::state::window_title(window);
                let hay = format!("{app_id} {title}").to_ascii_lowercase();
                ssd_forced_list(&hay)
                    || ssd_forced_app(&app_id)
                    || (self.settings.titlebar.enabled && is_gtk_app(&app_id))
                    || (self.settings.titlebar.enabled
                        && self.is_gtk_surface(&toplevel.wl_surface()))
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
        self.decoration_requested
            .insert(toplevel.wl_surface().id(), true);
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn decoration_destroyed(&mut self, toplevel: ToplevelSurface) {
        // Keep the last decision: clients destroy/recreate the
        // decoration object during their lifetime, and forgetting
        // the preference here hid compositor titlebars on reload.
        // Pruned to live surfaces in refresh_decoration_modes.
        let wants = toplevel.with_pending_state(|state| state.decoration_mode)
            != Some(Mode::ClientSide);
        self.decoration_requested
            .insert(toplevel.wl_surface().id(), wants);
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
        // Frameless fixed-buffer apps keep their own client-side chrome
        // (and top drag strip); never force a compositor titlebar on them.
        let visible = if crate::state::uses_buffer_content_size(&app_id) {
            false
        } else {
            forced.unwrap_or(visible)
        };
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

    /// True when the surface's client is linked against GTK: the
    /// no-CSD shim hides headerbars in every GTK app we spawn, so
    /// such clients must negotiate server decorations or they end
    /// up with no titlebar at all (app-id heuristics miss apps
    /// like com.pocoguy.Muse).
    fn is_gtk_surface(&self, surface: &WlSurface) -> bool {
        let Some(pid) = surface
            .client()
            .and_then(|client| client.get_credentials(&self.display_handle).ok())
            .map(|cred| cred.pid)
        else {
            return false;
        };
        if pid == 0 {
            return false;
        }
        let Ok(maps) = std::fs::read_to_string(format!("/proc/{pid}/maps")) else {
            return false;
        };
        maps.contains("libgtk-4")
            || maps.contains("libgtk-3")
            || maps.contains("libadwaita")
            || maps.contains("libgdk-4")
            || maps.contains("libgdk-3")
    }

    /// The decoration decision for a window: the forced lists win,
    /// then the client's last requested mode (default server-side).
    /// Single source of truth for refresh and reload recompute.
    pub fn desired_server_decoration(&self, window: &smithay::desktop::Window) -> bool {
        let (title, app_id) = crate::state::window_title(window);
        let hay = format!("{app_id} {title}").to_ascii_lowercase();
        let forced = ssd_forced_list(&hay)
            || ssd_forced_app(&app_id)
            || (self.settings.titlebar.enabled && is_gtk_app(&app_id))
            || (self.settings.titlebar.enabled
                && crate::state::window_root_surface(window)
                    .is_some_and(|surface| self.is_gtk_surface(&surface)));
        let client_wants = window
            .toplevel()
            .and_then(|toplevel| {
                self.decoration_requested
                    .get(&toplevel.wl_surface().id())
                    .copied()
            })
            .unwrap_or(true);
        forced || client_wants
    }

    /// Re-applies decoration decisions to every toplevel (called on
    /// config apply): GTK apps follow the titlebar enable switch
    /// live, without restarting. Sends a configure only when the
    /// decoration mode actually changes.
    pub fn refresh_decoration_modes(&mut self) {
        let windows: Vec<smithay::desktop::Window> =
            self.space.elements().cloned().collect();
        let live: std::collections::HashSet<_> = windows
            .iter()
            .filter_map(|window| window.toplevel())
            .map(|toplevel| toplevel.wl_surface().id())
            .collect();
        self.decoration_requested.retain(|id, _| live.contains(id));
        for window in windows {
            let Some(toplevel) = window.toplevel() else {
                continue;
            };
            let desired_server = self.desired_server_decoration(&window);
            let desired = if desired_server {
                Mode::ServerSide
            } else {
                Mode::ClientSide
            };
            let current = toplevel.with_pending_state(|state| state.decoration_mode);
            if current != Some(desired) {
                toplevel.with_pending_state(|state| {
                    state.decoration_mode = Some(desired);
                });
                if toplevel.is_initial_configure_sent() {
                    toplevel.send_pending_configure();
                }
            }
            self.set_compositor_titlebar(&toplevel, desired_server);
        }
    }

    /// Returns the decoration global state.
    #[must_use]
    pub const fn decoration_state(&self) -> &XdgDecorationState {
        &self.xdg_decoration_state
    }
}
