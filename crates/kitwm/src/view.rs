//! Per-output tag and layout state.

use kit_layout::{
    ClientId, ClientSpec, Gaps, LayoutKind, LayoutOptions, Placement, Rect, arrange_placements,
};
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::utils::{Logical, Rectangle, Size};

#[derive(Clone, Debug, PartialEq)]
pub struct WindowFrame {

    pub bar: Option<Rectangle<i32, Logical>>,

    pub content: Rectangle<i32, Logical>,
}

impl WindowFrame {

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

    pub started: std::time::Instant,

    pub old_content: Rectangle<i32, Logical>,

    pub new_content: Rectangle<i32, Logical>,
}

#[derive(Clone, Debug)]
pub struct FullscreenBar {
    pub reveal_start: std::time::Instant,
    pub hide_at: Option<std::time::Instant>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GeometryBias {

    pub w: i32,

    pub h: i32,
}

impl GeometryBias {

    pub const ZERO: Self = Self { w: 0, h: 0 };

    #[must_use]
    pub const fn new(w: i32, h: i32) -> Self {
        Self { w, h }
    }
}

/// The surfaces of a window as they were last drawn.
#[derive(Default)]
pub struct LastLook {
    pub stale: bool,
    pub elements: Vec<
        smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            glint::vulkan::NativeRenderer,
        >,
    >,
}

/// A copy of a client has no use for its surfaces and must not keep them alive.
impl Clone for LastLook {
    fn clone(&self) -> Self {
        Self { stale: true, elements: Vec::new() }
    }
}

impl std::fmt::Debug for LastLook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LastLook")
            .field("stale", &self.stale)
            .field("surfaces", &self.elements.len())
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct ClientEntry {

    pub id: ClientId,

    pub window: Window,

    pub tags: u32,

    pub floating: bool,

    /// Floating only because of what the window is (a dialog, a fixed size), not
    /// because someone asked. It joins the layout again if that changes.
    pub auto_floating: bool,

    pub fullscreen: bool,

    pub maximized: bool,

    pub restore: Option<Rectangle<i32, Logical>>,

    pub restore_home: Option<smithay::utils::Point<i32, Logical>>,

    pub initial_title: String,

    pub initial_class: String,

    pub last_title: String,
    pub last_app_id: String,

    pub style: crate::settings::WindowStyle,

    pub hover_style: crate::settings::WindowStyle,

    pub transient_style: crate::settings::WindowStyle,

    pub maximized_style: crate::settings::WindowStyle,

    pub fullscreen_style: crate::settings::WindowStyle,

    pub shadow: Option<crate::decor::Decoration>,

    pub border: Option<crate::decor::Decoration>,

    pub shadow_key: Option<u64>,

    pub border_key: Option<u64>,

    pub shadow_style_key: Option<u64>,

    pub shadow_seen_size: (i32, i32),

    pub shadow_regen_at: Option<std::time::Instant>,

    pub border_style_key: Option<u64>,

    pub border_seen_size: (i32, i32),

    pub border_regen_at: Option<std::time::Instant>,

    pub decoration_frozen: bool,

    pub resize_active: bool,

    pub shadow_stale_frames: u32,

    pub border_stale_frames: u32,

    pub minimized: bool,

    pub titlebar_visible: bool,

    pub initial_placement: bool,

    pub last_float_adopt: Option<std::time::Instant>,

    pub float_adopt_streak: u8,

    pub geometry_bias: GeometryBias,

    pub home: Option<smithay::utils::Point<i32, Logical>>,

    pub master_eligible: bool,

    pub frame: Option<WindowFrame>,

    pub titlebar: crate::titlebar::Bar,

    pub foreign: Option<smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle>,

    pub special: Option<String>,

    pub fake_fullscreen: bool,

    pub overlay: bool,

    pub global: bool,

    pub group: Option<u64>,

    pub noinput: bool,

    pub nofocus: bool,

    pub noanimation: bool,

    pub float_size: Option<Size<i32, Logical>>,

    pub scroller_proportion: f64,

    pub opened_at: Option<std::time::Instant>,

    pub z_order: u64,

    pub first_presented_at: Option<std::time::Instant>,

    /// When the frame before this window's first one was shown. The opening
    /// animation starts over once that first frame is out, because uploading a
    /// new window can take longer than a frame.
    pub first_frame_after: Option<std::time::Instant>,

    /// What the window last looked like. A client that closes by itself takes
    /// its surface away before there is a chance to animate it.
    pub last_look: LastLook,

    pub game_mode: bool,

    pub closing_since: Option<std::time::Instant>,

    /// When the client was asked to close, until it really does. It may refuse, or hide
    /// in the tray and keep the window for later.
    pub close_requested_at: Option<std::time::Instant>,

    pub maximize_anim: Option<MaximizeAnim>,

    pub fs_since: Option<std::time::Instant>,

    pub fs_bar: Option<FullscreenBar>,

    pub fs_bar_slide: i32,

    pub wlr_handles: Vec<crate::handlers::hyprland::ZwlrForeignToplevelHandleV1>,

    pub last_wlr_state: u32,

    pub dim_from: f32,

    pub dim_to: f32,

    pub dim_started: Option<std::time::Instant>,

    pub backdrop_below_epoch: u64,

    /// The size limits the current layout was made with.
    pub size_limits: (Size<i32, Logical>, Size<i32, Logical>),

    /// Set once the first buffer has arrived. Until then the client is still
    /// describing itself, so whether it floats can change.
    pub placed: bool,

    /// The size the client last drew at, when it changed to that, and how often
    /// it was told to go back to its cell. See `Kitwm::hold_layout_size`.
    pub drawn_size: Size<i32, Logical>,
    pub drawn_size_at: Option<std::time::Instant>,
    pub size_reminders: u8,

    /// Hidden by the client, which took its buffer away but kept the window.
    pub unmapped: bool,
}

impl ClientEntry {

