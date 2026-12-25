//! Per-output tag and layout state.
//!
//! This is the first slice of mango's model: each output owns a set of tags,
//! one active tag mask, a layout and an ordered client list. Floating and
//! fullscreen clients are kept out of the tiling calculation.

use kit_layout::{
    ClientId, ClientSpec, Gaps, LayoutKind, LayoutOptions, Placement, Rect, arrange_placements,
};
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::utils::{Logical, Rectangle, Size};

/// Where a client's titlebar and surface sit on the output.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowFrame {
    /// Titlebar rectangle, when one is drawn.
    pub bar: Option<Rectangle<i32, Logical>>,
    /// Client surface rectangle.
    pub content: Rectangle<i32, Logical>,
}

impl WindowFrame {
    /// The rectangle including bar and content.
    #[must_use]
    pub fn outer(&self) -> Rectangle<i32, Logical> {
        match self.bar {
            Some(bar) => {
                let min_x = bar.loc.x.min(self.content.loc.x);
                let min_y = bar.loc.y.min(self.content.loc.y);
                let max_x = (bar.loc.x + bar.size.w).max(self.content.loc.x + self.content.size.w);
                let max_y = (bar.loc.y + bar.size.h).max(self.content.loc.y + self.content.size.h);
                Rectangle::new(
                    (min_x, min_y).into(),
                    ((max_x - min_x).max(1), (max_y - min_y).max(1)).into(),
                )
            }
            None => self.content,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MaximizeAnim {
    /// Animation start.
    pub started: std::time::Instant,
    /// Content rect before the size change (logical).
    pub old_content: Rectangle<i32, Logical>,
    /// Content rect after the size change (logical).
    pub new_content: Rectangle<i32, Logical>,
}

/// Fullscreen auto-hide titlebar state: the top-edge dwell arms it,
/// slide-down starts at `reveal_start`; slides back up 1.35s after the
/// pointer leaves the strip/bar (`hide_at`).
#[derive(Clone, Debug)]
pub struct FullscreenBar {
    pub reveal_start: std::time::Instant,
    pub hide_at: Option<std::time::Instant>,
}

/// Signed difference between a client's reported geometry size and Kit's
/// frame content size. Stored as plain signed components because Smithay's
/// `Size` panics on negative values, and clients legitimately report either
/// larger or smaller sizes than the configured frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GeometryBias {
    /// Horizontal difference in logical pixels.
    pub w: i32,
    /// Vertical difference in logical pixels.
    pub h: i32,
}

impl GeometryBias {
    /// Zero bias.
    pub const ZERO: Self = Self { w: 0, h: 0 };

    /// Builds a bias from signed pixel components.
    #[must_use]
    pub const fn new(w: i32, h: i32) -> Self {
        Self { w, h }
    }
}

/// A window tracked by the compositor.
#[derive(Clone, Debug)]
pub struct ClientEntry {
    /// Stable Kit identifier.
    pub id: ClientId,
    /// Smithay window handle.
    pub window: Window,
    /// Tag bitmask.
    pub tags: u32,
    /// Floating state.
    pub floating: bool,
    /// Fullscreen state.
    pub fullscreen: bool,
    /// Traditional maximize state.
    pub maximized: bool,
    /// Content rectangle to restore when unmaximizing.
    pub restore: Option<Rectangle<i32, Logical>>,
    /// Free position to restore when unmaximizing.
    pub restore_home: Option<smithay::utils::Point<i32, Logical>>,
    /// Title at map time, for event expressions.
    pub initial_title: String,
    /// App id/class at map time, for event expressions.
    pub initial_class: String,
    /// Last title seen, for `title` events.
    pub last_title: String,
    /// Per-window decoration/state overrides from event handlers.
    pub style: crate::settings::WindowStyle,
    /// Style applied while the pointer hovers the window.
    pub hover_style: crate::settings::WindowStyle,
    /// Style applied while the window is focused.
    pub transient_style: crate::settings::WindowStyle,
    /// Style applied while the window is maximized.
    pub maximized_style: crate::settings::WindowStyle,
    /// Style applied while the window is fullscreen.
    pub fullscreen_style: crate::settings::WindowStyle,
    /// Cached drop shadow.
    pub shadow: Option<crate::decor::Decoration>,
    /// Cached border ring.
    pub border: Option<crate::decor::Decoration>,
    /// Inputs baked into the cached shadow.
    pub shadow_key: Option<u64>,
    /// Inputs baked into the cached border.
    pub border_key: Option<u64>,
    /// Shadow cache inputs excluding size, for resize-drag hysteresis.
    pub shadow_style_key: Option<u64>,
    /// Content size last passed to `shadow_for`.
    pub shadow_seen_size: (i32, i32),
    /// When the shadow texture last rebuilt.
    pub shadow_regen_at: Option<std::time::Instant>,
    /// Border cache inputs excluding size, for resize-drag hysteresis.
    pub border_style_key: Option<u64>,
    /// Outer size last passed to `border_for`.
    pub border_seen_size: (i32, i32),
    /// When the border texture last rebuilt.
    pub border_regen_at: Option<std::time::Instant>,
    /// While an interactive edge-resize targets this client, cached
    /// shadow/border/titlebar masks are frozen (stretched) instead of
    /// rebuilt per size change; rebuilt once on grab release.
    pub decoration_frozen: bool,
    /// An interactive resize grab (compositor edge resize or client
    /// xdg_toplevel.resize) currently targets this client. Scene uses
    /// this per-window flag instead of the global `edge_resize_active`
    /// so resizing one window never changes another window's content
    /// draw path (Chromium text blurred/shifted while a sibling resized).
    pub resize_active: bool,
    /// Calls since the shadow size last changed (rebuild hysteresis).
    pub shadow_stale_frames: u32,
    /// Calls since the border size last changed.
    pub border_stale_frames: u32,
    /// Minimized (hidden) state.
    pub minimized: bool,
    /// Whether a titlebar is drawn for this client.
    pub titlebar_visible: bool,
    /// Floating windows start centred when their first buffer arrives.
    pub initial_placement: bool,
    /// Last time kit adopted a client-committed floating size (throttles
    /// self-resize configure feedback loops).
    pub last_float_adopt: Option<std::time::Instant>,
    /// Consecutive client-driven floating-size adoptions in the current
    /// short window. A client that keeps reporting a new size in response
    /// to every configure must not drive an endless resize loop.
    pub float_adopt_streak: u8,
    /// Stable difference between the client's reported xdg window geometry
    /// size and kit's frame content size (`geometry = content + bias`).
    /// Chromium consistently reports one extra logical pixel per axis; learning
    /// that offset keeps configure acks and delayed commits from resizing the
    /// frame by a pixel (and feeding back into a creep loop).
    pub geometry_bias: GeometryBias,
    /// Remembered free position for floating windows.
    pub home: Option<smithay::utils::Point<i32, Logical>>,
    /// May occupy a master slot.
    pub master_eligible: bool,
    /// Current placement of the bar and content.
    pub frame: Option<WindowFrame>,
    /// Cached titlebar texture.
    pub titlebar: crate::titlebar::Bar,
    /// ext-foreign-toplevel-list handle, while the window lives.
    pub foreign: Option<smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle>,
    /// Named special workspace this client is stashed in (`"scratchpad"`
    /// for the tag-0 special), if any.
    pub special: Option<String>,
    /// Fake-fullscreen: fullscreen frame without fullscreen state.
    pub fake_fullscreen: bool,
    /// Overlay: always visible and raised above siblings.
    pub overlay: bool,
    /// Global: visible on every tag.
    pub global: bool,
    /// Tab/group id shared with grouped clients.
    pub group: Option<u64>,
    /// Ignore pointer/keyboard input for this client.
    pub noinput: bool,
    /// Never take keyboard focus.
    pub nofocus: bool,
    /// Skip open/close animations for this client.
    pub noanimation: bool,
    /// Explicit floating size override (resizewin).
    pub float_size: Option<Size<i32, Logical>>,
    /// Scroller proportion override; `0.0` is auto.
    pub scroller_proportion: f64,
    /// When the window mapped, for open animations.
    pub opened_at: Option<std::time::Instant>,
    /// Raise-order counter (focus-with-raise bumps it); arrange
    /// restores space order from it so workspace switches don't
    /// reset stacking.
    pub z_order: u64,
    /// When the window was first actually presented (drawn). Open
    /// animations clock from this, not map time: slow first frames
    /// (shader compile, client commit lag) otherwise expire the
    /// whole animation before a single frame shows (snap-in).
    pub first_presented_at: Option<std::time::Instant>,
    /// Runtime game-mode toggle (rules and `togglegamemode`).
    pub game_mode: bool,
    /// Close-animation start; while set the client is a fading ghost.
    pub closing_since: Option<std::time::Instant>,
    /// In-flight maximize/unmaximize animation, if any.
    pub maximize_anim: Option<MaximizeAnim>,
    /// When the client entered fullscreen (fadeIn channel start).
    pub fs_since: Option<std::time::Instant>,
    /// Fullscreen auto-hide titlebar state, while revealed/animating.
    pub fs_bar: Option<FullscreenBar>,
    /// Current fullscreen bar Y offset (0 shown, -bar_h hidden).
    pub fs_bar_slide: i32,
    /// wlr foreign toplevel handles bound by shells.
    pub wlr_handles: Vec<crate::handlers::hyprland::ZwlrForeignToplevelHandleV1>,
    /// Last wlr state bitmask sent (maximized/minimized/activated/fullscreen).
    pub last_wlr_state: u32,
    /// Dim transition start value (0 = bright, 1 = fully dimmed).
    pub dim_from: f32,
    /// Dim transition target value.
    pub dim_to: f32,
    /// Dim transition start; `None` means settled at `dim_to`.
    /// Retargeted by `Kitwm::tick_dim_animations` on focus changes.
    pub dim_started: Option<std::time::Instant>,
}

impl ClientEntry {
    /// Whether the client is visible on the given tag mask.
    #[must_use]
    pub const fn visible(&self, active_tags: u32) -> bool {
        self.tags & active_tags != 0
    }
    /// Whether any style layer or the runtime flag enables game mode.
    #[must_use]
    pub fn game_mode_active(&self) -> bool {
        self.game_mode
            || self.style.game_mode.unwrap_or(false)
            || self.transient_style.game_mode.unwrap_or(false)
            || self.hover_style.game_mode.unwrap_or(false)
    }
}

/// A monitor view.
#[derive(Debug)]
pub struct View {
    /// Output this view belongs to.
    pub output: Output,
    /// Active tag bitmask.
    pub active_tags: u32,
    /// Tag count, matching mango's `tag_num` default.
    pub tag_count: u32,
    /// Current layout.
    pub layout: LayoutKind,
    /// Layout options.
    pub options: LayoutOptions,
    /// Clients in arrival order.
    pub clients: Vec<ClientEntry>,
    /// Persistent scroller offset (unused by the first slice).
    pub scroller_offset: f64,
    /// Named special currently showing, if any. While set, regular tags
    /// are hidden and only clients stashed in this special are visible.
    pub active_special: Option<String>,
    /// Registered special workspace names (first is the scratchpad).
    pub special_names: Vec<String>,
    /// Gaps saved by `togglegaps` while gaps are off.
    pub saved_gaps: Option<Gaps>,
}

impl View {
    /// Creates a view for an output.
    #[must_use]
    pub fn new(output: Output) -> Self {
        let tag_count = 10;
        Self {
            output,
            active_tags: 1,
            tag_count,
            layout: LayoutKind::Horizontal,
            options: LayoutOptions {
                master_count: 1,
                master_factor: 0.5,
                new_is_master: true,
                gaps: Gaps::new(12.0, 12.0, 18.0, 18.0),
                ..LayoutOptions::default()
            },
            clients: Vec::new(),
            scroller_offset: 0.0,
            active_special: None,
            special_names: vec!["scratchpad".to_string()],
            saved_gaps: None,
        }
    }

    /// Finds a client by id.
    #[must_use]
    pub fn client(&self, id: ClientId) -> Option<&ClientEntry> {
        self.clients.iter().find(|client| client.id == id)
    }

    /// Finds a mutable client by id.
    #[must_use]
    pub fn client_mut(&mut self, id: ClientId) -> Option<&mut ClientEntry> {
        self.clients.iter_mut().find(|client| client.id == id)
    }

    /// Whether a client is visible for the given regular tag mask,
    /// honouring the showing special and global/overlay clients.
    #[must_use]
    pub fn client_visible_on(&self, client: &ClientEntry, mask: u32) -> bool {
        if client.global || client.overlay {
            return true;
        }
        if let Some(special) = &self.active_special {
            return client.special.as_deref() == Some(special.as_str());
        }
        client.special.is_none() && client.tags & mask != 0
    }

    /// Tiled clients visible on the active tag mask.
    #[must_use]
    pub fn visible_tiled(&self) -> Vec<&ClientEntry> {
        self.clients
            .iter()
            .filter(|client| {
                self.client_visible_on(client, self.active_tags)
                    && !client.floating
                    && !client.fullscreen
                    && !client.fake_fullscreen
                    && !client.maximized
                    && !client.minimized
            })
            .collect()
    }

    /// All clients visible on the active tag mask.
    #[must_use]
    pub fn visible(&self) -> Vec<&ClientEntry> {
        self.clients
            .iter()
            .filter(|client| self.client_visible_on(client, self.active_tags))
            .collect()
    }

    /// Computes placements for the visible tiled clients.
    #[must_use]
    pub fn placements(&self, area: Rect) -> Vec<Placement> {
        self.placements_for(area, self.active_tags)
    }

    /// Computes placements for tiled clients on an explicit tag mask.
    #[must_use]
    pub fn placements_for(&self, area: Rect, mask: u32) -> Vec<Placement> {
        let clients: Vec<&ClientEntry> = self
            .clients
            .iter()
            .filter(|client| {
                self.client_visible_on(client, mask)
                    && !client.floating
                    && !client.fullscreen
                    && !client.fake_fullscreen
                    && !client.maximized
                    && !client.minimized
            })
            .collect();
        let specs: Vec<ClientSpec> = clients
            .iter()
            .map(|client| ClientSpec {
                id: client.id,
                floating: false,
                master_eligible: client.master_eligible,
                proportion: client.scroller_proportion,
            })
            .collect();
        arrange_placements(self.layout, area, &specs, &self.options)
    }
}