    #[must_use]
    pub const fn visible(&self, active_tags: u32) -> bool {
        self.tags & active_tags != 0
    }

    #[must_use]
    pub fn game_mode_active(&self) -> bool {
        self.game_mode
            || self.style.game_mode.unwrap_or(false)
            || self.transient_style.game_mode.unwrap_or(false)
            || self.hover_style.game_mode.unwrap_or(false)
    }
}

#[derive(Debug)]
pub struct View {

    pub output: Output,

    pub active_tags: u32,

    pub tag_count: u32,

    pub layout: LayoutKind,

    pub options: LayoutOptions,

    pub clients: Vec<ClientEntry>,

    pub scroller_offset: f64,

    pub active_special: Option<String>,

    pub special_names: Vec<String>,

    pub saved_gaps: Option<Gaps>,
}

impl View {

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

    #[must_use]
    pub fn client(&self, id: ClientId) -> Option<&ClientEntry> {
        self.clients.iter().find(|client| client.id == id)
    }

    #[must_use]
    pub fn client_mut(&mut self, id: ClientId) -> Option<&mut ClientEntry> {
        self.clients.iter_mut().find(|client| client.id == id)
    }

    #[must_use]
    pub fn client_visible_on(&self, client: &ClientEntry, mask: u32) -> bool {
        if client.unmapped {
            return false;
        }
        if client.global || client.overlay {
            return true;
        }
        if let Some(special) = &self.active_special {
            return client.special.as_deref() == Some(special.as_str());
        }
        client.special.is_none() && client.tags & mask != 0
    }

    #[must_use]
    pub fn visible_tiled(&self) -> Vec<&ClientEntry> {
        self.clients
            .iter()
            .filter(|client| {
                self.client_visible_on(client, self.active_tags)
                    && client.closing_since.is_none()
                    && !client.floating
                    && !client.fullscreen
                    && !client.fake_fullscreen
                    && !client.maximized
                    && !client.minimized
            })
            .collect()
    }

    #[must_use]
    pub fn visible(&self) -> Vec<&ClientEntry> {
        self.clients
            .iter()
            .filter(|client| self.client_visible_on(client, self.active_tags))
            .collect()
    }

    #[must_use]
    pub fn placements(&self, area: Rect) -> Vec<Placement> {
        self.placements_for(area, self.active_tags, 0)
    }

    /// `bar_height` is the part of a cell a titlebar takes from the client.
    #[must_use]
    pub fn placements_for(&self, area: Rect, mask: u32, bar_height: i32) -> Vec<Placement> {
        self.placements_where(area, mask, bar_height, |_| true)
    }

    /// The layout as if only the clients `counts` accepts were there. Closing
    /// windows never count, so the others can take their space right away.
    #[must_use]
    pub fn placements_where(
        &self,
        area: Rect,
        mask: u32,
        bar_height: i32,
        counts: impl Fn(&ClientEntry) -> bool,
    ) -> Vec<Placement> {
        let clients: Vec<&ClientEntry> = self
            .clients
            .iter()
            .filter(|client| {
                self.client_visible_on(client, mask)
                    && client.closing_since.is_none()
                    && counts(client)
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
                min_width: f64::from(client.size_limits.0.w),
                min_height: f64::from(
                    client.size_limits.0.h
                        + if client.titlebar_visible && !client.game_mode_active() {
                            bar_height
                        } else {
                            0
                        },
                ),
            })
            .collect();
        arrange_placements(self.layout, area, &specs, &self.options)
    }
}
