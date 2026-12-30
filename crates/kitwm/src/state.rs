use std::{ffi::OsString, sync::Arc};

use glint::vulkan::VulkanTexture;
use smithay::{
    desktop::{PopupManager, Space, Window, WindowSurfaceType, layer_map_for_output},
    input::pointer::CursorImageStatus,
    input::{
        Seat, SeatState,
        keyboard::{Layout, XkbConfig},
    },
    output::Output,
    reexports::{
        calloop::{EventLoop, Interest, LoopSignal, Mode, PostAction, generic::Generic},
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Display, DisplayHandle,
            backend::{ClientData, ClientId, DisconnectReason, ObjectId},
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Physical, Point, Rectangle, SERIAL_COUNTER, Size},
    wayland::{
        compositor::{CompositorClientState, CompositorState, with_states},
        output::OutputManagerState,
        selection::data_device::DataDeviceState,
        shell::{
            kde::decoration::KdeDecorationState,
            wlr_layer::{Layer, WlrLayerShellState},
            xdg::{XdgShellState, XdgToplevelSurfaceData, decoration::XdgDecorationState},
        },
        shm::ShmState,
        socket::ListeningSocketSource,
    },
};

use kit_ipc::Request;
use serde_json::{Value as JsonValue, json};

use smithay::wayland::{
    alpha_modifier::AlphaModifierState,
    cursor_shape::CursorShapeManagerState,
    dmabuf::{DmabufState, ImportNotifier},
    foreign_toplevel_list::ForeignToplevelListState,
    fractional_scale::FractionalScaleManagerState,
    idle_inhibit::IdleInhibitManagerState,
    idle_notify::IdleNotifierState,
    input_method::{InputMethodManagerState, PopupSurface},
    keyboard_shortcuts_inhibit::{KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor},
    pointer_constraints::PointerConstraintsState,
    pointer_gestures::PointerGesturesState,
    presentation::PresentationState,
    relative_pointer::RelativePointerManagerState,
    security_context::SecurityContextState,
    selection::{
        ext_data_control::DataControlState as ExtDataControlState,
        primary_selection::PrimarySelectionState,
        wlr_data_control::DataControlState as WlrDataControlState,
    },
    session_lock::SessionLockManagerState,
    single_pixel_buffer::SinglePixelBufferState,
    text_input::TextInputManagerState,
    viewporter::ViewporterState,
    xdg_activation::XdgActivationState,
};

pub struct PendingShmReadback {
    pub readback: glint::vulkan::PendingNativeReadback,
    pub ext: Vec<crate::handlers::screencopy::PendingCapture>,
    pub wlr: Vec<crate::handlers::screencopy::PendingWlrCapture>,
    pub started: std::time::Instant,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug)]
pub struct X11OrWorkspace {

    pub tags: u32,

    pub special: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PendingMaximize {
    pub window: smithay::desktop::Window,
    pub maximized: bool,
    pub old_content: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
    pub old_outer: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
}

fn write_xwayland_auth(path: &std::path::Path, display: u32) -> std::io::Result<()> {
    use std::io::{Read as _, Write as _};
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut cookie = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut cookie)?;
    let mut rec = Vec::new();
    rec.extend_from_slice(&65535u16.to_be_bytes());
    let mut field = |bytes: &[u8]| {
        rec.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        rec.extend_from_slice(bytes);
    };
    field(b"");
    field(display.to_string().as_bytes());
    field(b"MIT-MAGIC-COOKIE-1");
    field(&cookie);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(&rec)
}

/// Surface the shell asks for a frame callback on while it animates.
const PACER_NAMESPACE: &str = "bwliss-pacer";
/// Surface whose frame callback tells the shell that the shared state changed.
const WAKE_NAMESPACE: &str = "bwliss-wake";

pub struct Kitwm {
    pub start_time: std::time::Instant,
    pub socket_name: OsString,
    pub display_handle: DisplayHandle,

    pub space: Space<Window>,
    pub loop_signal: LoopSignal,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub xdg_decoration_state: XdgDecorationState,

    pub kde_decoration_state: KdeDecorationState,
    kde_decoration_enabled: bool,

    pub toplevel_icon_manager:
        smithay::wayland::xdg_toplevel_icon::XdgToplevelIconManager,

    pub protocol_icons: std::collections::HashMap<
        smithay::reexports::wayland_server::backend::ObjectId,
        Vec<(smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer, i32)>,
    >,

    pub icon_cache: std::collections::HashMap<
        String,
        Option<std::sync::Arc<crate::appicon::DecodedIcon>>,
    >,
    /// Apps whose icon is being looked up.
    pub icons_loading: std::collections::HashSet<String>,
    pub icon_loads: Option<calloop::channel::Sender<crate::appicon::LoadedIcon>>,

    pub xwayland_shell_state: smithay::wayland::xwayland_shell::XWaylandShellState,

    pub xwayland_keyboard_grab_state:
        smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabState,

    pub xwm: Option<smithay::xwayland::X11Wm>,

    pub loop_handle: Option<smithay::reexports::calloop::LoopHandle<'static, Kitwm>>,

    pub xdisplay: Option<u32>,

    pub xauthority: Option<std::path::PathBuf>,
    /// True on the DRM backend, where this is the user's session rather than a
    /// window in one, so its environment is what launched apps should get.
    pub owns_session: bool,

    pub lazy_xwayland: bool,
    pub embedded_shell: bool,
    pub lazy_x11_lock: Option<std::path::PathBuf>,
    pub lazy_x11_socket: Option<std::path::PathBuf>,
    pub shared_vk_ctx: Option<std::sync::Arc<glint::vulkan::VulkanContext>>,

    autostart_pending_since: Option<std::time::Instant>,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Kitwm>,
    pub data_device_state: DataDeviceState,

    pub dnd_icon: Option<WlSurface>,
    pub layer_shell_state: WlrLayerShellState,
    pub popups: PopupManager,

    pub fractional_scale_state: FractionalScaleManagerState,

    pub viewporter_state: ViewporterState,

    pub single_pixel_state: SinglePixelBufferState,

    pub alpha_modifier_state: AlphaModifierState,

    pub presentation_state: PresentationState,

    pub cursor_shape_state: CursorShapeManagerState,

    pub pointer_constraints_state: PointerConstraintsState,

    pub relative_pointer_state: RelativePointerManagerState,

    pub pointer_gestures_state: PointerGesturesState,

    pub shortcuts_inhibit_state: KeyboardShortcutsInhibitState,

    pub primary_selection_state: PrimarySelectionState,

    pub ext_data_control_state: ExtDataControlState,

    pub wlr_data_control_state: WlrDataControlState,

    pub idle_notifier_state: IdleNotifierState<Self>,

    pub idle_inhibit_state: IdleInhibitManagerState,

    pub idle_inhibited_surfaces: Vec<WlSurface>,

    pub shortcuts_inhibitors: Vec<KeyboardShortcutsInhibitor>,

    pub activation_state: XdgActivationState,

    pub foreign_toplevel_state: ForeignToplevelListState,

    pub dmabuf_state: DmabufState,

    pub dmabuf_global_created: bool,

    pub pending_dmabuf_imports: Vec<(smithay::backend::allocator::dmabuf::Dmabuf, ImportNotifier)>,

    pub text_input_state: TextInputManagerState,

    pub input_method_state: InputMethodManagerState,

    pub im_popups: Vec<PopupSurface>,

    pub security_context_state: SecurityContextState,

    pub presentation_seq: u64,

    pub image_capture_source_state: smithay::wayland::image_capture_source::ImageCaptureSourceState,

    pub output_capture_source_state:
        smithay::wayland::image_capture_source::OutputCaptureSourceState,

    pub toplevel_capture_source_state:
        smithay::wayland::image_capture_source::ToplevelCaptureSourceState,

    pub image_copy_capture_state: smithay::wayland::image_copy_capture::ImageCopyCaptureState,

    pub capture_sessions: Vec<smithay::wayland::image_copy_capture::Session>,

    pub capture_dmabuf: Option<smithay::wayland::image_copy_capture::DmabufConstraints>,

    pub pending_captures: Vec<crate::handlers::screencopy::PendingCapture>,

    pub screencopy_state: crate::handlers::screencopy::ScreencopyState,

    pub pending_wlr_captures: Vec<crate::handlers::screencopy::PendingWlrCapture>,

    pub pending_shm: Option<PendingShmReadback>,

    pub capture_scratch: Vec<u8>,

    pub dim_overlay_buffer:
        Option<smithay::backend::renderer::element::memory::MemoryRenderBuffer>,

    pub last_present_at: std::time::Instant,

    pub last_capture_readback_at: Option<std::time::Instant>,

    pub present_interval: std::time::Duration,

    pub seat: Seat<Self>,

    pub views: Vec<crate::view::View>,

    pub focused: Option<Window>,

    pub pointer_location: Point<f64, Logical>,

    pub pointer_locked: bool,

    pub locked_pointer_surface: Option<WlSurface>,

    pub locked_pointer_probe: Option<Point<f64, Logical>>,

    pub cursor_before_lock: Option<CursorImageStatus>,

    pub cursor_status: CursorImageStatus,

    pub default_cursor: Option<VulkanTexture>,

    pub cursor_theme: Option<crate::xcursor::Theme>,

    pub cursor_theme_key: (String, u32),

    pub cursor_textures: std::collections::HashMap<String, VulkanTexture>,

    pub client_cursor: Option<(
        smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        CursorImageStatus,
    )>,

    pub pointer_focus_surface: Option<
        smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    >,

    pub cursor_position_hint: Option<(
        smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        Point<f64, Logical>,
    )>,

    pub needs_redraw: bool,

    pub backdrop_version: u64,

    pub xray_epoch_bg: u64,
    pub xray_epoch_full: u64,
    pub xray_bg_fading: bool,

    pub xray_blur_bg: Option<
        (
            u64,
            (u8, f64, bool, u32, bool),
            glint::vulkan::VulkanTexture,
            glint::vulkan::VulkanTexture,
        ),
    >,
    pub xray_blur_full: Option<
        (
            u64,
            (u8, f64, bool, u32, bool),
            glint::vulkan::VulkanTexture,
            glint::vulkan::VulkanTexture,
        ),
    >,

    pub xray_refreshed_at: Option<std::time::Instant>,

    pub backdrop_cache: std::collections::HashMap<
        u64,
        (
            u64,
            Rectangle<i32, smithay::utils::Physical>,
            (u8, f64, bool, u32, bool),
            glint::vulkan::VulkanTexture,
            std::time::Instant,
        ),
    >,

    pub backdrop_retry_at: Option<std::time::Instant>,

    pub layer_backdrop_version: u64,

    pub layer_seen_at: std::collections::HashMap<
        smithay::reexports::wayland_server::backend::ObjectId,
        std::time::Instant,
    >,

    pub decoration_requested: std::collections::HashMap<
        smithay::reexports::wayland_server::backend::ObjectId,
        bool,
    >,

    pub layer_blur_cache: std::collections::HashMap<
        ObjectId,
        (
            u64,
            Rectangle<i32, smithay::utils::Physical>,
            (u8, f64, bool, u32, bool),
            glint::vulkan::VulkanTexture,
            glint::vulkan::VulkanTexture,
            Layer,
        ),
    >,

    pub layer_mask_cache: std::collections::HashMap<
        ObjectId,
        (
            u64,
            Rectangle<i32, smithay::utils::Physical>,
            u64,
            Layer,
            glint::vulkan::VulkanTexture,

            Option<Rectangle<i32, smithay::utils::Physical>>,

            f32,
        ),
    >,

    pub layer_scene_hash: u64,

    pub edge_resize_active: bool,

    pub redraw_ping: Option<smithay::reexports::calloop::ping::Ping>,

    pub zdebug_draw_sigs: std::collections::HashMap<String, String>,

    pub seen_window_geometry: std::collections::HashMap<u64, Rectangle<i32, Logical>>,

    pub drm_session: Option<smithay::backend::session::libseat::LibSeatSession>,

    pub quit_requested: bool,

    pub saved_sizes: std::collections::HashMap<(String, String), (i32, i32)>,

    pub sizes_dirty: bool,

    pub last_sizes_write: Option<std::time::Instant>,

    pub geometry_settle_until: Option<std::time::Instant>,

    pub geometry_settle_spent: bool,

    pub geometry_configure_guard:
        std::collections::HashMap<u64, (Size<i32, Logical>, std::time::Instant)>,

    pub x11_or_above: std::collections::HashMap<u32, Option<u32>>,

    pub x11_or_workspaces: std::collections::HashMap<u32, X11OrWorkspace>,

    pub geometry_configure_history:
        std::collections::HashMap<u64, Vec<(Size<i32, Logical>, std::time::Instant)>>,

    pub hovered_window: Option<Window>,

    pub settings: crate::settings::Settings,

    pub titlebar_style: crate::titlebar::Style,

    pub titlebar_revision: u64,

    pub settings_fp: u64,

    pub config_path: Option<std::path::PathBuf>,

    config_mtime: Option<std::time::SystemTime>,

    last_config_poll: std::time::Instant,

    autostart_ran: bool,

    pub workspace_transition: Option<crate::workspace::Transition>,

    pub workspaces: crate::workspaces::WorkspaceManager,

    pub anim: crate::anim_tree::AnimationManager,

    pub config_error: Option<crate::error_overlay::Overlay>,

    pub pending_workspace_switch: Option<crate::workspace::PendingSwitch>,

    pub pending_minimize: Option<Window>,

    pub workspace_fade: Option<VulkanTexture>,

    pub fade_capture_available: bool,

    pub pending_maximize: Option<PendingMaximize>,

    pub maximize_capture_available: bool,

    pub hdr_active: bool,

    last_layer_frame_sent: std::sync::Mutex<std::time::Instant>,
    shell_wake: std::cell::Cell<bool>,

    python_config: Option<std::process::Child>,

    pub titlebar_drag: Option<crate::titlebar::Drag>,

    /// A grid window being dragged to another place in the grid.
    pub tile_drag: Option<TileDrag>,

    pub titlebar_last_click: Option<(std::time::Instant, Window)>,

    pub genie_enabled: bool,

    pub genie_targets: Vec<(String, smithay::utils::Rectangle<i32, Logical>)>,

    pub genie: Option<crate::genie::Animation>,

    pub genie_minimized: Vec<MinimizedGenie>,

    pub closing_snapshots: Vec<(Window, glint::vulkan::VulkanTexture)>,

    pub anr_ping_pending: std::collections::HashMap<u64, std::time::Instant>,

    pub anr_snooze_until: std::collections::HashMap<u64, std::time::Instant>,

    pub anr_last_check: std::time::Instant,

    pub anr_active: Option<AnrState>,

    pub anr_seq: u64,

    pub keymap: crate::bindings::Keymap,

    pub ipc: Option<kit_ipc::Server>,

    pub session_lock_state: SessionLockManagerState,

    pub lock_surfaces: Vec<crate::lock_screen::LockEntry>,

    pub session_locked: bool,

    pub lock_started: std::time::Instant,

    pub fallback_lock: Option<crate::lock_screen::FallbackLock>,

    pub lock_auth: Option<crate::lock_screen::AuthResult>,

    pub pending_lock: Option<smithay::wayland::session_lock::SessionLocker>,
    next_client_id: u64,

    pub previous_focused: Option<Window>,

    pub key_mode: String,

    pub kb_layout_index: usize,

    applied_xkb: (String, String, String),

    pub atomical: Option<std::sync::Arc<std::sync::Mutex<atomical::SharedStateWriter>>>,

    pub control_channel: Option<atomical::ControlChannel>,

    pub keybinds_last_rev: u64,

    pub effective_bindrs: Vec<crate::settings::BindingConfig>,

    pub workers: atomical::WorkerPool,

    pub caps_lock: bool,

    pub next_group_id: u64,

    pub kb_grab: Option<crate::state::KbGrab>,

    pub keys_down: std::collections::HashSet<u32>,

    pub kb_modifiers: (bool, bool, bool, bool),

    pub super_tap: Option<(std::time::Instant, bool)>,

    pub motion_pure_cursor: bool,

    pub next_z_order: u64,

    pub gesture: Option<GestureState>,

    pub pinch_scale: f64,
    pub pinch_fingers: u32,

    pub last_ipc_publish: std::time::Instant,

    pub group_bar_visible: bool,

    pub overview: Option<OverviewState>,

    pub switcher: Option<SwitcherState>,

    pub focus_grab_state: crate::handlers::hyprland::FocusGrabManagerState,

    pub focus_grabs:
        Vec<std::sync::Arc<std::sync::Mutex<crate::handlers::hyprland::FocusGrabInner>>>,

    pub export_manager_state: crate::handlers::hyprland::ExportManagerState,

    pub pending_exports: Vec<crate::handlers::hyprland::PendingExport>,

    pub window_export_manager_state: crate::handlers::window_export::WindowExportManagerState,

    pub pending_window_exports: Vec<crate::handlers::window_export::PendingWindowExport>,

    pub export_cache: Vec<(u64, std::time::Instant, Vec<u8>, i32, i32)>,

    pub wlr_foreign_state: crate::handlers::hyprland::WlrForeignState,

    pub ext_workspace_state: crate::handlers::ext_workspace::ExtWorkspaceState,

    pub output_management_state: crate::handlers::output_management::OutputManagementState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KbGrab {
    Move,
    Resize,
}

#[derive(Debug)]
pub struct GestureState {
    pub fingers: u32,
    pub accum: (f64, f64),
    pub mode: GestureMode,
}

#[derive(Debug)]
pub enum GestureMode {
    Undecided,

    ForwardOnly(Option<crate::settings::GestureBindConfig>),

    Workspace {
        forward: bool,
        old_tags: u32,
        horizontal: bool,
        extent: f64,
    },

    DragWindow {
        window: Window,
        remainder: (f64, f64),
    },

    ResizeWindow {
        window: Window,
        remainder: (f64, f64),
    },
}

#[derive(Debug)]
pub struct OverviewState {
    pub started: std::time::Instant,
    pub cell_rects: Vec<Rectangle<i32, Physical>>,
    pub windows: Vec<Window>,
    pub snapshots: Vec<glint::vulkan::VulkanTexture>,

    pub captured: Vec<bool>,
}

#[derive(Debug)]
pub struct SwitcherState {
    pub index: usize,
    pub started: std::time::Instant,
}

impl Kitwm {
    pub fn new(
        event_loop: &mut EventLoop<'static, Self>,
        display: Display<Self>,
        socket_name: Option<&str>,
        settings: crate::settings::Settings,
    ) -> Self {
        let start_time = std::time::Instant::now();

        let dh = display.handle();

        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&dh);
        let kde_decoration_state = KdeDecorationState::new::<Self>(
            &dh,
            smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration_manager::Mode::Server,
        );
        let kde_decoration_enabled = settings.titlebar.enabled;
        if !kde_decoration_enabled {
            dh.disable_global::<Self>(kde_decoration_state.global());
        }
        let mut toplevel_icon_manager =
            smithay::wayland::xdg_toplevel_icon::XdgToplevelIconManager::new::<Self>(&dh);
        toplevel_icon_manager.add_icon_size(64);
        toplevel_icon_manager.add_icon_size(256);
        let xwayland_shell_state =
            smithay::wayland::xwayland_shell::XWaylandShellState::new::<Self>(&dh);
        let xwayland_keyboard_grab_state =
            smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabState::new::<Self>(&dh);
        let shm_state = ShmState::new::<Self>(
            &dh,
            vec![
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Argb8888,
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Xrgb8888,
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Abgr8888,
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Xbgr8888,
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Rgb888,
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Bgr888,
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Xbgr2101010,
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Abgr2101010,
            ],
        );
        let popups = PopupManager::default();

        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);

        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&dh);
        let session_lock_state = SessionLockManagerState::new::<Self, _>(&dh, |_| true);
        let fractional_scale_state = FractionalScaleManagerState::new::<Self>(&dh);
        let viewporter_state = ViewporterState::new::<Self>(&dh);
        let single_pixel_state = SinglePixelBufferState::new::<Self>(&dh);
        let alpha_modifier_state = AlphaModifierState::new::<Self>(&dh);
        let presentation_state = PresentationState::new::<Self>(&dh, libc::CLOCK_MONOTONIC as u32);
        let cursor_shape_state = CursorShapeManagerState::new::<Self>(&dh);
        let pointer_constraints_state = PointerConstraintsState::new::<Self>(&dh);
        let relative_pointer_state = RelativePointerManagerState::new::<Self>(&dh);
        let pointer_gestures_state = PointerGesturesState::new::<Self>(&dh);
        let shortcuts_inhibit_state = KeyboardShortcutsInhibitState::new::<Self>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&dh);
        let ext_data_control_state =
            ExtDataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |_| true);
        let wlr_data_control_state =
            WlrDataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |_| true);
        let idle_notifier_state = IdleNotifierState::new(&dh, event_loop.handle());
        let idle_inhibit_state = IdleInhibitManagerState::new::<Self>(&dh);
        let activation_state = XdgActivationState::new::<Self>(&dh);
        let foreign_toplevel_state = ForeignToplevelListState::new::<Self>(&dh);
        let dmabuf_state = DmabufState::new();
        let text_input_state = TextInputManagerState::new::<Self>(&dh);
        let input_method_state = InputMethodManagerState::new::<Self, _>(&dh, |_| true);
        let security_context_state = SecurityContextState::new::<Self, _>(&dh, |_| true);
        let image_capture_source_state =
            smithay::wayland::image_capture_source::ImageCaptureSourceState::new();
        let output_capture_source_state =
            smithay::wayland::image_capture_source::OutputCaptureSourceState::new::<Self>(&dh);
        let toplevel_capture_source_state =
            smithay::wayland::image_capture_source::ToplevelCaptureSourceState::new::<Self>(&dh);

        let image_copy_capture_state =
            if std::env::var_os("KIT_NO_EXT_CAPTURE").is_some() {
                smithay::wayland::image_copy_capture::ImageCopyCaptureState::new_with_filter::<
                    Self,
                    _,
                >(&dh, |_| false)
            } else {
                smithay::wayland::image_copy_capture::ImageCopyCaptureState::new::<Self>(&dh)
            };
        let screencopy_state = crate::handlers::screencopy::ScreencopyState::new::<Self>(&dh);
        let focus_grab_state = crate::handlers::hyprland::FocusGrabManagerState::new::<Self>(&dh);
        let export_manager_state = crate::handlers::hyprland::ExportManagerState::new::<Self>(&dh);
        let window_export_manager_state =
            crate::handlers::window_export::WindowExportManagerState::new::<Self>(&dh);
        let wlr_foreign_state = crate::handlers::hyprland::WlrForeignState::new::<Self>(&dh);
        let ext_workspace_state =
            crate::handlers::ext_workspace::ExtWorkspaceState::new::<Self>(&dh);

        let mut seat_state = SeatState::new();
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "sdl3");

        let xkb = xkb_config(&settings.input);
        seat.add_keyboard(xkb, 200, 25).unwrap();

        seat.add_pointer();

        let space = Space::default();

        let socket_name = Self::init_wayland_listener(display, event_loop, socket_name);
        let ipc = Self::init_ipc(event_loop);

        let loop_signal = event_loop.get_signal();
        let applied_xkb = (
            settings.input.xkb_layout.clone(),
            settings.input.xkb_variant.clone(),
            settings.input.xkb_options.clone(),
        );

        let user_binds_path = crate::keybinds_sync::user_keybinds_path();
        let (init_press, init_release) = crate::keybinds_sync::merge_user_keybinds(
            &settings.bindings,
            &settings.bindrs,
            user_binds_path.as_deref(),
        );
        let display_tag = socket_name.to_string_lossy().into_owned();
        let control_channel = atomical::ControlChannel::create_fresh_for_display(&display_tag)
            .or_else(|| atomical::ControlChannel::open_or_create_for_display(&display_tag));
        let keybinds_last_rev = control_channel
            .as_ref()
            .map_or(0, |c| c.keybinds_version());

        Self {
            start_time,
            display_handle: dh,

            space,
            loop_signal,
            socket_name,

            compositor_state,
            xdg_shell_state,
            xdg_decoration_state,
            kde_decoration_state,
            kde_decoration_enabled,
            toplevel_icon_manager,
            protocol_icons: std::collections::HashMap::new(),
            icon_cache: std::collections::HashMap::new(),
            icons_loading: std::collections::HashSet::new(),
            icon_loads: Self::init_icon_loads(event_loop),
            xwayland_shell_state,
            xwayland_keyboard_grab_state,
            xwm: None,
            loop_handle: Some(event_loop.handle()),
            xdisplay: None,
            xauthority: None,
            owns_session: false,
            lazy_xwayland: true,
            embedded_shell: true,
            lazy_x11_lock: None,
            lazy_x11_socket: None,
            shared_vk_ctx: None,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            dnd_icon: None,
            layer_shell_state,
            popups,
            fractional_scale_state,
            viewporter_state,
            single_pixel_state,
            alpha_modifier_state,
            presentation_state,
            cursor_shape_state,
            pointer_constraints_state,
            relative_pointer_state,
            pointer_gestures_state,
            shortcuts_inhibit_state,
            primary_selection_state,
            ext_data_control_state,
            wlr_data_control_state,
            idle_notifier_state,
            idle_inhibit_state,
            idle_inhibited_surfaces: Vec::new(),
            shortcuts_inhibitors: Vec::new(),
            activation_state,
            foreign_toplevel_state,
            dmabuf_state,
            dmabuf_global_created: false,
            pending_dmabuf_imports: Vec::new(),
            text_input_state,
            input_method_state,
            im_popups: Vec::new(),
            security_context_state,
            presentation_seq: 0,
            image_capture_source_state,
            output_capture_source_state,
            toplevel_capture_source_state,
            image_copy_capture_state,
            capture_sessions: Vec::new(),
            capture_dmabuf: None,
            pending_captures: Vec::new(),
            pending_shm: None,
            capture_scratch: Vec::new(),
            dim_overlay_buffer: None,
            last_present_at: std::time::Instant::now(),
            last_capture_readback_at: None,
            present_interval: std::time::Duration::from_millis(8),
            screencopy_state,
            pending_wlr_captures: Vec::new(),
            seat,
            views: Vec::new(),
            focused: None,
            pointer_location: Point::from((0.0, 0.0)),
            pointer_locked: false,
            locked_pointer_surface: None,
            locked_pointer_probe: None,
            cursor_before_lock: None,
            cursor_status: CursorImageStatus::default_named(),
            default_cursor: None,
            cursor_theme: None,
            cursor_theme_key: (String::new(), 0),
            cursor_textures: std::collections::HashMap::new(),
            client_cursor: None,
            pointer_focus_surface: None,
            cursor_position_hint: None,
            needs_redraw: true,
            backdrop_version: 0,
            xray_epoch_bg: 0,
            xray_epoch_full: 0,
            xray_bg_fading: false,
            xray_blur_bg: None,
            xray_blur_full: None,
            xray_refreshed_at: None,
            backdrop_cache: std::collections::HashMap::new(),
            backdrop_retry_at: None,
            layer_backdrop_version: 0,
            layer_seen_at: std::collections::HashMap::new(),
            decoration_requested: std::collections::HashMap::new(),
            layer_blur_cache: std::collections::HashMap::new(),
            layer_mask_cache: std::collections::HashMap::new(),
            layer_scene_hash: 0,
            edge_resize_active: false,
            redraw_ping: None,
            zdebug_draw_sigs: std::collections::HashMap::new(),
            seen_window_geometry: std::collections::HashMap::new(),
            drm_session: None,
            quit_requested: false,
            saved_sizes: load_saved_sizes(),
            sizes_dirty: false,
            last_sizes_write: None,
            geometry_settle_until: None,
            geometry_settle_spent: false,
            geometry_configure_guard: std::collections::HashMap::new(),
            geometry_configure_history: std::collections::HashMap::new(),
            x11_or_above: std::collections::HashMap::new(),
            x11_or_workspaces: std::collections::HashMap::new(),
            hovered_window: None,
            keymap: crate::bindings::Keymap::from_bindings(&init_press),
            titlebar_style: settings.titlebar.clone(),
            titlebar_revision: 0,
            settings_fp: 0,
            config_path: None,
            config_mtime: None,
            last_config_poll: std::time::Instant::now(),
            autostart_ran: false,
            autostart_pending_since: None,
            workspace_transition: None,
            workspaces: crate::workspaces::WorkspaceManager::with_numbered_count(
                settings.appearance.workspace_count,
                None,
            ),
            anim: crate::anim_tree::AnimationManager::new(),
            config_error: None,
            pending_workspace_switch: None,
            pending_minimize: None,
            workspace_fade: None,
            fade_capture_available: false,
            pending_maximize: None,
            maximize_capture_available: false,
            hdr_active: false,
            last_layer_frame_sent: std::sync::Mutex::new(std::time::Instant::now()),
            shell_wake: std::cell::Cell::new(false),
            python_config: None,
            titlebar_drag: None,
            tile_drag: None,
            titlebar_last_click: None,
            genie_enabled: false,
            genie_targets: Vec::new(),
            genie: None,
            genie_minimized: Vec::new(),
            closing_snapshots: Vec::new(),
            anr_ping_pending: std::collections::HashMap::new(),
            anr_snooze_until: std::collections::HashMap::new(),
            anr_last_check: std::time::Instant::now(),
            anr_active: None,
            anr_seq: 0,
            settings,
            ipc,
            session_lock_state,
            lock_surfaces: Vec::new(),
            session_locked: false,
            lock_started: std::time::Instant::now(),
            fallback_lock: None,
            lock_auth: None,
            pending_lock: None,
            next_client_id: 1,
            previous_focused: None,
            key_mode: "default".to_string(),
            kb_layout_index: 0,
            applied_xkb,
            atomical: atomical::SharedStateWriter::create_for_display(&display_tag)
                .ok()
                .map(|w| std::sync::Arc::new(std::sync::Mutex::new(w))),
            control_channel,
            keybinds_last_rev,
            effective_bindrs: init_release,
            workers: atomical::WorkerPool::new(atomical::WorkerPoolConfig {
                name: "kit-worker".to_owned(),
                threads: 2,
                max_queue: 64,
            }),
            caps_lock: false,
            next_group_id: 1,
            kb_grab: None,
            keys_down: std::collections::HashSet::new(),
            kb_modifiers: (false, false, false, false),
            super_tap: None,
            motion_pure_cursor: false,
            next_z_order: 0,
            gesture: None,
            pinch_scale: 1.0,
            pinch_fingers: 0,
            last_ipc_publish: std::time::Instant::now(),
            group_bar_visible: true,
            overview: None,
            switcher: None,
            focus_grab_state,
            focus_grabs: Vec::new(),
            export_manager_state,
            pending_exports: Vec::new(),
            window_export_manager_state,
            pending_window_exports: Vec::new(),
            export_cache: Vec::new(),
            wlr_foreign_state,
            ext_workspace_state,
            output_management_state: Default::default(),
        }
    }

    fn init_icon_loads(
        event_loop: &EventLoop<Self>,
    ) -> Option<calloop::channel::Sender<crate::appicon::LoadedIcon>> {
        let (sender, source) = calloop::channel::channel();
        event_loop
            .handle()
            .insert_source(source, |event, _, state| {
                if let calloop::channel::Event::Msg(loaded) = event {
                    state.icon_loaded(loaded);
                }
            })
            .inspect_err(|err| tracing::warn!(?err, "failed to register the icon channel"))
            .ok()?;
        Some(sender)
    }

    fn icon_loaded(&mut self, loaded: crate::appicon::LoadedIcon) {
        self.icons_loading.remove(&loaded.app_id);
        // Looked up again if the icon theme changed in the meantime.
        if loaded.themes == self.settings.appearance.icon_theme_priority {
            self.icon_cache.insert(loaded.app_id, loaded.icon);
        }
        self.mark_dirty();
    }

    fn init_ipc(event_loop: &mut EventLoop<Self>) -> Option<kit_ipc::Server> {
        let path = kit_ipc::socket_path()?;
        let (sender, source) = calloop::channel::channel::<kit_ipc::Message>();
        if let Err(err) = event_loop
            .handle()
            .insert_source(source, |event, _, state| {
                if let calloop::channel::Event::Msg(message) = event {
                    let response = state.handle_ipc_request(message.request);
                    let _ = message.reply.send(response);
                }
            })
        {
            tracing::warn!(?err, "failed to register IPC channel");
            return None;
        }

        match kit_ipc::Server::start(path, sender) {
            Ok(server) => Some(server),
            Err(err) => {
                tracing::warn!(?err, "failed to start IPC socket");
                None
            }
        }
    }

    #[must_use]
    pub fn ipc_path(&self) -> Option<&std::path::Path> {
        self.ipc.as_ref().map(kit_ipc::Server::path)
    }

    pub fn handle_ipc_request(&mut self, request: Request) -> String {
        let response = match request {
            Request::Get { sub, args } => self.ipc_get(&sub, &args),
            Request::Dispatch { action, args, .. } => {
                self.dispatch_binding(&action, &args);
                json!({ "success": true })
            }
            Request::Watch { .. } => json!({ "error": "watch is not implemented yet" }),
            Request::Genie { raw } => self.handle_genie(&raw),
            Request::Input { raw } => self.handle_input_request(&raw),
            Request::Config { raw } => {
                match serde_json::from_str::<crate::settings::Settings>(&raw) {
                    Ok(settings) => {
                        self.apply_settings(settings);
                        json!({ "success": true })
                    }
                    Err(err) => {
                        let message = format!("invalid configuration: {err}");
                        self.set_config_error(message.clone());
                        json!({ "error": message })
                    }
                }
            }
            Request::ConfigError { raw } => {
                let message = serde_json::from_str::<serde_json::Value>(&raw)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("message")
                            .and_then(|message| message.as_str())
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| raw.trim_matches('"').to_string());
                self.set_config_error(message);
                json!({ "success": true })
            }
        };
        serde_json::to_string(&response)
            .unwrap_or_else(|_| r#"{"error":"failed to serialize response"}"#.to_string())
    }

    fn keyboard_layouts(&self) -> Vec<&str> {
        let layouts = keyboard_layout_names(&self.settings.input.xkb_layout);
        if layouts.is_empty() {
            vec!["us"]
        } else {
            layouts
        }
    }

    fn ipc_get(&self, sub: &str, args: &[String]) -> JsonValue {
        match sub {
            "version" => json!({ "version": format!("kit {}", env!("CARGO_PKG_VERSION")) }),
            "all-monitors" => json!({
                "monitors": self.views.iter().map(|view| monitor_json(view, self.focused.as_ref())).collect::<Vec<_>>()
            }),
            "monitor" => {
                let name = args.first().map(String::as_str).unwrap_or_default();
                self.views
                    .iter()
                    .find(|view| view.output.name() == name)
                    .map_or_else(
                        || json!({ "error": "monitor not found" }),
                        |view| monitor_json(view, self.focused.as_ref()),
                    )
            }
            "all-clients" => json!({
                "clients": self.client_values()
            }),
            "focusing-client" => self
                .focused
                .as_ref()
                .and_then(|focused| self.client_value(focused))
                .map_or_else(|| json!({ "error": "no focused client" }), |client| client),
            "client" => {
                let id = args.first().and_then(|arg| arg.parse::<u64>().ok());
                id.and_then(|id| {
                    self.views
                        .iter()
                        .flat_map(|view| view.clients.iter())
                        .find(|client| client.id == id)
                        .and_then(|client| self.client_value(&client.window))
                })
                .map_or_else(|| json!({ "error": "client not found" }), |client| client)
            }
            "all-tags" => json!({
                "all_tags": self.views.iter().map(|view| json!({
                    "monitor": view.output.name(),
                    "tags": tag_values(view, view.active_tags),
                })).collect::<Vec<_>>(),
                "tags": self.views.iter().flat_map(|view| tag_values(view, view.active_tags)).collect::<Vec<_>>()
            }),
            "tags" => {
                let name = args.first().map(String::as_str);
                let view = name
                    .and_then(|name| self.views.iter().find(|view| view.output.name() == name))
                    .or_else(|| self.views.first());
                view.map_or_else(
                    || json!({ "error": "monitor not found" }),
                    |view| json!({ "monitor": view.output.name(), "tags": tag_values(view, view.active_tags) }),
                )
            }
            "blur" => json!({
                "enabled": self.settings.effects.blur_enabled,
                "passes": self.settings.effects.blur_passes,
                "radius": self.settings.effects.blur_radius,
                "xray": self.settings.effects.blur_xray,
                "downsample": self.settings.effects.blur_downsample,
                "layers": self.settings.effects.blur_layers,
                "layer_xray": self.settings.effects.blur_layer_xray,
                "popups": self.settings.effects.blur_popups,
                "noise": self.settings.effects.blur_noise,
                "noise_mono": self.settings.effects.blur_noise_mono,
            }),
            "pointer" => json!({
                "x": self.pointer_location.x,
                "y": self.pointer_location.y,
                "error": self.config_error.is_some(),
            }),

            "surface-under" => {
                let x: f64 = args.first().and_then(|arg| arg.parse().ok()).unwrap_or(0.0);
                let y: f64 = args.get(1).and_then(|arg| arg.parse().ok()).unwrap_or(0.0);
                match self.surface_under(Point::from((x, y))) {
                    Some((surface, point)) => {
                        let mut layer_info = serde_json::Value::Null;
                        'outer: for output in self.space.outputs() {
                            let map = layer_map_for_output(output);
                            for layer in map.layers() {
                                let owns = layer.wl_surface() == &surface
                                    || PopupManager::popups_for_surface(layer.wl_surface())
                                        .any(|(popup, _)| popup.wl_surface() == &surface);
                                if owns {
                                    let geo = map.layer_geometry(layer);
                                    layer_info = json!({
                                        "namespace": layer.namespace(),
                                        "band": format!("{:?}", layer.layer()),
                                        "geo_loc": geo.map(|g| [g.loc.x, g.loc.y]),
                                        "geo_size": geo.map(|g| [g.size.w, g.size.h]),
                                    });
                                    break 'outer;
                                }
                            }
                        }
                        json!({
                            "x": x,
                            "y": y,
                            "point": [point.x, point.y],
                            "layer_owned": self.is_layer_owned_surface(&surface),
                            "namespace": self.layer_namespace_of(&surface),
                            "layer": layer_info,
                            "window": self.window_for_surface(&surface).map(|window| self.client_value(&window)),
                        })
                    }
                    None => json!({ "x": x, "y": y, "hit": null }),
                }
            }
            "transition" => json!({
                "active": self.views.first().map(|view| view.active_tags),
                "transition": self.workspace_transition.as_ref().map(|transition| json!({
                    "old_tags": transition.old_tags,
                    "new_tags": transition.new_tags,
                    "time": transition.time(),
                    "progress": transition.progress(),
                    "old_offset": transition.old_offset(),
                    "new_offset": transition.new_offset(),
                    "extent": transition.extent,
                    "direction": transition.direction,
                    "fade": transition.fade,
                    "fade_snapshot": transition.fade_snapshot,
                    "old_rects": transition.old_rects.len(),
                    "pending": self.pending_workspace_switch.is_some(),
                })),
            }),
            "layouts" => {
                json!({ "layouts": LAYOUTS.iter().map(|(name, _, _)| *name).collect::<Vec<_>>() })
            }
            "keyboardlayout" => {
                let layouts = self.keyboard_layouts();
                let index = self.kb_layout_index.min(layouts.len().saturating_sub(1));
                let layout = layouts.get(index).copied().unwrap_or("us");
                json!({
                    "layout": layout,
                    "caps_lock": self.caps_lock,
                })
            }
            other => json!({ "error": format!("unknown get command: {other}") }),
        }
    }

    fn handle_genie(&mut self, raw: &str) -> JsonValue {
        if let Some(rest) = raw.strip_prefix("targets ") {
            for entry in rest.split(';') {
                let fields: Vec<&str> = entry.split_whitespace().collect();
                if fields.len() != 5 {
                    continue;
                }
                let Ok(x) = fields[1].parse::<f64>() else {
                    continue;
                };
                let Ok(y) = fields[2].parse::<f64>() else {
                    continue;
                };
                let Ok(w) = fields[3].parse::<f64>() else {
                    continue;
                };
                let Ok(h) = fields[4].parse::<f64>() else {
                    continue;
                };
                let rect = smithay::utils::Rectangle::new(
                    (x.round() as i32, y.round() as i32).into(),
                    (w.round().max(1.0) as i32, h.round().max(1.0) as i32).into(),
                );
                let appid = fields[0].to_owned();
                if let Some(existing) = self
                    .genie_targets
                    .iter_mut()
                    .find(|(id, _)| id.eq_ignore_ascii_case(&appid))
                {
                    existing.1 = rect;
                } else {
                    self.genie_targets.push((appid, rect));
                }
            }
            return json!({ "success": true });
        }
        if let Some(rest) = raw.strip_prefix("restore ") {
            let fields: Vec<&str> = rest.split_whitespace().collect();
            if fields.len() < 1 {
                return json!({ "error": "usage: genie restore <id> [x y w h]" });
            }
            let Ok(id) = fields[0].parse::<u64>() else {
                return json!({ "error": "invalid client id" });
            };
            let Some(window) = self.window_by_id(id) else {
                return json!({ "error": "client not found" });
            };
            let icon = if fields.len() >= 5 {
                let values: Vec<f64> = fields[1..5]
                    .iter()
                    .filter_map(|value| value.parse().ok())
                    .collect();
                (values.len() == 4).then(|| {
                    smithay::utils::Rectangle::new(
                        (values[0].round() as i32, values[1].round() as i32).into(),
                        (
                            values[2].round().max(1.0) as i32,
                            values[3].round().max(1.0) as i32,
                        )
                            .into(),
                    )
                })
            } else {
                None
            };
            crate::genie::restore(self, &window, icon);
            return json!({ "success": true });
        }
        json!({ "error": "usage: genie targets <appid> <x> <y> <w> <h>;... | genie restore <id> [x y w h]" })
    }

    #[must_use]
    pub fn window_by_id(&self, id: u64) -> Option<Window> {
        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.id == id)
            .map(|client| client.window.clone())
    }

    fn client_values(&self) -> Vec<JsonValue> {
        self.views
            .iter()
            .flat_map(|view| {
                view.clients
                    .iter()
                    .filter_map(|client| self.client_value(&client.window))
            })
            .collect()
    }

    fn client_value(&self, window: &Window) -> Option<JsonValue> {
        let view = self
            .views
            .iter()
            .find(|view| view.clients.iter().any(|client| &client.window == window))?;
        let client = view
            .clients
            .iter()
            .find(|client| &client.window == window)?;
        let (title, app_id) = window_title(window);
        let location = client
            .frame
            .as_ref()
            .map(|frame| frame.content.loc)
            .or_else(|| self.space.element_location(window));
        let pid = window_root_surface(window)
            .and_then(|surface| {
                use smithay::reexports::wayland_server::Resource as _;
                surface.client()
            })
            .and_then(|client| client.get_credentials(&self.display_handle).ok())
            .map(|cred| cred.pid);
        let client_tags = if client.special.as_deref() == Some("scratchpad") {
            vec![0]
        } else if client.special.is_some() {
            Vec::new()
        } else {
            tags_array(client.tags, view.tag_count)
        };
        Some(json!({
            "id": client.id,
            "title": (!title.is_empty()).then_some(title),
            "app_id": (!app_id.is_empty()).then_some(app_id.clone()),
            "appid": app_id,
            "pid": pid,
            "monitor": view.output.name(),
            "tags": client_tags,
            "special": client.special.clone().unwrap_or_default(),
            "floating": client.floating,
            "is_floating": client.floating,
            "fullscreen": client.fullscreen,
            "is_fullscreen": client.fullscreen,
            "maximized": client.maximized,
            "is_maximized": client.maximized,
            "minimized": client.minimized,
            "is_minimized": client.minimized,
            "focused": self.focused.as_ref() == Some(window),
            "is_focused": self.focused.as_ref() == Some(window),
            "is_urgent": false,
            "is_group": client.group.is_some(),
            "is_game_mode": client.game_mode_active(),
            "x": location.map(|point| point.x),
            "y": location.map(|point| point.y),
            "width": client.frame.as_ref().map(|frame| frame.content.size.w),
            "height": client.frame.as_ref().map(|frame| frame.content.size.h),
            "window_width": toplevel_geometry(&window).size.w,
            "window_height": toplevel_geometry(&window).size.h,
            "z_order": self.space.elements().position(|w| w == window).map(|i| i as u32),
            "cell": self.client_cell(view, client).map(|cell| {
                [cell.loc.x, cell.loc.y, cell.size.w, cell.size.h]
            }),
        }))
    }

    /// Where a window goes on its own workspace, title bar included, whether or not
    /// that workspace is on screen right now.
    fn client_cell(
        &self,
        view: &crate::view::View,
        client: &crate::view::ClientEntry,
    ) -> Option<Rectangle<i32, Logical>> {
        if client.fullscreen {
            return self.space.output_geometry(&view.output);
        }
        let area = self.layout_area(&view.output)?;
        let rounded = |rect: kit_layout::Rect| {
            Rectangle::new(
                (rect.x.round() as i32, rect.y.round() as i32).into(),
                (rect.w.round() as i32, rect.h.round() as i32).into(),
            )
        };
        if client.maximized || client.fake_fullscreen {
            return Some(rounded(area));
        }
        if client.floating {
            if let Some(frame) = client.frame.as_ref() {
                return Some(frame.bar.map_or(frame.content, |bar| bar.merge(frame.content)));
            }
            let bar = if client.titlebar_visible {
                self.titlebar_style.reserved()
            } else {
                0
            };
            let size = client.float_size?;
            let home = client.home?;
            return Some(Rectangle::new(
                (home.x, home.y - bar).into(),
                (size.w, size.h + bar).into(),
            ));
        }
        let bar = if self.titlebar_style.attached {
            self.titlebar_style.reserved()
        } else {
            0
        };
        let first_tag = client.tags & client.tags.wrapping_neg();
        view.placements_for(area, first_tag, bar)
            .into_iter()
            .find(|placement| placement.id == client.id)
            .map(|placement| rounded(placement.rect))
    }

    fn init_wayland_listener(
        display: Display<Kitwm>,
        event_loop: &mut EventLoop<'static, Self>,
        name: Option<&str>,
    ) -> OsString {
        let listening_socket = match name {
            Some(name) => ListeningSocketSource::with_name(name),
            None => ListeningSocketSource::new_auto(),
        }
        .expect("failed to bind the Wayland socket");

        let socket_name = listening_socket.socket_name().to_os_string();

        let loop_handle = event_loop.handle();

        loop_handle
            .insert_source(listening_socket, move |client_stream, _, state| {

                tracing::info!("wayland client connected");
                state
                    .display_handle
                    .insert_client(client_stream, Arc::new(ClientState::default()))
                    .unwrap();
            })
            .expect("Failed to init the wayland event source.");

        loop_handle
            .insert_source(
                Generic::new(display, Interest::READ, Mode::Level),
                |_, display, state| {

                    unsafe {
                        display.get_mut().dispatch_clients(state).unwrap();

                        let _ = display.get_mut().flush_clients();
                    }
                    Ok(PostAction::Continue)
                },
            )
            .unwrap();

        socket_name
    }

    pub fn output_at(&self, pos: Point<f64, Logical>) -> Option<Output> {
        self.space
            .outputs()
            .find(|output| {
                self.space
                    .output_geometry(output)
                    .is_some_and(|geo| geo.to_f64().contains(pos))
            })
            .cloned()
    }

    pub fn zdebug() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("KIT_ZDEBUG").is_some())
    }

    pub fn dump_layer_map(output_name: &str, map: &smithay::desktop::LayerMap) -> String {
        let mut out = format!("[{} zone={:?}]", output_name, map.non_exclusive_zone());
        for band in [Layer::Background, Layer::Bottom, Layer::Top, Layer::Overlay] {
            out.push_str(&format!(" {:?}:", band));
            for layer in map.layers_on(band) {
                match map.layer_geometry(layer) {
                    Some(geo) => out.push_str(&format!(" {}@{:?}{}x{}", layer.namespace(), geo.loc, geo.size.w, geo.size.h)),
                    None => out.push_str(&format!(" {}@ngeom", layer.namespace())),
                }
            }
        }
        out
    }

    pub fn layer_dump(&self) -> String {
        self.space
            .outputs()
            .map(|output| {
                let map = layer_map_for_output(output);
                Self::dump_layer_map(&output.name(), &map)
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn layer_namespace_of(&self, surface: &WlSurface) -> Option<String> {
        for output in self.space.outputs() {
            let map = layer_map_for_output(output);
            for layer in map.layers() {
                let root = layer.wl_surface();
                if root == surface {
                    return Some(layer.namespace().to_string());
                }
                if PopupManager::popups_for_surface(root)
                    .any(|(popup, _)| popup.wl_surface() == surface)
                {
                    return Some(format!("{}-popup", layer.namespace()));
                }
            }
        }
        None
    }

    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let debug = Self::zdebug();
        let debug_log = |msg: String| {
            if debug {
                tracing::debug!(zorder = %msg, "surface_under");
            }
        };

        if let Some(output) = self.output_at(pos) {
            let output_geo = self.space.output_geometry(&output)?;
            let map = layer_map_for_output(&output);
            let local = pos - output_geo.loc.to_f64();

            {
                let band = Layer::Overlay;
                for layer in map.layers_on(band).rev() {
                    let Some(geo) = map.layer_geometry(layer) else {
                        continue;
                    };
                    if let Some((surface, point)) =
                        layer.surface_under(local - geo.loc.to_f64(), WindowSurfaceType::ALL)
                    {
                        if debug {
                            debug_log(format!(
                                "pos=({:.0},{:.0}) band={band:?} hit={}@{:?}{}x{}",
                                pos.x, pos.y, layer.namespace(), geo.loc, geo.size.w, geo.size.h
                            ));
                        }
                        return Some((surface, (point + geo.loc).to_f64()));
                    }
                }
            }

            if let Some(hit) = self.window_surface_under_pass(pos, true) {
                if debug {
                    debug_log(format!("pos=({:.0},{:.0}) WINDOW-UPPER hit", pos.x, pos.y));
                }
                return Some(hit);
            }

            {
                let band = Layer::Top;
                for layer in map.layers_on(band).rev() {
                    let Some(geo) = map.layer_geometry(layer) else {
                        continue;
                    };
                    if let Some((surface, point)) =
                        layer.surface_under(local - geo.loc.to_f64(), WindowSurfaceType::ALL)
                    {
                        if debug {
                            debug_log(format!(
                                "pos=({:.0},{:.0}) band={band:?} hit={}@{:?}{}x{}",
                                pos.x, pos.y, layer.namespace(), geo.loc, geo.size.w, geo.size.h
                            ));
                        }
                        return Some((surface, (point + geo.loc).to_f64()));
                    }
                }
            }

            if let Some(hit) = self.window_surface_under_pass(pos, false) {
                if debug {
                    debug_log(format!(
                        "pos=({:.0},{:.0}) WINDOW hit",
                        pos.x, pos.y
                    ));
                }
                return Some(hit);
            }

            if let Some((window, _outer)) = self.window_at(pos)
                && let Some(root) = window_root_surface(&window)
            {
                if debug {
                    debug_log(format!(
                        "pos=({:.0},{:.0}) WINDOW-BAR hit",
                        pos.x, pos.y
                    ));
                }
                let loc = self.space.element_location(&window).unwrap_or_default();
                return Some((root, pos - loc.to_f64()));
            }
            for band in [Layer::Bottom, Layer::Background] {
                for layer in map.layers_on(band).rev() {
                    let Some(geo) = map.layer_geometry(layer) else {
                        continue;
                    };
                    if let Some((surface, point)) =
                        layer.surface_under(local - geo.loc.to_f64(), WindowSurfaceType::ALL)
                    {
                        if debug {
                            debug_log(format!(
                                "pos=({:.0},{:.0}) band={band:?} hit={}@{:?}{}x{}",
                                pos.x, pos.y, layer.namespace(), geo.loc, geo.size.w, geo.size.h
                            ));
                        }
                        return Some((surface, (point + geo.loc).to_f64()));
                    }
                }
            }
            if debug {

                debug_log(format!(
                    "pos=({:.0},{:.0}) -> NONE layers={}",
                    pos.x, pos.y,
                    Self::dump_layer_map(&output.name(), &map)
                ));
            }
            return None;
        }

        self.window_surface_under(pos)
    }

    pub fn window_at(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(Window, smithay::utils::Rectangle<i32, Logical>)> {
        for window in self.space.elements().rev() {
            let found = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter().map(move |client| (view, client)))
                .find(|(_, client)| &client.window == window);
            let Some((view, client)) = found else {
                continue;
            };
            if client.minimized
                || client.noinput
                || client.closing_since.is_some()
                || !client.visible(view.active_tags)
            {
                continue;
            }
            let Some(frame) = &client.frame else {
                continue;
            };
            let outer = frame.outer();
            let inside = f64::from(outer.loc.x) <= pos.x
                && pos.x < f64::from(outer.loc.x + outer.size.w)
                && f64::from(outer.loc.y) <= pos.y
                && pos.y < f64::from(outer.loc.y + outer.size.h);
            if inside {
                return Some((window.clone(), outer));
            }
        }
        None
    }

    fn window_surface_under_pass(
        &self,
        pos: Point<f64, Logical>,
        upper: bool,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        for window in self.space.elements().rev() {
            let is_or = window
                .x11_surface()
                .is_some_and(|surface| surface.is_override_redirect());
            let mut managed = None;
            let mut output_scale = 1.0;
            for view in &self.views {
                if let Some(client) = view.clients.iter().find(|client| &client.window == window) {
                    managed = Some(client);
                    output_scale = view.output.current_scale().fractional_scale();
                    break;
                }
            }
            if upper {
                if is_or {
                    if !self.or_window_visible(window) {
                        continue;
                    }
                } else {
                    let Some(client) = managed else {
                        continue;
                    };
                    if client.minimized || !client.fullscreen {
                        continue;
                    }
                }
            } else {
                if is_or {
                    continue;
                }
                let Some(client) = managed else {
                    continue;
                };
                if client.minimized || client.fullscreen {
                    continue;
                }
            }
            let blocked = managed
                .is_some_and(|client| client.noinput || client.closing_since.is_some());
            if blocked {
                continue;
            }
            let Some(location) = self.space.element_location(window) else {
                continue;
            };
            let element_point = pos - location.to_f64();

            let stretched = managed
                .and_then(|client| client.frame.as_ref().map(|frame| (client, frame)))
                .and_then(|(client, frame)| {
                    crate::window_frame::stretched_pointer_position(
                        frame.content,
                        window.geometry(),
                        client.resize_active,
                        output_scale,
                        pos,
                    )
                });

            if let Some((s, p)) = window.surface_under(
                element_point,
                WindowSurfaceType::POPUP | WindowSurfaceType::SUBSURFACE,
            ) {
                return Some((s, (p + location).to_f64()));
            }
            let toplevel_point = stretched.unwrap_or(element_point);
            if let Some((s, p)) = window.surface_under(
                toplevel_point,
                WindowSurfaceType::TOPLEVEL | WindowSurfaceType::SUBSURFACE,
            ) {
                let origin = match stretched {
                    Some(q) => pos - q + p.to_f64(),
                    None => (p + location).to_f64(),
                };
                return Some((s, origin));
            }
        }
        None
    }

    fn window_surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.window_surface_under_pass(pos, true)
            .or_else(|| self.window_surface_under_pass(pos, false))
    }

    #[must_use]
    /// Whether a layer is waiting for a frame callback we would send now.
    pub fn layer_callbacks_pending(&self) -> bool {
        self.space.outputs().any(|output| {
            let map = layer_map_for_output(output);
            map.layers().any(|layer| {
                if layer.namespace() == WAKE_NAMESPACE && !self.shell_wake.get() {
                    return false;
                }
                smithay::wayland::compositor::with_states(layer.wl_surface(), |states| {
                    !states
                        .cached_state
                        .get::<smithay::wayland::compositor::SurfaceAttributes>()
                        .current()
                        .frame_callbacks
                        .is_empty()
                })
            })
        })
    }

    /// How long until the next layer frame callback is due, if any layer waits for one.
    pub fn layer_frame_wait(&self) -> Option<std::time::Duration> {
        self.layer_callbacks_pending().then(|| {
            let elapsed = self.last_layer_frame_sent.lock().unwrap().elapsed();
            self.layer_frame_interval().saturating_sub(elapsed)
        })
    }

    /// Let the shell know that the shared state changed, so it does not have to poll for it.
    pub fn wake_shell(&self) {
        self.shell_wake.set(true);
    }

    /// The shell's pacing surfaces never draw, so their commits change nothing on screen.
    pub fn is_pacing_surface(&self, surface: &WlSurface) -> bool {
        self.space.outputs().any(|output| {
            layer_map_for_output(output).layers().any(|layer| {
                layer.wl_surface() == surface
                    && matches!(layer.namespace(), PACER_NAMESPACE | WAKE_NAMESPACE)
            })
        })
    }

    fn layer_frame_interval(&self) -> std::time::Duration {
        self.space
            .outputs()
            .next()
            .and_then(|output| output.current_mode())
            .map(|mode| mode.refresh)
            .filter(|&refresh| refresh > 0)
            .map(|refresh| {
                std::time::Duration::from_micros(
                    (1_000_000_000u64 / refresh as u64).clamp(1_000, 100_000),
                )
            })
            .unwrap_or(std::time::Duration::from_millis(16))
    }

    /// Send layer frame callbacks. `presented` means a frame was just put on screen: the
    /// display already sets the pace then, and a second limit here would drop callbacks at
    /// random, because consecutive refreshes are often a hair less than one interval apart.
    pub fn send_layer_frames_paced(&self, presented: bool) -> bool {
        self.send_layer_frames_paced_covered(presented, false)
    }

    pub fn send_layer_frames_paced_covered(&self, presented: bool, fullscreen_cover: bool) -> bool {
        if !presented {
            let last = self.last_layer_frame_sent.lock().unwrap();
            if last.elapsed() < self.layer_frame_interval().mul_f32(0.9) {
                return false;
            }
        }
        let pending = self.send_layer_frames_reason_filtered("paced", fullscreen_cover);
        if pending > 0 {
            *self.last_layer_frame_sent.lock().unwrap() = std::time::Instant::now();
        }
        pending > 0
    }

    pub fn send_layer_frames(&self) {
        self.send_layer_frames_reason("unspecified");
    }

    pub fn send_layer_frames_reason(&self, reason: &'static str) -> usize {
        self.send_layer_frames_reason_filtered(reason, false)
    }

    fn send_layer_frames_reason_filtered(
        &self,
        reason: &'static str,
        fullscreen_cover: bool,
    ) -> usize {
        let time = self.start_time.elapsed();
        let mut surfaces = 0u32;
        let mut pending_callbacks = 0usize;
        for output in self.space.outputs() {
            let map = layer_map_for_output(output);
            for band in [Layer::Background, Layer::Bottom, Layer::Top, Layer::Overlay] {
                for layer in map.layers_on(band) {
                    let pacing = matches!(layer.namespace(), PACER_NAMESPACE | WAKE_NAMESPACE);
                    if fullscreen_cover && band != Layer::Overlay && !pacing {
                        continue;
                    }
                    if layer.namespace() == WAKE_NAMESPACE && !self.shell_wake.get() {
                        continue;
                    }
                    surfaces += 1;

                    pending_callbacks += smithay::wayland::compositor::with_states(
                        layer.wl_surface(),
                        |states| {
                            states
                                .cached_state
                                .get::<smithay::wayland::compositor::SurfaceAttributes>()
                                .current()
                                .frame_callbacks
                                .len()
                        },
                    );
                    if pacing {
                        // `send_frame` passes over surfaces without a buffer.
                        smithay::wayland::compositor::with_states(layer.wl_surface(), |states| {
                            for callback in states
                                .cached_state
                                .get::<smithay::wayland::compositor::SurfaceAttributes>()
                                .current()
                                .frame_callbacks
                                .drain(..)
                            {
                                callback.done(time.as_millis() as u32);
                            }
                        });
                        continue;
                    }
                    layer.send_frame(output, time, Some(std::time::Duration::ZERO), |_, _| {
                        Some(output.clone())
                    });
                }
            }
        }
        if Self::zdebug() && pending_callbacks > 0 {
            tracing::debug!(reason, surfaces, pending_callbacks, "send_layer_frames");
        }
        self.shell_wake.set(false);
        pending_callbacks
    }

    pub fn refresh_fractional_scale(&self, surface: &WlSurface) {
        let scale = self
            .space
            .outputs()
            .next()
            .map_or(1.0, |output| output.current_scale().fractional_scale());
        with_states(surface, |states| {
            smithay::wayland::fractional_scale::with_fractional_scale(states, |fs| {
                fs.set_preferred_scale(scale);
            });
        });
    }

    pub fn refresh_output_scale(&self) -> bool {

        let mut changed = false;
        for output in self.space.outputs() {

            let scale = match self.settings.appearance.scale {
                Some(requested) if requested.is_finite() && requested > 0.0 => {
                    let clean = output.current_mode().map_or(requested, |mode| {
                        f64::from(crate::output_ext::sanitize_scale(
                            (mode.size.w.max(0) as u32, mode.size.h.max(0) as u32),
                            requested as f32,
                        ))
                    });
                    smithay::output::Scale::Fractional(clean)
                }
                _ => smithay::output::Scale::Integer(1),
            };
            if (output.current_scale().fractional_scale() - scale.fractional_scale()).abs()
                > 0.000001
            {
                output.change_current_state(None, None, Some(scale), None);
                changed = true;
            }
        }
        if !changed {
            return false;
        }
        let mut surfaces: Vec<_> = self
            .space
            .elements()
            .filter_map(window_root_surface)
            .collect();
        for output in self.space.outputs() {
            let mut map = layer_map_for_output(output);
            map.arrange();
            for layer in map.layers() {
                surfaces.push(layer.wl_surface().clone());
            }
        }
        use smithay::reexports::wayland_server::Resource as _;
        let mut seen = std::collections::HashSet::new();
        for root in surfaces {
            let mut stack = vec![root];
            while let Some(surface) = stack.pop() {
                if !seen.insert(surface.id()) {
                    continue;
                }
                self.refresh_fractional_scale(&surface);
                smithay::wayland::compositor::with_surface_tree_downward(
                    &surface,
                    (),
                    |_, _, _| smithay::wayland::compositor::TraversalAction::DoChildren(()),
                    |child, _, _| {
                        if !seen.contains(&child.id()) {
                            stack.push(child.clone());
                        }
                    },
                    |_, _, _| true,
                );
                for (popup, _) in PopupManager::popups_for_surface(&surface) {
                    let ps = popup.wl_surface().clone();
                    if !seen.contains(&ps.id()) {
                        stack.push(ps);
                    }
                }
            }
        }
        true
    }

    pub fn notify_idle_activity(&mut self) {
        self.idle_notifier_state.notify_activity(&self.seat);
        if let Some(atomical) = &self.atomical {
            if let Ok(mut writer) = atomical.lock() {
                let now_ns = atomical::monotonic_now_ns();
                let (px, py) = self
                    .seat
                    .get_pointer()
                    .map(|p| {
                        let loc = p.current_location();
                        (loc.x as f32, loc.y as f32)
                    })
                    .unwrap_or((0.0, 0.0));
                let inhibitors = self.idle_inhibited_surfaces.len() as u32;
                let locked = u8::from(self.session_locked);
                writer.update(|s| {
                    s.activity_ns = now_ns;
                    s.activity_rev = s.activity_rev.wrapping_add(1);
                    if s.pointer_x != px || s.pointer_y != py {
                        s.pointer_x = px;
                        s.pointer_y = py;
                        s.pointer_rev = s.pointer_rev.wrapping_add(1);
                    }
                    s.inhibitor_count = inhibitors;
                    s.locked = locked;
                });
            }
        }
    }

    #[must_use]
    pub fn shortcuts_inhibited(&self) -> bool {
        if self.shortcuts_inhibitors.is_empty() {
            return false;
        }
        let focus_surface = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        let root = self.focused.as_ref().and_then(window_root_surface);
        self.shortcuts_inhibitors.iter().any(|inhibitor| {
            inhibitor.is_active()
                && (focus_surface.as_ref() == Some(inhibitor.wl_surface())
                    || root.as_ref() == Some(inhibitor.wl_surface()))
        })
    }

    pub fn ensure_dmabuf_global(&mut self, renderer: &mut glint::vulkan::NativeRenderer) {
        use smithay::backend::renderer::ImportDma as _;
        if self.dmabuf_global_created {
            return;
        }

        let formats: Vec<_> = renderer.dmabuf_formats().into_iter().collect();

        let render_node_dev = renderer
            .render_node_dev_id()
            .map(|dev| dev as u64)
            .or_else(|| {
                use std::os::unix::fs::MetadataExt as _;
                let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri")
                    .ok()?
                    .filter_map(|entry| entry.ok())
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
                    .collect();
                nodes.sort_by_key(|entry| entry.file_name());
                nodes.first()?.metadata().ok().map(|meta| meta.rdev())
            });
        let mut created = false;
        if let Some(dev) = render_node_dev {
            if let Ok(feedback) =
                smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(dev, formats.clone()).build()
            {
                self.dmabuf_state
                    .create_global_with_default_feedback::<Self>(&self.display_handle, &feedback);
                created = true;
            }
        }
        if !created {
            self.dmabuf_state
                .create_global::<Self>(&self.display_handle, formats.clone());
        }
        self.dmabuf_global_created = true;

        let capture_dmabuf_opt_in = std::env::var_os("KIT_CAPTURE_DMABUF").is_some();
        self.capture_dmabuf = if !capture_dmabuf_opt_in {
            None
        } else {
        render_node_dev.and_then(|dev| {
            let node = smithay::backend::drm::DrmNode::from_dev_id(dev).ok()?;
            let mut grouped: Vec<(
                smithay::backend::allocator::Fourcc,
                Vec<smithay::backend::allocator::Modifier>,
            )> = Vec::new();
            for format in &formats {
                if !matches!(
                    format.code,
                    smithay::backend::allocator::Fourcc::Argb8888
                        | smithay::backend::allocator::Fourcc::Abgr8888
                ) {
                    continue;
                }
                let idx = match grouped.iter().position(|(code, _)| *code == format.code) {
                    Some(idx) => idx,
                    None => {
                        grouped.push((format.code, Vec::new()));
                        grouped.len() - 1
                    }
                };

                if format.modifier != smithay::backend::allocator::Modifier::Linear {
                    continue;
                }
                let entry = &mut grouped[idx];
                if !entry.1.contains(&format.modifier) {
                    entry.1.push(format.modifier);
                }
            }
            (!grouped.is_empty()).then_some(
                smithay::wayland::image_copy_capture::DmabufConstraints {
                    node,
                    formats: grouped,
                },
            )
        })
        };

        if self.capture_dmabuf.is_some() {
            let sessions: Vec<_> = self
                .capture_sessions
                .iter()
                .map(|session| session.as_ref().clone())
                .collect();
            for session in sessions {
                if let Some(output) =
                    crate::handlers::screencopy::output_for_source(self, &session.source())
                {
                    if let Some(constraints) = crate::handlers::screencopy::constraints_for(
                        &output,
                        self.capture_dmabuf.as_ref(),
                    ) {
                        session.update_constraints(constraints);
                    }
                }
            }
        }
    }

    pub fn poll_dmabuf_imports(&mut self, renderer: &mut glint::vulkan::NativeRenderer) {
        use smithay::backend::renderer::ImportDma as _;
        if self.pending_dmabuf_imports.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_dmabuf_imports);
        for (dmabuf, notifier) in pending {
            match renderer.import_dmabuf(&dmabuf, None) {
                Ok(_) => {
                    let _ = notifier.successful::<Self>();
                }
                Err(err) => {
                    tracing::warn!(?err, "dmabuf import failed");
                    notifier.failed();
                }
            }
        }
    }

    pub fn present_feedback(&mut self, output: &Output) {
        use smithay::wayland::presentation::{PresentationFeedbackCachedState, Refresh};
        self.presentation_seq += 1;
        let seq = self.presentation_seq;
        let time = self.start_time.elapsed();
        for window in self.space.elements() {
            let Some(surface) = window_root_surface(window) else {
                continue;
            };
            let callbacks = with_states(&surface, |states| {
                let mut cached = states.cached_state.get::<PresentationFeedbackCachedState>();
                std::mem::take(&mut cached.current().callbacks)
            });
            for callback in callbacks {
                callback.presented(
                    output,
                    time,
                    Refresh::Variable(std::time::Duration::ZERO),
                    seq,
                    smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind::empty(),
                );
            }
        }
    }

    pub fn arrange_layers(&mut self) {
        for output in self.space.outputs().cloned().collect::<Vec<_>>() {
            let mut map = layer_map_for_output(&output);
            map.arrange();
        }
    }

    pub fn bump_backdrop_version(&mut self) {
        self.backdrop_version = self.backdrop_version.wrapping_add(1);
        self.layer_backdrop_version = self.layer_backdrop_version.wrapping_add(1);
    }

    fn layer_band_rank(layer: Layer) -> i32 {
        match layer {
            Layer::Background => 0,
            Layer::Bottom => 1,
            Layer::Top => 3,
            Layer::Overlay => 4,
        }
    }

    pub fn note_backdrop_commit(&mut self, surface: &WlSurface) {
        use smithay::reexports::wayland_server::Resource as _;

        let root = Self::surface_root_surface(surface);

        let mut layer_owned: Option<bool> = None;
        let mut layer_geo: Option<Rectangle<i32, smithay::utils::Logical>> = None;

        let mut commit_rank: i32 = 2;

        let mut commit_layer_root: Option<ObjectId> = None;

        let mut commit_output_name: Option<String> = None;
        let mut commit_band_index: Option<usize> = None;
        for output in self.space.outputs() {
            let map = layer_map_for_output(output);
            for layer in map.layers() {
                let layer_root = layer.wl_surface();
                let owned = layer_root == surface
                    || layer_root == &root
                    || PopupManager::popups_for_surface(layer_root)
                        .any(|(popup, _)| popup.wl_surface() == surface || popup.wl_surface() == &root);
                if owned {
                    layer_owned = Some(matches!(
                        layer.layer(),
                        Layer::Background | Layer::Bottom
                    ));
                    commit_rank = Self::layer_band_rank(layer.layer());
                    commit_layer_root = Some(layer_root.id());
                    commit_output_name = Some(output.name().to_string());
                    commit_band_index = map
                        .layers_on(layer.layer())
                        .position(|candidate| candidate.wl_surface().id() == layer_root.id());
                    layer_geo = map.layer_geometry(layer);
                    match layer.layer() {
                        Layer::Background => {
                            self.xray_epoch_bg = self.xray_epoch_bg.wrapping_add(1);
                            self.xray_epoch_full = self.xray_epoch_full.wrapping_add(1);
                        }
                        Layer::Bottom => {
                            self.xray_epoch_full = self.xray_epoch_full.wrapping_add(1);
                        }
                        _ => {}
                    }
                    break;
                }
            }
            if layer_owned.is_some() {
                break;
            }
        }

        let commit_geo = match layer_geo {
            Some(geo) => Some(geo),
            None => self
                .window_for_surface(surface)
                .and_then(|window| self.window_frame(&window).map(|frame| frame.outer())),
        };

        let commit_rects: Option<Vec<Rectangle<i32, Logical>>> = {
            let origin = if commit_layer_root == Some(surface.id()) {
                layer_geo.map(|geo| geo.loc)
            } else if layer_owned.is_none() && root == *surface {
                self.window_for_surface(surface)
                    .and_then(|window| self.window_frame(&window).map(|frame| frame.content.loc))
            } else {
                None
            };
            origin.and_then(|origin| {
                let mut rects = Vec::new();
                let mut usable = false;
                with_states(surface, |states| {
                    let mut cached = states
                        .cached_state
                        .get::<smithay::wayland::compositor::SurfaceAttributes>();
                    let attrs = cached.current();
                    usable = attrs.buffer_scale == 1
                        && attrs.buffer_transform
                            == smithay::reexports::wayland_server::protocol::wl_output::Transform::Normal
                        && attrs.buffer_delta.is_none_or(|delta| delta.x == 0 && delta.y == 0);
                    for damage in &attrs.damage {
                        let (x, y, w, h) = match damage {
                            smithay::wayland::compositor::Damage::Surface(rect) => {
                                (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
                            }
                            smithay::wayland::compositor::Damage::Buffer(rect) => {
                                (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
                            }
                        };

                        let rect: Rectangle<i32, Logical> = Rectangle::from_extremities(
                            Point::from((
                                origin.x.saturating_add(x).saturating_sub(2),
                                origin.y.saturating_add(y).saturating_sub(2),
                            )),
                            Point::from((
                                origin.x.saturating_add(x).saturating_add(w).saturating_add(2),
                                origin.y.saturating_add(y).saturating_add(h).saturating_add(2),
                            )),
                        );
                        let rect = match commit_geo {
                            Some(geo) => match rect.intersection(geo) {
                                Some(rect) => rect,
                                None => continue,
                            },
                            None => rect,
                        };
                        rects.push(rect);
                    }
                });
                usable.then_some(rects).filter(|rects| !rects.is_empty())
            })
        };

        let blur_margin = {
            let mut margin = 0i32;
            for level in 0..i32::from(self.settings.effects.blur_passes.clamp(1, 8)) {
                margin += (self.settings.effects.blur_radius
                    * f64::from(1 << level.min(6))) as i32
                    + 4;
            }
            margin.clamp(0, 64)
        };
        let expand = |rect: Rectangle<i32, Logical>, margin: i32| {
            Rectangle::new(
                (rect.loc.x - margin, rect.loc.y - margin).into(),
                (rect.size.w + 2 * margin, rect.size.h + 2 * margin).into(),
            )
        };

        let glass_inner = |id: ObjectId,
                           geo: Rectangle<i32, Logical>,
                           scale: f64|
         -> Option<Option<Rectangle<i32, Logical>>> {
            let (_, _, _, _, _, bbox, max_alpha) = self.layer_mask_cache.get(&id)?;
            if *max_alpha < 0.02 {
                return Some(None);
            }
            match bbox {
                Some(bbox) => {
                    let scale = if scale > 0.0 { scale } else { 1.0 };
                    Some(Some(Rectangle::new(
                        (
                            geo.loc.x + (f64::from(bbox.loc.x) / scale).round() as i32,
                            geo.loc.y + (f64::from(bbox.loc.y) / scale).round() as i32,
                        )
                            .into(),
                        (
                            (f64::from(bbox.size.w) / scale).round() as i32,
                            (f64::from(bbox.size.h) / scale).round() as i32,
                        )
                            .into(),
                    )))
                }
                None => Some(Some(geo)),
            }
        };
        let intersects_commit = |target: Rectangle<i32, Logical>| -> bool {
            match &commit_rects {
                Some(rects) => rects.iter().any(|rect| rect.intersection(target).is_some()),
                None => match commit_geo {
                    Some(geo) => geo.intersection(target).is_some(),
                    None => true,
                },
            }
        };

        let mut hit_layer_glass: Vec<ObjectId> = Vec::new();
        for output in self.space.outputs() {
            let scale = output.current_scale().fractional_scale();
            let map = layer_map_for_output(output);
            for layer in map.layers() {
                let band = layer.layer();
                let rank = Self::layer_band_rank(band);
                if rank < commit_rank {
                    continue;
                }
                let id = layer.wl_surface().id();
                if commit_layer_root == Some(id.clone()) {
                    continue;
                }

                if rank == commit_rank
                    && commit_output_name.as_deref() == Some(output.name().as_str())
                    && let (Some(commit_index), Some(index)) = (
                        commit_band_index,
                        map.layers_on(band)
                            .position(|candidate| candidate.wl_surface().id() == id),
                    )
                    && index <= commit_index
                {
                    continue;
                }
                let Some(geo) = map.layer_geometry(layer) else {
                    if commit_rects.is_none() && commit_geo.is_none()
                        && self.layer_blur_cache.contains_key(&id)
                    {
                        hit_layer_glass.push(id);
                    }
                    continue;
                };
                let target = match glass_inner(id.clone(), geo, scale) {
                    Some(None) => continue,
                    Some(Some(inner)) => expand(inner, blur_margin),
                    None => geo,
                };
                if self.layer_blur_cache.contains_key(&id) && intersects_commit(target) {
                    hit_layer_glass.push(id);
                }
            }
        }
        for id in hit_layer_glass {

            if let Some(entry) = self.layer_blur_cache.get_mut(&id)
                && entry.0 != u64::MAX
            {
                entry.0 = u64::MAX;
                if Self::zdebug() {
                    tracing::debug!(?id, "layer glass invalidated");
                }
            }
        }
        match layer_owned {
            Some(true) => {
                let mut hits_window = false;
                for view in &mut self.views {
                    for client in &mut view.clients {
                        let Some(outer) = client.frame.as_ref().map(|f| f.outer()) else {
                            continue;
                        };
                        let hits = match &commit_rects {
                            Some(rects) => rects.iter().any(|r| r.intersection(outer).is_some()),
                            None => match layer_geo {
                                None => true,
                                Some(geo) => geo.intersection(outer).is_some(),
                            },
                        };
                        if hits {
                            client.backdrop_below_epoch =
                                client.backdrop_below_epoch.wrapping_add(1);
                            hits_window = true;
                        }
                    }
                }
                if hits_window {
                    self.backdrop_version = self.backdrop_version.wrapping_add(1);
                    if Self::zdebug() {
                        tracing::debug!(version = self.backdrop_version, damage = commit_rects.is_some(), "backdrop bump: layer-below commit");
                    }
                }
            }
            Some(false) | None => {}
        }
    }

    #[must_use]
    pub fn is_layer_surface(&self, surface: &WlSurface) -> bool {
        self.space
            .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            .is_some()
    }

    pub fn layer_keyboard_interactivity(
        &self,
        surface: &WlSurface,
    ) -> Option<smithay::wayland::shell::wlr_layer::KeyboardInteractivity> {
        let root = Self::surface_root_surface(surface);
        smithay::wayland::compositor::with_states(&root, |states| {
            states
                .cached_state
                .get::<smithay::wayland::shell::wlr_layer::LayerSurfaceCachedState>()
                .current()
                .keyboard_interactivity
        })
        .into()
    }

    fn surface_root_surface(surface: &WlSurface) -> WlSurface {
        let mut root = surface.clone();
        while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
            root = parent;
        }
        root
    }

    #[must_use]
    pub fn is_layer_owned_surface(&self, surface: &WlSurface) -> bool {
        let root = Self::surface_root_surface(surface);
        for output in self.space.outputs() {
            let map = layer_map_for_output(output);
            for layer in map.layers() {
                let layer_root = layer.wl_surface();
                if layer_root == surface || layer_root == &root {
                    return true;
                }
                if PopupManager::popups_for_surface(layer_root)
                    .any(|(popup, _)| popup.wl_surface() == surface || popup.wl_surface() == &root)
                {
                    return true;
                }
            }
        }
        false
    }

    #[must_use]
    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<Window> {
        let root = Self::surface_root_surface(surface);

        if let Some(focused) = self.focused.as_ref()
            && window_root_surface(focused).is_some_and(|window_root| {
                window_root == *surface || window_root == root
            })
        {
            return Some(focused.clone());
        }
        for window in self.windows() {
            let Some(window_root) = window_root_surface(&window) else {
                continue;
            };
            if window_root == *surface || window_root == root {
                return Some(window);
            }
            if PopupManager::popups_for_surface(&window_root)
                .any(|(popup, _)| popup.wl_surface() == surface || popup.wl_surface() == &root)
            {
                return Some(window);
            }
        }
        None
    }

    #[must_use]
    pub fn surface_commit_is_hidden_window(&self, surface: &WlSurface) -> bool {
        if self.workspace_transition.is_some()
            || self.overview.is_some()
            || self.switcher.is_some()
        {
            return false;
        }
        let Some(window) = self.window_for_surface(surface) else {
            return false;
        };
        let mut found = false;
        for view in &self.views {
            for client in &view.clients {
                if client.window != window {
                    continue;
                }
                found = true;
                if !client.minimized
                    && client.closing_since.is_none()
                    && view.client_visible_on(client, view.active_tags)
                {
                    return false;
                }
            }
        }
        found
    }

    pub fn add_output(&mut self, output: Output) {
        if self.views.iter().any(|view| view.output == output) {
            return;
        }
        self.space.map_output(&output, (0, 0));
        if self.views.is_empty()
            && let Some(geometry) = self.space.output_geometry(&output)
        {
            let center = Point::from((
                f64::from(geometry.loc.x) + f64::from(geometry.size.w) / 2.0,
                f64::from(geometry.loc.y) + f64::from(geometry.size.h) / 2.0,
            ));
            self.pointer_location = center;
            if let Some(pointer) = self.seat.get_pointer() {
                pointer.set_location(center);
            }
        }
        self.views.push(crate::view::View::new(output));
        self.apply_config();
    }

    pub fn set_window_maximized(&mut self, window: &Window, maximized: bool) {

        if window_uses_buffer_content_size(window) {
            return;
        }
        if self.maximize_capture_available
            && self.settings.effects.maximize_ms > 0
            && self.workspace_transition.is_none()
            && self.overview.is_none()
        {
            let eligible = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| &client.window == window)
                .is_some_and(|client| {
                    client.maximized != maximized
                        && !client.noanimation
                        && !client.game_mode_active()
                        && client
                            .frame
                            .as_ref()
                            .is_some_and(|frame| frame.content.size.w > 0 && frame.content.size.h > 0)
                });
            if eligible {
                if let Some(frame) = self.window_frame(window) {

                    let (old_content, old_outer) = self
                        .views
                        .iter()
                        .flat_map(|view| view.clients.iter())
                        .find(|client| &client.window == window)
                        .and_then(|client| maximize_progress(client, &self.settings, std::time::Instant::now()))
                        .map_or((frame.content, frame.outer()), |(_, visual)| {
                            (
                                visual,
                                crate::scene::transform_rect(
                                    frame.outer(),
                                    frame.content,
                                    visual,
                                ),
                            )
                        });

                    self.pending_maximize = Some(PendingMaximize {
                        window: window.clone(),
                        maximized,
                        old_content,
                        old_outer,
                    });
                    self.mark_dirty();
                    return;
                }
            }
        }
        self.apply_set_maximized(window, maximized);
    }

    pub fn consume_pending_maximize(
        &mut self,
        _renderer: &mut glint::vulkan::NativeRenderer,
        _target: &glint::vulkan::VulkanTexture,
        _scale: f64,
    ) -> bool {

        let Some(pending) = self.pending_maximize.clone() else {
            return false;
        };
        self.apply_set_maximized(&pending.window, pending.maximized);
        self.pending_maximize = None;
        if let Some(new_frame) = self.window_frame(&pending.window)
            && new_frame.content != pending.old_content
        {
            let started = std::time::Instant::now();
            for view in &mut self.views {
                for client in &mut view.clients {
                    if client.window == pending.window {
                        client.maximize_anim = Some(crate::view::MaximizeAnim {
                            started,
                            old_content: pending.old_content,
                            new_content: new_frame.content,
                        });

                        self.anim.cancel(crate::anim_tree::AnimKey::new(
                            client.id,
                            crate::anim_tree::Leaf::WindowsMove,
                        ));
                    }
                }
            }
        }
        true
    }

    fn apply_set_maximized(&mut self, window: &Window, maximized: bool) {
        let mut changed = false;
        for view in &mut self.views {
            let Some(client) = view
                .clients
                .iter_mut()
                .find(|client| &client.window == window)
            else {
                continue;
            };
            if client.maximized == maximized {
                continue;
            }
            if maximized {
                client.restore = client.frame.as_ref().map(|frame| frame.content);
                client.restore_home = client.home;
                client.fullscreen = false;
                client.fs_since = None;
            } else {
                if let Some(home) = client.restore_home.take() {
                    client.home = Some(home);
                }
                if let Some(restore) = client.restore.take() {
                    client.home = Some(restore.loc);
                    if let Some(frame) = &mut client.frame {
                        frame.content = restore;
                        if let Some(bar) = &mut frame.bar {
                            bar.loc.x = restore.loc.x;
                            bar.loc.y = restore.loc.y - bar.size.h;
                            bar.size.w = restore.size.w.max(1);
                        }
                    }
                }
            }
            client.maximized = maximized;
            changed = true;
        }
        if changed {
            self.arrange_views();
            self.emit_window_event(if maximized { "maximize" } else { "unmaximize" }, window);
        }
    }

    pub fn toggle_maximize(&mut self) {
        let Some(window) = self.focused.clone() else {
            return;
        };
        let maximized = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.window == window)
            .is_some_and(|client| client.maximized);
        self.set_window_maximized(&window, !maximized);
    }

    pub fn set_window_fullscreen(&mut self, window: &Window, fullscreen: bool) {

        if window_uses_buffer_content_size(window) {
            return;
        }
        let mut changed = false;
        for view in &mut self.views {
            if let Some(client) = view
                .clients
                .iter_mut()
                .find(|client| &client.window == window)
            {
                changed = client.fullscreen != fullscreen;
                client.fullscreen = fullscreen;
                client.fs_since = if fullscreen {
                    Some(std::time::Instant::now())
                } else {
                    None
                };
                if fullscreen && client.maximized {
                    client.maximized = false;
                    client.restore = None;
                    client.restore_home = None;
                    changed = true;
                }
            }
        }
        if changed {
            self.arrange_views();
            self.emit_window_event(
                if fullscreen {
                    "fullscreen"
                } else {
                    "unfullscreen"
                },
                window,
            );
        }
    }

    pub fn cleanup_xwayland(&mut self) {
        self.xwm = None;
        if let Some(auth) = self.xauthority.take() {
            let _ = std::fs::remove_file(auth);
        }
        if let Some(sock) = self.lazy_x11_socket.take() {
            let _ = std::fs::remove_file(sock);
        }
        if let Some(lock) = self.lazy_x11_lock.take() {
            let _ = std::fs::remove_file(lock);
        }
    }

    fn bind_abstract_x11_socket(display: u32) -> std::io::Result<std::os::fd::OwnedFd> {
        use std::os::fd::FromRawFd as _;
        let fd = unsafe {
            libc::socket(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                0,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let owned = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let name = format!("/tmp/.X11-unix/X{display}");
        let bytes = name.as_bytes();
        if bytes.len() + 1 > addr.sun_path.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "abstract X11 socket name too long",
            ));
        }
        addr.sun_path[0] = 0;
        for (dst, &b) in addr.sun_path[1..1 + bytes.len()].iter_mut().zip(bytes) {
            *dst = b as libc::c_char;
        }
        let addr_len = (std::mem::size_of::<libc::sa_family_t>() + 1 + bytes.len())
            as libc::socklen_t;
        if unsafe {
            libc::bind(
                fd,
                (&addr as *const libc::sockaddr_un).cast(),
                addr_len,
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        if unsafe { libc::listen(fd, 128) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(owned)
    }

    fn grab_x11_lock(display: u32) -> Option<std::path::PathBuf> {
        use std::io::{Read as _, Write as _};
        let path = std::path::PathBuf::from(format!("/tmp/.X{display}-lock"));
        for _ in 0..2 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    if file
                        .write_fmt(format_args!("{:>10}\n", std::process::id()))
                        .is_ok()
                    {
                        return Some(path);
                    }
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return None;
                }
                Err(_) => {
                    let mut buf = [0u8; 16];
                    let Ok(mut file) = std::fs::File::open(&path) else {
                        return None;
                    };
                    let Ok(n) = file.read(&mut buf) else {
                        return None;
                    };
                    let Ok(text) = std::str::from_utf8(&buf[..n]) else {
                        return None;
                    };
                    let Ok(pid) = text.trim().parse::<libc::pid_t>() else {
                        return None;
                    };
                    if pid <= 0 {
                        return None;
                    }
                    let alive = unsafe { libc::kill(pid, 0) } == 0
                        || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
                    if alive {
                        return None;
                    }
                    if std::fs::remove_file(&path).is_err() {
                        return None;
                    }
                }
            }
        }
        None
    }

    fn acquire_lazy_x11_sockets(
        requested: Option<u32>,
    ) -> Option<(
        u32,
        std::path::PathBuf,
        std::path::PathBuf,
        std::os::unix::net::UnixListener,
        Option<std::os::fd::OwnedFd>,
    )> {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::path::Path::new("/tmp/.X11-unix");
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o1777));
        let candidates: Vec<u32> = match requested {
            Some(n) => vec![n],
            None => (1..64u32).collect(),
        };
        for d in candidates {
            let Some(lock_path) = Self::grab_x11_lock(d) else {
                continue;
            };
            let sock_path = dir.join(format!("X{d}"));
            let _ = std::fs::remove_file(&sock_path);
            let listener = match std::os::unix::net::UnixListener::bind(&sock_path) {
                Ok(l) => l,
                Err(_) => {
                    let _ = std::fs::remove_file(&lock_path);
                    continue;
                }
            };
            let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o777));
            if listener.set_nonblocking(true).is_err() {
                drop(listener);
                let _ = std::fs::remove_file(&sock_path);
                let _ = std::fs::remove_file(&lock_path);
                continue;
            }
            let abstract_fd = Self::bind_abstract_x11_socket(d).ok();
            return Some((d, lock_path, sock_path, listener, abstract_fd));
        }
        None
    }

    fn accept_pending_x11_clients(
        fs_listener: &std::os::unix::net::UnixListener,
        abs_listener: Option<&std::os::fd::OwnedFd>,
    ) -> Vec<std::os::unix::net::UnixStream> {
        use std::os::fd::{AsRawFd as _, FromRawFd as _};
        let mut accepted = Vec::new();
        loop {
            match fs_listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    accepted.push(stream);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        if let Some(abs) = abs_listener {
            loop {
                let cfd = unsafe {
                    libc::accept4(
                        abs.as_raw_fd(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        libc::SOCK_CLOEXEC,
                    )
                };
                if cfd < 0 {
                    break;
                }
                accepted.push(unsafe { std::os::unix::net::UnixStream::from_raw_fd(cfd) });
            }
        }
        accepted
    }

    fn relay_x11_stream(client: std::os::unix::net::UnixStream, display_number: u32) {
        use std::os::fd::AsRawFd as _;
        let target_path = format!("/tmp/.X11-unix/X{display_number}");
        let Ok(server) = std::os::unix::net::UnixStream::connect(&target_path) else {
            return;
        };
        let _ = client.set_nonblocking(true);
        let _ = server.set_nonblocking(true);
        let copy_one = |src: i32, dst: i32| -> std::io::Result<usize> {
            let mut buf = [0u8; 16384];
            let mut cmsg_buf = [0u8; 256];
            let mut iov = libc::iovec {
                iov_base: buf.as_mut_ptr().cast(),
                iov_len: buf.len(),
            };
            let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = cmsg_buf.as_mut_ptr().cast();
            msg.msg_controllen = cmsg_buf.len();
            let n = unsafe { libc::recvmsg(src, &mut msg, 0) };
            if n < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if n == 0 {
                return Ok(0);
            }
            let mut sent = 0usize;
            let total = n as usize;
            let mut send_cmsg = msg.msg_controllen > 0;
            while sent < total {
                let mut siov = libc::iovec {
                    iov_base: unsafe { buf.as_mut_ptr().add(sent) }.cast(),
                    iov_len: total - sent,
                };
                let mut smsg: libc::msghdr = unsafe { std::mem::zeroed() };
                smsg.msg_iov = &mut siov;
                smsg.msg_iovlen = 1;
                if send_cmsg {
                    smsg.msg_control = msg.msg_control;
                    smsg.msg_controllen = msg.msg_controllen;
                }
                let w = unsafe { libc::sendmsg(dst, &smsg, libc::MSG_NOSIGNAL) };
                if w < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::WouldBlock {
                        std::thread::yield_now();
                        continue;
                    }
                    return Err(err);
                }
                sent += w as usize;
                send_cmsg = false;
            }
            // Close any received SCM_RIGHTS fds in this process after forwarding.
            if msg.msg_controllen > 0 {
                let mut hdr = unsafe { libc::CMSG_FIRSTHDR(&msg) };
                while !hdr.is_null() {
                    let h = unsafe { &*hdr };
                    if h.cmsg_level == libc::SOL_SOCKET && h.cmsg_type == libc::SCM_RIGHTS {
                        let data_len = h
                            .cmsg_len
                            .saturating_sub(unsafe { libc::CMSG_LEN(0) } as usize);
                        let fd_count = data_len / std::mem::size_of::<libc::c_int>();
                        let fds_ptr = unsafe { libc::CMSG_DATA(hdr) }.cast::<libc::c_int>();
                        for i in 0..fd_count {
                            let fd = unsafe { std::ptr::read_unaligned(fds_ptr.add(i)) };
                            if fd >= 0 {
                                unsafe { libc::close(fd) };
                            }
                        }
                    }
                    hdr = unsafe { libc::CMSG_NXTHDR(&msg, hdr) };
                }
            }
            Ok(total)
        };
        let cfd = client.as_raw_fd();
        let sfd = server.as_raw_fd();
        let mut fds = [
            libc::pollfd {
                fd: cfd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: sfd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            fds[0].revents = 0;
            fds[1].revents = 0;
            let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                match copy_one(cfd, sfd) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            }
            if fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                match copy_one(sfd, cfd) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            }
        }
    }

    fn spawn_lazy_xwayland_server(
        state: &mut Kitwm,
        display_number: u32,
        fs_listener: std::os::unix::net::UnixListener,
        abs_listener: Option<std::os::fd::OwnedFd>,
    ) {
        let pending = Self::accept_pending_x11_clients(&fs_listener, abs_listener.as_ref());
        // Release our placeholder lock & sockets so smithay's XWayland::spawn
        // can bind the exact same display number with proper XWaylandClientData.
        drop(fs_listener);
        drop(abs_listener);
        if let Some(sock) = state.lazy_x11_socket.take() {
            let _ = std::fs::remove_file(sock);
        }
        if let Some(lock) = state.lazy_x11_lock.take() {
            let _ = std::fs::remove_file(lock);
        }
        let Some(loop_handle) = state.loop_handle.clone() else {
            return;
        };
        tracing::info!(
            display = display_number,
            queued_clients = pending.len(),
            "lazy XWayland activated by first X11 client"
        );
        let auth_path = state.xauthority.clone();
        state.spawn_xwayland_eager(
            &loop_handle,
            Some(display_number),
            auth_path,
            pending,
        );
    }

    /// Give apps started by systemd or D-Bus the X11 display and its key.
    /// XWayland refuses clients without the key, so `DISPLAY` alone is not
    /// enough for them (GPU Screen Recorder's UI is one that needs X11).
    fn publish_x11_env(&self) {
        if !self.owns_session {
            return;
        }
        let mut cmd = std::process::Command::new("dbus-update-activation-environment");
        cmd.args(["--systemd", "DISPLAY"]);
        if self.xauthority.is_some() {
            cmd.arg("XAUTHORITY");
        }
        let spawned = cmd
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match spawned {
            Ok(mut child) => {
                let _ = std::thread::Builder::new()
                    .name("kit-x11-env".into())
                    .spawn(move || {
                        let _ = child.wait();
                    });
            }
            Err(err) => tracing::warn!(?err, "could not publish the X11 environment"),
        }
    }

    fn start_lazy_xwayland_with_handle(
        &mut self,
        handle: smithay::reexports::calloop::LoopHandle<'static, Self>,
        requested_display: Option<u32>,
    ) -> bool {
        use std::os::fd::{AsFd as _, AsRawFd as _, BorrowedFd};
        let Some((display_number, lock_path, sock_path, fs_listener, abs_listener)) =
            Self::acquire_lazy_x11_sockets(requested_display)
        else {
            tracing::warn!("lazy XWayland: no free X11 display socket; falling back to eager");
            return false;
        };
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            let auth_path = std::path::PathBuf::from(runtime)
                .join(format!("kit-xwayland-{}.auth", std::process::id()));
            if write_xwayland_auth(&auth_path, display_number).is_ok() {
                self.xauthority = Some(auth_path);
            }
        }
        self.xdisplay = Some(display_number);
        self.lazy_x11_lock = Some(lock_path);
        self.lazy_x11_socket = Some(sock_path);
        unsafe {
            std::env::set_var("DISPLAY", format!(":{display_number}"));
            if let Some(auth) = &self.xauthority {
                std::env::set_var("XAUTHORITY", auth);
            }
        }
        self.publish_x11_env();
        let fs_raw = fs_listener.as_raw_fd();
        let abs_raw = abs_listener.as_ref().map(|f| f.as_raw_fd());
        let listeners = std::sync::Arc::new(std::sync::Mutex::new(Some((fs_listener, abs_listener))));
        let tokens = std::sync::Arc::new(std::sync::Mutex::new(
            Vec::<smithay::reexports::calloop::RegistrationToken>::new(),
        ));

        let register = |raw_fd: i32| {
            let listeners = listeners.clone();
            let tokens = tokens.clone();
            let rem_handle = handle.clone();
            let fd = unsafe { BorrowedFd::borrow_raw(raw_fd) };
            // SAFETY: listeners Arc keeps the underlying OwnedFd/UnixListener alive until PostAction::Remove.
            let static_fd: BorrowedFd<'static> = unsafe { std::mem::transmute(fd.as_fd()) };
            let src = smithay::reexports::calloop::generic::Generic::new(
                static_fd,
                smithay::reexports::calloop::Interest::READ,
                smithay::reexports::calloop::Mode::Level,
            );
            handle.insert_source(src, move |_, _, state| {
                if let Some((fs_l, abs_l)) = listeners.lock().unwrap_or_else(|e| e.into_inner()).take()
                {
                    for tok in tokens.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
                        rem_handle.remove(tok);
                    }
                    Self::spawn_lazy_xwayland_server(state, display_number, fs_l, abs_l);
                }
                Ok(smithay::reexports::calloop::PostAction::Remove)
            })
        };

        match register(fs_raw) {
            Ok(tok) => tokens.lock().unwrap().push(tok),
            Err(err) => {
                tracing::warn!(?err, "lazy XWayland: failed to watch X11 socket");
                return false;
            }
        }
        if let Some(abs_fd) = abs_raw {
            if let Ok(tok) = register(abs_fd) {
                tokens.lock().unwrap().push(tok);
            }
        }
        tracing::info!(
            display = display_number,
            "lazy XWayland armed (0 MiB until first X11 client connects)"
        );
        true
    }

    fn start_lazy_xwayland(&mut self, event_loop: &mut EventLoop<'static, Self>) -> bool {
        let requested_display = std::env::var("KIT_XWAYLAND_DISPLAY")
            .ok()
            .and_then(|value| value.parse::<u32>().ok());
        self.start_lazy_xwayland_with_handle(event_loop.handle(), requested_display)
    }

    pub fn rearm_lazy_xwayland(&mut self) {
        if !self.lazy_xwayland || self.quit_requested || self.xwm.is_some() {
            return;
        }
        let Some(handle) = self.loop_handle.clone() else {
            return;
        };
        let prev_display = self.xdisplay;
        if let Some(d) = prev_display {
            // Remove any leftover socket/lock from the exited Xwayland instance.
            let _ = std::fs::remove_file(format!("/tmp/.X11-unix/X{d}"));
            let _ = std::fs::remove_file(format!("/tmp/.X{d}-lock"));
        }
        let requested = prev_display.or_else(|| {
            std::env::var("KIT_XWAYLAND_DISPLAY")
                .ok()
                .and_then(|value| value.parse::<u32>().ok())
        });
        if self.start_lazy_xwayland_with_handle(handle, requested) {
            tracing::info!(display = ?self.xdisplay, "XWayland unloaded (no X11 clients); lazy listener re-armed");
        }
    }

    pub fn start_xwayland(&mut self, event_loop: &mut EventLoop<'static, Self>) {
        if self.lazy_xwayland && self.start_lazy_xwayland(event_loop) {
            return;
        }
        let requested_display = std::env::var("KIT_XWAYLAND_DISPLAY")
            .ok()
            .and_then(|value| value.parse::<u32>().ok());
        let mut auth_path: Option<std::path::PathBuf> = None;
        let mut display_arg = requested_display;
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            let chosen = display_arg.or_else(|| {
                (1..64u32).find(|n| {
                    !std::path::Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
                })
            });
            if let Some(n) = chosen {
                let path = std::path::PathBuf::from(&runtime)
                    .join(format!("kit-xwayland-{}.auth", std::process::id()));
                if write_xwayland_auth(&path, n).is_ok() {
                    auth_path = Some(path);
                    display_arg = Some(n);
                }
            }
        }
        let handle = event_loop.handle();
        self.spawn_xwayland_eager(&handle, display_arg, auth_path, Vec::new());
    }

    fn spawn_xwayland_eager(
        &mut self,
        loop_handle: &smithay::reexports::calloop::LoopHandle<'static, Self>,
        display_arg: Option<u32>,
        mut auth_path: Option<std::path::PathBuf>,
        pending_clients: Vec<std::os::unix::net::UnixStream>,
    ) {
        use std::process::Stdio;

        let display_handle = self.display_handle.clone();
        let extra_args: Vec<String> = match &auth_path {
            Some(path) => vec!["-auth".to_string(), path.to_string_lossy().into_owned()],
            None => Vec::new(),
        };
        let spawn_xwayland = |display_arg: Option<u32>, extra_args: Vec<String>| {
            smithay::xwayland::XWayland::spawn(
                &display_handle,
                display_arg,
                std::iter::empty::<(String, String)>(),
                extra_args,
                true,
                Stdio::null(),
                Stdio::null(),
                |_| (),
            )
        };
        let (xwayland, client) = match spawn_xwayland(display_arg, extra_args) {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(?err, "XWayland spawn with auth failed; retrying without");
                auth_path = None;
                match spawn_xwayland(None, Vec::new()) {
                    Ok(pair) => pair,
                    Err(err) => {
                        tracing::warn!(?err, "XWayland is unavailable");
                        return;
                    }
                }
            }
        };
        if let Some(path) = &auth_path {
            self.xauthority = Some(path.clone());
        }
        let xwayland_display = display_handle.clone();
        let wm_loop = loop_handle.clone();
        let pending_slot = std::sync::Mutex::new(pending_clients);
        let ret = loop_handle.insert_source(xwayland, move |event, _, state| match event {
            smithay::xwayland::XWaylandEvent::Ready {
                x11_socket,
                display_number,
            } => {
                match smithay::xwayland::X11Wm::start_wm(
                    wm_loop.clone(),
                    &xwayland_display,
                    x11_socket,
                    client.clone(),
                ) {
                    Ok(wm) => {
                        state.xwm = Some(wm);
                        state.xdisplay = Some(display_number);

                        unsafe {
                            std::env::set_var("DISPLAY", format!(":{display_number}"));
                            if let Some(auth) = &state.xauthority {
                                std::env::set_var("XAUTHORITY", auth);
                            }
                        }
                        state.publish_x11_env();

                        if let Ok(mut queued) = pending_slot.lock() {
                            for stream in queued.drain(..) {
                                let _ = std::thread::Builder::new()
                                    .name("kit-x11-relay".into())
                                    .spawn(move || {
                                        Self::relay_x11_stream(stream, display_number);
                                    });
                            }
                        }

                        if let Some(home) = std::env::var_os("HOME") {
                            let xresources = std::path::PathBuf::from(home).join(".Xresources");
                            if xresources.is_file() {
                                let mut cmd = std::process::Command::new("sh");
                                cmd.arg("-c").arg(
                                    "command -v xrdb >/dev/null 2>&1 && exec xrdb -merge \"$HOME/.Xresources\"",
                                );
                                Self::kit_spawn_env(&mut cmd, state.settings.titlebar.enabled);
                                if let Err(err) = cmd.spawn() {
                                    tracing::warn!(?err, "xrdb merge failed to spawn");
                                }
                            }
                        }
                        tracing::info!(display = display_number, "XWayland ready");
                    }
                    Err(err) => tracing::error!(?err, "failed to start the X11 window manager"),
                }
            }
            smithay::xwayland::XWaylandEvent::Error => {
                tracing::warn!("XWayland crashed during startup");
            }
        });
        if let Err(err) = ret {
            tracing::warn!(?err, "failed to insert the XWayland event source");
        }
    }

    pub fn set_config_error(&mut self, message: String) {
        let mut message = message;
        const MAX_ERROR_BYTES: usize = 64 * 1024;
        if message.len() > MAX_ERROR_BYTES {
            message.truncate(MAX_ERROR_BYTES);
            message.push_str("\n… (truncated)");
        }
        let output = self
            .views
            .first()
            .and_then(|view| self.space.output_geometry(&view.output))
            .map_or_else(
                || Size::<i32, Logical>::from((1280, 800)),
                |geometry| geometry.size,
            );
        tracing::warn!(%message, "configuration error shown to the user");
        let palette = crate::ui::Palette::from_settings(&self.settings.ui);
        self.config_error = Some(crate::error_overlay::Overlay::new(message, output, palette));
    }

    pub fn dismiss_config_error(&mut self) -> bool {
        self.config_error.take().is_some()
    }

    #[must_use]
    pub fn window_data(
        &self,
        window: &Window,
        event: &str,
    ) -> Option<crate::expression::WindowData> {
        let view = self
            .views
            .iter()
            .find(|view| view.clients.iter().any(|client| &client.window == window))?;
        let client = view
            .clients
            .iter()
            .find(|client| &client.window == window)?;
        let (title, app_id) = window_title(window);
        let (x, y, width, height) = client.frame.as_ref().map_or_else(
            || {
                let location = self.space.element_location(window).unwrap_or_default();
                let size = toplevel_geometry(&window).size;
                (location.x, location.y, size.w, size.h)
            },
            |frame| {
                (
                    frame.content.loc.x,
                    frame.content.loc.y,
                    frame.content.size.w,
                    frame.content.size.h,
                )
            },
        );
        Some(crate::expression::WindowData {
            id: client.id,
            title,
            class: app_id,
            initial_title: client.initial_title.clone(),
            initial_class: client.initial_class.clone(),
            xwayland: window.x11_surface().is_some(),
            x,
            y,
            width,
            height,
            workspace: if client.tags == 0 {
                0
            } else {
                client.tags.trailing_zeros() + 1
            },
            monitor: view.output.name(),
            focused: self.focused.as_ref() == Some(window),
            floating: client.floating,
            fullscreen: client.fullscreen,
            maximized: client.maximized,
            minimized: client.minimized,
            titlebar: client.titlebar_visible,
            event: event.to_owned(),
        })
    }

    pub fn emit_window_event(&mut self, event: &str, window: &Window) {
        let Some(data) = self.window_data(window, event) else {
            return;
        };
        let rules: Vec<crate::settings::EventRule> = self
            .settings
            .events
            .iter()
            .filter(|rule| rule.event == event || rule.event == "*")
            .cloned()
            .collect();
        if rules.is_empty() {
            return;
        }
        let mut matched = crate::settings::WindowStyle::default();
        for rule in &rules {
            let applies = rule.when.as_ref().is_none_or(|expression| {
                match crate::expression::evaluate(expression, &data) {
                    Ok(value) => value,
                    Err(err) => {
                        tracing::warn!(%expression, %err, "window event expression failed");
                        false
                    }
                }
            });
            if applies {
                matched.merge(rule);
            }
        }
        let mut layout_changed = false;
        let mut titlebar_changed = false;
        for view in &mut self.views {
            let Some(client) = view
                .clients
                .iter_mut()
                .find(|client| &client.window == window)
            else {
                continue;
            };
            if let Some(floating) = matched.floating {
                if client.floating != floating {
                    client.floating = floating;
                    layout_changed = true;
                }
            }
            if let Some(titlebar) = matched.titlebar {
                if client.titlebar_visible != titlebar {
                    client.titlebar_visible = titlebar;
                    titlebar_changed = true;
                }
            }
            match event {
                "hover" => client.hover_style = matched.clone(),
                "unhover" => client.hover_style = crate::settings::WindowStyle::default(),
                "focus" => client.transient_style = matched.clone(),
                "unfocus" => client.transient_style = crate::settings::WindowStyle::default(),
                "maximize" => client.maximized_style = matched.clone(),
                "unmaximize" => client.maximized_style = crate::settings::WindowStyle::default(),
                "fullscreen" => client.fullscreen_style = matched.clone(),
                "unfullscreen" => client.fullscreen_style = crate::settings::WindowStyle::default(),
                _ => client.style.merge_style(&matched),
            }
        }
        if layout_changed {
            self.arrange_views();
        } else if titlebar_changed {
            self.titlebar_revision = self.titlebar_revision.wrapping_add(1);
        }
    }

    pub fn update_hover_with(
        &mut self,
        hit: Option<&(WlSurface, Point<f64, Logical>)>,
        on_layer: bool,
    ) {

        let hovered = if on_layer {
            None
        } else {
            hit.and_then(|(surface, _)| self.window_for_surface(surface))
        };
        if hovered == self.hovered_window {
            return;
        }
        if let Some(previous) = self.hovered_window.take() {
            self.emit_window_event("unhover", &previous);
        }
        if let Some(window) = hovered.clone() {
            self.emit_window_event("hover", &window);
        }
        self.hovered_window = hovered;
    }

    pub fn update_hover(&mut self, position: Point<f64, Logical>) {
        let hit = self.surface_under(position);
        let on_layer = hit
            .as_ref()
            .is_some_and(|(surface, _)| self.is_layer_owned_surface(surface));
        self.update_hover_with(hit.as_ref(), on_layer);
    }

    pub fn note_window_title(&mut self, window: &Window) {
        let (title, app_id) = window_title(window);
        let buffer_sized = uses_buffer_content_size(&app_id);
        let mut changed = false;
        let mut renamed = false;
        let mut titlebar_changed = false;
        for view in &mut self.views {
            for client in &mut view.clients {
                if &client.window != window {
                    continue;
                }
                if app_id != client.last_app_id {
                    client.last_app_id = app_id.clone();
                    renamed = true;
                }
                if title != client.last_title {
                    if let Some(handle) = &client.foreign {
                        handle.send_title(&title);
                        handle.send_done();
                    }
                    for handle in &client.wlr_handles {
                        handle.title(title.clone());
                        handle.done();
                    }
                    client.last_title = title.clone();
                    changed = true;

                    let settings = self.settings.clone();
                    if let Some(tb) = settings
                        .rule_for(&app_id, &title)
                        .and_then(|r| r.titlebar)
                        && client.titlebar_visible != tb
                    {
                        client.titlebar_visible = tb;
                        titlebar_changed = true;
                    }
                }

                if buffer_sized {
                    if client.titlebar_visible {
                        client.titlebar_visible = false;
                        titlebar_changed = true;
                    }
                    if client.maximized || client.fullscreen {
                        client.maximized = false;
                        client.fullscreen = false;
                        client.fs_since = None;
                        client.restore = None;
                        client.restore_home = None;
                        titlebar_changed = true;
                    }
                }
            }
        }
        if changed {
            self.emit_window_event("title", window);
        }
        if changed || renamed {
            self.publish_ipc();
        }
        if titlebar_changed {
            self.titlebar_revision = self.titlebar_revision.wrapping_add(1);
            self.arrange_views();
        }
    }

    pub fn confirm_lock(&mut self) {
        if let Some(locker) = self.pending_lock.take() {
            locker.lock();
        }
    }

    #[must_use]
    pub fn lock_pointer_focus(&self) -> Option<(WlSurface, Point<f64, Logical>)> {
        if self.fallback_lock.is_some() {
            return None;
        }
        self.lock_surfaces
            .iter()
            .find(|entry| entry.surface.alive())
            .map(|entry| {
                let location = self
                    .space
                    .output_geometry(&entry.output)
                    .map_or((0, 0).into(), |geometry| geometry.loc);
                (entry.surface.wl_surface().clone(), location.to_f64())
            })
    }

    pub fn submit_lock_password(&mut self) {
        let Some(fallback) = self.fallback_lock.as_mut() else {
            return;
        };
        if fallback.field.is_empty() || fallback.checking {
            return;
        }
        let password = fallback.field.text.clone();
        fallback.set_checking();
        let user = crate::auth::current_user();
        let (sender, receiver) = std::sync::mpsc::channel();
        self.workers.submit(move || {
            let _ = sender.send(crate::auth::authenticate(&user, &password));
        });
        self.lock_auth = Some(receiver);
    }

    pub fn poll_lock(&mut self) {
        if let Some(receiver) = self.lock_auth.as_ref() {
            match receiver.try_recv() {
                Ok(Ok(())) => {
                    tracing::info!("fallback lock authentication succeeded");
                    self.lock_auth = None;
                    self.session_locked = false;
                    self.lock_surfaces.clear();
                    self.fallback_lock = None;
                    self.focused = None;
                    let serial = SERIAL_COUNTER.next_serial();
                    if let Some(keyboard) = self.seat.get_keyboard() {
                        keyboard.set_focus(self, None::<WlSurface>, serial);
                    }
                }
                Ok(Err(error)) => {
                    self.mark_dirty();
                    tracing::warn!(%error, "fallback lock authentication failed");
                    self.lock_auth = None;
                    if let Some(fallback) = self.fallback_lock.as_mut() {
                        fallback.clear();
                        fallback.set_error(Some(error));
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.mark_dirty();
                    self.lock_auth = None;
                    if let Some(fallback) = self.fallback_lock.as_mut() {
                        fallback.set_error(Some("Authentication worker stopped".into()));
                    }
                }
            }
        }

        if let Some(fallback) = self.fallback_lock.as_mut() {
            let now = std::time::Instant::now();
            fallback.apply_shake(now);
            if fallback.needs_repaint(now) {
                fallback.rebuild();
                self.mark_dirty();
            }
        }
        if !self.session_locked || self.fallback_lock.is_some() {
            return;
        }
        let alive = self.lock_surfaces.iter().any(|entry| entry.surface.alive());

        if !alive && self.lock_started.elapsed() > std::time::Duration::from_secs(5) {
            tracing::warn!("the session lock client died; showing the emergency prompt");
            let output = self
                .views
                .first()
                .and_then(|view| self.space.output_geometry(&view.output))
                .map_or(Size::<i32, Logical>::from((1280, 800)), |geometry| {
                    geometry.size
                });
            let palette = crate::ui::Palette::from_settings(&self.settings.ui);
            self.fallback_lock = Some(crate::lock_screen::FallbackLock::new(output, palette));
        }
    }

    pub fn poll_shm_commands(&mut self) {
        let mut cmds = Vec::new();
        let mut keybinds_changed = None;
        if let Some(ch) = self.control_channel.as_ref() {
            let rev = ch.keybinds_version();
            if rev != self.keybinds_last_rev {
                keybinds_changed = Some(rev);
            }
            if ch.has_pending() {
                ch.drain(&mut cmds);
            }
        }
        if let Some(rev) = keybinds_changed {
            self.keybinds_last_rev = rev;
            self.rebuild_keymap();
            tracing::info!(rev, "reloaded user keybinds via libatomical");
        }
        if cmds.is_empty() {
            return;
        }
        for cmd in cmds {
            self.execute_shm_command(cmd);
        }
        self.mark_dirty();
        self.publish_shm_state();
    }

    fn execute_shm_command(&mut self, cmd: atomical::ShmCommand) {
        use atomical::shm_cmd_kind;
        match cmd.kind {
            shm_cmd_kind::VIEW_TAG => {
                let tag = cmd.arg0 as u32;
                if (1..=31).contains(&tag) {
                    self.switch_tag(tag - 1);
                }
            }
            shm_cmd_kind::TOGGLE_TAG => {
                let tag = cmd.arg0 as u32;
                if (1..=31).contains(&tag) {
                    self.dispatch_binding("toggleview", &[tag.to_string()]);
                }
            }
            shm_cmd_kind::FOCUS_CLIENT => {
                if cmd.arg0 != 0 {
                    self.dispatch_binding("focusid", &["client".to_owned(), cmd.arg0.to_string()]);
                }
            }
            shm_cmd_kind::CLOSE_CLIENT => {
                if let Some(window) = self.window_by_id(cmd.arg0) {
                    self.close_window(&window);
                }
            }
            shm_cmd_kind::MOVE_CLIENT_TO_TAG => {
                if cmd.arg0 != 0 && cmd.arg1 <= 31 {
                    self.dispatch_binding(
                        "tag",
                        &[
                            cmd.arg1.to_string(),
                            "client".to_owned(),
                            cmd.arg0.to_string(),
                        ],
                    );
                }
            }
            shm_cmd_kind::RESTORE_CLIENT => {
                if let Some(window) = self.window_by_id(cmd.arg0) {
                    let icon = (cmd.rect[2] > 0 && cmd.rect[3] > 0).then(|| {
                        smithay::utils::Rectangle::new(
                            (cmd.rect[0], cmd.rect[1]).into(),
                            (cmd.rect[2], cmd.rect[3]).into(),
                        )
                    });
                    crate::genie::restore(self, &window, icon);
                }
            }
            shm_cmd_kind::MINIMIZE_CLIENT => {
                if let Some(window) = self.window_by_id(cmd.arg0) {
                    crate::genie::minimize(self, &window);
                }
            }
            shm_cmd_kind::SWITCH_KB_LAYOUT => {
                self.dispatch_binding("switch_keyboard_layout", &[]);
            }
            shm_cmd_kind::RELOAD_CONFIG => {
                self.reload_config();
            }
            shm_cmd_kind::TOGGLE_FLOATING => {
                if cmd.arg0 != 0 {
                    if let Some(window) = self.window_by_id(cmd.arg0) {
                        self.focus_window_inner(Some(window), false);
                    }
                }
                self.toggle_floating();
            }
            shm_cmd_kind::TOGGLE_FULLSCREEN => {
                if cmd.arg0 != 0 {
                    if let Some(window) = self.window_by_id(cmd.arg0) {
                        self.focus_window_inner(Some(window), false);
                    }
                }
                self.toggle_fullscreen();
            }
            shm_cmd_kind::TOGGLE_MAXIMIZED => {
                if cmd.arg0 != 0 {
                    if let Some(window) = self.window_by_id(cmd.arg0) {
                        self.focus_window_inner(Some(window), false);
                    }
                }
                self.toggle_maximize();
            }
            shm_cmd_kind::GENIE_TARGET_UPSERT => {
                let appid = cmd.text_str().trim();
                if !appid.is_empty() && cmd.rect[2] > 0 && cmd.rect[3] > 0 {
                    let rect = smithay::utils::Rectangle::new(
                        (cmd.rect[0], cmd.rect[1]).into(),
                        (cmd.rect[2], cmd.rect[3]).into(),
                    );
                    if let Some(existing) = self
                        .genie_targets
                        .iter_mut()
                        .find(|(id, _)| id.eq_ignore_ascii_case(appid))
                    {
                        existing.1 = rect;
                    } else {
                        self.genie_targets.push((appid.to_owned(), rect));
                    }
                }
            }
            shm_cmd_kind::GENIE_TARGETS_CLEAR => {
                self.genie_targets.clear();
            }
            shm_cmd_kind::KILL_CLIENT => {
                self.kill_client_by_id(cmd.arg0);
            }
            shm_cmd_kind::ANR_WAIT_CLIENT => {
                self.anr_wait_client(cmd.arg0);
            }
            shm_cmd_kind::DISPATCH_ACTION => {
                let raw = cmd.text_str().trim();
                if !raw.is_empty() {
                    let mut parts = raw.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty());
                    if let Some(action) = parts.next() {
                        let args: Vec<String> = parts.map(str::to_owned).collect();
                        self.dispatch_binding(action, &args);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn poll_config(&mut self) {
        self.poll_shm_commands();
        if let Some(child) = self.python_config.as_mut() {
            if let Ok(Some(status)) = child.try_wait() {
                tracing::debug!(?status, "Python configuration process exited");
                self.python_config = None;
                if !status.success() && self.config_error.is_none() {
                    self.set_config_error(format!(
                        "The Python configuration interpreter exited with {status}."
                    ));
                }
            }
        }
        if self.last_config_poll.elapsed() < std::time::Duration::from_millis(250) {
            return;
        }
        self.last_config_poll = std::time::Instant::now();
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let Some(modified) = latest_python_mtime(&path) else {
            return;
        };
        if self.config_mtime.is_none_or(|previous| modified > previous) {
            if self.config_mtime.is_some() {
                tracing::info!(file = %path.display(), "configuration tree changed");
                self.reload_config();
            } else {
                self.config_mtime = Some(modified);
            }
        }
    }

    pub fn reload_config(&mut self) {
        self.start_python_config();
    }

    pub fn stop_python_config(&mut self) {
        if let Some(mut child) = self.python_config.take() {
            let _ = child.kill();

            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) if std::time::Instant::now() >= deadline => break,
                    Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
                }
            }
        }
    }

    pub fn start_python_config(&mut self) {
        let Some(path) = self.config_path.clone() else {
            tracing::info!("no Python configuration found; using defaults");
            return;
        };
        if !path.exists() {
            tracing::warn!(file = %path.display(), "configuration file does not exist");
            return;
        }
        if let Some(mut child) = self.python_config.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let Some(socket) = self.ipc_path().map(std::path::Path::to_path_buf) else {
            tracing::warn!("cannot run Python configuration without an IPC socket");
            return;
        };
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("kit-python-{}", std::process::id()));
        let package = runtime.join("kitwm");
        if let Err(err) = std::fs::create_dir_all(&package) {
            tracing::warn!(
                ?err,
                "cannot create the Python configuration runtime directory"
            );
            return;
        }
        if let Err(err) = std::fs::write(
            package.join("__init__.py"),
            include_str!("../../../python/kitwm/__init__.py"),
        ) {
            tracing::warn!(?err, "cannot write the kitwm Python module");
            return;
        }
        let bootstrap = runtime.join("bootstrap.py");
        if let Err(err) = std::fs::write(&bootstrap, PYTHON_BOOTSTRAP) {
            tracing::warn!(?err, "cannot write the Python bootstrap");
            return;
        }
        let python = std::env::var("KIT_PYTHON").unwrap_or_else(|_| "python3".into());
        let mut command = std::process::Command::new(python);
        reset_child_signal_mask(&mut command);
        command
            .arg(&bootstrap)
            .arg(&path)
            .env("PYTHONPATH", &runtime)
            .env("PYTHONUNBUFFERED", "1")

            .env("PYTHON_JIT", "1")
            .env("KIT_INSTANCE_SIGNATURE", &socket)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit());
        match command.spawn() {
            Ok(child) => {
                tracing::info!(file = %path.display(), "started Python configuration");
                self.python_config = Some(child);
                self.config_mtime = latest_python_mtime(&path);
            }
            Err(err) => {
                tracing::warn!(?err, "cannot start python3 for configuration");
                self.set_config_error(format!(
                    "Could not start the Python configuration interpreter: {err}"
                ));
            }
        }
    }

    pub fn apply_settings(&mut self, mut settings: crate::settings::Settings) {
        settings.sanitize();
        let previous = self.settings.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.apply_settings_inner(settings);
        }));
        if result.is_err() {
            tracing::error!("configuration application panicked; restoring the previous settings");
            self.settings = previous.clone();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.apply_config();
            }));
            self.set_config_error(
                "Configuration application failed; the previous settings were kept.".into(),
            );
        }
    }

    fn apply_settings_inner(&mut self, settings: crate::settings::Settings) {
        let first = self.settings.bindings.is_empty() && !settings.bindings.is_empty();
        let mut expression_error = None;
        for rule in &settings.events {
            if let Some(expression) = &rule.when {
                if let Err(err) = crate::expression::validate(expression) {
                    expression_error = Some(format!(
                        "window event {:?} has an invalid expression: {err}",
                        rule.event
                    ));
                    break;
                }
            }
        }
        let icon_theme_changed =
            self.settings.appearance.icon_theme_priority != settings.appearance.icon_theme_priority;
        let blur_changed = self.settings.effects.blur_enabled != settings.effects.blur_enabled
            || self.settings.effects.blur_passes != settings.effects.blur_passes
            || (self.settings.effects.blur_radius - settings.effects.blur_radius).abs() > 1e-6
            || self.settings.effects.blur_xray != settings.effects.blur_xray
            || self.settings.effects.blur_downsample != settings.effects.blur_downsample
            || self.settings.effects.blur_layers != settings.effects.blur_layers
            || self.settings.effects.blur_layer_xray != settings.effects.blur_layer_xray
            || self.settings.effects.blur_popups != settings.effects.blur_popups
            || (self.settings.effects.blur_noise - settings.effects.blur_noise).abs() > 1e-6
            || self.settings.effects.blur_noise_mono != settings.effects.blur_noise_mono;
        self.settings = settings;
        self.config_error = None;
        self.sync_kde_decoration();
        let scale_changed = self.refresh_output_scale();
        if let Some(output) = self.space.outputs().next() {
            self.output_management_state
                .set_scale(output.current_scale().fractional_scale());
        }
        self.apply_config();
        if blur_changed || scale_changed {
            self.bump_backdrop_version();
        }
        if icon_theme_changed {
            self.icon_cache.clear();
            for view in &mut self.views {
                for client in &mut view.clients {
                    client.titlebar.icon = None;
                    client.titlebar.icon_app_id.clear();
                }
            }
        }
        if let Some(message) = expression_error {
            self.set_config_error(message);
        }
        if first || !self.autostart_ran {
            if self.xdisplay.is_some() || std::env::var_os("KIT_NO_AUTOSTART").is_some() {
                self.run_autostart();
            } else if self.autostart_pending_since.is_none() {

                self.autostart_pending_since = Some(std::time::Instant::now());
            }
        }

        let settings = self.settings.clone();
        let desired_tb: std::collections::HashMap<u64, bool> = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .map(|client| {
                (
                    client.id,
                    self.desired_server_decoration(&client.window),
                )
            })
            .collect();
        let x11_ids = self.managed_x11_ids();
        for view in &mut self.views {
            let active = view.active_tags;
            for client in &mut view.clients {
                let (title, app_id) = window_title(&client.window);
                let rule = settings.rule_for(&app_id, &title);

                let buffer_sized = uses_buffer_content_size(&app_id);
                client.floating =
                    floats_by_default(&settings, rule.as_ref(), &client.window, &x11_ids);
                client.auto_floating = client.floating
                    && floats_by_nature(&settings, rule.as_ref());
                client.fullscreen = !buffer_sized
                    && rule.as_ref().and_then(|r| r.fullscreen).unwrap_or(false);
                if client.fullscreen {
                    if client.fs_since.is_none() {
                        client.fs_since = Some(std::time::Instant::now());
                    }
                } else {
                    client.fs_since = None;
                }
                client.maximized = !buffer_sized
                    && rule.as_ref().and_then(|r| r.maximized).unwrap_or(false);
                client.game_mode = rule.as_ref().and_then(|r| r.game_mode).unwrap_or(false);
                client.overlay = rule.as_ref().and_then(|r| r.overlay).unwrap_or(false);
                client.global = rule.as_ref().and_then(|r| r.global).unwrap_or(false);

                let default_tb = desired_tb.get(&client.id).copied().unwrap_or(true);
                client.titlebar_visible = if buffer_sized {
                    false
                } else {
                    rule.as_ref()
                        .and_then(|r| r.titlebar)
                        .unwrap_or(default_tb)
                };
                if let Some(workspace) = rule.as_ref().and_then(|r| r.workspace) {
                    if workspace > 0 && workspace <= view.tag_count {
                        client.tags = 1 << (workspace - 1);
                        let _ = active;
                    }
                }
            }
        }
        self.arrange_views();
    }

    pub fn sync_kde_decoration(&mut self) {
        let want = self.settings.titlebar.enabled;
        if want == self.kde_decoration_enabled {
            return;
        }
        if want {
            self.kde_decoration_state = KdeDecorationState::new::<Self>(
                &self.display_handle,
                smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration_manager::Mode::Server,
            );
            self.kde_decoration_enabled = true;
        } else {
            self.display_handle
                .disable_global::<Self>(self.kde_decoration_state.global());
            self.kde_decoration_enabled = false;
        }
        tracing::info!(enabled = want, "KDE server decoration global toggled");
    }

    pub fn rebuild_keymap(&mut self) {
        let user_binds_path = crate::keybinds_sync::user_keybinds_path();
        let (press, release) = crate::keybinds_sync::merge_user_keybinds(
            &self.settings.bindings,
            &self.settings.bindrs,
            user_binds_path.as_deref(),
        );
        self.keymap = crate::bindings::Keymap::from_bindings(&press);
        self.effective_bindrs = release;
    }

    pub fn apply_config(&mut self) {
        self.settings_fp = crate::scene::settings_fingerprint(&self.settings);
        self.rebuild_keymap();
        let wanted_xkb = (
            self.settings.input.xkb_layout.clone(),
            self.settings.input.xkb_variant.clone(),
            self.settings.input.xkb_options.clone(),
        );
        if self.applied_xkb != wanted_xkb {
            let layout = wanted_xkb.0.clone();
            let variant = wanted_xkb.1.clone();
            let options = wanted_xkb.2.clone();
            let config = XkbConfig {
                layout: &layout,
                variant: &variant,
                options: Some(options),
                ..Default::default()
            };
            if let Some(keyboard) = self.seat.get_keyboard() {
                match keyboard.set_xkb_config(self, config) {
                    Ok(()) => {
                        self.applied_xkb = wanted_xkb;
                        self.kb_layout_index = 0;
                        self.publish_ipc();
                    }
                    Err(err) => {
                        tracing::warn!(?err, "failed to apply XKB input settings");
                    }
                }
            }
        }
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.change_repeat_info(
                self.settings.input.repeat_rate as i32,
                self.settings.input.repeat_delay as i32,
            );
            let mut mods = keyboard.modifier_state();
            if mods.num_lock != self.settings.input.numlock_by_default {
                mods.num_lock = self.settings.input.numlock_by_default;
                keyboard.set_modifier_state(mods);
                keyboard.advertise_modifier_state(self);
            }
        }
        if self.titlebar_style != self.settings.titlebar {
            self.titlebar_style = self.settings.titlebar.clone();
            self.titlebar_revision = self.titlebar_revision.wrapping_add(1);
        }
        if let Some(fallback) = self.fallback_lock.as_mut() {
            fallback.set_palette(crate::ui::Palette::from_settings(&self.settings.ui));
        }
        tracing::info!(
            bindings = self.keymap.len(),
            skipped = self.keymap.skipped(),
            "compiled key bindings"
        );

        let appearance = &self.settings.appearance;
        let tag_count = appearance.workspace_count.clamp(1, 31);
        let gaps = kit_layout::Gaps::new(
            f64::from(appearance.gap_inner_horizontal),
            f64::from(appearance.gap_inner_vertical),
            f64::from(appearance.gap_outer_horizontal),
            f64::from(appearance.gap_outer_vertical),
        );
        for view in &mut self.views {
            view.tag_count = tag_count;

            let valid = (1_u32 << tag_count) - 1;
            view.active_tags &= valid;

            for client in &mut view.clients {
                if client.special.is_none()
                    && client.tags != 0
                    && client.tags & valid == 0
                {
                    client.tags = 1;
                }
            }
            if view.active_tags == 0 {
                view.active_tags = 1;
            }
            view.options.gaps = gaps;
            view.options.master_count = appearance.master_count;
            view.options.master_factor = appearance.master_factor.clamp(0.1, 0.9);
            view.options.new_is_master = appearance.new_is_master;
            view.options.smart_gaps = appearance.smart_gaps;
            if !self.settings.workspaces.special_names.is_empty() {
                view.special_names = self.settings.workspaces.special_names.clone();
            }
            view.layout = match appearance.layout.as_str() {
                "vertical" => kit_layout::LayoutKind::Vertical,
                "dwindle" => kit_layout::LayoutKind::Dwindle,
                "scroller" => kit_layout::LayoutKind::Scroller,
                "vertical-scroller" => kit_layout::LayoutKind::VerticalScroller,
                "monocle" => kit_layout::LayoutKind::Monocle,
                "grid" => kit_layout::LayoutKind::Grid,
                "vertical-grid" => kit_layout::LayoutKind::VerticalGrid,
                "deck" => kit_layout::LayoutKind::Deck,
                "vertical-deck" => kit_layout::LayoutKind::VerticalDeck,
                "center-master" | "center" => kit_layout::LayoutKind::CenterMaster,
                "right-master" | "right" => kit_layout::LayoutKind::RightMaster,
                "fair" => kit_layout::LayoutKind::Fair,
                "vertical-fair" => kit_layout::LayoutKind::VerticalFair,
                _ => kit_layout::LayoutKind::Horizontal,
            };
        }

        if let Some(view) = self.views.first() {
            for n in 1..=tag_count {
                self.workspaces.ensure_numbered(n);
            }
            for name in &self.settings.workspaces.special_names {
                self.workspaces.ensure_special(name);
            }
            let window_tags: Vec<(u64, u64)> = view
                .clients
                .iter()
                .map(|c| (c.id, u64::from(c.tags)))
                .collect();
            self.workspaces
                .sync_from_tags(&[u64::from(view.active_tags)], &window_tags);
            for client in &view.clients {
                if let Some(special) = &client.special {
                    let ws = self.workspaces.ensure_special(special);
                    self.workspaces.add_window(&ws, client.id);
                }
            }
        }

        {
            use crate::anim_tree::{AnimStyle, Leaf, LeafConfig};
            let fx = &self.settings.effects;
            let mut set = |leaf: Leaf, ms: u32, curve: crate::anim_tree::CurveKind, style: &str, enabled: bool| {
                self.anim.set_leaf_config(LeafConfig {
                    leaf,
                    enabled,
                    speed: ms as f32 / 100.0,
                    curve,
                    style: AnimStyle::parse(style),
                });
            };
            set(Leaf::WindowsIn, fx.open_ms.max(fx.fade_in_ms) as u32, fx.open_curve.to_curve_kind(), &format!("popin {}%", (fx.open_zoom * 100.0).round() as i32), fx.open_ms > 0);
            set(Leaf::WindowsOut, fx.close_ms.max(fx.fade_out_ms) as u32, fx.close_curve.to_curve_kind(), &format!("popin {}%", (fx.close_zoom * 100.0).round() as i32), fx.close_ms > 0);
            set(Leaf::WindowsMove, fx.move_ms as u32, fx.move_curve.to_curve_kind(), "", fx.move_ms > 0);
            set(Leaf::FadeIn, fx.fade_in_ms as u32, fx.fade_in_curve.to_curve_kind(), "", fx.fade_in_ms > 0);
            set(Leaf::FadeOut, fx.fade_out_ms as u32, fx.fade_out_curve.to_curve_kind(), "", fx.fade_out_ms > 0);
            set(Leaf::FadeDim, fx.dim_in_ms.max(fx.dim_out_ms) as u32, fx.dim_in_curve.to_curve_kind(), "", fx.dim_amount > 0.0);
            set(Leaf::Workspaces, self.settings.workspaces.duration as u32, self.settings.workspaces.curve.to_curve_kind(), &self.settings.workspaces.transition.clone(), self.settings.workspaces.duration > 0);
        }

        {
            let content = if self.settings.titlebar.enabled { "1\n" } else { "0\n" };
            if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
                let dir = std::path::PathBuf::from(&runtime);
                let _ = std::fs::write(dir.join("kit-titlebars.enabled"), content);
                let _ = std::fs::write(
                    dir.join(format!("kit-{}-titlebars.enabled", std::process::id())),
                    content,
                );
            }
        }

        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            let dir = std::path::PathBuf::from(&runtime);
            let rules = self.settings.preload_rules_text();
            let _ = std::fs::write(dir.join("kit-preload-rules"), &rules);
            let _ = std::fs::write(
                dir.join(format!("kit-{}-preload-rules", std::process::id())),
                &rules,
            );
        }
        self.refresh_decoration_modes();
        self.arrange_views();
    }

    pub fn add_window(&mut self, window: Window) {
        let (debug_title, debug_app_id) = window_title(&window);
        tracing::info!(title = %debug_title, app_id = %debug_app_id, "add_window");
        let Some(view) = self.views.first() else {
            tracing::warn!("new window without an output");
            return;
        };
        let mut tags = view.active_tags;
        let id = self.next_client_id;
        self.next_client_id += 1;
        let (title, app_id) = window_title(&window);
        let rule = self.settings.rule_for(&app_id, &title);
        let floating = floats_by_default(
            &self.settings,
            rule.as_ref(),
            &window,
            &self.managed_x11_ids(),
        );
        let auto_floating = floating && floats_by_nature(&self.settings, rule.as_ref());
        let client_side = window
            .toplevel()
            .is_some_and(|toplevel| {
                toplevel.with_pending_state(|state| {
                    state.decoration_mode
                        == Some(
                            smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode::ClientSide,
                        )
                })
            });
        let buffer_sized = uses_buffer_content_size(&app_id);
        let titlebar_visible = if buffer_sized {
            false
        } else {
            rule.as_ref()
                .and_then(|rule| rule.titlebar)
                .unwrap_or(!client_side)
        };
        let fullscreen = !buffer_sized
            && rule
                .as_ref()
                .and_then(|rule| rule.fullscreen)
                // X11 windows can ask for this before they are mapped.
                .unwrap_or_else(|| {
                    window
                        .x11_surface()
                        .is_some_and(|surface| surface.is_fullscreen())
                });
        // An overlay draws its own controls where the titlebar would slide in.
        let titlebar_visible = titlebar_visible
            && !(fullscreen
                && window
                    .x11_surface()
                    .is_some_and(|surface| surface.is_decorated()));
        if let Some(workspace) = rule.as_ref().and_then(|rule| rule.workspace) {
            if workspace > 0 && workspace <= view.tag_count {
                tags = 1 << (workspace - 1);
            }
        }

        let is_exe = is_exe_class(&app_id);
        let existing_exe = if is_exe {
            let managed = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| {
                    let (_, class) = window_title(&client.window);
                    class.eq_ignore_ascii_case(&app_id)
                })
                .map(|client| (client.tags, client.special.clone(), true));
            managed.or_else(|| {

                self.x11_or_workspaces.iter().find_map(|(id, owner)| {
                    let window = self.x11_window_for_id(*id)?;
                    let surface = window.x11_surface()?;
                    (!surface.class().is_empty()
                        && surface.class().eq_ignore_ascii_case(&app_id))
                    .then(|| (owner.tags, owner.special.clone(), false))
                })
            })
        } else {
            None
        };
        let had_existing_exe = existing_exe.as_ref().is_some_and(|(_, _, managed)| *managed);
        let mut special = None;
        if let Some((existing_tags, existing_special, _)) = existing_exe {
            tags = existing_tags;
            special = existing_special;
        }
        let Some(view) = self.views.first_mut() else {
            return;
        };
        let foreign = Some(
            self.foreign_toplevel_state
                .new_toplevel::<Self>(title.clone(), app_id.clone()),
        );
        view.clients.push(crate::view::ClientEntry {
            id,
            window: window.clone(),
            tags,
            floating,
            auto_floating,
            fullscreen,
            maximized: !buffer_sized
                && rule
                    .as_ref()
                    .and_then(|rule| rule.maximized)
                    .unwrap_or(false),
            restore: None,
            restore_home: None,
            initial_title: title.clone(),
            initial_class: app_id.clone(),
            last_title: title,
            last_app_id: app_id.clone(),
            style: crate::settings::WindowStyle::default(),
            hover_style: crate::settings::WindowStyle::default(),
            transient_style: crate::settings::WindowStyle::default(),
            maximized_style: crate::settings::WindowStyle::default(),
            fullscreen_style: crate::settings::WindowStyle::default(),
            shadow: None,
            border: None,
            shadow_key: None,
            border_key: None,
            shadow_style_key: None,
            shadow_seen_size: (0, 0),
            shadow_regen_at: None,
            border_style_key: None,
            border_seen_size: (0, 0),
            border_regen_at: None,
            decoration_frozen: false,
            resize_active: false,
            shadow_stale_frames: 0,
            border_stale_frames: 0,
            minimized: false,
            titlebar_visible,
            initial_placement: floating,
            last_float_adopt: None,
            float_adopt_streak: 0,
            geometry_bias: crate::view::GeometryBias::ZERO,
            home: None,
            master_eligible: true,
            frame: None,
            titlebar: crate::titlebar::Bar::new(),
            foreign,
            special,
            fake_fullscreen: false,
            overlay: false,
            global: false,
            group: None,
            noinput: false,
            nofocus: false,
            noanimation: false,
            float_size: None,
            scroller_proportion: 0.0,
            opened_at: Some(std::time::Instant::now()),
            first_presented_at: None,
            first_frame_after: None,
            last_look: crate::view::LastLook::default(),
            z_order: 0,
            game_mode: rule
                .as_ref()
                .and_then(|rule| rule.game_mode)
                .unwrap_or(false),
            closing_since: None,
            close_requested_at: None,
            fs_since: None,
            maximize_anim: None,
            fs_bar: None,
            fs_bar_slide: 0,
            wlr_handles: Vec::new(),
            last_wlr_state: u32::MAX,
            dim_from: 0.0,
            dim_to: 0.0,
            dim_started: None,
            backdrop_below_epoch: 0,
            size_limits: window_size_limits(&window),
            placed: false,
            drawn_size: Size::default(),
            drawn_size_at: None,
            size_reminders: 0,
            unmapped: false,
        });

        if tags != 0 {
            if let Some(ws_id) =
                crate::workspaces::WorkspaceId::numbered(tags.trailing_zeros() + 1)
            {
                self.workspaces.add_window(&ws_id, id);
            }
        }

        let location: Point<i32, Logical> = if floating && !fullscreen {
            let geometry = toplevel_geometry(&window).size;
            let output = self
                .space
                .outputs()
                .next()
                .and_then(|output| self.space.output_geometry(output));
            output.map_or_else(
                || ((100 + (id as i32 % 8) * 24), (100 + (id as i32 % 8) * 24)).into(),
                |output| {
                    let cascade = (id as i32 % 8) * 24;
                    (
                        output.loc.x + (output.size.w - geometry.w) / 2 + cascade,
                        output.loc.y + (output.size.h - geometry.h) / 2 + cascade,
                    )
                        .into()
                },
            )
        } else {
            (0, 0).into()
        };
        self.space
            .map_element(window.clone(), location - window_inset(&window), true);
        self.arrange_views();
        self.emit_window_event("open", &window);
        if floating {
            for view in &mut self.views {
                for client in &mut view.clients {
                    if client.window == window {
                        client.home = Some(location);
                    }
                }
            }
        }
        self.wlr_create_handles(&window);

        let visible_now = self.views.first().is_some_and(|view| {
            view.clients
                .iter()
                .find(|client| client.window == window)
                .is_some_and(|client| view.client_visible_on(client, view.active_tags))
        });
        let focused_same_exe = is_exe
            && self.focused.as_ref().is_some_and(|focused| {
                let (_, class) = window_title(focused);
                class.eq_ignore_ascii_case(&app_id)
            });

        let allow_focus = !is_exe
            || !had_existing_exe
            || focused_same_exe
            || self.focused.is_none();
        if visible_now && allow_focus {
            self.focus_window(Some(window));
        }
    }

    /// The X11 windows that are shown as windows of their own.
    fn managed_x11_ids(&self) -> std::collections::HashSet<u32> {
        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .filter_map(|client| client.window.x11_surface())
            .map(|surface| surface.window_id())
            .collect()
    }

    #[must_use]
    pub fn managed_window_for_surface(&self, surface: &WlSurface) -> Option<Window> {
        use smithay::wayland::seat::WaylandFocus as _;
        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| {
                client
                    .window
                    .wl_surface()
                    .is_some_and(|candidate| candidate.as_ref() == surface)
            })
            .map(|client| client.window.clone())
    }

    pub(crate) fn client_for(&self, window: &Window) -> Option<&crate::view::ClientEntry> {
        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window)
    }

    /// Whether this window has a place in a grid. Such a window can't be pulled
    /// out with the pointer, only moved to another place.
    #[must_use]
    pub fn window_is_in_grid(&self, window: &Window) -> bool {
        self.views.iter().any(|view| {
            matches!(
                view.layout,
                kit_layout::LayoutKind::Grid | kit_layout::LayoutKind::VerticalGrid
            ) && view.clients.iter().any(|client| {
                &client.window == window
                    && !client.floating
                    && !client.fullscreen
                    && !client.fake_fullscreen
            })
        })
    }

    /// The window whose cell a point is in, on the output that shows `window`.
    fn cell_owner_at(
        &self,
        window: &Window,
        point: Point<f64, Logical>,
    ) -> Option<(kit_layout::ClientId, Window)> {
        let view = self
            .views
            .iter()
            .find(|view| view.clients.iter().any(|client| &client.window == window))?;
        let bar = if self.titlebar_style.attached {
            self.titlebar_style.reserved()
        } else {
            0
        };
        let placement = view
            .placements_for(self.layout_area(&view.output)?, view.active_tags, bar)
            .into_iter()
            .find(|placement| {
                let cell = placement.rect;
                (cell.x..cell.right()).contains(&point.x)
                    && (cell.y..cell.bottom()).contains(&point.y)
            })?;
        let client = view.client(placement.id)?;
        Some((client.id, client.window.clone()))
    }

    /// Moves a grid window with the pointer, trading places with whatever window's
    /// cell the pointer enters.
    pub fn drag_tile(
        &mut self,
        window: &Window,
        start: Point<f64, Logical>,
        pointer: Point<f64, Logical>,
    ) {
        if self.tile_drag.is_none() {
            if self.client_for(window).is_some_and(|client| client.maximized) {
                self.apply_set_maximized(window, false);
            }
            let Some(client) = self.client_for(window) else {
                return;
            };
            let (id, Some(frame)) = (client.id, client.frame.clone()) else {
                return;
            };
            let width = f64::from(frame.content.size.w.max(1));
            self.anim.cancel(crate::anim_tree::AnimKey::new(
                id,
                crate::anim_tree::Leaf::WindowsMove,
            ));
            self.tile_drag = Some(TileDrag {
                window: window.clone(),
                pointer,
                hold_x: ((start.x - f64::from(frame.content.loc.x)) / width).clamp(0.0, 1.0),
                hold_y: start.y - f64::from(frame.outer().loc.y),
                over: Some(id),
            });
        }

        let target = self.cell_owner_at(window, pointer);
        let Some(drag) = self.tile_drag.as_mut() else {
            return;
        };
        drag.pointer = pointer;
        let entered = target.as_ref().map(|(id, _)| *id);
        let swap = drag.over != entered;
        drag.over = entered;
        match target {
            Some((_, other)) if swap && &other != window => {
                self.swap_client_order(window, &other);
            }
            _ => self.hold_dragged_tile(),
        }
        self.mark_dirty();
    }

    /// Drops the dragged grid window into its cell.
    pub fn end_tile_drag(&mut self) {
        if self.tile_drag.take().is_some() {
            self.arrange_views();
        }
    }

    /// Keeps the dragged grid window under the pointer instead of in its cell.
    fn hold_dragged_tile(&mut self) {
        let Some(drag) = self.tile_drag.clone() else {
            return;
        };
        let Some(client) = self
            .views
            .iter_mut()
            .flat_map(|view| view.clients.iter_mut())
            .find(|client| client.window == drag.window)
        else {
            self.tile_drag = None;
            return;
        };
        let Some(frame) = client.frame.as_mut() else {
            return;
        };
        let outer = frame.outer();
        let hold = Point::<f64, Logical>::from((
            drag.hold_x * f64::from(outer.size.w),
            drag.hold_y.clamp(0.0, f64::from(outer.size.h)),
        ));
        let offset = (drag.pointer - hold).to_i32_round::<i32>() - outer.loc;
        frame.content.loc += offset;
        if let Some(bar) = frame.bar.as_mut() {
            bar.loc += offset;
        }
        let origin = frame.content.loc - window_inset(&drag.window);
        self.space.relocate_element(&drag.window, origin);
    }

    /// Whether the layout decides this window's size and position.
    #[must_use]
    pub fn window_is_tiled(&self, window: &Window) -> bool {
        self.client_for(window)
            .is_some_and(|client| !client.floating && !client.maximized && !client.fullscreen)
    }

    /// The part of an output that windows are laid out in.
    fn layout_area(&self, output: &Output) -> Option<kit_layout::Rect> {
        let geometry = self.space.output_geometry(output)?;
        let zone = layer_map_for_output(output).non_exclusive_zone();
        Some(kit_layout::Rect::new(
            f64::from(geometry.loc.x + zone.loc.x),
            f64::from(geometry.loc.y + zone.loc.y),
            f64::from(zone.size.w.max(0)),
            f64::from(zone.size.h.max(0)),
        ))
    }

    /// Apps that remember being maximized ask for it again while opening. That
    /// would cover the layout, so it only counts once the window has been shown.
    #[must_use]
    pub fn ignores_startup_maximize(&self, window: &Window) -> bool {
        self.client_for(window)
            .is_some_and(|client| !client.floating && client.first_presented_at.is_none())
    }

    /// Follows what a client says about itself after its window was created:
    /// its size limits, whether it is a dialog, and whether it is showing anything.
    pub fn update_window_constraints(&mut self, window: &Window) {
        let limits = window_size_limits(window);
        let has_buffer = window_root_surface(window).is_some_and(|surface| {
            smithay::backend::renderer::utils::with_renderer_surface_state(&surface, |state| {
                state.buffer_size().is_some()
            })
            .unwrap_or(false)
        });
        let (title, app_id) = window_title(window);
        let rule = self.settings.rule_for(&app_id, &title);
        let floating =
            floats_by_default(&self.settings, rule.as_ref(), window, &self.managed_x11_ids());
        let auto_floating = floating && floats_by_nature(&self.settings, rule.as_ref());
        let Some(client) = self
            .views
            .iter_mut()
            .flat_map(|view| view.clients.iter_mut())
            .find(|client| &client.window == window)
        else {
            return;
        };
        if client.closing_since.is_some() {
            return;
        }

        let mut relayout = false;
        if client.size_limits != limits {
            client.size_limits = limits;
            relayout = !client.floating;
        }
        if !client.placed {
            client.auto_floating = auto_floating;
            if client.floating != floating {
                client.floating = floating;
                if floating {
                    // Forget the cell it was given, so it can pick its own size.
                    client.initial_placement = true;
                    client.home = None;
                    client.frame = None;
                    // X11 windows were already resized to the cell, so that isn't their choice.
                    client.float_size = (window.x11_surface().is_some()
                        && is_fixed_size(limits.0, limits.1))
                    .then_some(limits.1);
                    if let Some(toplevel) = window.toplevel().filter(|_| !client.fullscreen) {
                        toplevel.with_pending_state(|state| {
                            state.size = None;
                            set_tiled_state(state, false);
                        });
                    }
                }
                relayout = true;
            }
            client.placed = has_buffer;
        } else if client.auto_floating && client.floating && !floating {
            // It opened at a fixed size, like a splash screen, and can be resized now.
            client.floating = false;
            client.auto_floating = false;
            client.initial_placement = false;
            client.float_size = None;
            relayout = true;
        }
        // X11 reports unmapping itself.
        let unmapped = client.placed && !has_buffer && window.x11_surface().is_none();
        let visibility_changed = client.unmapped != unmapped;
        if visibility_changed && unmapped && can_animate_close(&self.settings, client) {
            // Fades out like a closing window. `finish_closing` finds out
            // whether the client only hid it.
            client.closing_since = Some(std::time::Instant::now());
            client.close_requested_at = client.closing_since;
            self.focus_after_close(window);
            self.arrange_views();
            return;
        }
        client.unmapped = unmapped;
        if visibility_changed && !unmapped {
            client.first_presented_at = None;
        }

        if relayout || visibility_changed {
            self.arrange_views();
        }
        if visibility_changed {
            if !unmapped {
                self.focus_window(Some(window.clone()));
            } else if self.focused.as_ref() == Some(window) {
                self.focused = None;
                let next = self
                    .views
                    .iter()
                    .flat_map(|view| view.visible().into_iter().rev())
                    .map(|client| client.window.clone())
                    .next();
                self.focus_window_inner(next, false);
            }
        }
    }

    /// Where a point on a window's surface is on screen.
    #[must_use]
    pub fn surface_point_on_screen(
        &self,
        window: &Window,
        point: Point<f64, Logical>,
    ) -> Option<Point<f64, Logical>> {
        self.views.iter().find_map(|view| {
            let client = view.clients.iter().find(|client| &client.window == window)?;
            Some(crate::window_frame::surface_point_on_screen(
                client.frame.as_ref()?.content,
                toplevel_geometry(window),
                client.resize_active,
                view.output.current_scale().fractional_scale(),
                point,
            ))
        })
    }

    /// Keeps a window's content at its frame when the client changes how wide its
    /// shadow is. It only tells us with its first buffer, after it was placed.
    pub fn follow_window_inset(&mut self, window: &Window) {
        let Some(content) = self
            .client_for(window)
            .filter(|client| !client.resize_active && client.maximize_anim.is_none())
            .and_then(|client| client.frame.as_ref())
            .map(|frame| frame.content.loc)
        else {
            return;
        };
        let origin = content - window_inset(window);
        if self.space.element_location(window).is_some_and(|at| at != origin) {
            self.space.relocate_element(window, origin);
        }
    }

    /// Reminds a client of its size when it resized itself inside the layout. It
    /// would otherwise stay stretched over its cell. A client that keeps going
    /// back to its own size is left alone after a few tries.
    pub fn hold_layout_size(&mut self, window: &Window) {
        const MAX_REMINDERS: u8 = 8;
        const FORGIVE_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

        let Some(toplevel) = window.toplevel() else {
            return;
        };
        if !crate::scene::window_has_buffer(window) || window_uses_buffer_content_size(window) {
            return;
        }
        let drawn = toplevel_geometry(window).size;
        let Some(client) = self
            .views
            .iter_mut()
            .flat_map(|view| view.clients.iter_mut())
            .find(|client| &client.window == window)
        else {
            return;
        };
        if !layout_decides_size(client) || client.resize_active {
            return;
        }
        // Only once it has answered the latest size, or this is just an old frame.
        let wanted = toplevel.with_pending_state(|state| state.size);
        let answered = toplevel.with_committed_state(|state| state.and_then(|state| state.size));
        let Some(wanted) = wanted.filter(|_| wanted == answered) else {
            return;
        };
        if client.drawn_size == drawn {
            return;
        }
        client.drawn_size = drawn;
        let now = std::time::Instant::now();
        if client
            .drawn_size_at
            .replace(now)
            .is_none_or(|at| now.duration_since(at) > FORGIVE_AFTER)
        {
            client.size_reminders = 0;
        }
        if sizes_near(drawn, wanted, GEOMETRY_ROUNDING_TOLERANCE)
            || client.size_reminders >= MAX_REMINDERS
        {
            return;
        }
        client.size_reminders += 1;
        // SDL ignores a size it was already given, so go through another one.
        toplevel.with_pending_state(|state| {
            state.size = Some(Size::from((wanted.w, (wanted.h - 1).max(1))));
        });
        toplevel.send_configure();
        toplevel.with_pending_state(|state| state.size = Some(wanted));
        toplevel.send_configure();
    }

    /// Takes a window out of the layout for a drag that started at `pointer`.
    pub fn float_for_drag(&mut self, window: &Window, pointer: Point<f64, Logical>) {
        let Some(before) = self.window_frame(window) else {
            return;
        };
        for client in self.views.iter_mut().flat_map(|view| &mut view.clients) {
            if &client.window == window {
                client.home = Some(before.content.loc);
            }
        }
        self.float_window(window);
        let Some(after) = self.window_frame(window) else {
            return;
        };
        // It may have gone back to a smaller floating size, away from the pointer.
        let offset = drag_offset(before.outer(), after.outer(), pointer);
        if offset != Point::default() {
            self.move_window_frame(window, after.content.loc + offset);
        }
    }

    pub fn update_floating_geometry(
        &mut self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) {
        use smithay::wayland::seat::WaylandFocus as _;
        let mut target = None;
        for view in &self.views {
            for client in &view.clients {
                if !client.floating || client.minimized {
                    continue;
                }
                if client
                    .window
                    .wl_surface()
                    .is_some_and(|window_surface| window_surface.as_ref() == surface)
                {
                    target = Some((
                        client.window.clone(),
                        client.initial_placement,
                        client.id,
                    ));
                }
            }
        }
        let Some((window, initial, client_id)) = target else {
            return;
        };
        let reported = toplevel_geometry(&window).size;
        let mut size = reported;
        if size.w <= 0 || size.h <= 0 {
            return;
        }

        if initial && (size.w < 8 || size.h < 8) {
            return;
        }

        let seen_now = toplevel_geometry(&window);
        let surface_changed = self
            .seen_window_geometry
            .insert(client_id, seen_now)
            .is_none_or(|previous| previous != seen_now);
        if initial {

            if !window_uses_buffer_content_size(&window)
                && let Some(saved) = self.saved_size_for(&window)
            {
                let clamped = clamp_window_size(&window, saved);
                let x11_loc = self.window_frame(&window).map_or_else(
                    || self.space.element_location(&window).unwrap_or_default(),
                    |frame| frame.content.loc,
                );
                configure_window(&window, clamped, false, false, x11_loc);
                size = clamped;
                for view in &mut self.views {
                    for client in &mut view.clients {
                        if client.window == window {
                            client.float_size = Some(clamped);
                            client.last_float_adopt = None;
                            client.float_adopt_streak = 0;
                            self.geometry_configure_guard.insert(
                                client.id,
                                (
                                    clamped,
                                    std::time::Instant::now()
                                        + std::time::Duration::from_secs(2),
                                ),
                            );
                            if let Some(frame) = &mut client.frame {
                                frame.content.size = clamped;
                            }
                        }
                    }
                }
            }
            let output = self
                .space
                .outputs()
                .next()
                .and_then(|output| self.space.output_geometry(output));
            let size = clamp_window_size(&window, size);
            let mut new_home = None;
            if let Some(output) = output {
                let cascade = (window.id() as i32 % 8) * 24;
                let location: Point<i32, Logical> = (
                    output.loc.x + (output.size.w - size.w) / 2 + cascade,
                    output.loc.y + (output.size.h - size.h) / 2 + cascade,
                )
                    .into();
                self.space
                    .relocate_element(&window, location - window_inset(&window));
                new_home = Some(location);
            }
            for view in &mut self.views {
                for client in &mut view.clients {
                    if client.window == window {
                        client.initial_placement = false;
                        if let Some(location) = new_home {
                            client.home = Some(location);
                        }
                    }
                }
            }
        }

        let mut bias = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.id == client_id)
            .map_or(crate::view::GeometryBias::ZERO, |client| client.geometry_bias);
        let current_frame = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.id == client_id)
            .and_then(|client| {
                client
                    .float_size
                    .filter(|size| size.w > 0 && size.h > 0)
                    .or_else(|| {
                        client
                            .frame
                            .as_ref()
                            .map(|frame| frame.content.size)
                            .filter(|size| size.w > 0 && size.h > 0)
                    })
            });
        if !self.edge_resize_active {
            let now = std::time::Instant::now();
            let guard = self.geometry_configure_guard.get(&client_id).copied();
            let mut guard_matched = false;
            if let Some((guard_target, deadline)) = guard {
                let expired = deadline <= now;
                let expected = size_plus_bias(guard_target, bias);
                if reported == expected {
                    guard_matched = true;
                } else if sizes_near(
                    reported,
                    expected,
                    GEOMETRY_ROUNDING_TOLERANCE,
                ) {
                    let candidate = size_difference(reported, guard_target);
                    if plausible_geometry_bias(candidate) {
                        bias = candidate;
                        guard_matched = true;
                    }
                }
                if guard_matched || expired {
                    self.geometry_configure_guard.remove(&client_id);
                }
            }
            let guard_active = self.geometry_configure_guard.contains_key(&client_id);
            let recently_configured = self
                .geometry_configure_history
                .get(&client_id)
                .is_some_and(|history| {
                    reported_matches_configure_history(history, reported, bias, now)
                });

            let adopt_state = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| client.id == client_id)
                .map_or((None, 0u8), |client| {
                    (client.last_float_adopt, client.float_adopt_streak)
                });
            let recent_adopt = adopt_state.0.is_some_and(|at| {
                now.checked_duration_since(at).unwrap_or_default()
                    < GEOMETRY_ADOPT_STREAK_WINDOW
            });
            let adopt_due = adopt_state
                .0
                .is_none_or(|at| at.elapsed() >= std::time::Duration::from_millis(8));
            let adopt_allowed =
                !recent_adopt || adopt_state.1 < GEOMETRY_MAX_ADOPT_STREAK;
            if !guard_active && !guard_matched {
                let mut new_bias = bias;
                let mut adopt_frame = None;
                if let Some(current) = current_frame {
                    let expected_current = size_plus_bias(current, bias);
                    if sizes_near(
                        reported,
                        expected_current,
                        GEOMETRY_ROUNDING_TOLERANCE,
                    ) {

                        let candidate = size_difference(reported, current);
                        if plausible_geometry_bias(candidate) {
                            new_bias = candidate;
                        }
                    } else {
                        let proposed = clamp_window_size(
                            &window,
                            size_without_bias(reported, bias),
                        );
                        if sizes_near(
                            proposed,
                            current,
                            GEOMETRY_ROUNDING_TOLERANCE,
                        ) {
                            let candidate = size_difference(reported, current);
                            if plausible_geometry_bias(candidate) {
                                new_bias = candidate;
                            }
                        } else if surface_changed
                            && adopt_due
                            && adopt_allowed
                            && !recently_configured
                        {
                            adopt_frame = Some(proposed);
                        }
                    }
                } else if surface_changed
                    && adopt_due
                    && adopt_allowed
                    && !recently_configured
                {
                    adopt_frame = Some(clamp_window_size(
                        &window,
                        size_without_bias(reported, bias),
                    ));
                }
                bias = new_bias;
                if let Some(frame_size) = adopt_frame {
                    let mut applied = false;
                    for view in &mut self.views {
                        for client in &mut view.clients {
                            if client.window == window
                                && client.floating
                                && !client.maximized
                                && !client.fullscreen
                            {
                                client.float_size = Some(frame_size);
                                client.float_adopt_streak = if recent_adopt {
                                    client.float_adopt_streak.saturating_add(1)
                                } else {
                                    1
                                };
                                client.last_float_adopt = Some(now);
                                if let Some(frame) = &mut client.frame {
                                    frame.content.size = frame_size;
                                }
                                applied = true;
                            }
                        }
                    }
                    if applied {

                        self.geometry_configure_guard.insert(
                            client_id,
                            (
                                frame_size,
                                now + std::time::Duration::from_secs(2),
                            ),
                        );
                    }
                }
            }
        }
        for view in &mut self.views {
            for client in &mut view.clients {
                if client.id == client_id {
                    client.geometry_bias = bias;
                }
            }
        }
        self.remember_window_size(&window);
        self.flush_window_sizes(false);
        self.arrange_views();
    }

    fn cleanup_window_state(&mut self, window: &Window) {
        for view in &mut self.views {
            for client in &mut view.clients {
                if &client.window == window {
                    self.seen_window_geometry.remove(&client.id);
                    self.geometry_configure_guard.remove(&client.id);
                    self.geometry_configure_history.remove(&client.id);
                    self.backdrop_cache.remove(&client.id);
                    self.anr_ping_pending.remove(&client.id);
                    self.anr_snooze_until.remove(&client.id);
                    if self.anr_active.as_ref().is_some_and(|a| a.client_id == client.id) {
                        self.anr_active = None;
                        self.anr_seq = self.anr_seq.wrapping_add(1);
                    }
                    if let Some(handle) = client.foreign.take() {
                        handle.send_closed();
                    }
                    for handle in client.wlr_handles.drain(..) {
                        handle.closed();
                    }
                }
            }
        }
    }

    fn detach_window(&mut self, window: &Window) {
        self.cleanup_window_state(window);
        for view in &mut self.views {
            if let Some(cid) = view
                .clients
                .iter()
                .find(|client| &client.window == window)
                .map(|client| client.id)
            {
                self.workspaces.remove_window(cid);
            }
            view.clients.retain(|client| &client.window != window);
        }
        self.genie_minimized.retain(|entry| &entry.window != window);
        if self
            .genie
            .as_ref()
            .is_some_and(|animation| &animation.window == window)
        {
            self.genie = None;
        }
        self.space.unmap_elem(window);
        if let Some(x11) = window.x11_surface() {
            let id = x11.window_id();
            self.x11_or_above.remove(&id);
            self.x11_or_workspaces.remove(&id);
        }
        if self.focused.as_ref() == Some(window) {
            self.focused = None;
            let next = self
                .views
                .iter()
                .flat_map(|view| view.visible().into_iter().rev())
                .map(|client| client.window.clone())
                .next();
            self.focus_window_inner(next, false);
        }
    }

    pub fn finish_closing(&mut self, window: &Window) {
        /// Time a client gets to close before its window is shown again.
        const CLOSE_GRACE: std::time::Duration = std::time::Duration::from_millis(1500);

        use smithay::utils::IsAlive as _;
        let refused = self
            .client_for(window)
            .and_then(|client| client.close_requested_at)
            .filter(|_| window.alive());
        if let Some(asked) = refused {
            if crate::scene::window_has_buffer(window) && asked.elapsed() < CLOSE_GRACE {
                return;
            }
            self.cancel_closing(window);
            return;
        }
        self.closing_snapshots.retain(|(w, _)| w != window);
        self.detach_window(window);
        self.arrange_views();
    }

    /// Takes back a window that did not close. It shows again unless its client hid it.
    pub fn cancel_closing(&mut self, window: &Window) {
        self.closing_snapshots.retain(|(w, _)| w != window);
        let Some(client) = self
            .views
            .iter_mut()
            .flat_map(|view| view.clients.iter_mut())
            .find(|client| &client.window == window)
        else {
            return;
        };
        client.closing_since = None;
        client.close_requested_at = None;
        // It has faded already. Noted here, so that hiding does not count as news and make it
        // fade a second time.
        client.unmapped = client.placed
            && window.x11_surface().is_none()
            && !crate::scene::window_has_buffer(window);
        self.update_window_constraints(window);
        self.arrange_views();
        if self
            .client_for(window)
            .is_some_and(|client| !client.unmapped && !client.minimized)
            && crate::scene::window_has_buffer(window)
        {
            self.focus_window(Some(window.clone()));
        }
        self.publish_ipc();
    }

    /// Whether a window is fading out after it was asked to close.
    #[must_use]
    pub fn close_pending(&self, window: &Window) -> bool {
        self.client_for(window)
            .is_some_and(|client| client.close_requested_at.is_some())
    }

    pub fn prune_dead_windows(&mut self) {
        use smithay::utils::IsAlive as _;
        let dead_managed: Vec<Window> = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .filter(|client| !client.window.alive())
            // Already on its way out: `finish_closing` drops it when it has faded.
            .filter(|client| client.closing_since.is_none() || client.close_requested_at.is_some())
            .map(|client| client.window.clone())
            .collect();
        let mut changed = false;
        for window in dead_managed {
            self.remove_window(&window);
            changed = true;
        }
        let dead_space: Vec<Window> = self
            .space
            .elements()
            .filter(|window| !window.alive())
            .cloned()
            .collect();
        for window in dead_space {
            if let Some(x11) = window.x11_surface() {
                let id = x11.window_id();
                self.x11_or_above.remove(&id);
                self.x11_or_workspaces.remove(&id);
            }
            self.space.unmap_elem(&window);
            changed = true;
        }
        if changed {
            self.reorder_or_windows();
            self.mark_dirty();
        }
    }

    #[must_use]
    pub fn or_window_visible(&self, window: &Window) -> bool {
        let Some(surface) = window.x11_surface() else {
            return true;
        };
        if !surface.is_override_redirect() {
            return true;
        }
        let Some(owner) = self.x11_or_workspaces.get(&surface.window_id()) else {
            return true;
        };
        let Some(view) = self.views.first() else {
            return true;
        };
        match &view.active_special {
            Some(active) => owner.special.as_deref() == Some(active.as_str()),
            None => owner.special.is_none() && owner.tags & view.active_tags != 0,
        }
    }

    fn size_memory_key(window: &Window) -> (String, String) {
        let (title, app) = window_title(window);
        let title = if title.is_empty() { app.clone() } else { title };
        (app, title)
    }

    pub fn saved_size_for(&self, window: &Window) -> Option<Size<i32, Logical>> {
        self.saved_sizes
            .get(&Self::size_memory_key(window))
            .and_then(|&(w, h)| (w >= 8 && h >= 8).then_some(Size::from((w, h))))
    }

    pub fn remember_window_size(&mut self, window: &Window) {
        let size = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window)
            .filter(|client| {
                client.floating
                    && !client.maximized
                    && !client.fullscreen
                    && !client.minimized
                    && client.closing_since.is_none()
            })
            .and_then(|client| {
                client
                    .float_size
                    .or_else(|| client.frame.as_ref().map(|frame| frame.content.size))
            })
            .filter(|size| size.w >= 8 && size.h >= 8);
        let Some(size) = size else {
            return;
        };
        let key = Self::size_memory_key(window);
        let entry = (size.w, size.h);
        if self.saved_sizes.get(&key) != Some(&entry) {
            self.saved_sizes.insert(key, entry);
            self.sizes_dirty = true;
        }
    }

    pub fn flush_window_sizes(&mut self, force: bool) {
        if !self.sizes_dirty {
            return;
        }
        if !force
            && self
                .last_sizes_write
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(2))
        {
            return;
        }
        let Some(path) = window_sizes_path() else {
            return;
        };
        let entries: Vec<serde_json::Value> = self
            .saved_sizes
            .iter()
            .map(|((app, title), (w, h))| {
                serde_json::json!({"app": app, "title": title, "w": w, "h": h})
            })
            .collect();
        let data = serde_json::Value::Array(entries).to_string();
        let tmp = path.with_extension("json.tmp");
        let write = (|| -> std::io::Result<()> {
            if let Some(parent) = tmp.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&tmp, data)?;
            std::fs::rename(&tmp, &path)
        })();
        match write {
            Ok(()) => {
                self.sizes_dirty = false;
                self.last_sizes_write = Some(std::time::Instant::now());
            }
            Err(err) => {
                tracing::warn!(?err, path = %path.display(), "window size persistence failed");
            }
        }
    }

    pub fn remove_window(&mut self, window: &Window) {
        use smithay::utils::IsAlive as _;
        let found = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window)
            .map(|client| {
                (
                    !client.noanimation,
                    client.game_mode_active(),
                    client.frame.is_some(),
                    client.closing_since.is_some() || !client.last_look.elements.is_empty(),
                )
            });
        let Some((animation_allowed, game_mode, has_frame, has_ghost)) = found else {

            if let Some(x11) = window.x11_surface() {
                let id = x11.window_id();
                self.x11_or_above.remove(&id);
                self.x11_or_workspaces.remove(&id);
            }
            self.space.unmap_elem(window);
            return;
        };
        self.remember_window_size(window);
        self.flush_window_sizes(true);
        self.cleanup_window_state(window);
        self.emit_window_event("close", window);

        let animate_close = self.settings.effects.close_ms > 0
            && animation_allowed
            && !game_mode
            && has_frame
            && (window.alive() || has_ghost);
        if animate_close {
            for view in &mut self.views {
                for client in &mut view.clients {
                    if &client.window == window {
                        client.close_requested_at = None;
                        client.closing_since.get_or_insert_with(std::time::Instant::now);
                    }
                }
            }
            self.focus_after_close(window);
            self.arrange_views();
            return;
        }
        self.detach_window(window);
        self.arrange_views();
    }

    pub fn publish_shm_state(&self) {
        let Some(atomical) = &self.atomical else {
            return;
        };
        let Ok(mut writer) = atomical.lock() else {
            return;
        };
        let layouts = self.keyboard_layouts();
        let index = self.kb_layout_index.min(layouts.len().saturating_sub(1));
        let layout = layouts.get(index).copied().unwrap_or("us");

        let primary_view = self
            .focused
            .as_ref()
            .and_then(|win| {
                self.views
                    .iter()
                    .find(|v| v.clients.iter().any(|c| &c.window == win))
            })
            .or_else(|| self.views.first());
        let (active_tags_mask, occupied_tags_mask, tag_count, monitor_name, active_special) =
            match primary_view {
                Some(view) => {
                    let occupied = view
                        .clients
                        .iter()
                        .filter(|c| c.special.is_none())
                        .fold(0u32, |acc, c| acc | c.tags);
                    (
                        view.active_tags,
                        occupied,
                        view.tag_count,
                        view.output.name(),
                        view.active_special.as_deref().unwrap_or("").to_owned(),
                    )
                }
                None => (1, 0, 9, String::new(), String::new()),
            };

        let output_count = self.views.len().max(1) as u32;
        let fullscreen = u8::from(
            self.views
                .iter()
                .flat_map(|v| v.clients.iter())
                .any(|c| c.fullscreen && !c.minimized),
        );
        let locked = u8::from(self.session_locked);
        let inhibitors = self.idle_inhibited_surfaces.len() as u32;

        let focused_meta: Option<(u64, String, String)> = self.focused.as_ref().and_then(|win| {
            let (title, app_id) = window_title(win);
            self.views
                .iter()
                .flat_map(|v| v.clients.iter())
                .find(|c| &c.window == win)
                .map(|c| (c.id, title, app_id))
        });

        let mut summaries = Vec::with_capacity(
            self.views
                .iter()
                .map(|v| v.clients.len())
                .sum::<usize>()
                .min(atomical::MAX_SHM_CLIENTS),
        );
        'clients: for view in &self.views {
            let mon = view.output.name();
            for client in &view.clients {
                if summaries.len() >= atomical::MAX_SHM_CLIENTS {
                    break 'clients;
                }
                let (title, app_id) = window_title(&client.window);
                let location = client
                    .frame
                    .as_ref()
                    .map(|frame| frame.content.loc)
                    .or_else(|| self.space.element_location(&client.window));
                let size = client
                    .frame
                    .as_ref()
                    .map(|frame| frame.content.size)
                    .unwrap_or_else(|| toplevel_geometry(&client.window).size);
                let pid = window_root_surface(&client.window)
                    .and_then(|surface| {
                        use smithay::reexports::wayland_server::Resource as _;
                        surface.client()
                    })
                    .and_then(|c| c.get_credentials(&self.display_handle).ok())
                    .map_or(0, |cred| cred.pid.max(0) as u32);
                let z_order = self
                    .space
                    .elements()
                    .position(|w| w == &client.window)
                    .map_or(client.z_order as u32, |i| i as u32);
                let mut flags = 0u16;
                if self.focused.as_ref() == Some(&client.window) {
                    flags |= atomical::client_flags::FOCUSED;
                }
                if client.minimized {
                    flags |= atomical::client_flags::MINIMIZED;
                }
                if client.floating {
                    flags |= atomical::client_flags::FLOATING;
                }
                if client.fullscreen {
                    flags |= atomical::client_flags::FULLSCREEN;
                }
                if client.maximized {
                    flags |= atomical::client_flags::MAXIMIZED;
                }
                if client.special.as_deref() == Some("scratchpad") {
                    flags |= atomical::client_flags::SCRATCHPAD;
                }
                if !self.anr_snooze_until.contains_key(&client.id)
                    && self
                        .anr_ping_pending
                        .get(&client.id)
                        .is_some_and(|sent| sent.elapsed() >= Self::ANR_TIMEOUT)
                {
                    flags |= atomical::client_flags::UNRESPONSIVE;
                }
                let tags_mask = if client.special.is_some() {
                    0
                } else {
                    client.tags
                };
                let mut summary = atomical::ShmClientSummary {
                    id: client.id,
                    pid,
                    tags_mask,
                    x: location.map_or(0, |p| p.x),
                    y: location.map_or(0, |p| p.y),
                    width: size.w.max(0) as u32,
                    height: size.h.max(0) as u32,
                    z_order,
                    flags,
                    ..Default::default()
                };
                summary.set_strings(&app_id, &title, &mon);
                summaries.push(summary);
            }
        }

        let fx = &self.settings.effects;
        let blur = atomical::ShmBlurSettings {
            enabled: u8::from(fx.blur_enabled),
            xray: u8::from(fx.blur_xray),
            layers: u8::from(fx.blur_layers),
            layer_xray: u8::from(fx.blur_layer_xray),
            popups: u8::from(fx.blur_popups),
            noise_mono: u8::from(fx.blur_noise_mono),
            passes: fx.blur_passes,
            downsample: u8::from(fx.blur_downsample),
            radius: fx.blur_radius as f32,
            noise: fx.blur_noise as f32,
        };

        writer.update(|s| {
            s.client_rev = s.client_rev.wrapping_add(1);
            s.workspace_rev = s.workspace_rev.wrapping_add(1);
            s.output_count = output_count;
            s.fullscreen = fullscreen;
            s.locked = locked;
            s.inhibitor_count = inhibitors;
            s.set_workspace_state(
                active_tags_mask,
                occupied_tags_mask,
                0,
                tag_count,
                &monitor_name,
                &active_special,
            );
            s.set_kb_layout(layout);
            s.blur = blur;
            if let Some((id, ref title, ref app_id)) = focused_meta {
                s.set_focused_window(id, title, app_id);
            } else {
                s.set_focused_window(0, "", "");
            }
            if let Some(ref anr) = self.anr_active {
                let mut ev = atomical::AnrEvent {
                    seq: anr.seq,
                    client_id: anr.client_id,
                    pid: anr.pid,
                    elapsed_secs: anr.since.elapsed().as_secs().min(u16::MAX as u64) as u16,
                    active: 1,
                    ..Default::default()
                };
                ev.set_strings(&anr.title, &anr.app_id);
                s.anr = ev;
            } else {
                s.anr = atomical::AnrEvent {
                    seq: self.anr_seq,
                    active: 0,
                    ..Default::default()
                };
            }
            s.set_clients(&summaries);
        });
        drop(writer);
        self.wake_shell();
    }

    pub fn publish_ipc(&self) {
        self.publish_shm_state();
        if let Some(ipc) = &self.ipc {
            ipc.events().publish("changed".to_string());
        }
    }

    fn publish_ipc_throttled(&mut self) {
        self.publish_shm_state();
        if self.last_ipc_publish.elapsed() >= std::time::Duration::from_millis(50) {
            self.last_ipc_publish = std::time::Instant::now();
            if let Some(ipc) = &self.ipc {
                ipc.events().publish("changed".to_string());
            }
        }
    }

    pub fn mark_dirty(&mut self) {
        self.motion_pure_cursor = false;
        self.needs_redraw = true;
        if let Some(ping) = &self.redraw_ping {
            ping.ping();
        }
    }

    #[must_use]
    pub fn frame_needed(&self) -> bool {
        let now = std::time::Instant::now();
        if self
            .geometry_settle_until
            .is_some_and(|deadline| deadline > std::time::Instant::now())
        {
            return true;
        }

        let (capture_due, shm_capture_pending) = {
            use smithay::backend::renderer::{BufferType, buffer_type};
            let dmabuf_pending = self
                .pending_captures
                .iter()
                .any(|p| matches!(buffer_type(&p.frame.buffer()), Some(BufferType::Dma)))
                || self
                    .pending_wlr_captures
                    .iter()
                    .any(|p| matches!(buffer_type(&p.buffer), Some(BufferType::Dma)));
            let shm_pending = self.pending_shm.is_some()
                || self
                    .pending_captures
                    .iter()
                    .any(|p| matches!(buffer_type(&p.frame.buffer()), Some(BufferType::Shm)))
                || self
                    .pending_wlr_captures
                    .iter()
                    .any(|p| matches!(buffer_type(&p.buffer), Some(BufferType::Shm)));
            (
                dmabuf_pending
                    && now.checked_duration_since(self.last_present_at).unwrap_or_default()
                        >= self.present_interval,
                shm_pending,
            )
        };
        if self.needs_redraw
            || capture_due
            || shm_capture_pending
            || self.backdrop_retry_at.is_some_and(|at| now >= at)
            || !self.pending_exports.is_empty()
            || !self.pending_window_exports.is_empty()
            || self.overview.is_some()
            || self.switcher.is_some()
            || self.dnd_icon.is_some()
            || self.pending_maximize.is_some()
            || self.pending_workspace_switch.is_some()
            || self.pending_minimize.is_some()
            || self.workspace_transition.is_some()
            || self.genie.as_ref().is_some_and(|genie| genie.is_active())
            || self.views.iter().any(|v| {
                v.visible().iter().any(|c| {
                    c.titlebar_visible && c.titlebar.marquee_active(&self.titlebar_style)
                })
            })
            || self.layer_seen_at.values().any(|t| {
                now.checked_duration_since(*t).unwrap_or_default()
                    < self
                        .anim
                        .config_for(crate::anim_tree::Leaf::FadeLayersIn)
                        .duration()
            })
        {
            return true;
        }
        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .any(|client| {
                client.fs_bar.is_some()
                    || client.titlebar.hover_animating()
                    || client.maximize_anim.is_some()
                    || dim_progress(client, &self.settings, now) != client.dim_to
                    || self
                        .anim
                        .get(crate::anim_tree::AnimKey::new(
                            client.id,
                            crate::anim_tree::Leaf::WindowsMove,
                        ))
                        .is_some()
                    || client.closing_since.is_some()
                    || window_is_opening(client, &self.settings, now)
            })
    }

    pub fn arrange_views(&mut self) {
        self.mark_dirty();
        let transition = self.workspace_transition.clone();

        let pre_frames: Vec<(Window, crate::view::WindowFrame)> =
            if self.settings.effects.move_ms > 0
                && transition.is_none()
                && !self.edge_resize_active
            {
                self.views
                    .iter()
                    .flat_map(|view| view.clients.iter())
                    .filter_map(|client| {
                        client
                            .frame
                            .as_ref()
                            .map(|frame| (client.window.clone(), frame.clone()))
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let mut wanted: Vec<Wanted> = Vec::new();
        let mut seen: Vec<Window> = Vec::new();

        for (view_index, view) in self.views.iter().enumerate() {
            let Some(output_geo) = self.space.output_geometry(&view.output) else {
                continue;
            };
            let Some(area) = self.layout_area(&view.output) else {
                continue;
            };
            let sets: Vec<(u32, (i32, i32))> = if view_index == 0 {
                match transition.as_ref() {

                    Some(transition) if transition.fade_snapshot => {
                        vec![(transition.new_tags, transition.new_offset())]
                    }
                    Some(transition) => vec![
                        (transition.old_tags, transition.old_offset()),
                        (transition.new_tags, transition.new_offset()),
                    ],
                    None => vec![(view.active_tags, (0, 0))],
                }
            } else {
                vec![(view.active_tags, (0, 0))]
            };

            for (mask, (dx, dy)) in sets {
                let cell_bar = if self.titlebar_style.attached {
                    self.titlebar_style.reserved()
                } else {
                    0
                };
                // A new window is told its cell at once, but the others only make
                // room when it has something to show.
                let mut placements = view.placements_for(area, mask, cell_bar);
                let waiting: Vec<_> = placements
                    .iter()
                    .map(|placement| placement.id)
                    .filter(|id| {
                        view.client(*id)
                            .is_some_and(|client| !crate::scene::window_has_buffer(&client.window))
                    })
                    .collect();
                if !waiting.is_empty() {
                    let shown = view.placements_where(area, mask, cell_bar, |client| {
                        !waiting.contains(&client.id)
                    });
                    placements.retain(|placement| waiting.contains(&placement.id));
                    placements.extend(shown);
                }
                for placement in placements {
                    let Some(client) = view.client(placement.id) else {
                        continue;
                    };
                    if seen.contains(&client.window) {
                        continue;
                    }
                    let x = placement.rect.x.round() as i32 + dx;
                    let y = placement.rect.y.round() as i32 + dy;
                    let w = placement.rect.w.round().max(1.0) as i32;
                    let h = placement.rect.h.round().max(1.0) as i32;
                    let has_bar = client.titlebar_visible && !client.game_mode_active();
                    let max = if window_uses_buffer_content_size(&client.window) {
                        buffer_sized_window_size(toplevel_geometry(&client.window).size)
                            .unwrap_or_default()
                    } else {
                        client.size_limits.1
                    };
                    let outer = fit_in_cell(
                        Rectangle::new((x, y).into(), (w, h).into()),
                        max,
                        if has_bar { cell_bar } else { 0 },
                    );
                    let bar_height = if has_bar {
                        self.titlebar_style
                            .reserved()
                            .min(outer.size.h.saturating_sub(1))
                    } else {
                        0
                    };
                    let plan = crate::titlebar_frame::plan_titlebar_frame(
                    &crate::titlebar_frame::TitlebarFrameInput {
                        outer: crate::titlebar_frame::IRect::from_smithay(outer),
                        attached: self.titlebar_style.attached,
                        bar_visible: bar_height > 0,
                        bar_height: self.titlebar_style.reserved(),
                        outer_radii: [0.0; 4],
                        bar_bottom_radius: self.settings.titlebar_effective_radii().1,
                        border_width: 0,
                        scale: 1.0,
                        position: self.titlebar_style.position,
                    },
                );
                    let bar = plan.bar_rect.map(|rect| rect.to_smithay());
                    let content = plan.content_rect.to_smithay();
                    seen.push(client.window.clone());
                    wanted.push(Wanted {
                        window: client.window.clone(),
                        location: content.loc,
                        size: Some(content.size),
                        fullscreen: false,
                        frame: crate::view::WindowFrame { bar, content },
                    });
                }

                for client in view
                    .clients
                    .iter()
                    .filter(|client| view.client_visible_on(client, mask) && !client.minimized)
                {
                    if seen.contains(&client.window) {
                        continue;
                    }
                    if client.maximized && !client.fullscreen {

                        let pad =
                            f64::from(self.settings.appearance.maximized_padding.clamp(0, 256));
                        let size = clamp_window_size(
                            &client.window,
                            Size::from((
                                (area.w - 2.0 * pad).round().max(1.0) as i32,
                                (area.h - 2.0 * pad).round().max(1.0) as i32,
                            )),
                        );
                        let content = smithay::utils::Rectangle::new(
                            (
                                area.x.round() as i32 + dx + pad as i32,
                                area.y.round() as i32 + dy + pad as i32,
                            )
                                .into(),
                            size,
                        );
                        let bar_height = if client.titlebar_visible && !client.game_mode_active() {
                            self.titlebar_style
                                .reserved()
                                .min(content.size.h.saturating_sub(1))
                        } else {
                            0
                        };
                        let plan = crate::titlebar_frame::plan_titlebar_frame(
                            &crate::titlebar_frame::TitlebarFrameInput {
                                outer: crate::titlebar_frame::IRect::from_smithay(content),
                                attached: self.titlebar_style.attached,
                                bar_visible: bar_height > 0,
                                bar_height: self.titlebar_style.reserved(),
                                outer_radii: [0.0; 4],
                                bar_bottom_radius: self.settings.titlebar_effective_radii().1,
                                border_width: 0,
                                scale: 1.0,
                                position: self.titlebar_style.position,
                            },
                        );
                        let bar = plan.bar_rect.map(|rect| rect.to_smithay());
                        let content = plan.content_rect.to_smithay();
                        seen.push(client.window.clone());
                        wanted.push(Wanted {
                            window: client.window.clone(),
                            location: content.loc,
                            size: Some(content.size),
                            fullscreen: false,
                            frame: crate::view::WindowFrame { bar, content },
                        });
                    } else if client.fullscreen || client.fake_fullscreen {

                        let fs_area = if client.fullscreen {
                            kit_layout::Rect::new(
                                f64::from(output_geo.loc.x),
                                f64::from(output_geo.loc.y),
                                f64::from(output_geo.size.w.max(0)),
                                f64::from(output_geo.size.h.max(0)),
                            )
                        } else {
                            area
                        };
                        let content = smithay::utils::Rectangle::new(
                            (
                                fs_area.x.round() as i32 + dx,
                                fs_area.y.round() as i32 + dy,
                            )
                                .into(),
                            (
                                fs_area.w.round().max(1.0) as i32,
                                fs_area.h.round().max(1.0) as i32,
                            )
                                .into(),
                        );
                        let plan = crate::titlebar_frame::plan_titlebar_frame(
                            &crate::titlebar_frame::TitlebarFrameInput {
                                outer: crate::titlebar_frame::IRect::from_smithay(content),
                                attached: self.titlebar_style.attached,
                                bar_visible: false,
                                bar_height: self.titlebar_style.reserved(),
                                outer_radii: [0.0; 4],
                                bar_bottom_radius: self.settings.titlebar_effective_radii().1,
                                border_width: 0,
                                scale: 1.0,
                                position: self.titlebar_style.position,
                            },
                        );
                        let content = plan.content_rect.to_smithay();
                        seen.push(client.window.clone());
                        wanted.push(Wanted {
                            window: client.window.clone(),
                            location: content.loc,
                            size: Some(content.size),
                            fullscreen: client.fullscreen,
                            frame: crate::view::WindowFrame { bar: None, content },
                        });
                    } else if client.floating {
                        let base = client.home.unwrap_or_else(|| {
                            self.space
                                .element_location(&client.window)
                                .unwrap_or_else(|| (100, 100).into())
                        });
                        let (dx, dy) = if client.global || client.overlay {
                            (0, 0)
                        } else {
                            (dx, dy)
                        };
                        let location: Point<i32, Logical> = (base.x + dx, base.y + dy).into();

                        let known = client.float_size.unwrap_or_else(|| {
                            client
                                .frame
                                .as_ref()
                                .map(|frame| frame.content.size)
                                .filter(|size| size.w > 0 && size.h > 0)
                                .unwrap_or_else(|| toplevel_geometry(&client.window).size)
                        });
                        let size = if known.w < 8 || known.h < 8 {
                            // Not drawn yet. Clamping would open it at its minimum size.
                            Size::from((known.w.max(1), known.h.max(1)))
                        } else {
                            clamp_window_size(&client.window, known)
                        };
                        let bar_height = if client.titlebar_visible && !client.game_mode_active() {
                            self.titlebar_style.reserved()
                        } else {
                            0
                        };
                        let area_top = area.y.round() as i32 + dy;
                        let area_bottom = (area.y + area.h).round() as i32 + dy;
                        let content_y = clamp_floating_content_y(
                            location.y,
                            size.h,
                            bar_height,
                            area_top,
                            area_bottom,
                            self.titlebar_style.position.is_bottom(),
                        );
                        let plan = crate::titlebar_frame::plan_titlebar_frame(
                            &crate::titlebar_frame::TitlebarFrameInput {
                                outer: crate::titlebar_frame::IRect::new(
                                    location.x,
                                    content_y,
                                    size.w,
                                    size.h,
                                ),
                                attached: false,
                                bar_visible: bar_height > 0,
                                bar_height,
                                outer_radii: [0.0; 4],
                                bar_bottom_radius: self.settings.titlebar_effective_radii().1,
                                border_width: 0,
                                scale: 1.0,
                                position: self.titlebar_style.position,
                            },
                        );
                        let bar = plan.bar_rect.map(|rect| rect.to_smithay());
                        let content = plan.content_rect.to_smithay();
                        seen.push(client.window.clone());
                        wanted.push(Wanted {
                            window: client.window.clone(),
                            location: content.loc,

                            size: (content.size.w >= 8 && content.size.h >= 8)
                                .then_some(content.size),
                            fullscreen: false,
                            frame: crate::view::WindowFrame { bar, content },
                        });
                    }
                }
            }
        }

        for view in &self.views {
            for client in &view.clients {
                if client.closing_since.is_none()
                    && !wanted.iter().any(|target| target.window == client.window)
                {
                    self.space.unmap_elem(&client.window);
                }
            }
        }

        for target in &wanted {
            let origin = target.location - window_inset(&target.window);
            if self.space.element_location(&target.window).is_none() {
                self.space.map_element(target.window.clone(), origin, false);
            } else {
                self.space.relocate_element(&target.window, origin);
            }
            if let Some(size) = target.size {
                let tiled = self
                    .client_for(&target.window)
                    .is_some_and(layout_decides_size);
                configure_window(
                    &target.window,
                    size,
                    target.fullscreen,
                    tiled,
                    target.location,
                );
                self.record_configured_geometry(&target.window, size);
            }
        }

        let unsettled = wanted.iter().any(|target| {
            let Some(size) = target.size else {
                return false;
            };
            let bias = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| client.window == target.window)
                .map_or(crate::view::GeometryBias::ZERO, |client| client.geometry_bias);
            !sizes_near(
                size_plus_bias(size, bias),
                toplevel_geometry(&target.window).size,
                GEOMETRY_ROUNDING_TOLERANCE,
            )
        });
        let now = std::time::Instant::now();
        if !unsettled {
            self.geometry_settle_until = None;
            self.geometry_settle_spent = false;
        } else {
            match self.geometry_settle_until {
                Some(deadline) if deadline > now => {}
                Some(_) => {

                    self.geometry_settle_until = None;
                    self.geometry_settle_spent = true;
                }
                None if !self.geometry_settle_spent => {
                    self.geometry_settle_until = Some(now + GEOMETRY_SETTLE_TIMEOUT);
                }
                None => {}
            }
        }
        for view in &mut self.views {
            for client in &mut view.clients {
                let target = wanted.iter().find(|target| target.window == client.window);
                // A closing window has no cell any more and fades out where it was.
                if target.is_some() || client.closing_since.is_none() {
                    client.frame = target.map(|target| target.frame.clone());
                }
            }
        }
        self.hold_dragged_tile();

        if self.settings.effects.move_ms > 0
            && self.workspace_transition.is_none()
            && !self.edge_resize_active
        {
            let pending_window = self.pending_maximize.as_ref().map(|p| p.window.clone());
            let drag_window = self
                .titlebar_drag
                .as_ref()
                .map(|drag| drag.window.clone())
                .or_else(|| self.tile_drag.as_ref().map(|drag| drag.window.clone()));
            let mut actions: Vec<(Window, u64, crate::view::WindowFrame, crate::view::WindowFrame)> = Vec::new();
            for (window, pre) in &pre_frames {
                let Some(client) = self
                    .views
                    .iter()
                    .flat_map(|view| view.clients.iter())
                    .find(|client| &client.window == window)
                else {
                    continue;
                };
                let suppressed = client.minimized
                    || client.first_presented_at.is_none()
                    || (client.floating
                        && client.opened_at.is_some_and(|t| {
                            t.elapsed() < std::time::Duration::from_millis(800)
                        }))
                    || client.closing_since.is_some()
                    || client.maximize_anim.is_some()
                    || client.fullscreen
                    || client.noanimation
                    || client.game_mode_active()
                    || pending_window.as_ref() == Some(window)
                    || drag_window.as_ref() == Some(window)
                    || self.genie.as_ref().is_some_and(|g| &g.window == window);
                let Some(cur) = client.frame.as_ref() else {
                    continue;
                };
                if suppressed {
                    continue;
                }
                if cur.content == pre.content {
                    continue;
                }
                actions.push((window.clone(), client.id, pre.clone(), cur.clone()));
            }
            for (window, client_id, pre, target) in actions {
                use crate::anim_tree::{AnimKey, Leaf};
                let start = windows_move_start_frame(&pre, &target);
                let from = start.content;
                let to = target.content;
                if self.space.element_location(&window).is_some() {
                    self.space
                        .relocate_element(&window, from.loc - window_inset(&window));
                }
                let key = AnimKey::new(client_id, Leaf::WindowsMove);
                let goal_geom = rect_to_geom(to);
                let now = std::time::Instant::now();
                for view in &mut self.views {
                    for client in &mut view.clients {
                        if client.window == window {

                            let goal_unchanged = self
                                .anim
                                .get(key)
                                .is_some_and(|var| var.goal() == goal_geom);
                            if !goal_unchanged {

                                if !self.anim.retarget(key, goal_geom, now) {
                                    self.anim.begin(key, rect_to_geom(from), goal_geom, now);
                                }
                            }
                            client.frame = Some(start.clone());
                        }
                    }
                }
            }
        }

        {
            let mut desired: Vec<Window> = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .filter(|client| self.space.element_location(&client.window).is_some())
                .map(|client| (client.z_order, client.window.clone()))
                .collect::<Vec<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .into_iter()
                .map(|(_, window)| window)
                .collect();
            desired.sort_by_key(|window| {
                self.views
                    .iter()
                    .flat_map(|view| view.clients.iter())
                    .find(|client| &client.window == window)
                    .map_or(0, |client| client.z_order)
            });
            let current: Vec<Window> =
                self.space.elements().cloned().collect();
            if current != desired {
                for window in &desired {
                    self.space.raise_element(window, false);
                }
            }
        }
        self.publish_ipc_throttled();
        self.wlr_refresh_states();
        self.ext_workspace_refresh();
    }

    #[must_use]
    pub fn window_frame(&self, window: &Window) -> Option<crate::view::WindowFrame> {
        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window)
            .and_then(|client| client.frame.clone())
    }

    #[must_use]
    pub fn titlebar_at(
        &self,
        position: Point<f64, Logical>,
    ) -> Option<(
        Window,
        smithay::utils::Rectangle<i32, Logical>,
        Option<usize>,
    )> {

        for window in self.space.elements().rev() {
            let found = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter().map(move |client| (view, client)))
                .find(|(_, client)| &client.window == window);
            let Some((view, client)) = found else {
                continue;
            };
            if client.minimized || !client.visible(view.active_tags) {
                continue;
            }
            let Some(frame) = &client.frame else {
                continue;
            };
            let outer = frame.outer();
            let inside_outer = f64::from(outer.loc.x) <= position.x
                && position.x < f64::from(outer.loc.x + outer.size.w)
                && f64::from(outer.loc.y) <= position.y
                && position.y < f64::from(outer.loc.y + outer.size.h);
            if !inside_outer {
                continue;
            }
            let bar = match frame.bar {
                Some(bar) => bar,

                None if client.fullscreen && client.titlebar_visible => {
                    let bar_h = self.titlebar_style.height.max(1);
                    if self.titlebar_style.position.is_bottom() {
                        if client.fs_bar_slide >= bar_h {
                            return None;
                        }
                        smithay::utils::Rectangle::new(
                            (
                                frame.content.loc.x,
                                frame.content.loc.y + frame.content.size.h - bar_h
                                    + client.fs_bar_slide,
                            )
                                .into(),
                            (frame.content.size.w.max(1), bar_h).into(),
                        )
                    } else {
                        if client.fs_bar_slide <= -bar_h {
                            return None;
                        }
                        smithay::utils::Rectangle::new(
                            (
                                frame.content.loc.x,
                                frame.content.loc.y + client.fs_bar_slide,
                            )
                                .into(),
                            (frame.content.size.w.max(1), bar_h).into(),
                        )
                    }
                }
                None => return None,
            };
            let inside_bar = f64::from(bar.loc.x) <= position.x
                && position.x < f64::from(bar.loc.x + bar.size.w)
                && f64::from(bar.loc.y) <= position.y
                && position.y < f64::from(bar.loc.y + bar.size.h);
            if !inside_bar {
                return None;
            }
            let local = Point::<f64, Logical>::from((
                position.x - f64::from(bar.loc.x),
                position.y - f64::from(bar.loc.y),
            ));
            return Some((client.window.clone(), bar, client.titlebar.button_at(local)));
        }
        None
    }

    pub fn set_window_geometry(&mut self, window: &Window, mut content: Rectangle<i32, Logical>) {
        self.mark_dirty();
        content.size = clamp_window_size(window, content.size);
        let previous = self.window_frame(window).map(|frame| frame.content);
        for view in &mut self.views {
            for client in &mut view.clients {
                if &client.window != window {
                    continue;
                }
                client.home = Some(content.loc);
                if client.floating && !client.maximized && !client.fullscreen {

                    client.float_size = Some(content.size);
                    client.last_float_adopt = None;
                    client.float_adopt_streak = 0;
                    self.geometry_configure_guard.insert(
                        client.id,
                        (
                            content.size,
                            std::time::Instant::now() + std::time::Duration::from_secs(2),
                        ),
                    );
                }
                if let Some(frame) = &mut client.frame {
                    frame.content = content;
                    if let Some(bar_h) = frame.bar.as_ref().map(|bar| bar.size.h) {
                        let plan = crate::titlebar_frame::plan_titlebar_frame(
                            &crate::titlebar_frame::TitlebarFrameInput {
                                outer: crate::titlebar_frame::IRect::from_smithay(content),
                                attached: false,
                                bar_visible: true,
                                bar_height: bar_h,
                                outer_radii: [0.0; 4],
                                bar_bottom_radius: self.settings.titlebar_effective_radii().1,
                                border_width: 0,
                                scale: 1.0,
                                position: self.titlebar_style.position,
                            },
                        );
                        if let Some(bar_rect) = plan.bar_rect {
                            *frame.bar.as_mut().unwrap() = bar_rect.to_smithay();
                        }
                    }
                }
            }
        }
        self.space
            .relocate_element(window, content.loc - window_inset(window));
        let tiled = self.client_for(window).is_some_and(layout_decides_size);
        configure_window(window, content.size, false, tiled, content.loc);
        self.record_configured_geometry(window, content.size);
        if previous != Some(content) {
            if previous.is_none_or(|previous| previous.loc != content.loc) {
                self.emit_window_event("move", window);
            }
            if previous.is_none_or(|previous| previous.size != content.size) {
                self.emit_window_event("resize", window);
            }
        }
    }

    fn record_configured_geometry(&mut self, window: &Window, size: Size<i32, Logical>) {
        if size.w <= 0 || size.h <= 0 {
            return;
        }
        let Some(client_id) = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| {
                &client.window == window
                    && client.floating
                    && !client.maximized
                    && !client.fullscreen
                    && !client.minimized
            })
            .map(|client| client.id)
        else {
            return;
        };
        let now = std::time::Instant::now();
        let mut changed = false;
        {
            let history = self
                .geometry_configure_history
                .entry(client_id)
                .or_default();
            history.retain(|(_, at)| {
                now.checked_duration_since(*at)
                    .unwrap_or_default()
                    <= GEOMETRY_CONFIGURE_HISTORY_TTL
            });
            if let Some(last) = history.last_mut() {
                if last.0 == size {
                    last.1 = now;
                } else {
                    changed = true;
                    if history.len() >= GEOMETRY_CONFIGURE_HISTORY_MAX {
                        history.remove(0);
                    }
                    history.push((size, now));
                }
            } else {
                changed = true;
                history.push((size, now));
            }
        }
        if changed {

            self.geometry_settle_spent = false;
            if self
                .geometry_settle_until
                .is_none_or(|deadline| deadline <= now)
            {
                self.geometry_settle_until = Some(now + GEOMETRY_SETTLE_TIMEOUT);
            }
        }
    }

    pub fn note_edge_drag_released(&mut self, window: &Window) {
        let found = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window)
            .filter(|client| client.floating && !client.maximized && !client.fullscreen)
            .and_then(|client| {
                client
                    .frame
                    .as_ref()
                    .map(|frame| frame.content.size)
                    .filter(|size| size.w > 0 && size.h > 0)
                    .map(|size| (client.id, size))
            });
        if let Some((id, size)) = found {
            for view in &mut self.views {
                for client in &mut view.clients {
                    if client.id == id {
                        client.last_float_adopt = None;
                        client.float_adopt_streak = 0;
                    }
                }
            }
            self.geometry_configure_guard.insert(
                id,
                (size, std::time::Instant::now() + std::time::Duration::from_secs(2)),
            );
        }
    }

    #[must_use]
    pub fn resize_zone_at(
        &self,
        position: Point<f64, Logical>,
    ) -> Option<(Window, crate::grabs::ResizeSpec)> {
        let mask = crate::grabs::ZoneMask::from_input(&self.settings.input);
        let margin = self.settings.input.resize_margin;

        for window in self.space.elements().rev() {
            let found = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter().map(move |client| (view, client)))
                .find(|(_, client)| &client.window == window);
            let Some((view, client)) = found else {
                continue;
            };
            if client.minimized
                || !client.floating
                || client.fullscreen
                || client.fake_fullscreen
                || !client.visible(view.active_tags)
            {
                continue;
            }
            let Some(frame) = client.frame.as_ref() else {
                continue;
            };

            if window_uses_buffer_content_size(&client.window) {
                let outer = frame.outer();
                let expanded: smithay::utils::Rectangle<i32, Logical> =
                    smithay::utils::Rectangle::new(
                        (outer.loc.x - margin, outer.loc.y - margin).into(),
                        (outer.size.w + margin * 2, outer.size.h + margin * 2).into(),
                    );
                if f64::from(expanded.loc.x) <= position.x
                    && position.x < f64::from(expanded.loc.x + expanded.size.w)
                    && f64::from(expanded.loc.y) <= position.y
                    && position.y < f64::from(expanded.loc.y + expanded.size.h)
                {
                    return None;
                }
                continue;
            }
            let outer = frame.outer();
            let expanded: smithay::utils::Rectangle<i32, Logical> = smithay::utils::Rectangle::new(
                (outer.loc.x - margin, outer.loc.y - margin).into(),
                (outer.size.w + margin * 2, outer.size.h + margin * 2).into(),
            );
            let inside = f64::from(expanded.loc.x) <= position.x
                && position.x < f64::from(expanded.loc.x + expanded.size.w)
                && f64::from(expanded.loc.y) <= position.y
                && position.y < f64::from(expanded.loc.y + expanded.size.h);
            if !inside {
                continue;
            }
            let zone = mask.zone_at(outer, position, margin);

            if let Some(bar) = frame.bar {
                let in_bar = f64::from(bar.loc.x) <= position.x
                    && position.x < f64::from(bar.loc.x + bar.size.w)
                    && f64::from(bar.loc.y) <= position.y
                    && position.y < f64::from(bar.loc.y + bar.size.h);
                if in_bar {
                    let on_button = zone.is_some() && {
                        let local = Point::<f64, Logical>::from((
                            position.x - f64::from(bar.loc.x),
                            position.y - f64::from(bar.loc.y),
                        ));
                        client.titlebar.button_at(local).is_some()
                    };
                    if zone.is_none() || on_button {
                        return None;
                    }
                }
            }
            return zone
                .map(|zone| (client.window.clone(), crate::grabs::ResizeSpec::from_zone(zone)));
        }
        None
    }

    pub fn float_window(&mut self, window: &Window) {
        let mut changed = false;
        for view in &mut self.views {
            for client in &mut view.clients {
                if &client.window == window && !client.floating {
                    client.floating = true;
                    client.initial_placement = false;
                    if client.home.is_none() {
                        client.home = self.space.element_location(&client.window);
                    }
                    changed = true;
                }
            }
        }
        if changed {

            if let Some(saved) = self.saved_size_for(window) {
                let clamped = clamp_window_size(window, saved);
                let x11_loc = self.window_frame(window).map_or_else(
                    || self.space.element_location(window).unwrap_or_default(),
                    |frame| frame.content.loc,
                );
                configure_window(window, clamped, false, false, x11_loc);
                for view in &mut self.views {
                    for client in &mut view.clients {
                        if &client.window == window {
                            client.float_size = Some(clamped);
                            client.last_float_adopt = None;
                            client.float_adopt_streak = 0;
                            self.geometry_configure_guard.insert(
                                client.id,
                                (
                                    clamped,
                                    std::time::Instant::now()
                                        + std::time::Duration::from_secs(2),
                                ),
                            );
                            if let Some(frame) = &mut client.frame {
                                frame.content.size = clamped;
                            }
                        }
                    }
                }
            }
            self.arrange_views();
        }
    }

    pub fn start_edge_resize(
        &mut self,
        window: &Window,
        edges: crate::grabs::ResizeSpec,
        start_data: smithay::input::pointer::GrabStartData<Self>,
    ) {
        if !edges.any() || window_uses_buffer_content_size(window) {
            return;
        }

        let maximized = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window)
            .is_some_and(|client| client.maximized);
        if maximized {
            self.set_window_maximized(window, false);
        }
        let Some(frame) = self.window_frame(window) else {
            return;
        };

        let diff = size_difference(toplevel_geometry(&window).size, frame.content.size);
        if plausible_geometry_bias(diff) {
            for view in &mut self.views {
                for client in &mut view.clients {
                    if &client.window == window {
                        client.geometry_bias = diff;
                    }
                }
            }
        }
        let pointer = self.seat.get_pointer().unwrap();
        let bar_height = frame.bar.map(|bar| bar.size.h).unwrap_or(0);
        let grab = crate::grabs::EdgeResizeGrab::new(
            start_data,
            window.clone(),
            edges,
            frame.outer(),
            bar_height,
        );
        pointer.set_grab(
            self,
            grab,
            smithay::utils::SERIAL_COUNTER.next_serial(),
            smithay::input::pointer::Focus::Clear,
        );

        self.edge_resize_active = true;
        self.set_window_resizing(window, true);
    }

    pub fn set_window_resizing(&mut self, window: &Window, resizing: bool) {
        for view in &mut self.views {
            for client in &mut view.clients {
                if &client.window == window {
                    client.resize_active = resizing;
                }
            }
        }
        self.mark_dirty();
    }

    pub fn move_window_frame(&mut self, window: &Window, content: Point<i32, Logical>) {
        // clamp to the output's non-exclusive zone so dragging against the bar never fights layout
        let mut content = content;
        let titlebar_bottom = self.titlebar_style.position.is_bottom();
        let reserved_bar = self.titlebar_style.reserved();
        let mut clamp_bounds: Option<(i32, i32, i32, i32)> = None;
        for view in &self.views {
            if let Some(client) = view.clients.iter().find(|client| &client.window == window) {
                if client.floating && !client.fullscreen && !client.overlay {
                    if let Some(output_geo) = self.space.output_geometry(&view.output) {
                        let zone = layer_map_for_output(&view.output).non_exclusive_zone();
                        let area_top = output_geo.loc.y + zone.loc.y;
                        let area_bottom = area_top + zone.size.h.max(0);
                        let content_h = client
                            .frame
                            .as_ref()
                            .map_or_else(|| toplevel_geometry(window).size.h, |f| f.content.size.h);
                        let bar_height = if client.titlebar_visible && !client.game_mode_active() {
                            reserved_bar
                        } else {
                            0
                        };
                        clamp_bounds = Some((content_h, bar_height, area_top, area_bottom));
                    }
                }
                break;
            }
        }
        if let Some((content_h, bar_height, area_top, area_bottom)) = clamp_bounds {
            content.y = clamp_floating_content_y(
                content.y,
                content_h,
                bar_height,
                area_top,
                area_bottom,
                titlebar_bottom,
            );
        }
        self.mark_dirty();
        self.space
            .relocate_element(window, content - window_inset(window));
        for view in &mut self.views {
            for client in &mut view.clients {
                if &client.window != window {
                    continue;
                }
                if let Some(frame) = &mut client.frame {
                    frame.content.loc = content;
                    client.home = Some(content);
                    if let Some(bar_h) = frame.bar.as_ref().map(|bar| bar.size.h) {
                        let plan = crate::titlebar_frame::plan_titlebar_frame(
                            &crate::titlebar_frame::TitlebarFrameInput {
                                outer: crate::titlebar_frame::IRect::new(
                                    content.x,
                                    content.y,
                                    frame.content.size.w,
                                    frame.content.size.h,
                                ),
                                attached: false,
                                bar_visible: true,
                                bar_height: bar_h,
                                outer_radii: [0.0; 4],
                                bar_bottom_radius: self.settings.titlebar_effective_radii().1,
                                border_width: 0,
                                scale: 1.0,
                                position: self.titlebar_style.position,
                            },
                        );
                        if let Some(bar_rect) = plan.bar_rect {
                            *frame.bar.as_mut().unwrap() = bar_rect.to_smithay();
                        }
                    }
                }
            }
        }
        if window.x11_surface().is_some() {
            let size = self
                .window_frame(window)
                .map_or_else(|| toplevel_geometry(&window).size, |frame| frame.content.size);
            let tiled = self.client_for(window).is_some_and(layout_decides_size);
            configure_window(window, size, false, tiled, content);
        }
        self.emit_window_event("move", window);
    }

    pub fn update_titlebar_hover_with(
        &mut self,
        hit: Option<&(Window, smithay::utils::Rectangle<i32, Logical>, Option<usize>)>,
        on_layer: bool,
    ) -> bool {
        let hit = if on_layer { None } else { hit.cloned() };
        let mut changed = false;
        for view in &mut self.views {
            for client in &mut view.clients {
                let hover = match &hit {
                    Some((window, _, button)) if window == &client.window => *button,
                    _ => None,
                };
                if client.titlebar.hover != hover {
                    client.titlebar.hover = hover;
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn update_titlebar_hover(&mut self, position: Point<f64, Logical>) -> bool {

        let on_layer = self
            .surface_under(position)
            .is_some_and(|(surface, _)| self.is_layer_owned_surface(&surface));
        let hit = if on_layer {
            None
        } else {
            self.titlebar_at(position)
        };
        self.update_titlebar_hover_with(hit.as_ref(), on_layer)
    }

    pub fn titlebar_action(&mut self, window: &Window, button: usize) {
        match button {
            crate::titlebar::CLOSE => {
                self.close_window(window);
            }
            crate::titlebar::MINIMIZE => crate::genie::minimize(self, window),
            crate::titlebar::MAXIMIZE => {
                self.focus_window(Some(window.clone()));
                self.toggle_maximize();
            }
            _ => {}
        }
    }

    pub fn set_minimized(&mut self, window: &Window, minimized: bool) {
        let mut changed = false;
        for view in &mut self.views {
            if let Some(client) = view
                .clients
                .iter_mut()
                .find(|client| &client.window == window)
            {
                changed = client.minimized != minimized;
                client.minimized = minimized;
            }
        }
        if changed {
            let had_focus = self.focused.as_ref() == Some(window);
            if minimized && had_focus {
                self.focused = None;
            }
            self.arrange_views();
            if minimized {
                // Never back to a window that cannot be seen: its app would take itself to be
                // in front already, and ignore being opened again.
                if had_focus || self.focused.is_none() {
                    let next = self
                        .views
                        .iter()
                        .flat_map(|view| view.visible().into_iter().rev())
                        .find(|client| {
                            !client.minimized && !client.unmapped && client.closing_since.is_none()
                        })
                        .map(|client| client.window.clone());
                    self.focus_window_inner(next, false);
                }
            } else {
                self.focus_window(Some(window.clone()));
            }
        }
    }

    pub fn focus_window(&mut self, window: Option<Window>) {
        self.focus_window_inner(window, true);
    }

    pub fn focus_window_inner(&mut self, window: Option<Window>, raise: bool) {
        self.mark_dirty();

        if let Some(candidate) = window.as_ref() {
            if !self.focus_grabs.is_empty() {
                let root = window_root_surface(candidate);
                let grabs: Vec<_> = self.focus_grabs.clone();
                for grab in &grabs {
                    let mut inner = grab.lock().unwrap();
                    inner.prune_dead();
                    let outside = match &root {
                        Some(root) => !inner.whitelists(root),
                        None => true,
                    };
                    if outside {
                        inner.clear();
                    }
                }
            }
        }
        if let Some(candidate) = window.as_ref() {
            let blocked = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .any(|client| &client.window == candidate && client.nofocus);
            if blocked {
                return;
            }
        }
        let serial = SERIAL_COUNTER.next_serial();
        for existing in self.windows() {
            existing.set_activated(false);
        }
        if let Some(window) = window.as_ref() {
            window.set_activated(true);
            if raise {
                self.space.raise_element(window, true);
                self.next_z_order = self.next_z_order.wrapping_add(1);
                let z = self.next_z_order;
                for view in &mut self.views {
                    for client in &mut view.clients {
                        if client.window == *window {
                            client.z_order = z;
                        }
                    }
                }
            }
        }

        let surface = window.as_ref().and_then(|window| {
            use smithay::wayland::seat::WaylandFocus as _;
            window.wl_surface().map(|surface| surface.into_owned())
        });
        let seat = self.seat.clone();
        if let Some(keyboard) = seat.get_keyboard() {
            keyboard.set_focus(self, surface, serial);
        }
        let previous = self.focused.take();
        if previous.is_some() && previous != window {
            self.previous_focused = previous.clone();
        }
        self.focused = window;
        if let Some(focused_window) = &self.focused {
            if let Some(cid) = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| &client.window == focused_window)
                .map(|client| client.id)
            {
                self.workspaces.record_focus(cid);
            }
        }
        if previous != self.focused {
            self.publish_shm_state();
            if let Some(previous) = previous {
                self.emit_window_event("unfocus", &previous);
            }
            if let Some(window) = self.focused.clone() {
                self.emit_window_event("focus", &window);
            }
        }
    }

    pub fn fullscreen_opaque_cover(
        &self,
        output: &smithay::output::Output,
    ) -> bool {
        if self.workspace_transition.is_some()
            || self.overview.is_some()
            || self.switcher.is_some()
            || self.pending_maximize.is_some()
            || self.pending_workspace_switch.is_some()
            || self.genie.as_ref().is_some_and(|genie| genie.is_active())
            || self.views.iter().any(|v| {
                v.visible().iter().any(|c| {
                    c.titlebar_visible && c.titlebar.marquee_active(&self.titlebar_style)
                })
            })
            || self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .any(|client| client.closing_since.is_some())
        {
            return false;
        }
        let Some(output_geo) = self.space.output_geometry(output) else {
            return false;
        };
        let appearance = &self.settings.appearance;
        for view in &self.views {
            if view.output.name() != output.name() {
                continue;
            }
            for client in &view.clients {
                if !client.fullscreen
                    || client.minimized
                    || !view.client_visible_on(client, view.active_tags)
                    || !crate::scene::window_has_buffer(&client.window)
                {
                    continue;
                }
                let Some(frame) = client.frame.as_ref() else {
                    continue;
                };
                let content = frame.content;
                if content.loc.x > output_geo.loc.x
                    || content.loc.y > output_geo.loc.y
                    || content.loc.x + content.size.w < output_geo.loc.x + output_geo.size.w
                    || content.loc.y + content.size.h < output_geo.loc.y + output_geo.size.h
                {
                    continue;
                }
                let (_, app_id) = window_title(&client.window);
                if app_id.eq_ignore_ascii_case("com.mitchellh.ghostty")
                    || appearance
                        .window_opacity
                        .get(&app_id)
                        .is_some_and(|v| *v < 0.999)
                {
                    continue;
                }
                let (_, eff_opacity, _) =
                    crate::decor::effective_light(&self.settings, client);
                let base = if self.focused.as_ref() == Some(&client.window) {
                    appearance.active_opacity
                } else {
                    appearance.inactive_opacity
                };
                if base * eff_opacity < 0.999 {
                    continue;
                }
                let open_pending = self.settings.effects.open_ms > 0
                    && !client.noanimation
                    && !client.game_mode_active()
                    && (client.first_presented_at.is_none()
                        || window_is_opening(
                            client,
                            &self.settings,
                            std::time::Instant::now(),
                        ));
                if open_pending {
                    continue;
                }
                if let Some(since) = client.fs_since
                    && self.settings.effects.fade_in_ms > 0
                    && since.elapsed().as_millis()
                        < u128::from(self.settings.effects.fade_in_ms)
                {
                    continue;
                }
                return true;
            }
        }
        false
    }

    pub fn window_visible_under_fullscreen_cover(&self, window: &Window) -> bool {
        if window
            .x11_surface()
            .is_some_and(|surface| surface.is_override_redirect())
        {
            return self.or_window_visible(window);
        }
        self.views.iter().any(|view| {
            view.clients.iter().any(|client| {
                &client.window == window
                    && !client.minimized
                    && (client.fullscreen || client.overlay)
                    && view.client_visible_on(client, view.active_tags)
            })
        })
    }

    #[must_use]
    pub fn windows(&self) -> Vec<Window> {
        self.views
            .iter()
            .flat_map(|view| view.clients.iter().map(|client| client.window.clone()))
            .collect()
    }

    #[must_use]
    pub fn window_is_managed(&self, window: &Window) -> bool {
        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .any(|client| &client.window == window)
    }

    fn focus_visible_restore(&mut self) {
        let restore_id = self
            .workspaces
            .active_regular()
            .and_then(|id| self.workspaces.focus_restore_for(id));
        let mut next = None;
        if let Some(cid) = restore_id {
            for view in &self.views {
                if let Some(client) = view.clients.iter().find(|c| c.id == cid) {
                    if view.client_visible_on(client, view.active_tags) {
                        next = Some(client.window.clone());
                    }
                }
            }
        }
        if next.is_none() {
            next = self
                .views
                .first()
                .and_then(|view| view.visible().last().map(|client| client.window.clone()));
        }
        self.focus_window_inner(next, false);
    }

    fn window_for_client_id(&self, cid: u64) -> Option<Window> {
        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.id == cid)
            .map(|client| client.window.clone())
    }

    pub fn switch_tag(&mut self, index: u32) {
        let Some(view) = self.views.first() else {
            return;
        };
        if index >= view.tag_count {
            return;
        }
        let old_tags = view.active_tags;
        let new_tags = 1 << index;

        if let Some(pending) = &self.pending_workspace_switch {
            if pending.new_tags == new_tags {
                self.mark_dirty();
                return;
            }
            if pending.old_tags == new_tags {
                self.pending_workspace_switch = None;
                self.workspace_fade = None;
                let hid_special = self
                    .views
                    .first()
                    .is_some_and(|view| view.active_special.is_some());
                if let Some(view) = self.views.first_mut() {
                    view.active_special = None;
                }
                self.workspaces.hide_special();
                self.arrange_views();
                if hid_special {
                    self.focus_visible_restore();
                }
                self.mark_dirty();
                return;
            }
        }

        let heading_there = self
            .workspace_transition
            .as_ref()
            .filter(|transition| transition.time() < 1.0)
            .is_some_and(|transition| transition.new_tags == new_tags);
        if heading_there {
            return;
        }
        if self
            .workspace_transition
            .as_ref()
            .is_some_and(|transition| transition.time() < 1.0)
        {
            self.workspace_transition = None;
            self.workspace_fade = None;
        }
        let hid_special = self
            .views
            .first()
            .is_some_and(|view| view.active_special.is_some());
        if let Some(view) = self.views.first_mut() {
            view.active_special = None;
        }
        if hid_special {
            self.workspaces.hide_special();
        }
        let Some(view) = self.views.first() else {
            return;
        };
        if old_tags == new_tags {
            if hid_special {
                self.arrange_views();
                self.focus_visible_restore();
            }
            return;
        }

        let old_index = self
            .workspaces
            .active_regular()
            .and_then(crate::workspaces::WorkspaceId::tag_index)
            .map_or_else(|| old_tags.trailing_zeros() + 1, |i| i + 1);
        let new_index = index + 1;
        let settings = self.settings.workspaces.clone();
        let (base_style, style_percent) =
            crate::settings::parse_workspace_style(&settings.transition);
        let (left, vertical, fade) = crate::workspace::style(
            base_style,
            old_index,
            new_index,
            view.tag_count,
            settings.wraparound,
        );
        let percent = style_percent.unwrap_or(settings.percent);
        let immediate = base_style == "none" || settings.duration == 0;
        let extent = if base_style == "fade" {
            0.0
        } else {
            self.views
                .first()
                .and_then(|view| self.space.output_geometry(&view.output))
                .map_or(1280.0, |geometry| {
                    (if vertical {
                        geometry.size.h
                    } else {
                        geometry.size.w
                    } + settings.gap) as f32
                        * (percent as f32 / 100.0)
                })
        };
        let fade = fade && self.fade_capture_available;
        if fade && !immediate {

            self.workspace_fade = None;
            self.pending_workspace_switch = Some(crate::workspace::PendingSwitch {
                old_tags,
                new_tags,
                duration: settings.duration,
                curve: settings.curve.to_curve_kind(),
                vertical,
                extent,
                direction: if left { -1.0 } else { 1.0 },
                fade: true,
            });
            self.mark_dirty();
            return;
        }
        self.begin_workspace_switch(
            crate::workspace::PendingSwitch {
                old_tags,
                new_tags,
                duration: settings.duration,
                curve: settings.curve.to_curve_kind(),
                vertical,
                extent,
                direction: if left { -1.0 } else { 1.0 },
                fade: false,
            },
            immediate,
        );
    }

    pub fn begin_workspace_switch(
        &mut self,
        pending: crate::workspace::PendingSwitch,
        immediate: bool,
    ) {

        self.pending_maximize = None;
        for view in &mut self.views {
            for client in &mut view.clients {
                client.maximize_anim = None;
            }
        }

        self.pending_workspace_switch = None;
        let mut transition = pending.into_transition();
        if immediate {
            transition.duration = std::time::Duration::ZERO;
        }

        let snapshot_fade = transition.fade_snapshot
            && !immediate
            && self.workspace_fade.is_some();
        if snapshot_fade {
            let (rects, complete) =
                crate::workspace::outgoing_rects(self, transition.old_tags, transition.new_tags);
            if complete {
                transition.old_rects = rects;
            } else {

                transition.fade = false;
                transition.fade_snapshot = false;
            }
        }

        if !transition.fade_snapshot {

            self.workspace_fade = None;
        }
        let Some(view) = self.views.first_mut() else {
            return;
        };
        view.active_tags = transition.new_tags;
        let committed_new_tags = transition.new_tags;
        self.workspace_transition = if immediate { None } else { Some(transition) };
        self.arrange_views();
        let windows: Vec<Window> = self
            .views
            .first()
            .map(|view| {
                view.visible()
                    .into_iter()
                    .map(|client| client.window.clone())
                    .collect()
            })
            .unwrap_or_default();
        for window in windows {
            self.emit_window_event("workspace", &window);
        }

        let restore_id = {
            let new_idx = committed_new_tags.trailing_zeros() + 1;
            match crate::workspaces::WorkspaceId::numbered(new_idx) {
                Some(ws_id) => match self.workspaces.switch_to(&ws_id) {
                    crate::workspaces::SwitchOutcome::Switched { focus_restore, .. } => {
                        focus_restore
                    }
                    _ => None,
                },
                None => None,
            }
        };
        let next = restore_id
            .and_then(|cid| self.window_for_client_id(cid))
            .or_else(|| {
                self.views
                    .first()
                    .and_then(|view| view.visible().last().map(|client| client.window.clone()))
            });
        self.focus_window_inner(next, false);
    }

    pub fn tick_workspace_transition(&mut self) {

        let expired = match self.workspace_transition.as_mut() {
            Some(transition) => {
                transition.freeze_progress();
                transition.time() >= 1.0 || transition.settled()
            }
            None => return,
        };
        if expired {
            self.workspace_transition = None;
            self.workspace_fade = None;
            self.arrange_views();
            if let Some(window) = self.pending_minimize.take() {
                let visible_now = self.views.first().is_some_and(|view| {
                    view.clients.iter().any(|client| {
                        client.window == window
                            && !client.minimized
                            && view.client_visible_on(client, view.active_tags)
                    })
                });
                if visible_now {
                    crate::genie::minimize(self, &window);
                }
            }
        } else {
            self.arrange_views();
        }
    }

    fn begin_windows_in_for_newly_presented(&mut self) {
        let now = std::time::Instant::now();
        use crate::anim_tree::{AnimKey, Leaf};
        let leaf = self.anim.config_for(Leaf::WindowsIn);
        let duration = leaf.duration();
        let last_present = self.last_present_at;
        let mut needs_room = false;
        for view in &mut self.views {
            for index in 0..view.clients.len() {
                let client = &view.clients[index];
                if client.first_presented_at.is_none() {
                    let appears = client.closing_since.is_none()
                        && !client.minimized
                        && view.client_visible_on(client, view.active_tags)
                        && crate::scene::window_has_buffer(&client.window);
                    if !appears {
                        continue;
                    }
                    let client = &mut view.clients[index];
                    client.first_presented_at = Some(now);
                    client.first_frame_after = Some(last_present);
                    needs_room |= !client.floating;
                }
                let client = &mut view.clients[index];
                if client.first_frame_after.is_some_and(|before| before != last_present) {
                    client.first_frame_after = None;
                    client.first_presented_at = Some(now);
                }
                let key = AnimKey::new(client.id, Leaf::WindowsIn);
                if self.anim.get(key).is_some() {
                    continue;
                }
                let Some(start) = client.first_presented_at else {
                    continue;
                };
                if !leaf.is_instant()
                    && now.checked_duration_since(start).unwrap_or_default() >= duration
                {
                    continue;
                }
                let Some(frame) = client.frame.as_ref() else {
                    continue;
                };
                let goal = rect_to_geom(frame.content);
                self.anim.begin_windows_in(client.id, goal, start);
            }
        }
        if needs_room {
            self.arrange_views();
        }
    }

    fn run_autostart(&mut self) {

        if std::env::var_os("KIT_NO_AUTOSTART").is_some() {
            self.autostart_ran = true;
            self.autostart_pending_since = None;
            return;
        }
        self.autostart_ran = true;
        self.autostart_pending_since = None;
        for command in self.settings.autostart.clone() {
            let mut cmd = std::process::Command::new("sh");
            cmd.arg("-c").arg(&command);
            Self::kit_spawn_env(&mut cmd, self.settings.titlebar.enabled);
            if let Err(err) = cmd.spawn() {
                tracing::error!(%command, ?err, "autostart failed");
            }
        }
    }

    fn maybe_run_autostart(&mut self) {
        let due = self.autostart_pending_since.is_some_and(|since| {
            self.xdisplay.is_some() || since.elapsed() > std::time::Duration::from_secs(5)
        });
        if due {
            self.run_autostart();
        }
    }

    pub fn tick_dim_animations(&mut self) {
        let now = std::time::Instant::now();
        let focused = self.focused.clone();
        let settings = &self.settings;
        for view in &mut self.views {
            for client in &mut view.clients {
                let target = if settings.effects.dim_amount <= 0.0
                    || client.game_mode_active()
                    || focused.as_ref() == Some(&client.window)
                {
                    0.0
                } else {
                    1.0
                };
                if target != client.dim_to {
                    let from = dim_progress(client, settings, now);
                    client.dim_from = from;
                    client.dim_to = target;
                    client.dim_started = Some(now);
                }
            }
        }
    }

    pub fn tick_move_animations(&mut self) {
        use crate::anim_tree::{AnimKey, Leaf};
        self.maybe_run_autostart();
        self.begin_windows_in_for_newly_presented();
        self.tick_dim_animations();
        let now = std::time::Instant::now();
        let leaf = self.anim.config_for(Leaf::WindowsMove);
        if self.settings.effects.move_ms == 0 || leaf.is_instant() {

            for view in &mut self.views {
                for client in &mut view.clients {
                    self.anim.cancel(AnimKey::new(client.id, Leaf::WindowsMove));
                }
            }
            return;
        }
        let mut relocates: Vec<(Window, smithay::utils::Rectangle<i32, Logical>)> = Vec::new();
        let mut any = false;
        for view in &mut self.views {
            for client in &mut view.clients {

                if client.maximize_anim.is_some() {
                    continue;
                }
                let key = AnimKey::new(client.id, Leaf::WindowsMove);
                let ticked = {
                    let Some(var) = self.anim.get_mut(key) else {
                        continue;
                    };
                    let done = var.tick(now);
                    let settled = done || !var.is_animating();
                    let rect = if settled {
                        geom_to_rect(var.goal())
                    } else {
                        geom_to_rect(var.current())
                    };
                    (rect, settled)
                };
                any = true;
                let (rect, settled) = ticked;
                if settled {
                    self.anim.cancel(key);
                }
                if let Some(frame) = &mut client.frame {

                    let bar_dy = frame
                        .bar
                        .map_or(0, |bar| frame.content.loc.y - bar.loc.y);
                    frame.content = rect;
                    if let Some(bar) = &mut frame.bar {
                        bar.loc.x = rect.loc.x;
                        bar.loc.y = rect.loc.y - bar_dy;
                        bar.size.w = rect.size.w;
                    }
                }
                relocates.push((client.window.clone(), rect));
            }
        }
        for (window, rect) in relocates {
            let origin = rect.loc - window_inset(&window);
            if self.space.element_location(&window).is_some() {
                self.space.relocate_element(&window, origin);
            }
        }
        if any {
            self.mark_dirty();
        }
    }

    pub fn move_to_workspace(&mut self, index: u32, follow: bool) {
        let Some(window) = self.focused.clone() else {
            return;
        };
        let tag_count = self.views.first().map_or(0, |view| view.tag_count);
        if index >= tag_count {
            return;
        }
        let mut moved_id = None;
        for view in &mut self.views {
            if let Some(client) = view
                .clients
                .iter_mut()
                .find(|client| client.window == window)
            {
                client.tags = 1 << index;

                client.special = None;
                moved_id = Some(client.id);
            }
        }
        if let Some(cid) = moved_id {
            if let Some(ws_id) = crate::workspaces::WorkspaceId::numbered(index + 1) {
                self.workspaces.move_window_to(cid, &ws_id, follow);
            }
        }
        if follow {
            self.switch_tag(index);
        } else {
            self.arrange_views();
        }
    }

    pub fn cycle_layout(&mut self) {
        let Some(view) = self.views.first_mut() else {
            return;
        };
        view.layout = match view.layout {
            kit_layout::LayoutKind::Horizontal => kit_layout::LayoutKind::Vertical,
            kit_layout::LayoutKind::Vertical => kit_layout::LayoutKind::Dwindle,
            kit_layout::LayoutKind::Dwindle => kit_layout::LayoutKind::Scroller,
            kit_layout::LayoutKind::Scroller => kit_layout::LayoutKind::VerticalScroller,
            kit_layout::LayoutKind::VerticalScroller => kit_layout::LayoutKind::Monocle,
            kit_layout::LayoutKind::Monocle => kit_layout::LayoutKind::Grid,
            kit_layout::LayoutKind::Grid => kit_layout::LayoutKind::VerticalGrid,
            kit_layout::LayoutKind::VerticalGrid => kit_layout::LayoutKind::Deck,
            kit_layout::LayoutKind::Deck => kit_layout::LayoutKind::VerticalDeck,
            kit_layout::LayoutKind::VerticalDeck => kit_layout::LayoutKind::CenterMaster,
            kit_layout::LayoutKind::CenterMaster => kit_layout::LayoutKind::RightMaster,
            kit_layout::LayoutKind::RightMaster => kit_layout::LayoutKind::Fair,
            kit_layout::LayoutKind::Fair => kit_layout::LayoutKind::VerticalFair,
            kit_layout::LayoutKind::VerticalFair => kit_layout::LayoutKind::Horizontal,
        };
        self.arrange_views();
    }

    pub fn toggle_floating(&mut self) {
        let Some(focused) = self.focused.clone() else {
            return;
        };
        for view in &mut self.views {
            if let Some(client) = view
                .clients
                .iter_mut()
                .find(|client| client.window == focused)
            {
                client.floating = !client.floating;
                client.auto_floating = false;
                break;
            }
        }
        self.arrange_views();
    }

    pub fn close_focused(&mut self) {
        if let Some(window) = self.focused.clone() {
            self.close_window(&window);
        }
    }

    pub fn toggle_fullscreen(&mut self) {
        let Some(focused) = self.focused.clone() else {
            return;
        };
        let fullscreen = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.window == focused)
            .is_some_and(|client| client.fullscreen);
        self.set_window_fullscreen(&focused, !fullscreen);
    }

    pub fn sync_pointer_resize(
        &mut self,
        window: &Window,
        edges: crate::grabs::resize_grab::ResizeEdge,
        new_size: Size<i32, Logical>,
    ) {
        use crate::grabs::resize_grab::ResizeEdge;
        if window_uses_buffer_content_size(window) {
            return;
        }
        let mut updated: Option<(u64, Point<i32, Logical>)> = None;
        for view in &mut self.views {
            for client in &mut view.clients {
                if &client.window != window
                    || !client.floating
                    || client.maximized
                    || client.fullscreen
                {
                    continue;
                }
                let old = client
                    .frame
                    .as_ref()
                    .map(|frame| frame.content)
                    .unwrap_or_else(|| Rectangle::new((0, 0).into(), new_size));
                let loc: Point<i32, Logical> = (
                    if edges.intersects(ResizeEdge::LEFT) {
                        old.loc.x + old.size.w - new_size.w
                    } else {
                        old.loc.x
                    },
                    if edges.intersects(ResizeEdge::TOP) {
                        old.loc.y + old.size.h - new_size.h
                    } else {
                        old.loc.y
                    },
                )
                    .into();
                client.float_size = Some(new_size);
                client.last_float_adopt = None;
                client.float_adopt_streak = 0;
                client.home = Some(loc);
                if let Some(frame) = &mut client.frame {
                    frame.content = Rectangle::new(loc, new_size);
                    if let Some(bar_h) = frame.bar.as_ref().map(|bar| bar.size.h) {
                        let plan = crate::titlebar_frame::plan_titlebar_frame(
                            &crate::titlebar_frame::TitlebarFrameInput {
                                outer: crate::titlebar_frame::IRect::new(
                                    loc.x,
                                    loc.y,
                                    new_size.w,
                                    new_size.h,
                                ),
                                attached: false,
                                bar_visible: true,
                                bar_height: bar_h,
                                outer_radii: [0.0; 4],
                                bar_bottom_radius: self.settings.titlebar_effective_radii().1,
                                border_width: 0,
                                scale: 1.0,
                                position: self.titlebar_style.position,
                            },
                        );
                        if let Some(bar_rect) = plan.bar_rect {
                            *frame.bar.as_mut().unwrap() = bar_rect.to_smithay();
                        }
                    }
                }
                updated = Some((client.id, loc));
            }
        }
        let Some((client_id, loc)) = updated else {
            return;
        };
        let now = std::time::Instant::now();
        self.geometry_configure_guard.insert(
            client_id,
            (new_size, now + std::time::Duration::from_secs(2)),
        );
        self.space
            .relocate_element(window, loc - window_inset(window));
        self.record_configured_geometry(window, new_size);
        self.mark_dirty();
    }

    pub fn focus_stack(&mut self, next: bool) {
        let Some(view) = self.views.first() else {
            return;
        };
        let clients: Vec<Window> = view
            .visible()
            .iter()
            .filter(|client| !client.nofocus)
            .map(|client| client.window.clone())
            .collect();
        if clients.is_empty() {
            return;
        }
        let current = self
            .focused
            .as_ref()
            .and_then(|focused| clients.iter().position(|window| window == focused));
        let index = match (current, next) {
            (Some(index), true) => (index + 1) % clients.len(),
            (Some(index), false) => (index + clients.len() - 1) % clients.len(),
            (None, true) => 0,
            (None, false) => clients.len() - 1,
        };
        self.focus_window(Some(clients[index].clone()));
    }

    fn toggle_overview(&mut self, action: &str, arg: &str) {
        match action {
            "enteroverview" => {
                self.overview = Some(OverviewState {
                    started: std::time::Instant::now(),
                    cell_rects: Vec::new(),
                    windows: Vec::new(),
                    snapshots: Vec::new(),
                    captured: Vec::new(),
                })
            }
            "leaveoverview" => self.overview = None,
            _ => {
                if arg == "1" {
                    if self.overview.is_none() {
                        self.overview = Some(OverviewState {
                            started: std::time::Instant::now(),
                            cell_rects: Vec::new(),
                            windows: Vec::new(),
                            snapshots: Vec::new(),
                            captured: Vec::new(),
                        });
                    }
                } else if arg == "0" {
                    self.overview = None;
                } else if self.overview.is_some() {
                    self.overview = None;
                } else {
                    self.overview = Some(OverviewState {
                        started: std::time::Instant::now(),
                        cell_rects: Vec::new(),
                        windows: Vec::new(),
                        snapshots: Vec::new(),
                        captured: Vec::new(),
                    });
                }
            }
        }
    }

    fn cycle_switcher(&mut self, next: bool, all: bool) {
        let windows: Vec<Window> = if all {
            self.views
                .iter()
                .flat_map(|view| view.clients.iter())
                .filter(|client| !client.nofocus && !client.minimized)
                .map(|client| client.window.clone())
                .collect()
        } else {
            self.views
                .first()
                .map(|view| {
                    view.visible()
                        .iter()
                        .filter(|client| !client.nofocus)
                        .map(|client| client.window.clone())
                        .collect()
                })
                .unwrap_or_default()
        };
        if windows.is_empty() {
            return;
        }
        let current = self
            .focused
            .as_ref()
            .and_then(|focused| windows.iter().position(|w| w == focused));
        let index = match (self.switcher.as_ref().map(|s| s.index), current) {
            (Some(selected), _) => {
                if next {
                    (selected + 1) % windows.len()
                } else {
                    (selected + windows.len() - 1) % windows.len()
                }
            }
            (None, Some(pos)) => {
                if next {
                    (pos + 1) % windows.len()
                } else {
                    (pos + windows.len() - 1) % windows.len()
                }
            }
            (None, None) => 0,
        };
        self.switcher = Some(SwitcherState {
            index,
            started: std::time::Instant::now(),
        });
        let window = windows[index].clone();
        self.reveal_and_focus(window);
    }

    fn dispatch_window(&self, args: &[String]) -> Option<Window> {
        if let Some(pos) = args.iter().position(|arg| arg == "client") {
            if let Some(id) = args.get(pos + 1).and_then(|arg| arg.parse::<u64>().ok()) {
                return self
                    .views
                    .iter()
                    .flat_map(|view| view.clients.iter())
                    .find(|client| client.id == id)
                    .map(|client| client.window.clone());
            }
        }
        self.focused.clone()
    }

    fn spawn_shell_command(&self, command: &str) {
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg(command);
        Self::kit_spawn_env(&mut cmd, self.settings.titlebar.enabled);
        if let Err(err) = cmd.spawn() {
            tracing::error!(%command, ?err, "spawn failed");
        }
    }

    fn resolve_gtk_nocsd_lib() -> Option<std::path::PathBuf> {
        if let Some(explicit) = std::env::var_os("KIT_GTK_NOCSD_LIB") {
            let p = std::path::PathBuf::from(explicit);
            if p.is_file() {
                return Some(p);
            }
        }
        let mut candidates = Vec::with_capacity(12);
        if let Ok(exe) = std::env::current_exe() {
            if let Some(prefix) = exe.parent().and_then(std::path::Path::parent) {
                candidates.push(prefix.join("lib/bwliss/kit-gtk-nocsd.so"));
                candidates.push(prefix.join("lib64/bwliss/kit-gtk-nocsd.so"));
                candidates.push(prefix.join("lib/kit-gtk-nocsd.so"));
                candidates.push(prefix.join("lib64/kit-gtk-nocsd.so"));
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            candidates.push(std::path::PathBuf::from(home).join(".local/lib/bwliss/kit-gtk-nocsd.so"));
        }
        candidates.push(std::path::PathBuf::from("/usr/local/lib/kit-gtk-nocsd.so"));
        candidates.push(std::path::PathBuf::from("/usr/local/lib/bwliss/kit-gtk-nocsd.so"));
        candidates.push(std::path::PathBuf::from("/usr/lib/bwliss/kit-gtk-nocsd.so"));
        candidates.push(std::path::PathBuf::from("/usr/lib64/bwliss/kit-gtk-nocsd.so"));
        candidates.push(std::path::PathBuf::from(
            "/usr/lib/x86_64-linux-gnu/bwliss/kit-gtk-nocsd.so",
        ));
        candidates.push(std::path::PathBuf::from(
            "/usr/lib/aarch64-linux-gnu/bwliss/kit-gtk-nocsd.so",
        ));
        candidates.into_iter().find(|p| p.is_file())
    }

    fn kit_spawn_env(cmd: &mut std::process::Command, _titlebars_on: bool) {
        reset_child_signal_mask(cmd);
        strip_auto_vk_driver_files(cmd);

        cmd.env("MOZ_GTK_TITLEBAR_DECORATION", "server");
        let Some(lib_path) = Self::resolve_gtk_nocsd_lib() else {
            return;
        };
        let lib = lib_path.to_string_lossy();
        cmd.env("KIT_GTK_NOCSD", "1");
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            let dir = std::path::PathBuf::from(&runtime);
            let flag = dir.join(format!("kit-{}-titlebars.enabled", std::process::id()));
            cmd.env("KIT_TITLEBAR_FLAG", flag);
            let rules = dir.join(format!("kit-{}-preload-rules", std::process::id()));
            cmd.env("KIT_PRELOAD_RULES", rules);
        }
        let existing = std::env::var("LD_PRELOAD").unwrap_or_default();
        let combined = if existing.is_empty() {
            lib.into_owned()
        } else if existing.split(':').any(|p| p == lib.as_ref()) {
            existing
        } else {
            format!("{lib}:{existing}")
        };
        cmd.env("LD_PRELOAD", combined);
    }

    pub fn reveal_and_focus(&mut self, window: Window) {
        let (special, tags) = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.window == window)
            .map(|client| (client.special.clone(), client.tags))
            .unwrap_or_default();
        if let Some(name) = special {
            self.register_special(&name);
            if let Some(view) = self.views.first_mut() {
                view.active_special = Some(name);
            }
            self.arrange_views();
        } else if tags != 0 {
            let visible = self.views.first().is_some_and(|view| {
                view.clients
                    .iter()
                    .find(|client| client.window == window)
                    .is_some_and(|client| view.client_visible_on(client, view.active_tags))
            });
            if !visible {
                self.switch_tag(tags.trailing_zeros());
            }
        }
        self.focus_window(Some(window));
    }

    pub(crate) fn register_special(&mut self, name: &str) {
        if let Some(view) = self.views.first_mut() {
            if !view.special_names.iter().any(|n| n == name) {
                view.special_names.push(name.to_string());
            }
        }
    }

    fn toggle_special(&mut self, name: &str) {
        self.register_special(name);
        let outcome = self.workspaces.toggle_special_by_name(name);
        let (now_showing, restore_id) = match &outcome {
            crate::workspaces::SwitchOutcome::SpecialShown { focus_restore, .. } => {
                (true, *focus_restore)
            }
            crate::workspaces::SwitchOutcome::SpecialHidden { focus_restore, .. } => {
                (false, *focus_restore)
            }
            _ => (false, None),
        };
        if let Some(view) = self.views.first_mut() {
            view.active_special = if now_showing {
                Some(name.to_string())
            } else {
                None
            };
        }
        self.arrange_views();
        let next = restore_id
            .and_then(|cid| self.window_for_client_id(cid))
            .or_else(|| {
                self.views.first().and_then(|view| {
                    if now_showing {
                        view.visible().first().map(|client| client.window.clone())
                    } else {
                        view.visible().last().map(|client| client.window.clone())
                    }
                })
            });
        self.focus_window_inner(next, false);
    }

    fn set_client_tags(&mut self, window: &Window, mask: u32, special: Option<String>) {
        let mut moved_id = None;
        for view in &mut self.views {
            for client in &mut view.clients {
                if &client.window == window {
                    client.tags = mask;
                    client.special = special.clone();
                    moved_id = Some(client.id);
                }
            }
        }
        if let Some(cid) = moved_id {
            if let Some(name) = &special {
                let ws = self.workspaces.ensure_special(name);
                self.workspaces.move_window_to(cid, &ws, false);
            } else if mask != 0 {
                if let Some(ws_id) =
                    crate::workspaces::WorkspaceId::numbered(mask.trailing_zeros() + 1)
                {
                    self.workspaces.move_window_to(cid, &ws_id, false);
                }
            }
        }
        self.arrange_views();
    }

    fn directional_window(&self, from: &Window, dir: &str) -> Option<Window> {
        let from_rect = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == from)
            .and_then(|client| client.frame.as_ref().map(|f| f.content))
            .or_else(|| {
                self.space
                    .element_location(from)
                    .map(|loc| Rectangle::new(loc, (1, 1).into()))
            })?;
        let from_center = (
            f64::from(from_rect.loc.x + from_rect.size.w / 2),
            f64::from(from_rect.loc.y + from_rect.size.h / 2),
        );
        let mut best: Option<(f64, Window)> = None;
        for view in &self.views {
            for client in view.visible() {
                if &client.window == from || client.nofocus {
                    continue;
                }
                let Some(rect) = client.frame.as_ref().map(|f| f.content) else {
                    continue;
                };
                let center = (
                    f64::from(rect.loc.x + rect.size.w / 2),
                    f64::from(rect.loc.y + rect.size.h / 2),
                );
                let (dx, dy) = (center.0 - from_center.0, center.1 - from_center.1);
                let (primary, perp) = match dir {
                    "left" if dx < -1.0 => (-dx, dy.abs()),
                    "right" if dx > 1.0 => (dx, dy.abs()),
                    "up" if dy < -1.0 => (-dy, dx.abs()),
                    "down" if dy > 1.0 => (dy, dx.abs()),
                    _ => continue,
                };
                let score = primary + perp * 2.0;
                if best.as_ref().is_none_or(|(b, _)| score < *b) {
                    best = Some((score, client.window.clone()));
                }
            }
        }
        best.map(|(_, window)| window)
    }

    fn set_option(&mut self, key: &str, value: &str) {
        let (path, _): (Vec<String>, ()) = match key {
            "blur" => (vec!["effects".into(), "blur_enabled".into()], ()),
            "blur_xray" => (vec!["effects".into(), "blur_xray".into()], ()),
            "borderpx" => (vec!["appearance".into(), "border_width".into()], ()),
            _ => (key.split('.').map(str::to_string).collect(), ()),
        };
        let parsed: JsonValue = if let Ok(i) = value.parse::<i64>() {
            json!(i)
        } else if let Ok(f) = value.parse::<f64>() {
            json!(f)
        } else if value == "true" || value == "1" {
            json!(true)
        } else if value == "false" || value == "0" {
            json!(false)
        } else {
            json!(value)
        };
        let mut whole = serde_json::to_value(&self.settings).unwrap_or_else(|_| json!({}));
        let mut cursor = &mut whole;
        for segment in &path[..path.len().saturating_sub(1)] {
            cursor = match cursor.get_mut(segment) {
                Some(next) => next,
                None => {
                    tracing::warn!(key, "setoption: unknown settings path");
                    return;
                }
            };
        }
        let Some(last) = path.last() else {
            return;
        };
        match cursor.get_mut(last) {
            Some(slot) => *slot = parsed,
            None => {
                tracing::warn!(key, "setoption: unknown settings key");
                return;
            }
        }
        match serde_json::from_value::<crate::settings::Settings>(whole) {
            Ok(new_settings) => self.apply_settings(new_settings),
            Err(err) => tracing::warn!(?err, key, "setoption: value rejected"),
        }
    }

    pub fn dispatch_binding(&mut self, action: &str, args: &[String]) {
        self.mark_dirty();
        if action == "__bwliss_disabled" || action == "__lucid_disabled" {
            return;
        }
        if crate::keybinds_sync::try_dispatch_media_key(self, action, args) {
            return;
        }

        let client_pos = args.iter().position(|arg| arg == "client");
        let target_id: Option<u64> = client_pos
            .and_then(|pos| args.get(pos + 1))
            .and_then(|arg| arg.parse().ok());
        let positional: Vec<&String> = args
            .iter()
            .enumerate()
            .filter(|(i, arg)| {
                *arg != "client"
                    && !matches!(client_pos, Some(pos) if *i == pos + 1 && target_id.is_some())
            })
            .map(|(_, arg)| arg)
            .collect();
        let arg0 = positional.first().map(|s| s.as_str()).unwrap_or("");
        let valid_mask = self.views.first().map_or(u32::MAX, |view| {
            (1u32 << view.tag_count.min(31)) - 1
        });
        let parse_mask = |text: &str| -> u32 {
            if text == "0" {
                return 0;
            }
            text.split('|')
                .fold(0u32, |mask, part| match part.trim().parse::<u32>() {
                    Ok(n) if (1..=31).contains(&n) => mask | (1 << (n - 1)),
                    _ => mask,
                })
                & valid_mask
        };
        let parse_int = |text: &str| text.parse::<i32>().unwrap_or(0);

        match action {
            "quit" => {
                self.quit_requested = true;
                self.loop_signal.stop();
            }
            "killclient" | "close" | "smartkillclient" => {
                if let Some(window) = self.dispatch_window(args) {
                    self.close_window(&window);
                }
            }
            "spawn" | "spawn_shell" => self.spawn_shell_command(&args.join(" ")),
            "spawn_on_empty" => {
                if positional.len() >= 2 {
                    let (cmd_parts, mask_part) = positional.split_at(positional.len() - 1);
                    let mask = parse_mask(mask_part[0]);
                    let has_client =
                        self.views
                            .iter()
                            .flat_map(|view| view.clients.iter())
                            .any(|client| {
                                if mask == 0 {
                                    client.special.is_some()
                                } else {
                                    client.special.is_none() && client.tags & mask != 0
                                }
                            });
                    if !has_client {
                        let cmd: Vec<&str> = cmd_parts.iter().map(|s| s.as_str()).collect();
                        self.spawn_shell_command(&cmd.join(" "));
                    }
                }
            }
            "view" | "workspace" => {
                let mask = parse_mask(arg0);
                if mask != 0 {
                    let bits = mask.count_ones();
                    if bits == 1 {
                        self.switch_tag(mask.trailing_zeros());
                    } else if let Some(view) = self.views.first_mut() {
                        view.active_special = None;
                        view.active_tags = mask;
                        self.arrange_views();
                        let next = self.views.first().and_then(|view| {
                            view.visible().last().map(|client| client.window.clone())
                        });
                        self.focus_window_inner(next, false);
                    }
                } else if arg0 == "0" {
                    if let Some(view) = self.views.first_mut() {
                        let tag_count = view.tag_count.min(31);
                        view.active_special = None;
                        view.active_tags = if tag_count >= 32 {
                            u32::MAX
                        } else {
                            (1u32 << tag_count) - 1
                        };
                        self.arrange_views();
                    }
                }
            }
            "moveworkspace" | "movetoworkspace" => {
                if let Some(window) = self.dispatch_window(args) {
                    let mask = parse_mask(arg0);
                    self.set_client_tags(
                        &window,
                        mask,
                        (mask == 0).then(|| "scratchpad".to_string()),
                    );
                    let follow = mask.trailing_zeros();
                    if mask != 0 {
                        self.switch_tag(follow);
                    }
                }
            }
            "tag" | "tagsilent" => {
                if let Some(window) = self.dispatch_window(args) {
                    let mask = parse_mask(arg0);
                    if mask == 0 {
                        self.set_client_tags(&window, 0, Some("scratchpad".to_string()));
                    } else {
                        self.set_client_tags(&window, mask, None);
                    }
                }
            }
            "toggletag" => {
                if let Some(window) = self.dispatch_window(args) {
                    let mask = parse_mask(arg0);
                    for view in &mut self.views {
                        if let Some(client) = view.clients.iter_mut().find(|c| c.window == window) {
                            client.tags ^= mask;
                            if client.tags != 0 {
                                client.special = None;
                            } else {

                                client.special = Some("scratchpad".to_string());
                            }
                        }
                    }
                    self.arrange_views();
                }
            }
            "toggleview" | "comboview" => {
                let mask = parse_mask(arg0);
                if mask != 0 {
                    if let Some(view) = self.views.first_mut() {
                        view.active_special = None;
                        if action == "combineview" || action == "comboview" {
                            view.active_tags = mask;
                        } else {
                            let next = view.active_tags ^ mask;
                            if next != 0 {
                                view.active_tags = next;
                            }
                        }
                    }
                    self.arrange_views();
                    let next = self
                        .views
                        .first()
                        .and_then(|view| view.visible().last().map(|client| client.window.clone()));
                    self.focus_window_inner(next, false);
                }
            }
            "tagtoleft" | "tagtoright" => {
                if let Some(window) = self.dispatch_window(args) {
                    let delta: i32 = if action == "tagtoleft" { -1 } else { 1 };
                    self.shift_client_tag(&window, delta);
                }
            }
            "viewtoleft"
            | "viewtoright"
            | "view_insert"
            | "viewnext_have_client"
            | "viewprev_have_client"
            | "viewtoleft_have_client"
            | "viewtoright_have_client" => {
                let forward = matches!(
                    action,
                    "viewtoright" | "viewtoright_have_client" | "viewnext_have_client"
                ) || (action == "view_insert" && arg0 == "next");
                let need_clients = action.contains("have_client") || action == "view_insert";
                self.switch_adjacent_tag(forward, need_clients);
            }
            "viewcrossmon" | "tagcrossmon" => {

                if action == "viewcrossmon" {
                    let mask = parse_mask(arg0);
                    if mask != 0 && mask.count_ones() == 1 {
                        self.switch_tag(mask.trailing_zeros());
                    }
                } else if let Some(window) = self.dispatch_window(args) {
                    let mask = parse_mask(arg0);
                    self.set_client_tags(
                        &window,
                        mask,
                        (mask == 0).then(|| "scratchpad".to_string()),
                    );
                }
            }
            "toggle_special_tag" => self.toggle_special("scratchpad"),
            "tag_special_tag" => {
                if let Some(window) = self.dispatch_window(args) {
                    self.set_client_tags(&window, 0, Some("scratchpad".to_string()));
                    self.reveal_and_focus(window);
                }
            }
            "tag_special_silent" => {
                if let Some(window) = self.dispatch_window(args) {
                    self.set_client_tags(&window, 0, Some("scratchpad".to_string()));
                }
            }
            "toggle_named_special" => {
                let bare = arg0.strip_prefix("special:").unwrap_or(arg0);
                let bare = if bare == "special" {
                    "scratchpad"
                } else {
                    bare
                };
                if !bare.is_empty() {
                    self.toggle_special(bare);
                }
            }
            "tag_named_special" => {
                let bare = arg0.strip_prefix("special:").unwrap_or(arg0);
                let name = if bare == "special" {
                    "scratchpad"
                } else {
                    bare
                };
                if let Some(window) = self.dispatch_window(args) {
                    if !name.is_empty() {
                        self.set_client_tags(&window, 0, Some(name.to_string()));
                        self.reveal_and_focus(window);
                    }
                }
            }
            "toggle_named_scratchpad" => {
                let app_id = arg0;
                let title_filter = positional.get(1).map(|s| s.as_str()).unwrap_or("");
                let found = self
                    .views
                    .iter()
                    .flat_map(|view| view.clients.iter())
                    .find(|client| {
                        let (title, app) = window_title(&client.window);
                        app.eq_ignore_ascii_case(app_id)
                            && (title_filter.is_empty() || title == title_filter)
                    })
                    .map(|client| (client.window.clone(), client.special.clone()));
                match found {
                    Some((window, special)) => {
                        let name = special.unwrap_or_else(|| app_id.to_string());
                        self.register_special(&name);
                        let showing = self.views.first().is_some_and(|view| {
                            view.active_special.as_deref() == Some(name.as_str())
                        });
                        if showing {
                            if let Some(view) = self.views.first_mut() {
                                view.active_special = None;
                            }
                            self.arrange_views();
                        } else {
                            self.set_client_tags(&window, 0, Some(name));
                            self.reveal_and_focus(window);
                        }
                    }
                    None => {
                        if positional.len() > 2 {
                            let cmd: Vec<&str> =
                                positional[2..].iter().map(|s| s.as_str()).collect();
                            self.spawn_shell_command(&cmd.join(" "));
                        }
                    }
                }
            }
            "focusid" => {
                if let Some(id) = target_id.or_else(|| arg0.parse::<u64>().ok()) {
                    if let Some(client) = self
                        .views
                        .iter()
                        .flat_map(|view| view.clients.iter())
                        .find(|client| client.id == id)
                        .map(|client| client.window.clone())
                    {
                        self.reveal_and_focus(client);
                    }
                }
            }
            "focusmon" => {

                let _ = arg0;
                if let Some(window) = self
                    .views
                    .first()
                    .and_then(|view| view.visible().last().map(|client| client.window.clone()))
                {
                    self.focus_window(Some(window));
                }
            }
            "tagmon" => tracing::trace!("tagmon: single output, ignored"),
            "togglehdr" => {
                self.settings.appearance.hdr = !self.settings.appearance.hdr;
                self.mark_dirty();
                tracing::info!(hdr = self.settings.appearance.hdr, "HDR output toggled");
            }
            "disable_monitor"
            | "enable_monitor"
            | "toggle_monitor"
            | "sleep_monitor"
            | "wakeup_monitor"
            | "sleep_toggle_monitor"
            | "destroy_all_virtual_output"
            | "toggle_trackpad_enable" => {
                tracing::trace!(action, "single-output/no-hardware no-op");
            }
            "create_virtual_output" => {
                tracing::warn!("create_virtual_output: virtual outputs not supported yet");
            }
            "chvt" => tracing::trace!("chvt: handled by the session backend, ignored in dispatch"),
            "focusdir" | "focus_window_or_workspace" => {
                if let Some(focused) = self.focused.clone() {
                    if let Some(window) = self.directional_window(&focused, arg0) {
                        self.focus_window(Some(window));
                    } else if action == "focus_window_or_workspace" {
                        let forward = matches!(arg0, "right" | "down");
                        self.switch_adjacent_tag(forward, false);
                    }
                }
            }
            "focusstack" => self.focus_stack(args.first().is_none_or(|arg| arg != "prev")),
            "focuslast" | "togglejump" => {
                if let Some(window) = self.previous_focused.clone() {
                    self.reveal_and_focus(window);
                }
            }
            "overcircle" => {
                let next = !matches!(arg0, "prev" | "current_prev");
                let current_only = arg0.starts_with("current");
                let clients: Vec<Window> = if current_only {
                    self.views
                        .first()
                        .map(|view| {
                            view.visible()
                                .iter()
                                .filter(|client| !client.nofocus)
                                .map(|client| client.window.clone())
                                .collect()
                        })
                        .unwrap_or_default()
                } else {
                    self.views
                        .iter()
                        .flat_map(|view| view.clients.iter())
                        .filter(|client| !client.nofocus)
                        .map(|client| client.window.clone())
                        .collect()
                };
                if !clients.is_empty() {
                    let index = self
                        .focused
                        .as_ref()
                        .and_then(|focused| clients.iter().position(|w| w == focused))
                        .map_or(0, |i| {
                            if next {
                                (i + 1) % clients.len()
                            } else {
                                (i + clients.len() - 1) % clients.len()
                            }
                        });
                    let window = clients[index].clone();
                    self.reveal_and_focus(window);
                }
            }
            "groupjoin" => {
                if let Some(window) = self.dispatch_window(args) {
                    let group = self
                        .views
                        .iter()
                        .flat_map(|view| view.clients.iter())
                        .find(|client| client.window == window)
                        .and_then(|client| client.group)
                        .unwrap_or_else(|| {
                            let id = self.next_group_id;
                            self.next_group_id += 1;
                            id
                        });
                    for view in &mut self.views {
                        for client in &mut view.clients {
                            if client.window == window {
                                client.group = Some(group);
                            }
                        }
                    }
                    if !arg0.is_empty() {
                        if let Some(other) = self.directional_window(&window, arg0) {
                            for view in &mut self.views {
                                for client in &mut view.clients {
                                    if client.window == other {
                                        client.group = Some(group);
                                    }
                                }
                            }
                        }
                    }
                    self.arrange_views();
                }
            }
            "groupleave" => {
                if let Some(window) = self.dispatch_window(args) {
                    for view in &mut self.views {
                        for client in &mut view.clients {
                            if client.window == window {
                                client.group = None;
                            }
                        }
                    }
                    self.arrange_views();
                }
            }
            "groupfocus" => {
                let next = arg0 != "prev";
                if let Some(focused) = self.focused.clone() {
                    let group = self
                        .views
                        .iter()
                        .flat_map(|view| view.clients.iter())
                        .find(|client| client.window == focused)
                        .and_then(|client| client.group);
                    if let Some(group) = group {
                        let members: Vec<Window> = self
                            .views
                            .iter()
                            .flat_map(|view| view.clients.iter())
                            .filter(|client| client.group == Some(group) && !client.nofocus)
                            .map(|client| client.window.clone())
                            .collect();
                        if members.len() > 1 {
                            let index = members.iter().position(|w| w == &focused).unwrap_or(0);
                            let index = if next {
                                (index + 1) % members.len()
                            } else {
                                (index + members.len() - 1) % members.len()
                            };
                            let window = members[index].clone();
                            self.reveal_and_focus(window);
                        }
                    }
                }
            }
            "togglegamemode" => {
                if let Some(window) = self.dispatch_window(args) {
                    for view in &mut self.views {
                        for client in &mut view.clients {
                            if client.window == window {
                                client.game_mode = match arg0 {
                                    "on" | "1" | "true" => true,
                                    "off" | "0" | "false" => false,
                                    _ => !client.game_mode_active(),
                                };
                            }
                        }
                    }
                    self.arrange_views();
                }
            }
            "togglegroupbar" => {
                self.group_bar_visible = !self.group_bar_visible;
            }
            "zoom" => {
                if let Some(window) = self.dispatch_window(args) {
                    for view in &mut self.views {
                        if let Some(pos) = view
                            .clients
                            .iter()
                            .position(|client| client.window == window)
                        {
                            let entry = view.clients.remove(pos);
                            view.clients.insert(0, entry);
                        }
                    }
                    self.arrange_views();
                }
            }
            "centerwin" => {
                if let Some(window) = self.dispatch_window(args) {
                    let area = self
                        .views
                        .first()
                        .and_then(|view| self.space.output_geometry(&view.output));
                    if let Some(area) = area {
                        let size = self
                            .views
                            .iter()
                            .flat_map(|view| view.clients.iter())
                            .find(|client| client.window == window)
                            .map(|client| {
                                client
                                    .float_size
                                    .unwrap_or_else(|| toplevel_geometry(&client.window).size)
                            })
                            .unwrap_or_else(|| toplevel_geometry(&window).size);
                        let home: Point<i32, Logical> = (
                            area.loc.x + (area.size.w - size.w) / 2,
                            area.loc.y + (area.size.h - size.h) / 2,
                        )
                            .into();
                        for view in &mut self.views {
                            for client in &mut view.clients {
                                if client.window == window {
                                    client.home = Some(home);
                                    client.floating = true;
                                }
                            }
                        }
                        self.arrange_views();
                    }
                }
            }
            "exchange_client" | "move_client" => {
                if let Some(window) = self.dispatch_window(args) {
                    let other = self.directional_window(&window, arg0).or_else(|| {
                        self.stack_neighbor(&window, arg0 == "right" || arg0 == "down")
                    });
                    if let Some(other) = other {
                        self.swap_client_order(&window, &other);
                    }
                }
            }
            "exchange_stack_client" => {
                let next = arg0 != "prev";
                if let Some(window) = self.dispatch_window(args) {
                    if let Some(other) = self.stack_neighbor(&window, next) {
                        self.swap_client_order(&window, &other);
                    }
                }
            }
            "movewin" | "smartmovewin" => {
                if let Some(window) = self.dispatch_window(args) {
                    let (dx, dy) = if action == "movewin" {

                        let current = self
                            .window_frame(&window)
                            .map(|frame| frame.content)
                            .unwrap_or_default();
                        let axis = |token: Option<&&String>, cur: i32| -> i32 {
                            let Some(token) = token else {
                                return 0;
                            };
                            let token: &str = token;
                            if let Some(rest) = token.strip_prefix('+') {
                                parse_int(rest)
                            } else if let Some(rest) = token.strip_prefix('-') {
                                -parse_int(rest)
                            } else {
                                parse_int(token) - cur
                            }
                        };
                        (
                            axis(positional.get(0), current.loc.x),
                            axis(positional.get(1), current.loc.y),
                        )
                    } else {
                        let step = self
                            .views
                            .first()
                            .map(|view| view.options.gaps.inner_horizontal.round() as i32)
                            .unwrap_or(10);
                        let step = if step <= 0 { 10 } else { step };
                        match arg0 {
                            "left" => (-step, 0),
                            "right" => (step, 0),
                            "up" => (0, -step),
                            "down" => (0, step),
                            _ => (0, 0),
                        }
                    };
                    self.move_floating(&window, dx, dy);
                }
            }
            "resizewin" | "smartresizewin" => {
                if let Some(window) = self.dispatch_window(args) {
                    let (dx, dy) = if action == "resizewin" {

                        let (current, tiled) = {
                            let frame_size = self
                                .window_frame(&window)
                                .map(|frame| frame.content.size)
                                .unwrap_or_default();
                            let floating = self
                                .views
                                .iter()
                                .flat_map(|view| view.clients.iter())
                                .find(|client| &client.window == &window)
                                .is_some_and(|client| client.floating);
                            (frame_size, !floating)
                        };
                        let axis = |token: Option<&&String>, cur: i32, tiled: bool| -> i32 {
                            let Some(token) = token else {
                                return 0;
                            };
                            let token: &str = token;
                            if tiled {
                                if let Some(rest) = token.strip_prefix('-') {
                                    -parse_int(rest)
                                } else if let Some(rest) = token.strip_prefix('+') {
                                    parse_int(rest)
                                } else {
                                    parse_int(token)
                                }
                            } else if let Some(rest) = token.strip_prefix('+') {
                                parse_int(rest)
                            } else if let Some(rest) = token.strip_prefix('-') {
                                -parse_int(rest)
                            } else {
                                parse_int(token) - cur
                            }
                        };
                        (
                            axis(positional.get(0), current.w, tiled),
                            axis(positional.get(1), current.h, tiled),
                        )
                    } else {
                        let step = self
                            .views
                            .first()
                            .map(|view| view.options.gaps.inner_horizontal.round() as i32)
                            .unwrap_or(10);
                        let step = if step <= 0 { 10 } else { step };
                        match arg0 {
                            "left" => (-step, 0),
                            "right" => (step, 0),
                            "up" => (0, -step),
                            "down" => (0, step),
                            _ => (0, 0),
                        }
                    };
                    self.resize_floating(&window, dx, dy);
                }
            }
            "moveresize" => {
                self.kb_grab = match arg0 {
                    "curmove" => Some(KbGrab::Move),
                    "curresize" => Some(KbGrab::Resize),
                    _ => None,
                };
            }
            "scroller_stack" => {
                if let Some(view) = self.views.first_mut() {
                    let step = 200.0;
                    view.options.scroller_offset = match arg0 {
                        "left" | "up" => (view.options.scroller_offset - step).max(0.0),
                        _ => view.options.scroller_offset + step,
                    };
                }
                self.arrange_views();
            }
            "set_proportion" => {
                if let Some(window) = self.dispatch_window(args) {
                    let value: f64 = positional
                        .get(1)
                        .or_else(|| positional.first())
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0.0);
                    for view in &mut self.views {
                        for client in &mut view.clients {
                            if client.window == window {
                                client.scroller_proportion = value.clamp(0.0, 1.0);
                            }
                        }
                    }
                    self.arrange_views();
                }
            }
            "switch_proportion_preset" => {
                if let Some(window) = self.dispatch_window(args) {
                    const PRESETS: [f64; 6] = [0.25, 1.0 / 3.0, 0.5, 2.0 / 3.0, 0.75, 1.0];
                    let next = arg0 != "prev";
                    let current = self
                        .views
                        .iter()
                        .flat_map(|view| view.clients.iter())
                        .find(|client| client.window == window)
                        .map(|client| client.scroller_proportion)
                        .unwrap_or(0.0);
                    let value = if next {
                        PRESETS
                            .iter()
                            .copied()
                            .find(|p| *p > current + 0.001)
                            .unwrap_or(1.0)
                    } else {
                        PRESETS
                            .iter()
                            .rev()
                            .copied()
                            .find(|p| *p < current - 0.001)
                            .unwrap_or(0.0)
                    };
                    for view in &mut self.views {
                        for client in &mut view.clients {
                            if client.window == window {
                                client.scroller_proportion = value;
                            }
                        }
                    }
                    self.arrange_views();
                }
            }
            "setlayout" => {
                if let Some(kind) = layout_from_name(arg0) {
                    if let Some(view) = self.views.first_mut() {
                        view.layout = kind;
                    }
                    self.arrange_views();
                } else {
                    tracing::warn!(layout = arg0, "setlayout: unknown layout");
                }
            }
            "switch_layout" => self.cycle_layout(),
            "incnmaster" => {
                let delta = parse_int(arg0);
                if let Some(view) = self.views.first_mut() {
                    view.options.master_count =
                        (view.options.master_count as i32 + delta).max(0) as u32;
                }
                self.arrange_views();
            }
            "setmfact" => {
                if let Some(view) = self.views.first_mut() {
                    let value: f64 = arg0.parse().unwrap_or(0.0);
                    let factor = if arg0.starts_with('+') || arg0.starts_with('-') {
                        view.options.master_factor + value
                    } else {
                        value
                    };
                    view.options.master_factor = factor.clamp(0.1, 0.9);
                }
                self.arrange_views();
            }
            "incgaps" => {
                let delta = parse_int(arg0) as f64;
                if let Some(view) = self.views.first_mut() {
                    let gaps = &mut view.options.gaps;
                    gaps.inner_horizontal = (gaps.inner_horizontal + delta).max(0.0);
                    gaps.inner_vertical = (gaps.inner_vertical + delta).max(0.0);
                }
                self.arrange_views();
            }
            "togglegaps" => {
                if let Some(view) = self.views.first_mut() {
                    if let Some(saved) = view.saved_gaps.take() {
                        view.options.gaps = saved;
                    } else {
                        view.saved_gaps = Some(view.options.gaps);
                        view.options.gaps = kit_layout::Gaps::default();
                    }
                }
                self.arrange_views();
            }
            "dwindle_toggle_split_direction" | "dwindle_toggle_current_split" => {
                if let Some(view) = self.views.first_mut() {
                    view.options.dwindle_force_horizontal =
                        match view.options.dwindle_force_horizontal {
                            None => Some(true),
                            Some(true) => Some(false),
                            Some(false) => None,
                        };
                }
                self.arrange_views();
            }
            "dwindle_split_horizontal" => {
                if let Some(view) = self.views.first_mut() {
                    view.options.dwindle_force_horizontal = Some(true);
                }
                self.arrange_views();
            }
            "dwindle_split_vertical" => {
                if let Some(view) = self.views.first_mut() {
                    view.options.dwindle_force_horizontal = Some(false);
                }
                self.arrange_views();
            }
            "minimized" => {
                if let Some(window) = self.dispatch_window(args) {
                    crate::genie::minimize(self, &window);
                }
            }
            "restore_minimized" => {
                let target = self
                    .views
                    .iter()
                    .flat_map(|view| view.clients.iter())
                    .find(|client| client.minimized && !client.nofocus)
                    .map(|client| client.window.clone());
                if let Some(window) = target {
                    crate::genie::restore(self, &window, None);
                }
            }
            "minimize" => {
                if let Some(window) = self.dispatch_window(args) {
                    let minimized = self
                        .views
                        .iter()
                        .flat_map(|view| view.clients.iter())
                        .find(|client| client.window == window)
                        .is_some_and(|client| client.minimized);
                    if minimized {
                        crate::genie::restore(self, &window, None);
                    } else {
                        crate::genie::minimize(self, &window);
                    }
                }
            }
            "togglefullscreen" => self.toggle_fullscreen(),
            "togglefakefullscreen" => {
                if let Some(window) = self.dispatch_window(args) {
                    for view in &mut self.views {
                        for client in &mut view.clients {
                            if client.window == window {
                                client.fake_fullscreen = !client.fake_fullscreen;
                            }
                        }
                    }
                    self.arrange_views();
                }
            }
            "togglemaximize" | "togglemaximizescreen" | "maximize" => self.toggle_maximize(),
            "togglefloating" => self.toggle_floating(),
            "toggle_all_floating" => {
                let any_tiled = self.views.first().is_some_and(|view| {
                    view.visible()
                        .iter()
                        .any(|client| !client.floating && !client.fullscreen)
                });
                if let Some(view) = self.views.first_mut() {
                    let visible: Vec<Window> =
                        view.visible().iter().map(|c| c.window.clone()).collect();
                    for client in &mut view.clients {
                        if visible.contains(&client.window) {
                            client.floating = any_tiled;
                            client.auto_floating = false;
                        }
                    }
                }
                self.arrange_views();
            }
            "toggleoverlay" | "toggleglobal" => {
                if let Some(window) = self.dispatch_window(args) {
                    for view in &mut self.views {
                        for client in &mut view.clients {
                            if client.window == window {
                                if action == "toggleoverlay" {
                                    client.overlay = !client.overlay;
                                } else {
                                    client.global = !client.global;
                                }
                            }
                        }
                    }
                    self.arrange_views();
                }
            }
            "toggle_render_border" => {
                if let Some(window) = self.dispatch_window(args) {
                    let current = self
                        .views
                        .iter()
                        .flat_map(|view| view.clients.iter())
                        .find(|client| client.window == window)
                        .and_then(|client| client.style.border_enabled)
                        .unwrap_or(self.settings.appearance.border_enabled);
                    self.set_window_style(&window, |style| {
                        style.border_enabled = Some(!current);
                    });
                }
            }
            "setradius" => {
                if let Some(window) = self.dispatch_window(args) {
                    let value = parse_int(arg0);
                    self.set_window_style(&window, |style| {
                        style.border_radius = Some(value);
                    });
                }
            }
            "setopacity" => {
                if let Some(window) = self.dispatch_window(args) {
                    let value: f64 = positional
                        .get(1)
                        .or_else(|| positional.first())
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(1.0);
                    self.set_window_style(&window, |style| {
                        style.opacity = Some(value.clamp(0.0, 1.0) as f32);
                    });
                }
            }
            "noborder" | "noshadow" | "noinput" | "nofocus" | "noanimation" => {
                if let Some(window) = self.dispatch_window(args) {
                    let value = !matches!(arg0, "0" | "false" | "off");
                    match action {
                        "noborder" => self.set_window_style(&window, |style| {
                            style.border_enabled = Some(!value);
                        }),
                        "noshadow" => self.set_window_style(&window, |style| {
                            style.shadow_enabled = Some(!value);
                        }),
                        _ => {
                            for view in &mut self.views {
                                for client in &mut view.clients {
                                    if client.window == window {
                                        match action {
                                            "noinput" => client.noinput = value,
                                            "nofocus" => client.nofocus = value,
                                            _ => client.noanimation = value,
                                        }
                                    }
                                }
                            }
                            self.arrange_views();
                        }
                    }
                }
            }
            "titlebar" => {
                if let Some(window) = self.dispatch_window(args) {
                    let value = !matches!(arg0, "0" | "false" | "off");
                    for view in &mut self.views {
                        for client in &mut view.clients {
                            if client.window == window {
                                client.titlebar_visible = value;
                            }
                        }
                    }
                    self.arrange_views();
                }
            }
            "titlebar_global" => {
                let value = !matches!(arg0, "0" | "false" | "off");
                self.settings.titlebar.enabled = value;
                for view in &mut self.views {
                    for client in &mut view.clients {
                        client.titlebar_visible = value;
                    }
                }
                self.titlebar_revision = self.titlebar_revision.wrapping_add(1);
                self.arrange_views();
            }
            "toggletitlebar" => {
                if let Some(window) = self.dispatch_window(args) {
                    for view in &mut self.views {
                        for client in &mut view.clients {
                            if client.window == window {
                                client.titlebar_visible = !client.titlebar_visible;
                            }
                        }
                    }
                    self.arrange_views();
                }
            }
            "reload_config" => self.reload_config(),
            "load_config_file" => {
                let path = positional.first().map(|s| s.as_str()).unwrap_or("");
                if !path.is_empty() {
                    self.config_path = Some(std::path::PathBuf::from(path));
                    self.reload_config();
                }
            }
            "setkeymode" => {
                self.key_mode = if arg0.is_empty() {
                    "default".to_string()
                } else {
                    arg0.to_string()
                };
            }
            "setoption" => {
                if let Some(value) = positional.get(1) {
                    self.set_option(arg0, value);
                }
            }
            "switch_keyboard_layout" => {
                let Some(keyboard) = self.seat.get_keyboard() else {
                    return;
                };
                let count = self.keyboard_layouts().len().max(1);
                let arg = arg0.to_string();
                let index = keyboard.with_xkb_state(self, |mut ctx| {
                    let active = {
                        let xkb = ctx.xkb().lock().unwrap();
                        xkb.active_layout().0 as usize
                    };
                    let next = if arg == "prev" {
                        (active + count - 1) % count
                    } else if let Ok(wanted) = arg.parse::<usize>() {
                        wanted.min(count - 1)
                    } else {
                        (active + 1) % count
                    };
                    if next != active {
                        ctx.set_layout(Layout(next as u32));
                    }
                    next
                });
                self.kb_layout_index = index;
                self.publish_ipc();
            }
            "dismiss-error" | "dismiss_error" => {
                self.dismiss_config_error();
            }
            "toggleoverview" | "enteroverview" | "leaveoverview" => {
                self.toggle_overview(action, arg0);
            }
            "switcher" => {
                let next = !matches!(arg0, "prev" | "all_prev" | "all_tag_prev");
                self.cycle_switcher(next, arg0.starts_with("all"));
            }
            other => tracing::trace!(action = other, ?args, "unimplemented binding"),
        }
    }

    fn begin_close_ghost(&mut self, window: &Window) {
        if self.settings.effects.close_ms == 0 {
            return;
        }
        for view in &mut self.views {
            for client in &mut view.clients {
                if &client.window == window
                    && !client.noanimation
                    && !client.game_mode_active()
                    && client.closing_since.is_none()
                {
                    client.closing_since = Some(std::time::Instant::now());
                    client.close_requested_at = client.closing_since;
                }
            }
        }
    }

    /// Focuses another window on the same workspace when `window` had focus.
    fn focus_after_close(&mut self, window: &Window) {
        if self.focused.as_ref() == Some(window) {
            let next = self
                .views
                .iter()
                .flat_map(|view| {
                    view.clients
                        .iter()
                        .rev()
                        .filter(move |client| {
                            client.visible(view.active_tags)
                                && !client.minimized
                                && client.closing_since.is_none()
                                && &client.window != window
                        })
                        .map(|client| client.window.clone())
                })
                .next();
            self.focus_window(next);
        }
    }

    fn close_window(&mut self, window: &Window) {
        self.begin_close_ghost(window);
        self.focus_after_close(window);
        self.arrange_views();
        if let Some(toplevel) = window.toplevel() {
            toplevel.send_close();
        } else if let Some(x11) = window.x11_surface() {
            let _ = x11.close();
        }
    }

    fn set_window_style(
        &mut self,
        window: &Window,
        f: impl FnOnce(&mut crate::settings::WindowStyle),
    ) {
        for view in &mut self.views {
            if let Some(client) = view
                .clients
                .iter_mut()
                .find(|client| &client.window == window)
            {
                f(&mut client.style);
                break;
            }
        }
        self.arrange_views();
    }

    fn stack_neighbor(&self, window: &Window, next: bool) -> Option<Window> {
        let view = self.views.first()?;
        let clients: Vec<Window> = view
            .visible()
            .iter()
            .map(|client| client.window.clone())
            .collect();
        let pos = clients.iter().position(|w| w == window)?;
        let idx = if next {
            (pos + 1) % clients.len()
        } else {
            (pos + clients.len() - 1) % clients.len()
        };
        (clients.len() > 1).then(|| clients[idx].clone())
    }

    fn swap_client_order(&mut self, a: &Window, b: &Window) {
        for view in &mut self.views {
            if let (Some(pa), Some(pb)) = (
                view.clients.iter().position(|c| &c.window == a),
                view.clients.iter().position(|c| &c.window == b),
            ) {
                view.clients.swap(pa, pb);
            }
        }
        self.arrange_views();
    }

    fn shift_client_tag(&mut self, window: &Window, delta: i32) {
        let (tags, count) = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window)
            .map(|client| {
                (
                    client.tags,
                    self.views.first().map_or(9, |view| view.tag_count),
                )
            })
            .unwrap_or((1, 9));
        let current = tags.trailing_zeros() as i32;
        let count = count.max(1) as i32;
        let next = (current + delta).rem_euclid(count);
        self.set_client_tags(window, 1 << next.max(0), None);
    }

    fn switch_adjacent_tag(&mut self, forward: bool, require_clients: bool) {
        let Some(view) = self.views.first() else {
            return;
        };
        let count = view.tag_count as i32;
        if count <= 0 {
            return;
        }
        let current = view.active_tags.trailing_zeros() as i32;
        let has_clients = |index: u32| {
            let bit = 1 << index;
            view.clients.iter().any(|client| {
                client.special.is_none() && client.tags & bit != 0 && !client.minimized
            })
        };
        for step in 1..=count {
            let candidate = if forward {
                (current + step) % count
            } else {
                (current - step).rem_euclid(count)
            };
            if !require_clients || has_clients(candidate as u32) {
                self.switch_tag(candidate.max(0) as u32);
                return;
            }
        }
    }

    pub fn move_floating(&mut self, window: &Window, dx: i32, dy: i32) {
        for view in &mut self.views {
            for client in &mut view.clients {
                if client.window == *window {

                    let current = client
                        .frame
                        .as_ref()
                        .map(|frame| frame.content.loc)
                        .or(client.home)
                        .unwrap_or_else(|| (100, 100).into());
                    client.home = Some((current.x + dx, current.y + dy).into());
                    client.floating = true;
                }
            }
        }
        self.arrange_views();
    }

    pub fn resize_floating(&mut self, window: &Window, dx: i32, dy: i32) {
        for view in &mut self.views {
            for client in &mut view.clients {
                if client.window == *window {

                    let current = client.float_size.unwrap_or_else(|| {
                        client
                            .frame
                            .as_ref()
                            .map(|frame| frame.content.size)
                            .filter(|size| size.w > 0 && size.h > 0)
                            .unwrap_or_else(|| toplevel_geometry(&client.window).size)
                    });
                    let next = crate::state::clamp_window_size(
                        &client.window,
                        Size::from(((current.w + dx).max(1), (current.h + dy).max(1))),
                    );
                    client.float_size = Some(next);
                    client.last_float_adopt = None;
                    client.float_adopt_streak = 0;
                    self.geometry_configure_guard.insert(
                        client.id,
                        (
                            next,
                            std::time::Instant::now() + std::time::Duration::from_secs(2),
                        ),
                    );
                    client.floating = true;
                }
            }
        }
        self.arrange_views();
    }
}

/// A grid window held by the pointer. It keeps its place in the layout: moving
/// over another window's cell swaps the two, and letting go drops it in its cell.
#[derive(Clone, Debug)]
pub struct TileDrag {
    window: Window,
    pointer: Point<f64, Logical>,
    /// Where the pointer holds the window, as a fraction of its width.
    hold_x: f64,
    /// Same, in pixels from the top of the content. Negative on the titlebar.
    hold_y: f64,
    /// The cell the pointer is over, so one visit swaps only once.
    over: Option<kit_layout::ClientId>,
}

struct Wanted {
    window: Window,
    location: Point<i32, Logical>,
    size: Option<Size<i32, Logical>>,
    fullscreen: bool,
    frame: crate::view::WindowFrame,
}

const GEOMETRY_BIAS_LIMIT: i32 = 1;

const GEOMETRY_CONFIGURE_HISTORY_TTL: std::time::Duration =
    std::time::Duration::from_secs(10);

const GEOMETRY_CONFIGURE_HISTORY_MAX: usize = 1024;

const GEOMETRY_ROUNDING_TOLERANCE: i32 = 1;

const GEOMETRY_SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

const GEOMETRY_ADOPT_STREAK_WINDOW: std::time::Duration =
    std::time::Duration::from_secs(10);

const GEOMETRY_MAX_ADOPT_STREAK: u8 = 2;

#[must_use]
pub fn is_exe_class(class: &str) -> bool {
    class.trim().to_ascii_lowercase().ends_with(".exe")
}

#[must_use]
pub fn uses_buffer_content_size(app_id: &str) -> bool {
    let lower = app_id.to_ascii_lowercase();
    lower == "windscribe"
        || lower == "mullvad vpn"
        || lower == "mullvad-vpn"
        || lower == "mullvad"
}

#[must_use]
pub fn window_uses_buffer_content_size(window: &Window) -> bool {
    let (_, app_id) = window_title(window);
    uses_buffer_content_size(&app_id)
}

fn buffer_sized_window_size(content: Size<i32, Logical>) -> Option<Size<i32, Logical>> {
    (content.w >= 8 && content.h >= 8)
        .then_some(Size::from((content.w.min(16384), content.h.min(16384))))
}

fn size_plus_bias(base: Size<i32, Logical>, bias: crate::view::GeometryBias) -> Size<i32, Logical> {
    Size::from(((base.w + bias.w).max(0), (base.h + bias.h).max(0)))
}

fn size_without_bias(
    reported: Size<i32, Logical>,
    bias: crate::view::GeometryBias,
) -> Size<i32, Logical> {
    Size::from(((reported.w - bias.w).max(0), (reported.h - bias.h).max(0)))
}

fn size_difference(
    a: Size<i32, Logical>,
    b: Size<i32, Logical>,
) -> crate::view::GeometryBias {
    crate::view::GeometryBias::new(a.w - b.w, a.h - b.h)
}

fn sizes_near(a: Size<i32, Logical>, b: Size<i32, Logical>, tolerance: i32) -> bool {
    (a.w - b.w).abs() <= tolerance && (a.h - b.h).abs() <= tolerance
}

fn plausible_geometry_bias(bias: crate::view::GeometryBias) -> bool {
    bias.w.abs() <= GEOMETRY_BIAS_LIMIT && bias.h.abs() <= GEOMETRY_BIAS_LIMIT
}

fn reported_matches_configure_history(
    history: &[(Size<i32, Logical>, std::time::Instant)],
    reported: Size<i32, Logical>,
    bias: crate::view::GeometryBias,
    now: std::time::Instant,
) -> bool {
    history.iter().any(|(size, at)| {
        now.checked_duration_since(*at).unwrap_or_default()
            <= GEOMETRY_CONFIGURE_HISTORY_TTL
            && sizes_near(
                reported,
                size_plus_bias(*size, bias),
                GEOMETRY_ROUNDING_TOLERANCE,
            )
    })
}

#[must_use]
pub fn window_root_surface(window: &Window) -> Option<WlSurface> {
    use smithay::wayland::seat::WaylandFocus as _;
    window.wl_surface().map(|surface| surface.into_owned())
}

/// Whether there is a picture of this window to fade out, and a wish to.
fn can_animate_close(
    settings: &crate::settings::Settings,
    client: &crate::view::ClientEntry,
) -> bool {
    settings.effects.close_ms > 0
        && !client.noanimation
        && !client.game_mode_active()
        && !client.minimized
        && client.frame.is_some()
        && !client.last_look.elements.is_empty()
}

/// Whether a window's opening animation is still running.
#[must_use]
pub fn window_is_opening(
    client: &crate::view::ClientEntry,
    settings: &crate::settings::Settings,
    now: std::time::Instant,
) -> bool {
    let effects = &settings.effects;
    if client.noanimation || client.game_mode_active() {
        return false;
    }
    let Some(started) = client.first_presented_at else {
        return false;
    };
    let elapsed = now.checked_duration_since(started).unwrap_or_default();
    [
        (effects.open_ms, effects.open_curve),
        (effects.fade_in_ms, effects.fade_in_curve),
    ]
    .into_iter()
    .any(|(ms, curve)| {
        ms > 0
            && !curve
                .to_curve_kind()
                .is_settled_at(elapsed, std::time::Duration::from_millis(ms))
    })
}

pub fn open_animation_alpha(
    client: &crate::view::ClientEntry,
    settings: &crate::settings::Settings,
    now: std::time::Instant,
) -> f32 {

    if client.noanimation || client.game_mode_active() {
        return 1.0;
    }

    let (ms, easing) = if settings.effects.fade_in_ms > 0 {
        (settings.effects.fade_in_ms, settings.effects.fade_in_curve)
    } else {
        (settings.effects.open_ms, settings.effects.open_curve)
    };
    if ms == 0 || client.noanimation || client.game_mode_active() {
        return 1.0;
    }
    let kind = easing.to_curve_kind();
    let Some(started) = client.first_presented_at else {
        return 1.0;
    };
    let elapsed = now.checked_duration_since(started).unwrap_or_default();
    if kind.is_settled_at(elapsed, std::time::Duration::from_millis(ms)) {
        return 1.0;
    }
    let eased = eased_progress_at(kind, elapsed, ms);
    let faded = crate::anim_tree::fade_in_alpha(&crate::anim_tree::AnimStyle::default(), eased);
    let begin = settings.effects.fade_in_begin.clamp(0.0, 1.0);
    (begin + (1.0 - begin) * faded).clamp(0.0, 1.0)
}

#[must_use]
pub fn open_animation_scale(
    client: &crate::view::ClientEntry,
    settings: &crate::settings::Settings,
    now: std::time::Instant,
) -> f64 {
    let ms = settings.effects.open_ms;
    if ms == 0 || client.noanimation || client.game_mode_active() {
        return 1.0;
    }
    let Some(started) = client.first_presented_at else {
        return 1.0;
    };
    let elapsed = now.checked_duration_since(started).unwrap_or_default();
    let kind = settings.effects.open_curve.to_curve_kind();
    if kind.is_settled_at(elapsed, std::time::Duration::from_millis(ms)) {
        return 1.0;
    }
    let eased = eased_progress_at(kind, elapsed, ms);
    open_scale_at(settings.effects.open_zoom, eased)
}

fn eased_progress_at(
    curve: crate::anim_tree::CurveKind,
    elapsed: std::time::Duration,
    duration_ms: u64,
) -> f32 {
    curve.eval_progress(elapsed, std::time::Duration::from_millis(duration_ms))
}

fn open_scale_at(zoom: f32, eased: f32) -> f64 {
    let style = crate::anim_tree::AnimStyle {
        popin: Some(zoom.clamp(0.05, 1.0)),
        ..crate::anim_tree::AnimStyle::default()
    };
    f64::from(crate::anim_tree::popin_scale(&style, eased)).max(0.05)
}

fn rect_to_geom(rect: smithay::utils::Rectangle<i32, Logical>) -> crate::anim_tree::WindowGeom {
    crate::anim_tree::WindowGeom::new(
        crate::anim_tree::Vec2::new(rect.loc.x as f32, rect.loc.y as f32),
        crate::anim_tree::Vec2::new(rect.size.w as f32, rect.size.h as f32),
        1.0,
    )
}

fn geom_to_rect(geom: crate::anim_tree::WindowGeom) -> smithay::utils::Rectangle<i32, Logical> {
    let x0 = geom.pos.x.round() as i32;
    let x1 = (geom.pos.x + geom.size.x).round() as i32;
    let y0 = geom.pos.y.round() as i32;
    let y1 = (geom.pos.y + geom.size.y).round() as i32;
    smithay::utils::Rectangle::new((x0, y0).into(), ((x1 - x0).max(1), (y1 - y0).max(1)).into())
}

fn windows_move_start_frame(
    pre: &crate::view::WindowFrame,
    target: &crate::view::WindowFrame,
) -> crate::view::WindowFrame {
    let Some(target_bar) = target.bar else {
        return pre.clone();
    };
    if pre.bar.is_some() || pre.content.size.h <= 1 {
        return pre.clone();
    }
    let bar_h = target_bar
        .size
        .h
        .max(1)
        .min(pre.content.size.h.saturating_sub(1));
    let bar = smithay::utils::Rectangle::new(
        pre.content.loc,
        (pre.content.size.w.max(1), bar_h).into(),
    );
    let content = smithay::utils::Rectangle::new(
        (pre.content.loc.x, pre.content.loc.y.saturating_add(bar_h)).into(),
        (pre.content.size.w.max(1), pre.content.size.h - bar_h).into(),
    );
    crate::view::WindowFrame {
        bar: Some(bar),
        content,
    }
}

fn maximize_rect_at(
    old: smithay::utils::Rectangle<i32, Logical>,
    new: smithay::utils::Rectangle<i32, Logical>,
    e: f64,
) -> smithay::utils::Rectangle<i32, Logical> {
    let lerp = |a: i32, b: i32| (f64::from(a) + f64::from(b - a) * e).round() as i32;
    let x0 = lerp(old.loc.x, new.loc.x);
    let x1 = lerp(old.loc.x + old.size.w, new.loc.x + new.size.w);
    let y0 = lerp(old.loc.y, new.loc.y);
    let y1 = lerp(old.loc.y + old.size.h, new.loc.y + new.size.h);
    smithay::utils::Rectangle::new((x0, y0).into(), ((x1 - x0).max(1), (y1 - y0).max(1)).into())
}

#[must_use]
pub fn maximize_progress(
    client: &crate::view::ClientEntry,
    settings: &crate::settings::Settings,
    now: std::time::Instant,
) -> Option<(f64, smithay::utils::Rectangle<i32, Logical>)> {
    let anim = client.maximize_anim.as_ref()?;
    let ms = settings.effects.maximize_ms;
    if ms == 0 || client.noanimation || client.game_mode_active() {
        return None;
    }
    let elapsed = now.checked_duration_since(anim.started).unwrap_or_default();
    let kind = settings.effects.maximize_curve.to_curve_kind();
    if kind.is_settled_at(elapsed, std::time::Duration::from_millis(ms)) {
        return None;
    }
    let e = f64::from(eased_progress_at(kind, elapsed, ms));
    Some((e, maximize_rect_at(anim.old_content, anim.new_content, e)))
}

#[must_use]
pub fn dim_progress(
    client: &crate::view::ClientEntry,
    settings: &crate::settings::Settings,
    now: std::time::Instant,
) -> f32 {
    let Some(started) = client.dim_started else {
        return client.dim_to.clamp(0.0, 1.0);
    };
    let dimming = client.dim_to > client.dim_from;
    let (ms, easing) = if dimming {
        (
            settings.effects.dim_in_ms,
            settings.effects.dim_in_curve,
        )
    } else {
        (
            settings.effects.dim_out_ms,
            settings.effects.dim_out_curve,
        )
    };
    let kind = easing.to_curve_kind();
    let elapsed = now.checked_duration_since(started).unwrap_or_default();
    if kind.is_settled_at(elapsed, std::time::Duration::from_millis(ms)) {
        return client.dim_to.clamp(0.0, 1.0);
    }
    let eased = kind.eval_progress(elapsed, std::time::Duration::from_millis(ms));
    (client.dim_from + (client.dim_to - client.dim_from) * eased).clamp(0.0, 1.0)
}

#[must_use]
pub fn toplevel_geometry(window: &Window) -> Rectangle<i32, Logical> {
    use smithay::wayland::seat::WaylandFocus as _;
    let Some(surface) = window.wl_surface() else {
        return window.geometry();
    };
    use smithay::wayland::shell::xdg::SurfaceCachedState;
    let has_set_geometry = with_states(&surface, |states| {
        states
            .cached_state
            .get::<SurfaceCachedState>()
            .current()
            .geometry
            .is_some()
    });
    if has_set_geometry {
        return window.geometry();
    }
    let root_size = with_states(&surface, |states| {
        states
            .data_map
            .get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()
            .and_then(|data| data.lock().unwrap().surface_size())
    });
    root_size.map_or_else(|| window.geometry(), Rectangle::from_size)
}

#[derive(Clone, Debug)]
pub struct AnrState {
    pub client_id: u64,
    pub pid: u32,
    pub since: std::time::Instant,
    pub seq: u64,
    pub title: String,
    pub app_id: String,
}

impl Kitwm {
    fn window_pid_for(&self, window: &Window) -> u32 {
        use smithay::reexports::wayland_server::Resource as _;
        use smithay::wayland::seat::WaylandFocus as _;
        if let Some(x11) = window.x11_surface() {
            return x11.pid().unwrap_or(0);
        }
        window
            .wl_surface()
            .and_then(|s| s.client())
            .and_then(|c| c.get_credentials(&self.display_handle).ok())
            .map_or(0, |creds| creds.pid.max(0) as u32)
    }

    pub fn handle_wayland_pong(&mut self, shell_client: &smithay::wayland::shell::xdg::ShellClient) {
        let matched: Vec<u64> = self
            .views
            .iter()
            .flat_map(|v| v.clients.iter())
            .filter(|c| c.window.toplevel().is_some_and(|t| t.client() == *shell_client))
            .map(|c| c.id)
            .collect();
        let mut cleared_active = false;
        for id in matched {
            self.anr_ping_pending.remove(&id);
            if self.anr_active.as_ref().is_some_and(|a| a.client_id == id) {
                self.anr_active = None;
                self.anr_seq = self.anr_seq.wrapping_add(1);
                cleared_active = true;
            }
        }
        if cleared_active {
            self.publish_shm_state();
        }
    }

    pub fn handle_x11_pong(&mut self, x11_window_id: u32) {
        let matched: Vec<u64> = self
            .views
            .iter()
            .flat_map(|v| v.clients.iter())
            .filter(|c| c.window.x11_surface().is_some_and(|x| x.window_id() == x11_window_id))
            .map(|c| c.id)
            .collect();
        let mut cleared_active = false;
        for id in matched {
            self.anr_ping_pending.remove(&id);
            if self.anr_active.as_ref().is_some_and(|a| a.client_id == id) {
                self.anr_active = None;
                self.anr_seq = self.anr_seq.wrapping_add(1);
                cleared_active = true;
            }
        }
        if cleared_active {
            self.publish_shm_state();
        }
    }

    const ANR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
    const ANR_SNOOZE: std::time::Duration = std::time::Duration::from_secs(20);

    pub fn anr_wait_client(&mut self, client_id: u64) {
        let until = std::time::Instant::now() + Self::ANR_SNOOZE;
        self.anr_snooze_until.insert(client_id, until);
        self.anr_ping_pending.remove(&client_id);
        if self.anr_active.as_ref().is_some_and(|a| a.client_id == client_id) {
            self.anr_active = None;
            self.anr_seq = self.anr_seq.wrapping_add(1);
        }
        self.publish_shm_state();
    }

    pub fn kill_client_by_id(&mut self, client_id: u64) {
        let Some(window) = self.window_by_id(client_id) else {
            if self.anr_active.as_ref().is_some_and(|a| a.client_id == client_id) {
                self.anr_active = None;
                self.anr_seq = self.anr_seq.wrapping_add(1);
                self.publish_shm_state();
            }
            return;
        };
        let pid = self.window_pid_for(&window);
        if self.anr_active.as_ref().is_some_and(|a| a.client_id == client_id) {
            self.anr_active = None;
            self.anr_seq = self.anr_seq.wrapping_add(1);
        }
        self.anr_ping_pending.remove(&client_id);
        self.anr_snooze_until.remove(&client_id);
        if pid > 1 && pid != std::process::id() {
            tracing::warn!(client_id, pid, "force-killing unresponsive client");
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        } else {
            self.close_window(&window);
        }
        self.publish_shm_state();
    }

    pub fn tick_anr(&mut self) {
        const PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
        let anr_timeout = Self::ANR_TIMEOUT;
        let now = std::time::Instant::now();
        if now.saturating_duration_since(self.anr_last_check) < PING_INTERVAL {
            return;
        }
        self.anr_last_check = now;
        let before_exports = self.export_cache.len();
        self.export_cache
            .retain(|(_, at, _, _, _)| now.saturating_duration_since(*at) < std::time::Duration::from_secs(10));
        if self.export_cache.is_empty() && before_exports > 0 {
            self.export_cache.shrink_to_fit();
        }
        if self.session_locked {
            return;
        }
        let self_pid = std::process::id();
        self.anr_snooze_until.retain(|_, until| *until > now);
        let mut to_ping: Vec<(u64, Window)> = Vec::new();
        let mut oldest_frozen: Option<(u64, std::time::Instant, Window)> = None;
        for view in &self.views {
            for client in &view.clients {
                if client.closing_since.is_some() || client.minimized {
                    continue;
                }
                if !client.visible(view.active_tags) && self.focused.as_ref() != Some(&client.window) {
                    continue;
                }
                if self.anr_snooze_until.contains_key(&client.id) {
                    continue;
                }
                if let Some(&sent_at) = self.anr_ping_pending.get(&client.id) {
                    if now.saturating_duration_since(sent_at) >= anr_timeout {
                        let replace = oldest_frozen
                            .as_ref()
                            .is_none_or(|(_, prev, _)| sent_at < *prev);
                        if replace {
                            oldest_frozen = Some((client.id, sent_at, client.window.clone()));
                        }
                    }
                } else {
                    to_ping.push((client.id, client.window.clone()));
                }
            }
        }
        for (id, window) in to_ping {
            let pid = self.window_pid_for(&window);
            if pid == 0 || pid == self_pid {
                continue;
            }
            let serial = smithay::utils::SERIAL_COUNTER.next_serial();
            if window.send_ping(serial).is_ok() {
                self.anr_ping_pending.insert(id, now);
            }
        }
        let mut dirty = false;
        match oldest_frozen {
            Some((id, sent_at, window)) => {
                let is_same = self.anr_active.as_ref().is_some_and(|a| a.client_id == id);
                if is_same {
                    dirty = true;
                } else {
                    let (title, app_id) = window_title(&window);
                    let pid = self.window_pid_for(&window);
                    self.anr_seq = self.anr_seq.wrapping_add(1);
                    self.anr_active = Some(AnrState {
                        client_id: id,
                        pid,
                        since: sent_at,
                        seq: self.anr_seq,
                        title,
                        app_id,
                    });
                    dirty = true;
                }
            }
            None => {
                if self.anr_active.take().is_some() {
                    self.anr_seq = self.anr_seq.wrapping_add(1);
                    dirty = true;
                }
            }
        }
        if dirty {
            self.publish_shm_state();
        }
    }
}

#[must_use]
pub fn window_inset(window: &Window) -> Point<i32, Logical> {

    let inset = toplevel_geometry(window).loc;
    Point::from((inset.x.clamp(-256, 256), inset.y.clamp(-256, 256)))
}

#[must_use]
pub fn window_size_limits(window: &Window) -> (Size<i32, Logical>, Size<i32, Logical>) {
    if let Some(toplevel) = window.toplevel() {
        use smithay::wayland::shell::xdg::SurfaceCachedState;
        let surface = toplevel.wl_surface();
        return with_states(surface, |states| {
            let mut state = states.cached_state.get::<SurfaceCachedState>();
            let current = state.current();
            (current.min_size, current.max_size)
        });
    }
    if let Some(x11) = window.x11_surface() {
        let min = x11.min_size().unwrap_or_else(|| Size::from((1, 1)));
        let max = x11
            .max_size()
            .filter(|size| size.w > 0 && size.h > 0)
            .unwrap_or_else(|| Size::from((i32::MAX, i32::MAX)));
        return (min, max);
    }
    (Size::from((1, 1)), Size::from((i32::MAX, i32::MAX)))
}

/// Windows that make no sense in a grid cell: dialogs, and anything that can't be resized.
#[must_use]
pub fn window_wants_float(
    window: &Window,
    x11_ids: &std::collections::HashSet<u32>,
) -> bool {
    if window_uses_buffer_content_size(window) {
        return true;
    }
    if let Some(x11) = window.x11_surface() {
        use smithay::xwayland::xwm::WmWindowType;
        // Some toolkits point this at the root window or a hidden leader window.
        if x11
            .is_transient_for()
            .is_some_and(|parent| parent != x11.window_id() && x11_ids.contains(&parent))
            || x11.is_modal()
            || x11
                .window_type()
                .is_some_and(|kind| !matches!(kind, WmWindowType::Normal))
        {
            return true;
        }
    }
    if window
        .toplevel()
        .is_some_and(|toplevel| toplevel.parent().is_some())
    {
        return true;
    }
    let (min, max) = window_size_limits(window);
    is_fixed_size(min, max)
}

fn is_fixed_size(min: Size<i32, Logical>, max: Size<i32, Logical>) -> bool {
    max.w > 0 && max.h > 0 && min.w >= max.w && min.h >= max.h
}

fn floats_by_default(
    settings: &crate::settings::Settings,
    rule: Option<&crate::settings::RuleConfig>,
    window: &Window,
    x11_ids: &std::collections::HashSet<u32>,
) -> bool {
    rule.and_then(|rule| rule.floating).unwrap_or_else(|| {
        settings.appearance.layout == "floating" || window_wants_float(window, x11_ids)
    })
}

/// Whether nobody decided if this window floats, so its own properties do.
fn floats_by_nature(
    settings: &crate::settings::Settings,
    rule: Option<&crate::settings::RuleConfig>,
) -> bool {
    rule.and_then(|rule| rule.floating).is_none() && settings.appearance.layout != "floating"
}

/// Places a window in its cell. The cell always wins over the window's minimum
/// size; a window that can't grow to fill it is centered. Zero means no maximum.
fn fit_in_cell(
    cell: Rectangle<i32, Logical>,
    max: Size<i32, Logical>,
    bar_height: i32,
) -> Rectangle<i32, Logical> {
    let limit = |length: i32, max: i32| if max > 0 { length.min(max) } else { length };
    let w = limit(cell.size.w, max.w);
    let h = if max.h > 0 {
        limit(cell.size.h, max.h.saturating_add(bar_height))
    } else {
        cell.size.h
    };
    Rectangle::new(
        (
            cell.loc.x + (cell.size.w - w) / 2,
            cell.loc.y + (cell.size.h - h) / 2,
        )
            .into(),
        (w, h).into(),
    )
}

/// How far to move `after` so the pointer holds it where it held `before`.
fn drag_offset(
    before: Rectangle<i32, Logical>,
    after: Rectangle<i32, Logical>,
    pointer: Point<f64, Logical>,
) -> Point<i32, Logical> {
    let axis = |pointer: f64, from: i32, from_len: i32, to: i32, to_len: i32| {
        if pointer >= f64::from(to) && pointer < f64::from(to + to_len) {
            return 0;
        }
        let held = ((pointer - f64::from(from)) / f64::from(from_len.max(1))).clamp(0.0, 1.0);
        (pointer - held * f64::from(to_len)).round() as i32 - to
    };
    Point::from((
        axis(pointer.x, before.loc.x, before.size.w, after.loc.x, after.size.w),
        axis(pointer.y, before.loc.y, before.size.h, after.loc.y, after.size.h),
    ))
}

#[must_use]
pub fn clamp_floating_content_y(
    content_y: i32,
    content_h: i32,
    bar_height: i32,
    area_top: i32,
    area_bottom: i32,
    titlebar_bottom: bool,
) -> i32 {
    if titlebar_bottom {
        let max_y = (area_bottom - content_h - bar_height).max(area_top);
        content_y.clamp(area_top, max_y)
    } else {
        let bar_y = (content_y - bar_height).max(area_top);
        bar_y + bar_height
    }
}

#[must_use]
pub fn clamp_window_size(window: &Window, size: Size<i32, Logical>) -> Size<i32, Logical> {

    if window_uses_buffer_content_size(window)
        && let Some(committed) = buffer_sized_window_size(toplevel_geometry(&window).size)
    {
        return committed;
    }
    let (min, max) = window_size_limits(window);
    let width = size
        .w
        .max(min.w)
        .min(if max.w > 0 { max.w } else { i32::MAX })
        .min(16384);
    let height = size
        .h
        .max(min.h)
        .min(if max.h > 0 { max.h } else { i32::MAX })
        .min(16384);
    Size::from((width.max(1), height.max(1)))
}

/// Whether a window gets its size from the layout rather than choosing it.
fn layout_decides_size(client: &crate::view::ClientEntry) -> bool {
    (!client.floating || client.maximized) && !client.fullscreen
}

/// Tells a client its edges are held in place. Without this, toolkits treat the
/// window as floating: they draw shadows and go back to their remembered size.
fn set_tiled_state(
    state: &mut smithay::wayland::shell::xdg::ToplevelState,
    tiled: bool,
) -> bool {
    let mut changed = false;
    for edge in [
        xdg_toplevel::State::TiledLeft,
        xdg_toplevel::State::TiledRight,
        xdg_toplevel::State::TiledTop,
        xdg_toplevel::State::TiledBottom,
    ] {
        changed |= if tiled {
            state.states.set(edge)
        } else {
            state.states.unset(edge)
        };
    }
    changed
}

pub(crate) fn configure_window(
    window: &Window,
    size: Size<i32, Logical>,
    fullscreen: bool,
    tiled: bool,
    location: Point<i32, Logical>,
) {
    if let Some(x11) = window.x11_surface() {
        let _ = x11.set_fullscreen(fullscreen);

        let ext = x11.frame_extents();
        let outer = Rectangle::new(
            (location.x - ext.left, location.y - ext.top).into(),
            (
                (size.w + ext.left + ext.right).max(1),
                (size.h + ext.top + ext.bottom).max(1),
            )
                .into(),
        );
        if x11.last_configure() != outer {
            let _ = x11.configure(Some(outer));
        }
        return;
    }
    let Some(toplevel) = window.toplevel() else {
        return;
    };
    let changed = toplevel.with_pending_state(|state| {
        let mut changed = false;
        if state.size != Some(size) {
            state.size = Some(size);
            changed = true;
        }
        let has_fullscreen = state.states.contains(xdg_toplevel::State::Fullscreen);
        if fullscreen && !has_fullscreen {
            state.states.set(xdg_toplevel::State::Fullscreen);
            changed = true;
        } else if !fullscreen && has_fullscreen {
            state.states.unset(xdg_toplevel::State::Fullscreen);
            changed = true;
        }
        changed | set_tiled_state(state, tiled)
    });
    // The first configure answers the client's first commit, which also says
    // whether the window is a dialog.
    if changed && toplevel.is_initial_configure_sent() {
        toplevel.send_pending_configure();
    }
}

fn tags_array(tags: u32, count: u32) -> Vec<u32> {
    (1..=count)
        .filter(|index| tags & (1_u32 << (index - 1)) != 0)
        .collect()
}

const LAYOUTS: [(&str, &str, kit_layout::LayoutKind); 14] = [
    ("horizontal", "T", kit_layout::LayoutKind::Horizontal),
    ("scroller", "S", kit_layout::LayoutKind::Scroller),
    ("grid", "G", kit_layout::LayoutKind::Grid),
    ("monocle", "M", kit_layout::LayoutKind::Monocle),
    ("deck", "K", kit_layout::LayoutKind::Deck),
    ("center-master", "CT", kit_layout::LayoutKind::CenterMaster),
    ("right-master", "RT", kit_layout::LayoutKind::RightMaster),
    (
        "vertical-scroller",
        "VS",
        kit_layout::LayoutKind::VerticalScroller,
    ),
    ("vertical", "VT", kit_layout::LayoutKind::Vertical),
    ("vertical-grid", "VG", kit_layout::LayoutKind::VerticalGrid),
    ("vertical-deck", "VK", kit_layout::LayoutKind::VerticalDeck),
    ("dwindle", "DW", kit_layout::LayoutKind::Dwindle),
    ("fair", "F", kit_layout::LayoutKind::Fair),
    ("vertical-fair", "VF", kit_layout::LayoutKind::VerticalFair),
];

fn keyboard_layout_names(raw: &str) -> Vec<&str> {
    raw.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect()
}

fn xkb_config(input: &crate::settings::Input) -> XkbConfig<'_> {
    XkbConfig {
        layout: &input.xkb_layout,
        variant: &input.xkb_variant,
        options: Some(input.xkb_options.clone()),
        ..Default::default()
    }
}

fn layout_from_name(name: &str) -> Option<kit_layout::LayoutKind> {
    let lower = name.to_ascii_lowercase();
    LAYOUTS
        .iter()
        .find(|(n, sym, _)| *n == lower || sym.eq_ignore_ascii_case(&lower))
        .map(|(_, _, kind)| *kind)
        .or_else(|| match lower.as_str() {
            "center" => Some(kit_layout::LayoutKind::CenterMaster),
            "right" => Some(kit_layout::LayoutKind::RightMaster),
            "tile" => Some(kit_layout::LayoutKind::Horizontal),
            "stack" => Some(kit_layout::LayoutKind::Vertical),
            _ => None,
        })
}

fn layout_symbol(layout: kit_layout::LayoutKind) -> &'static str {
    LAYOUTS
        .iter()
        .find(|(_, _, k)| *k == layout)
        .map(|(_, sym, _)| *sym)
        .unwrap_or("T")
}

fn layout_index(layout: kit_layout::LayoutKind) -> usize {
    LAYOUTS
        .iter()
        .position(|(_, _, k)| *k == layout)
        .unwrap_or(0)
}

fn tag_values(view: &crate::view::View, active_tags: u32) -> Vec<JsonValue> {
    (1..=view.tag_count)
        .map(|index| {
            let bit = 1_u32 << (index - 1);
            let client_count = view
                .clients
                .iter()
                .filter(|client| client.tags & bit != 0)
                .count();
            json!({
                "index": index,
                "is_active": active_tags & bit != 0,
                "is_urgent": false,
                "client_count": client_count,
                "layout": layout_name(view.layout),
            })
        })
        .collect()
}

fn monitor_json(view: &crate::view::View, focused: Option<&Window>) -> JsonValue {
    let focused_id = focused.and_then(|focused| {
        view.clients
            .iter()
            .find(|client| &client.window == focused)
            .map(|client| client.id)
    });
    let mode = view.output.current_mode();
    let props = view.output.physical_properties();
    let description = {
        let desc = format!("{} {}", props.make, props.model).trim().to_string();
        if desc.is_empty() {
            view.output.name()
        } else {
            desc
        }
    };
    json!({
        "name": view.output.name(),
        "description": description,
        "make": props.make,
        "model": props.model,
        "width": mode.as_ref().map(|mode| mode.size.w),
        "height": mode.as_ref().map(|mode| mode.size.h),
        "scale": view.output.current_scale().fractional_scale(),
        "x": 0,
        "y": 0,
        "active": focused_id.is_some(),
        "active_tags": tags_array(view.active_tags, view.tag_count),
        "active_client": focused_id.map(|id| json!({ "id": id })),
        "is_special": view.active_special.is_some(),
        "active_special": view.active_special.clone().unwrap_or_default(),
        "special_names": view.special_names,
        "layout": layout_name(view.layout),
        "layout_symbol": layout_symbol(view.layout),
        "layout_index": layout_index(view.layout),
        "client_count": view.clients.iter().filter(|client| view.client_visible_on(client, view.active_tags)).count(),
        "focused_client": focused_id,
    })
}

fn layout_name(layout: kit_layout::LayoutKind) -> &'static str {
    match layout {
        kit_layout::LayoutKind::Horizontal => "horizontal",
        kit_layout::LayoutKind::Vertical => "vertical",
        kit_layout::LayoutKind::Dwindle => "dwindle",
        kit_layout::LayoutKind::Scroller => "scroller",
        kit_layout::LayoutKind::VerticalScroller => "vertical-scroller",
        kit_layout::LayoutKind::Monocle => "monocle",
        kit_layout::LayoutKind::Grid => "grid",
        kit_layout::LayoutKind::VerticalGrid => "vertical-grid",
        kit_layout::LayoutKind::Deck => "deck",
        kit_layout::LayoutKind::VerticalDeck => "vertical-deck",
        kit_layout::LayoutKind::CenterMaster => "center-master",
        kit_layout::LayoutKind::RightMaster => "right-master",
        kit_layout::LayoutKind::Fair => "fair",
        kit_layout::LayoutKind::VerticalFair => "vertical-fair",
    }
}

fn window_sizes_path() -> Option<std::path::PathBuf> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".config")))?;
    Some(config_home.join("kit/window-sizes.json"))
}

fn load_saved_sizes() -> std::collections::HashMap<(String, String), (i32, i32)> {
    let mut out = std::collections::HashMap::new();
    let Some(path) = window_sizes_path() else {
        return out;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return out;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return out;
    };
    let Some(entries) = value.as_array() else {
        return out;
    };
    for entry in entries {
        let app = entry.get("app").and_then(|v| v.as_str()).unwrap_or("");
        let title = entry.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let w = entry.get("w").and_then(|v| v.as_i64()).unwrap_or(0);
        let h = entry.get("h").and_then(|v| v.as_i64()).unwrap_or(0);
        if !app.is_empty() && w > 0 && h > 0 {
            out.insert(
                (app.to_string(), title.to_string()),
                (w.clamp(1, 16384) as i32, h.clamp(1, 16384) as i32),
            );
        }
    }
    out
}

pub(crate) fn window_title(window: &Window) -> (String, String) {
    if let Some(x11) = window.x11_surface() {

        return (x11.title(), x11.class());
    }
    let Some(toplevel) = window.toplevel() else {
        return (String::new(), String::new());
    };
    with_states(toplevel.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .map(|data| {
                let data = data.lock().unwrap();
                (
                    data.title.clone().unwrap_or_default(),
                    data.app_id.clone().unwrap_or_default(),
                )
            })
            .unwrap_or_default()
    })
}

pub static AUTO_VK_DRIVER_FILES: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn strip_auto_vk_driver_files(cmd: &mut std::process::Command) {
    if AUTO_VK_DRIVER_FILES.load(std::sync::atomic::Ordering::Acquire) {
        cmd.env_remove("VK_DRIVER_FILES");
    }
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

pub struct MinimizedGenie {

    pub window: Window,

    pub frame: smithay::utils::Rectangle<i32, Logical>,

    pub icon: smithay::utils::Rectangle<i32, Logical>,
}

pub(crate) fn reset_child_signal_mask(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;

    unsafe {
        cmd.pre_exec(|| {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            if libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut()) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

fn latest_python_mtime(path: &std::path::Path) -> Option<std::time::SystemTime> {
    let mut newest = std::fs::metadata(path)
        .ok()
        .and_then(|metadata| metadata.modified().ok());
    let directory = if path.is_dir() { path } else { path.parent()? };
    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            let child = entry.path();
            if child.is_dir() {
                if let Some(time) = latest_python_mtime(&child) {
                    newest = Some(newest.map_or(time, |current| current.max(time)));
                }
            } else if child.extension().is_some_and(|ext| ext == "py") {
                if let Ok(metadata) = child.metadata() {
                    if let Ok(modified) = metadata.modified() {
                        newest = Some(newest.map_or(modified, |current| current.max(modified)));
                    }
                }
            }
        }
    }
    newest
}

const PYTHON_BOOTSTRAP: &str = r#"import os
import runpy
import sys
import traceback

config = sys.argv[1]
directory = os.path.dirname(os.path.abspath(config))
sys.path.insert(0, directory)
import kitwm

_real_apply = kitwm.apply
kitwm.apply = lambda *args, **kwargs: None

try:
    runpy.run_path(config, run_name="__main__")
    kitwm.apply = _real_apply
    kitwm.apply()
except BaseException:
    text = traceback.format_exc()
    sys.stderr.write(text)
    kitwm.report_error(text)
"#;

impl Kitwm {

    pub fn service_shm_captures(
        &mut self,
        renderer: &mut glint::vulkan::NativeRenderer,
        target: &mut glint::vulkan::VulkanTexture,
    ) {
        use smithay::backend::renderer::{BufferType, buffer_type};
        self.poll_pending_shm();
        if self.pending_shm.is_some() {
            return;
        }

        if self
            .last_capture_readback_at
            .is_some_and(|at| at.elapsed() < self.present_interval)
        {
            return;
        }
        let mut ext_shm = Vec::new();
        let mut keep_ext = Vec::new();
        for p in std::mem::take(&mut self.pending_captures) {
            if matches!(buffer_type(&p.frame.buffer()), Some(BufferType::Shm)) {
                ext_shm.push(p);
            } else {
                keep_ext.push(p);
            }
        }
        self.pending_captures = keep_ext;
        let mut wlr_shm = Vec::new();
        let mut keep_wlr = Vec::new();
        for p in std::mem::take(&mut self.pending_wlr_captures) {
            if matches!(buffer_type(&p.buffer), Some(BufferType::Shm)) {
                wlr_shm.push(p);
            } else {
                keep_wlr.push(p);
            }
        }
        self.pending_wlr_captures = keep_wlr;
        if ext_shm.is_empty() && wlr_shm.is_empty() {
            return;
        }
        let target_w = target.width as i32;
        let target_h = target.height as i32;
        let region =
            Rectangle::<i32, smithay::utils::Buffer>::from_size((target_w, target_h).into());
        match renderer.enqueue_readback(
            target,
            region,
            smithay::backend::allocator::Fourcc::Argb8888,
        ) {
            Ok(readback) => {
                self.last_capture_readback_at = Some(std::time::Instant::now());
                self.pending_shm = Some(PendingShmReadback {
                    readback,
                    ext: ext_shm,
                    wlr: wlr_shm,
                    started: std::time::Instant::now(),
                    width: target_w,
                    height: target_h,
                });
            }
            Err(err) => {
                tracing::warn!(?err, "loop-side shm capture enqueue failed; failing batch");
                for capture in ext_shm {
                    capture.frame.buffer().release();
                    capture.frame.fail(
                        smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                    );
                }
                for capture in wlr_shm {
                    capture.buffer.release();
                    capture.frame.failed();
                }
            }
        }
    }

    pub fn poll_pending_shm(&mut self) -> bool {
        use smithay::backend::renderer::{BufferType, buffer_type};
        let Some(mut pending_shm) = self.pending_shm.take() else {
            return false;
        };
        let mut scratch = std::mem::take(&mut self.capture_scratch);
        let outcome = pending_shm.readback.try_finish_into(&mut scratch);
        match outcome {
            Some(Ok(())) => {
                if std::env::var_os("KIT_CAPTURE_DUMP").is_some()
                    && !std::path::Path::new("/tmp/kit-capture-dump.raw").exists()
                {
                    let _ = std::fs::write("/tmp/kit-capture-dump.raw", &scratch);
                }
                let (w, h) = (pending_shm.width, pending_shm.height);
                for capture in pending_shm.ext {
                    let buffer = capture.frame.buffer();
                    match buffer_type(&buffer) {
                        Some(BufferType::Shm) => {
                            let ok = write_shm_region(
                                &buffer,
                                &scratch,
                                w,
                                Rectangle::new((0, 0).into(), (w, h).into()),
                            );
                            if ok {

                                capture.frame.success(
                                    capture.output.current_transform(),
                                    Some(vec![Rectangle::new(
                                        (0, 0).into(),
                                        (w, h).into(),
                                    )]),
                                    self.start_time.elapsed(),
                                );
                            } else {
                                buffer.release();
                                capture.frame.fail(
                                    smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                                );
                            }
                        }
                        _ => self.pending_captures.push(capture),
                    }
                }
                for capture in pending_shm.wlr {
                    match buffer_type(&capture.buffer) {
                        Some(BufferType::Shm) => {
                            let ok =
                                write_shm_region(&capture.buffer, &scratch, w, capture.region);
                            if ok {
                                {
                                    use smithay::reexports::wayland_server::Resource as _;
                                    if capture.with_damage && capture.frame.version() >= 2 {
                                        capture.frame.damage(
                                            0,
                                            0,
                                            capture.region.size.w.max(0) as u32,
                                            capture.region.size.h.max(0) as u32,
                                        );
                                    }
                                }
                                capture.frame.flags(
                                    wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_frame_v1::Flags::empty(),
                                );
                                let time = self.start_time.elapsed();
                                capture.frame.ready(
                                    (time.as_secs() >> 32) as u32,
                                    time.as_secs() as u32,
                                    time.subsec_nanos(),
                                );
                            } else {
                                capture.buffer.release();
                                capture.frame.failed();
                            }
                        }
                        _ => self.pending_wlr_captures.push(capture),
                    }
                }
                let _ = self.display_handle.flush_clients();
                self.capture_scratch = scratch;
                true
            }
            Some(Err(err)) => {
                tracing::warn!(?err, "deferred shm capture readback failed");
                for capture in pending_shm.ext {
                    capture.frame.buffer().release();
                    capture.frame.fail(
                        smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                    );
                }
                for capture in pending_shm.wlr {
                    capture.buffer.release();
                    capture.frame.failed();
                }
                let _ = self.display_handle.flush_clients();
                self.capture_scratch = scratch;
                true
            }
            None => {
                if pending_shm.started.elapsed() >= std::time::Duration::from_secs(1) {
                    tracing::warn!("deferred shm capture readback timed out; failing batch");
                    for capture in pending_shm.ext {
                        capture.frame.buffer().release();
                        capture.frame.fail(
                            smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                        );
                    }
                    for capture in pending_shm.wlr {
                        capture.buffer.release();
                        capture.frame.failed();
                    }
                    let _ = self.display_handle.flush_clients();
                    self.capture_scratch = scratch;
                    true
                } else {
                    self.pending_shm = Some(pending_shm);
                    self.capture_scratch = scratch;
                    false
                }
            }
        }
    }

    pub fn fulfill_captures(
        &mut self,
        renderer: &mut glint::vulkan::NativeRenderer,
        target: &mut glint::vulkan::VulkanTexture,
    ) {
        use smithay::backend::renderer::{
            Bind as _, BufferType, Frame as _, ImportAll as _, Renderer as _,
            Texture as _, buffer_type,
        };

        if self.pending_shm.is_some() {
            self.poll_pending_shm();
            if self.pending_shm.is_some() {
                return;
            }
        }
        if self.pending_captures.is_empty() && self.pending_wlr_captures.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_captures);
        let wlr_pending = std::mem::take(&mut self.pending_wlr_captures);
        let target_w = target.width as i32;
        let target_h = target.height as i32;

        let needs_cpu = pending
            .iter()
            .any(|p| matches!(buffer_type(&p.frame.buffer()), Some(BufferType::Shm)))
            || wlr_pending
                .iter()
                .any(|p| matches!(buffer_type(&p.buffer), Some(BufferType::Shm)));
        let pixels: Option<Vec<u8>> = None;
        if needs_cpu {
            let region =
                Rectangle::<i32, smithay::utils::Buffer>::from_size((target_w, target_h).into());
            match renderer.enqueue_readback(
                target,
                region,
                smithay::backend::allocator::Fourcc::Argb8888,
            ) {
                Ok(readback) => {
                    self.pending_shm = Some(PendingShmReadback {
                        readback,
                        ext: pending,
                        wlr: wlr_pending,
                        started: std::time::Instant::now(),
                        width: target_w,
                        height: target_h,
                    });
                    return;
                }
                Err(err) => {
                    tracing::warn!(?err, "shm capture readback submit failed");
                }
            }
        }

        const MAX_CAPTURE_ATTEMPTS: u8 = 120;
        let mut ext_dma: Vec<(
            crate::handlers::screencopy::PendingCapture,
            glint::vulkan::VulkanTexture,
        )> = Vec::new();
        let mut wlr_dma: Vec<(
            crate::handlers::screencopy::PendingWlrCapture,
            glint::vulkan::VulkanTexture,
        )> = Vec::new();

        for pending_capture in pending {
            let crate::handlers::screencopy::PendingCapture {
                frame,
                output,
                attempts,
            } = pending_capture;
            let buffer = frame.buffer();
            match buffer_type(&buffer) {
                Some(BufferType::Shm) => {
                    let ok = pixels.as_ref().is_some_and(|pixels| {
                        write_shm_region(
                            &buffer,
                            pixels,
                            target_w,
                            Rectangle::new((0, 0).into(), (target_w, target_h).into()),
                        )
                    });
                    if ok {
                        frame.success(
                            output.current_transform(),
                            Some(vec![Rectangle::new(
                                (0, 0).into(),
                                (target_w, target_h).into(),
                            )]),
                            self.start_time.elapsed(),
                        );
                    } else {
                        buffer.release();
                        frame.fail(
                            smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                        );
                    }
                }
                Some(BufferType::Dma) => {
                    match renderer.import_buffer(&buffer, None, &[]) {
                        Some(Ok(texture))
                            if texture.width as i32 == target_w
                                && texture.height as i32 == target_h =>
                        {
                            tracing::debug!(
                                format = ?texture.format(),
                                width = texture.width,
                                height = texture.height,
                                "ext dmabuf capture import ok"
                            );
                            ext_dma.push((
                                crate::handlers::screencopy::PendingCapture {
                                    frame,
                                    output,
                                    attempts,
                                },
                                texture,
                            ));
                        }
                        Some(Ok(texture)) => {
                            tracing::warn!(
                                width = texture.width,
                                height = texture.height,
                                target_w,
                                target_h,
                                "ext dmabuf capture size mismatch"
                            );
                            buffer.release();
                            frame.fail(
                                smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                            );
                        }
                        Some(Err(err)) => {
                            tracing::warn!(?err, "ext dmabuf capture buffer import failed");
                            buffer.release();
                            frame.fail(
                                smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                            );
                        }
                        None => {
                            tracing::warn!("ext dmabuf capture buffer not importable");
                            buffer.release();
                            frame.fail(
                                smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                            );
                        }
                    }
                }
                _ => {
                    buffer.release();
                    frame.fail(
                        smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                    );
                }
            }
        }

        for capture in wlr_pending {
            let crate::handlers::screencopy::PendingWlrCapture {
                frame,
                buffer,
                region,
                output,
                with_damage,
                attempts,
            } = capture;
            match buffer_type(&buffer) {
                Some(BufferType::Shm) => {
                    let ok = pixels.as_ref().is_some_and(|pixels| {
                        write_shm_region(&buffer, pixels, target_w, region)
                    });
                    if ok {

                        {
                            use smithay::reexports::wayland_server::Resource as _;
                            if with_damage && frame.version() >= 2 {
                                frame.damage(
                                    0,
                                    0,
                                    region.size.w.max(0) as u32,
                                    region.size.h.max(0) as u32,
                                );
                            }
                        }
                        frame.flags(
                            wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_frame_v1::Flags::empty(),
                        );
                        let time = self.start_time.elapsed();
                        frame.ready(
                            (time.as_secs() >> 32) as u32,
                            time.as_secs() as u32,
                            time.subsec_nanos(),
                        );
                    } else {
                        buffer.release();
                        frame.failed();
                    }
                }
                Some(BufferType::Dma) => {
                    match renderer.import_buffer(&buffer, None, &[]) {
                        Some(Ok(texture))
                            if texture.width as i32 == region.size.w
                                && texture.height as i32 == region.size.h =>
                        {
                            tracing::debug!(
                                format = ?texture.format(),
                                width = texture.width,
                                height = texture.height,
                                "wlr dmabuf capture import ok"
                            );
                            wlr_dma.push((
                                crate::handlers::screencopy::PendingWlrCapture {
                                    frame,
                                    buffer,
                                    region,
                                    output,
                                    with_damage,
                                    attempts,
                                },
                                texture,
                            ));
                        }
                        Some(Ok(texture)) => {
                            tracing::warn!(
                                width = texture.width,
                                height = texture.height,
                                "wlr dmabuf capture size mismatch"
                            );
                            buffer.release();
                            frame.failed();
                        }
                        Some(Err(err)) => {
                            tracing::warn!(?err, "wlr dmabuf capture buffer import failed");
                            buffer.release();
                            frame.failed();
                        }
                        None => {
                            tracing::warn!("wlr dmabuf capture buffer not importable");
                            buffer.release();
                            frame.failed();
                        }
                    }
                }
                _ => {
                    buffer.release();
                    frame.failed();
                }
            }
        }

        if ext_dma.is_empty() && wlr_dma.is_empty() {
            return;
        }
        tracing::debug!(
            ext = ext_dma.len(),
            wlr = wlr_dma.len(),
            shm_readback = needs_cpu,
            "dmabuf capture batch"
        );

        enum Batch {

            Submitted(Vec<bool>),
            Busy,

            FencePending,
            Failed,
        }
        let total = ext_dma.len() + wlr_dma.len();
        let size = smithay::utils::Size::<i32, smithay::utils::Physical>::from((target_w, target_h));
        let batch = (|| -> Batch {
            let mut framebuffer = match renderer.bind(target) {
                Ok(fb) => fb,
                Err(err) => {
                    tracing::warn!(?err, "dmabuf capture bind failed");
                    return Batch::Failed;
                }
            };
            let mut frame = match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
                Ok(frame) => frame,
                Err(err) if err.is_busy() => return Batch::Busy,
                Err(err) => {
                    tracing::warn!(?err, "dmabuf capture frame failed");
                    return Batch::Failed;
                }
            };
            let mut recorded = vec![false; total];
            for (idx, (capture, texture)) in ext_dma.iter().enumerate() {
                let _ = capture;
                match frame.capture_into(texture, (0, 0).into()) {
                    Ok(()) => recorded[idx] = true,
                    Err(err) => tracing::warn!(?err, "ext dmabuf capture_into failed"),
                }
            }
            for (idx, (capture, texture)) in wlr_dma.iter().enumerate() {
                match frame.capture_into(texture, (capture.region.loc.x, capture.region.loc.y).into()) {
                    Ok(()) => recorded[ext_dma.len() + idx] = true,
                    Err(err) => tracing::warn!(?err, "wlr dmabuf capture_into failed"),
                }
            }

            match frame.finish() {
                Ok(sync) => {

                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_millis(2);
                    let mut reached = false;
                    while std::time::Instant::now() < deadline {
                        if sync.is_reached() {
                            reached = true;
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_micros(50));
                    }
                    if !reached {
                        tracing::debug!("dmabuf capture batch fence pending; deferring");
                        return Batch::FencePending;
                    }
                    Batch::Submitted(recorded)
                }
                Err(err) => {
                    tracing::warn!(?err, "dmabuf capture batch finish failed");
                    Batch::Failed
                }
            }
        })();

        match batch {
            Batch::Submitted(results) => {
                for ((capture, _), ok) in ext_dma.into_iter().zip(results.iter()) {
                    let crate::handlers::screencopy::PendingCapture { frame, output, .. } = capture;
                    let buffer = frame.buffer();
                    if *ok {
                        frame.success(
                            output.current_transform(),
                            Some(vec![Rectangle::new(
                                (0, 0).into(),
                                (target_w, target_h).into(),
                            )]),
                            self.start_time.elapsed(),
                        );
                    } else {
                        buffer.release();
                        frame.fail(
                            smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                        );
                    }
                }
                let wlr_count = wlr_dma.len();
                for ((capture, _), ok) in wlr_dma
                    .into_iter()
                    .zip(results.iter().skip(results.len() - wlr_count))
                {
                    let crate::handlers::screencopy::PendingWlrCapture {
                        frame,
                        buffer,
                        region,
                        with_damage,
                        ..
                    } = capture;
                    if *ok {
                        {
                            use smithay::reexports::wayland_server::Resource as _;
                            if with_damage && frame.version() >= 2 {
                                frame.damage(
                                    0,
                                    0,
                                    region.size.w.max(0) as u32,
                                    region.size.h.max(0) as u32,
                                );
                            }
                        }
                        frame.flags(
                            wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_frame_v1::Flags::empty(),
                        );
                        let time = self.start_time.elapsed();
                        frame.ready(
                            (time.as_secs() >> 32) as u32,
                            time.as_secs() as u32,
                            time.subsec_nanos(),
                        );
                    } else {
                        buffer.release();
                        frame.failed();
                    }
                }
            }
            Batch::Busy | Batch::FencePending => {

                for (mut capture, _) in ext_dma {
                    capture.attempts = capture.attempts.saturating_add(1);
                    if capture.attempts >= MAX_CAPTURE_ATTEMPTS {
                        tracing::warn!("ext dmabuf capture attempts exhausted; failing");
                        capture.frame.buffer().release();
                        capture.frame.fail(
                            smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                        );
                    } else {
                        self.pending_captures.push(capture);
                    }
                }
                for (mut capture, _) in wlr_dma {
                    capture.attempts = capture.attempts.saturating_add(1);
                    if capture.attempts >= MAX_CAPTURE_ATTEMPTS {
                        tracing::warn!("wlr dmabuf capture attempts exhausted; failing");
                        capture.buffer.release();
                        capture.frame.failed();
                    } else {
                        self.pending_wlr_captures.push(capture);
                    }
                }
            }
            Batch::Failed => {
                for (capture, _) in ext_dma {
                    capture.frame.buffer().release();
                    capture.frame.fail(
                        smithay::wayland::image_copy_capture::CaptureFailureReason::BufferConstraints,
                    );
                }
                for (capture, _) in wlr_dma {
                    capture.buffer.release();
                    capture.frame.failed();
                }
            }
        }
    }
}

fn write_shm_region(
    buffer: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
    pixels: &[u8],
    target_width: i32,
    region: Rectangle<i32, smithay::utils::Buffer>,
) -> bool {
    smithay::wayland::shm::with_buffer_contents_mut(buffer, |ptr, len, meta| {
        if ptr.is_null() || len == 0 {
            return false;
        }

        let data = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
        let row = (region.size.w.min(meta.width) as usize) * 4;
        let rows = region.size.h.min(meta.height) as usize;
        let stride = meta.stride as usize;
        let src_stride = target_width as usize * 4;
        let mut written = 0usize;
        for y in 0..rows {
            let dst = y * stride;
            let src =
                ((region.loc.y as usize) + y) * src_stride + (region.loc.x.max(0) as usize) * 4;
            if dst + row > data.len() || src + row > pixels.len() {
                break;
            }
            data[dst..dst + row].copy_from_slice(&pixels[src..src + row]);
            written += 1;
        }
        if written < rows {
            tracing::warn!(written, rows, "shm capture write truncated");
        }
        true
    })
    .unwrap_or(false)
}

impl Kitwm {

    fn wlr_send_state(&mut self, client_id: u64) {
        use crate::handlers::hyprland::foreign_gen::server::zwlr_foreign_toplevel_handle_v1::State;
        let (flags, handles): (
            u32,
            Vec<crate::handlers::hyprland::ZwlrForeignToplevelHandleV1>,
        ) = {
            let Some(entry) = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| client.id == client_id)
            else {
                return;
            };
            let mut flags = 0u32;
            if entry.maximized {
                flags |= 1;
            }
            if entry.minimized {
                flags |= 2;
            }
            if self.focused.as_ref() == Some(&entry.window) {
                flags |= 4;
            }
            if entry.fullscreen {
                flags |= 8;
            }
            (flags, entry.wlr_handles.clone())
        };
        let last = self
            .views
            .iter_mut()
            .flat_map(|view| view.clients.iter_mut())
            .find(|client| client.id == client_id)
            .map(|client| {
                let previous = client.last_wlr_state;
                client.last_wlr_state = flags;
                previous
            })
            .unwrap_or(0);
        if last == flags && last != u32::MAX {
            return;
        }

        let mut states: Vec<u8> = Vec::new();
        if flags & 1 != 0 {
            states.push(State::Maximized as u8);
        }
        if flags & 2 != 0 {
            states.push(State::Minimized as u8);
        }
        if flags & 4 != 0 {
            states.push(State::Activated as u8);
        }
        if flags & 8 != 0 {
            states.push(State::Fullscreen as u8);
        }
        for handle in handles {
            handle.state(states.clone());
            handle.done();
        }
    }

    fn wlr_create_handles(&mut self, window: &Window) {
        use smithay::reexports::wayland_server::Resource as _;
        let (client_id, title, app_id) = {
            let Some(entry) = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| &client.window == window)
            else {
                return;
            };
            let (title, app_id) = window_title(window);
            (entry.id, title, app_id)
        };
        let managers: Vec<_> = self
            .wlr_foreign_state
            .managers
            .iter()
            .filter_map(|weak| weak.upgrade().ok())
            .collect();
        let mut handles = Vec::new();
        for manager in managers {
            let Some(client) = manager.client() else {
                continue;
            };
            let version = manager.version();
            let Ok(handle) = client.create_resource::<
                crate::handlers::hyprland::ZwlrForeignToplevelHandleV1,
                crate::handlers::hyprland::WlrHandleData,
                Kitwm,
            >(
                &self.display_handle,
                version,
                crate::handlers::hyprland::WlrHandleData { client_id },
            ) else {
                continue;
            };
            manager.toplevel(&handle);
            handle.title(title.clone());
            handle.app_id(app_id.clone());
            handles.push(handle);
        }
        if handles.is_empty() {
            return;
        }
        for view in &mut self.views {
            for entry in &mut view.clients {
                if &entry.window == window {
                    entry.wlr_handles.extend(handles.clone());
                    entry.last_wlr_state = u32::MAX;
                }
            }
        }
        self.wlr_send_state(client_id);
    }

    fn wlr_refresh_states(&mut self) {
        let ids: Vec<u64> = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .map(|client| client.id)
            .collect();
        for id in ids {
            self.wlr_send_state(id);
        }
    }

    fn focus_surface(&mut self, surface: WlSurface) {
        let window = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| window_root_surface(&client.window).as_ref() == Some(&surface))
            .map(|client| client.window.clone());
        if let Some(window) = window {
            self.focus_window(Some(window));
            return;
        }
        if self.is_layer_surface(&surface) {
            let serial = SERIAL_COUNTER.next_serial();
            let seat = self.seat.clone();
            if let Some(keyboard) = seat.get_keyboard() {
                keyboard.set_focus(self, Some(surface), serial);
            }
        }
    }

    fn grab_whitelists(
        &self,
        grab: &crate::handlers::hyprland::FocusGrabInner,
        hit: &WlSurface,
    ) -> bool {
        if grab.whitelists(hit) {
            return true;
        }

        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .any(|client| {
                window_root_surface(&client.window).as_ref() == Some(hit)
                    && grab.whitelists(&window_root_surface(&client.window).unwrap())
            })
    }

    pub fn focus_grab_press(&mut self, pos: Point<f64, Logical>) -> bool {
        if self.focus_grabs.is_empty() {
            return false;
        }
        let hit = self.surface_under(pos).map(|(surface, _)| surface);
        let mut consumed = false;
        let grabs: Vec<_> = self.focus_grabs.clone();
        for grab in &grabs {
            let mut inner = grab.lock().unwrap();
            inner.prune_dead();
            let outside = match &hit {
                Some(surface) => !self.grab_whitelists(&inner, surface),
                None => true,
            };
            if outside && inner.active {
                inner.clear();
                consumed = true;
            }
        }
        consumed
    }

    pub fn fulfill_window_exports(
        &mut self,
        renderer: &mut glint::vulkan::NativeRenderer,
        target: &mut glint::vulkan::VulkanTexture,
    ) {
        use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
        use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
        use smithay::backend::renderer::element::{
            AsRenderElements as _, Element as _, Kind, RenderElement as _,
        };
        use smithay::backend::renderer::{
            Bind as _, BufferType, ExportMem as _, Frame as _, Offscreen as _, Renderer as _,
            Texture as _, buffer_type,
        };

        if self.pending_window_exports.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_window_exports);
        let scale = self
            .views
            .first()
            .map_or(1.0, |output| output.output.current_scale().fractional_scale());
        let phys = |v: i32| (f64::from(v) * scale).round() as i32;
        let capture_format = target
            .format()
            .unwrap_or(smithay::backend::allocator::Fourcc::Abgr8888);

        for capture in pending {
            let crate::handlers::window_export::PendingWindowExport {
                frame,
                buffer,
                meta,
            } = capture;
            let client_snap = self
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| client.id == meta.client_id)
                .cloned();
            let rendered = client_snap.and_then(|client| {
                let is_focused = self.focused.as_ref() == Some(&client.window);
                let (eff_radius, eff_opacity, _eff_game) =
                    crate::decor::effective_light(&self.settings, &client);
                let base_alpha = if is_focused {
                    self.settings.appearance.active_opacity
                } else {
                    self.settings.appearance.inactive_opacity
                };
                let live_alpha = (base_alpha * eff_opacity).clamp(0.0, 1.0);
                let outer = Rectangle::new(
                    (meta.outer[0], meta.outer[1]).into(),
                    (meta.outer[2], meta.outer[3]).into(),
                );
                let content = Rectangle::new(
                    (meta.content[0], meta.content[1]).into(),
                    (meta.content[2], meta.content[3]).into(),
                );
                let inset = window_inset(&client.window);
                let off_x = content.loc.x - outer.loc.x - inset.x;
                let off_y = content.loc.y - outer.loc.y - inset.y;
                let content_offset =
                    Point::<i32, smithay::utils::Physical>::from((phys(off_x), phys(off_y)));
                let elements: Vec<WaylandSurfaceRenderElement<glint::vulkan::NativeRenderer>> =
                    client.window.render_elements(
                        renderer,
                        content_offset,
                        smithay::utils::Scale::from(scale),
                        1.0,
                    );
                let bar_rect = client
                    .frame
                    .as_ref()
                    .and_then(|f| f.bar)
                    .or_else(|| {
                        (meta.titlebar_height > 0).then(|| {
                            Rectangle::new(
                                (content.loc.x, outer.loc.y).into(),
                                (content.size.w.max(1), meta.titlebar_height).into(),
                            )
                        })
                    });
                let bar_elem = bar_rect
                    .filter(|_| client.titlebar_visible && client.titlebar.raster_width() > 0)
                    .and_then(|bar| {
                        let pad = client.titlebar.pad;
                        let loc = Point::<f64, smithay::utils::Physical>::from((
                            f64::from(phys(bar.loc.x - outer.loc.x - pad)),
                            f64::from(phys(bar.loc.y - outer.loc.y - pad)),
                        ));
                        let tex_size = client.titlebar.texture_size();
                        let size = Size::<i32, smithay::utils::Logical>::from((
                            bar.size.w + pad * 2,
                            bar.size.h + pad * 2,
                        ));
                        MemoryRenderBufferRenderElement::from_buffer(
                            renderer,
                            loc,
                            &client.titlebar.buffer,
                            None,
                            Some(Rectangle::from_size(Size::from((
                                f64::from(tex_size.w.max(1)),
                                f64::from(tex_size.h.max(1)),
                            )))),
                            Some(size),
                            Kind::Unspecified,
                        )
                        .ok()
                    });
                let gpu_border = crate::decor::gpu_border_spec_rect(
                    &self.settings,
                    &client,
                    is_focused,
                    bar_elem.is_some(),
                );
                let border_elem = if gpu_border.is_some() {
                    None
                } else {
                    client.border.as_ref().and_then(|border| {
                        let rel_content = Rectangle::new(
                            (content.loc.x - outer.loc.x, content.loc.y - outer.loc.y).into(),
                            content.size,
                        );
                        crate::scene::border_element(renderer, rel_content, border, scale)
                    })
                };
                let margins = crate::scene::visible_margins(&client.window, content.size);
                let plan = crate::window_frame::plan_window_frame(&crate::window_frame::FrameInput {
                    goal_outer: outer,
                    goal_content: content,
                    current_outer: None,
                    current_content: None,
                    popin: None,
                    buffer_size: Size::from((phys(content.size.w).max(1), phys(content.size.h).max(1))),
                    content_insets: margins,
                    outer_margins: (0, 0, 0, 0),
                    scale,
                    outer_radii: [eff_radius.max(0) as f32; 4],
                    titlebar_radius: self.settings.titlebar_effective_radii().0,
                    titlebar_bottom_radius: self.settings.titlebar_effective_radii().1,
                    alpha: live_alpha,
                    stretch_allowed: false,
                    natural_visual: true,
                    titlebar_present: bar_elem.is_some() && self.settings.titlebar.attached,
                    titlebar_attached: self.settings.titlebar.attached,
                    titlebar_position: self.settings.titlebar.position,
                    border_present: gpu_border.is_some() || client.border.is_some(),
                    border_includes_titlebar: self.settings.appearance.border_include_titlebar,
                    shadow_present: client.shadow.is_some(),
                });
                let capture_size: Size<i32, smithay::utils::Buffer> =
                    (meta.width, meta.height).into();
                let mut texture = renderer.create_buffer(capture_format, capture_size).ok()?;
                let render_size: Size<i32, smithay::utils::Physical> =
                    (meta.width, meta.height).into();
                let mut framebuffer = renderer.bind(&mut texture).ok()?;
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                let mut rframe = loop {
                    match renderer.render(
                        &mut framebuffer,
                        render_size,
                        smithay::utils::Transform::Normal,
                    ) {
                        Ok(frame) => break frame,
                        Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        Err(_) => return None,
                    }
                };
                let full = [Rectangle::from_size(render_size)];

                rframe.clear([0.0, 0.0, 0.0, 0.0].into(), &full).ok()?;
                rframe.set_content_alpha(live_alpha);
                let content_clip = Rectangle::new(
                    (
                        phys(content.loc.x - outer.loc.x + margins.0),
                        phys(content.loc.y - outer.loc.y + margins.1),
                    )
                        .into(),
                    (
                        phys((content.size.w - margins.0 - margins.2).max(1)),
                        phys((content.size.h - margins.1 - margins.3).max(1)),
                    )
                        .into(),
                );
                for element in elements.iter().rev() {
                    let _ = crate::scene::draw_content_element(
                        &mut rframe,
                        element,
                        scale,
                        content_clip,
                        plan.content_radii,
                        None,
                        true,
                    );
                }
                rframe.set_texture_clip(None);
                rframe.set_corner_radii([0.0; 4]);
                if let Some(titlebar) = &bar_elem {
                    let geo = titlebar.geometry(smithay::utils::Scale::from(scale));
                    let damage = [Rectangle::from_size(geo.size)];
                    let _ = titlebar.draw(&mut rframe, titlebar.src(), geo, &damage, &[], None);
                }
                if let Some(spec) = &gpu_border {
                    let dst = if spec.include_titlebar {
                        Rectangle::from_size(render_size)
                    } else {
                        Rectangle::new(
                            (
                                phys(content.loc.x - outer.loc.x),
                                phys(content.loc.y - outer.loc.y),
                            )
                                .into(),
                            (phys(content.size.w).max(1), phys(content.size.h).max(1)).into(),
                        )
                    };
                    let _ = crate::scene::draw_gpu_border(&mut rframe, spec, dst, scale, live_alpha);
                } else if let Some(border) = &border_elem {
                    let geo = border.geometry(smithay::utils::Scale::from(scale));
                    let damage = [Rectangle::from_size(geo.size)];
                    let _ = border.draw(&mut rframe, border.src(), geo, &damage, &[], None);
                }
                rframe.set_content_alpha(1.0);
                let _sync = rframe.finish().ok()?;

                let mapping = renderer
                    .copy_texture(
                        &texture,
                        Rectangle::<i32, smithay::utils::Buffer>::from_size(capture_size),
                        smithay::backend::allocator::Fourcc::Argb8888,
                    )
                    .ok()?;
                let data = renderer.map_texture(&mapping).ok()?;
                Some(data.to_vec())
            });
            let ok = match (buffer_type(&buffer), rendered.as_ref()) {
                (Some(BufferType::Shm), Some(pixels)) => write_shm_region(
                    &buffer,
                    pixels,
                    meta.width,
                    Rectangle::new((0, 0).into(), (meta.width, meta.height).into()),
                ),
                _ => false,
            };
            if ok {
                frame.ready();
            } else {
                frame.failed();
            }
        }
    }

    pub fn fulfill_exports(
        &mut self,
        renderer: &mut glint::vulkan::NativeRenderer,
        target: &mut glint::vulkan::VulkanTexture,
    ) {
        use smithay::backend::renderer::element::AsRenderElements as _;
        use smithay::backend::renderer::{
            Bind as _, BufferType, ExportMem as _, Frame as _, Offscreen as _,
            Renderer as _, Texture as _, buffer_type,
        };

        if self.pending_exports.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_exports);
        let scale = self
            .space
            .outputs()
            .next()
            .map_or(1.0, |output| output.current_scale().fractional_scale());
        for capture in pending {
            let crate::handlers::hyprland::PendingExport {
                frame,
                buffer,
                ignore_damage,
                window,
                client_id,
                width,
                height,
            } = capture;
            let cached = self
                .export_cache
                .iter()
                .find(|(id, at, _, _, _)| {
                    *id == client_id && at.elapsed() < std::time::Duration::from_millis(33)
                })
                .map(|(_, _, pixels, _, _)| pixels.clone());
            let pixels = match cached {
                Some(pixels) => Some(pixels),
                None => {
                    let capture_format = target
                        .format()
                        .unwrap_or(smithay::backend::allocator::Fourcc::Abgr8888);
                    let capture_size: Size<i32, smithay::utils::Buffer> = (width, height).into();
                    let rendered = (|| -> Option<Vec<u8>> {
                        let mut texture =
                            renderer.create_buffer(capture_format, capture_size).ok()?;
                        let elements: Vec<
                            smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
                                glint::vulkan::NativeRenderer,
                            >,
                        > = window.render_elements(
                            renderer,
                            (0, 0).into(),
                            smithay::utils::Scale::from(scale),
                            1.0,
                        );
                        let render_size: Size<i32, smithay::utils::Physical> =
                            (width, height).into();
                        let mut framebuffer = renderer.bind(&mut texture).ok()?;
                        let deadline =
                            std::time::Instant::now() + std::time::Duration::from_secs(5);
                        let mut frame = loop {
                            match renderer.render(
                                &mut framebuffer,
                                render_size,
                                smithay::utils::Transform::Normal,
                            ) {
                                Ok(frame) => break frame,
                                Err(err)
                                    if err.is_busy() && std::time::Instant::now() < deadline =>
                                {
                                    std::thread::sleep(std::time::Duration::from_millis(1));
                                }
                                Err(err) => {
                                    tracing::warn!(?err, "export capture frame failed");
                                    return None;
                                }
                            }
                        };
                        let full = [Rectangle::from_size(render_size)];
                        frame.clear([0.0, 0.0, 0.0, 0.0].into(), &full).ok()?;
                        for element in elements.iter().rev() {
                            dump_element(&mut frame, element, &full, scale);
                        }
                        let _sync = frame.finish().ok()?;
                        let _deadline =
                            std::time::Instant::now() + std::time::Duration::from_secs(5);

                        let mapping = renderer
                            .copy_texture(
                                &texture,
                                Rectangle::<i32, smithay::utils::Buffer>::from_size(capture_size),
                                smithay::backend::allocator::Fourcc::Argb8888,
                            )
                            .ok()?;
                        let data = renderer.map_texture(&mapping).ok()?;
                        Some(data.to_vec())
                    })();
                    if let Some(pixels) = rendered {
                        self.export_cache.push((
                            client_id,
                            std::time::Instant::now(),
                            pixels.clone(),
                            width,
                            height,
                        ));
                        while self.export_cache.len() > 3 {
                            self.export_cache.remove(0);
                        }
                        let mut bytes: usize = self
                            .export_cache
                            .iter()
                            .map(|(_, _, p, _, _)| p.len())
                            .sum();
                        while bytes > 24 * 1024 * 1024 && self.export_cache.len() > 1 {
                            bytes = bytes.saturating_sub(self.export_cache.remove(0).2.len());
                        }
                        Some(pixels)
                    } else {
                        None
                    }
                }
            };
            let ok = match (buffer_type(&buffer), pixels.as_ref()) {
                (Some(BufferType::Shm), Some(pixels)) => write_shm_region(
                    &buffer,
                    pixels,
                    width,
                    Rectangle::new((0, 0).into(), (width, height).into()),
                ),
                _ => false,
            };
            if ok {
                if !ignore_damage {
                    frame.damage(0, 0, width.max(0) as u32, height.max(0) as u32);
                }
                frame.flags(
                    crate::handlers::hyprland::export_gen::server::hyprland_toplevel_export_frame_v1::Flags::empty(),
                );
                let time = self.start_time.elapsed();
                frame.ready(
                    (time.as_secs() >> 32) as u32,
                    time.as_secs() as u32,
                    time.subsec_nanos(),
                );
            } else {
                frame.failed();
            }
        }
    }
}

fn dump_element<R>(
    frame: &mut R::Frame<'_, '_>,
    element: &impl smithay::backend::renderer::element::RenderElement<R>,
    damage: &[Rectangle<i32, smithay::utils::Physical>],
    scale: f64,
) where
    R: smithay::backend::renderer::Renderer,
{
    let _ = element.draw(
        frame,
        element.src(),
        element.geometry(smithay::utils::Scale::from(scale)),
        damage,
        &[],
        None,
    );
}

impl crate::handlers::window_export::WindowExportHandler for Kitwm {
    fn window_export_resolve(
        &self,
        handle: &crate::handlers::window_export::ZwlrForeignToplevelHandleV1,
    ) -> Option<crate::handlers::window_export::WindowExportMeta> {
        let entry = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.wlr_handles.iter().any(|h| h == handle))?;
        let scale = self
            .views
            .first()
            .map(|view| view.output.current_scale().fractional_scale())
            .unwrap_or(1.0);
        let fallback_loc = self
            .space
            .element_location(&entry.window)
            .or(entry.home)
            .or_else(|| entry.restore.map(|r| r.loc))
            .unwrap_or_default();
        let fallback_content = Rectangle::new(fallback_loc, toplevel_geometry(&entry.window).size);
        let frame = entry.frame.as_ref();
        let content = frame.map_or(fallback_content, |f| f.content);
        let needs_synth_bar = entry.titlebar_visible
            && !entry.fullscreen
            && !entry.fake_fullscreen
            && !entry.game_mode_active()
            && self.titlebar_style.enabled
            && frame.and_then(|f| f.bar).is_none();

        let synth_bar = needs_synth_bar.then(|| {
            let bar_h = self.titlebar_style.reserved();
            let bar_y = content.loc.y - bar_h;
            Rectangle::new((content.loc.x, bar_y).into(), (content.size.w.max(1), bar_h).into())
        }).filter(|b| b.size.h > 0);
        let bar = frame.and_then(|f| f.bar).or(synth_bar);
        let outer = if let Some(b) = bar {
            let min_x = b.loc.x.min(content.loc.x);
            let min_y = b.loc.y.min(content.loc.y);
            let max_x = (b.loc.x + b.size.w).max(content.loc.x + content.size.w);
            let max_y = (b.loc.y + b.size.h).max(content.loc.y + content.size.h);
            Rectangle::new(
                (min_x, min_y).into(),
                ((max_x - min_x).max(1), (max_y - min_y).max(1)).into(),
            )
        } else {
            content
        };
        let bar_h = bar.map_or(0, |b| b.size.h);
        let is_focused = self.focused.as_ref() == Some(&entry.window);
        let (eff_radius, eff_opacity, _eff_game) =
            crate::decor::effective_light(&self.settings, entry);
        let base_alpha = if is_focused {
            self.settings.appearance.active_opacity
        } else {
            self.settings.appearance.inactive_opacity
        };
        let live_alpha = (base_alpha * eff_opacity).clamp(0.0, 1.0);
        let margins = crate::scene::visible_margins(&entry.window, content.size);
        let plan = crate::window_frame::plan_window_frame(&crate::window_frame::FrameInput {
            goal_outer: outer,
            goal_content: content,
            current_outer: None,
            current_content: None,
            popin: None,
            buffer_size: Size::from((
                (f64::from(content.size.w) * scale).round().max(1.0) as i32,
                (f64::from(content.size.h) * scale).round().max(1.0) as i32,
            )),
            content_insets: margins,
            outer_margins: (0, 0, 0, 0),
            scale,
            outer_radii: [eff_radius.max(0) as f32; 4],
            titlebar_radius: self.settings.titlebar_effective_radii().0,
            titlebar_bottom_radius: self.settings.titlebar_effective_radii().1,
            alpha: live_alpha,
            stretch_allowed: false,
            natural_visual: true,
            titlebar_present: bar_h > 0 && entry.titlebar_visible && self.settings.titlebar.attached,
            titlebar_attached: self.settings.titlebar.attached,
            titlebar_position: self.settings.titlebar.position,
            border_present: crate::decor::gpu_border_spec_rect(
                &self.settings,
                entry,
                is_focused,
                bar_h > 0 && entry.titlebar_visible,
            )
            .is_some()
                || entry.border.is_some(),
            border_includes_titlebar: self.settings.appearance.border_include_titlebar,
            shadow_present: entry.shadow.is_some(),
        });
        let shadow = crate::decor::gpu_shadow_spec(&self.settings, entry, is_focused).or_else(|| {
            crate::decor::gpu_shadow_spec_rect(&self.settings, entry, is_focused, outer)
        });
        let has_border = crate::decor::gpu_border_spec_rect(
            &self.settings,
            entry,
            is_focused,
            bar_h > 0 && entry.titlebar_visible,
        )
        .is_some()
            || entry.border.is_some();
        let (_, force_app_id) = window_title(&entry.window);
        let force_frost = force_app_id.eq_ignore_ascii_case("com.mitchellh.ghostty")
            || self
                .settings
                .appearance
                .window_opacity
                .get(&force_app_id)
                .is_some_and(|v| *v < 0.999);
        let opaque = entry.fullscreen && !force_frost && live_alpha > 0.999;
        let width = (f64::from(outer.size.w) * scale).round().max(1.0) as i32;
        let height = (f64::from(outer.size.h) * scale).round().max(1.0) as i32;
        let to_u8 = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        Some(crate::handlers::window_export::WindowExportMeta {
            client_id: entry.id,
            outer: [outer.loc.x, outer.loc.y, outer.size.w, outer.size.h],
            content: [content.loc.x, content.loc.y, content.size.w, content.size.h],
            radii: plan.outer_radii,
            shadow_enabled: shadow.is_some(),
            shadow_blur: shadow.as_ref().map_or(0.0, |s| s.blur),
            shadow_offset: shadow
                .as_ref()
                .map_or([0.0, 0.0], |s| [s.offset_x, s.offset_y]),
            shadow_color: shadow
                .as_ref()
                .map_or([0, 0, 0], |s| [to_u8(s.color[0]), to_u8(s.color[1]), to_u8(s.color[2])]),
            shadow_opacity: shadow.as_ref().map_or(0.0, |s| s.opacity * live_alpha),
            opaque,
            titlebar_height: if entry.titlebar_visible { bar_h } else { 0 },
            has_border,
            width,
            height,
        })
    }

    fn window_export_copy(
        &mut self,
        frame: crate::handlers::window_export::KitWindowExportFrameV1,
        buffer: smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
        meta: crate::handlers::window_export::WindowExportMeta,
    ) {
        self.pending_window_exports
            .push(crate::handlers::window_export::PendingWindowExport {
                frame,
                buffer,
                meta,
            });
    }
}

impl crate::handlers::hyprland::HyprlandHandler for Kitwm {
    fn focus_grab_manager_state(
        &mut self,
    ) -> &mut crate::handlers::hyprland::FocusGrabManagerState {
        &mut self.focus_grab_state
    }

    fn focus_grabs(
        &mut self,
    ) -> &mut Vec<std::sync::Arc<std::sync::Mutex<crate::handlers::hyprland::FocusGrabInner>>> {
        &mut self.focus_grabs
    }

    fn grab_commit(
        &mut self,
        grab: &std::sync::Arc<std::sync::Mutex<crate::handlers::hyprland::FocusGrabInner>>,
    ) {
        use smithay::utils::IsAlive as _;
        let (became_active, first) = {
            let mut inner = grab.lock().unwrap();
            let removes = std::mem::take(&mut inner.pending_remove);
            let adds = std::mem::take(&mut inner.pending_add);
            for surface in &removes {
                inner.committed.retain(|s| s != surface);
            }
            for surface in adds {
                if surface.alive() && !inner.committed.contains(&surface) {
                    inner.committed.push(surface);
                }
            }
            inner.committed.retain(|s| s.alive());
            let was_active = inner.active;
            if inner.committed.is_empty() {
                if was_active {
                    inner.clear();
                }
                (false, None)
            } else {
                inner.active = true;
                (!was_active, inner.committed.first().cloned())
            }
        };
        if became_active {
            if let Some(surface) = first {
                self.focus_surface(surface);
            }
        }
    }

    fn grab_destroyed(
        &mut self,
        grab: &std::sync::Arc<std::sync::Mutex<crate::handlers::hyprland::FocusGrabInner>>,
    ) {
        self.focus_grabs
            .retain(|g| !std::sync::Arc::ptr_eq(g, grab));
    }

    fn export_manager_state(&mut self) -> &mut crate::handlers::hyprland::ExportManagerState {
        &mut self.export_manager_state
    }

    fn export_resolve_handle(
        &self,
        handle: &crate::handlers::hyprland::ZwlrForeignToplevelHandleV1,
    ) -> (Option<Window>, Option<u64>, i32, i32) {
        let Some(entry) = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.wlr_handles.iter().any(|h| h == handle))
        else {
            return (None, None, 0, 0);
        };
        let scale = self
            .views
            .first()
            .map(|view| view.output.current_scale().fractional_scale())
            .unwrap_or(1.0);
        let Size { w, h, .. } = entry
            .frame
            .as_ref()
            .map(|frame| frame.content.size)
            .unwrap_or_else(|| toplevel_geometry(&entry.window).size);
        (
            Some(entry.window.clone()),
            Some(entry.id),
            (w as f64 * scale).round() as i32,
            (h as f64 * scale).round() as i32,
        )
    }

    fn export_copy(
        &mut self,
        frame: crate::handlers::hyprland::HyprlandToplevelExportFrameV1,
        buffer: smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
        ignore_damage: bool,
        window: Window,
        client_id: u64,
        width: i32,
        height: i32,
    ) {
        self.pending_exports
            .push(crate::handlers::hyprland::PendingExport {
                frame,
                buffer,
                ignore_damage,
                window,
                client_id,
                width,
                height,
            });
        self.mark_dirty();
    }

    fn wlr_foreign_state(&mut self) -> &mut crate::handlers::hyprland::WlrForeignState {
        &mut self.wlr_foreign_state
    }

    fn wlr_foreign_bind(
        &mut self,
        manager: crate::handlers::hyprland::ZwlrForeignToplevelManagerV1,
    ) {
        use smithay::reexports::wayland_server::Resource as _;
        self.wlr_foreign_state.managers.push(manager.downgrade());
        let windows: Vec<Window> = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .map(|client| client.window.clone())
            .collect();
        for window in windows {
            self.wlr_create_handles(&window);
        }
    }

    fn wlr_handle_request(
        &mut self,
        client_id: u64,
        request: crate::handlers::hyprland::WlrHandleRequest,
    ) {
        use crate::handlers::hyprland::WlrHandleRequest;
        let Some(window) = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.id == client_id)
            .map(|client| client.window.clone())
        else {
            return;
        };
        match request {
            WlrHandleRequest::Activate => self.reveal_and_focus(window),
            WlrHandleRequest::Close => self.close_window(&window),
            WlrHandleRequest::SetMinimized => crate::genie::minimize(self, &window),
            WlrHandleRequest::UnsetMinimized => crate::genie::restore(self, &window, None),
            WlrHandleRequest::SetMaximized
            | WlrHandleRequest::UnsetMaximized
            | WlrHandleRequest::SetFullscreen
            | WlrHandleRequest::UnsetFullscreen => {
                if window_uses_buffer_content_size(&window) {
                    return;
                }
                let value = matches!(
                    request,
                    WlrHandleRequest::SetMaximized | WlrHandleRequest::SetFullscreen
                );
                for view in &mut self.views {
                    for client in &mut view.clients {
                        if client.window == window {
                            if matches!(
                                request,
                                WlrHandleRequest::SetMaximized | WlrHandleRequest::UnsetMaximized
                            ) {
                                client.maximized = value;
                            } else {
                                client.fullscreen = value;
                                client.fs_since = if value {
                                    Some(std::time::Instant::now())
                                } else {
                                    None
                                };
                            }
                        }
                    }
                }
                self.arrange_views();
            }
        }
    }
}

impl Kitwm {
    fn ext_workspace_bits(
        &self,
        view: &crate::view::View,
        key: &crate::handlers::ext_workspace::WorkspaceKey,
    ) -> u32 {
        use crate::handlers::ext_workspace::{WS_ACTIVE, WS_HIDDEN};
        match key {
            crate::handlers::ext_workspace::WorkspaceKey::Tag(index) => {
                let bit = 1u32 << (index - 1);
                let mut bits = 0;
                if view.active_special.is_none() && view.active_tags & bit != 0 {
                    bits |= WS_ACTIVE;
                }
                if bits & WS_ACTIVE == 0 {
                    bits |= WS_HIDDEN;
                }
                bits
            }
            crate::handlers::ext_workspace::WorkspaceKey::Special(name) => {
                let mut bits = 0;
                if view.active_special.as_deref() == Some(name.as_str()) {
                    bits |= WS_ACTIVE;
                } else {
                    bits |= WS_HIDDEN;
                }
                bits
            }
        }
    }

    pub fn ext_workspace_refresh(&mut self) {
        use crate::handlers::ext_workspace::WorkspaceKey;

        let mut desired: Vec<(String, WorkspaceKey, u32)> = Vec::new();
        for view in &self.views {
            for index in 1..=view.tag_count {
                let key = WorkspaceKey::Tag(index);
                let bits = self.ext_workspace_bits(view, &key);
                desired.push((view.output.name(), key, bits));
            }
            for name in &view.special_names {
                let key = WorkspaceKey::Special(name.clone());
                let bits = self.ext_workspace_bits(view, &key);
                desired.push((view.output.name(), key, bits));
            }
        }

        let state = &mut self.ext_workspace_state;
        state
            .clients
            .retain(|client| client.manager.upgrade().is_ok());
        for client in &mut state.clients {
            let Some(manager) = client.manager.upgrade().ok() else {
                continue;
            };
            let mut changed = false;
            for group in &mut client.groups {
                for ws in &mut group.workspaces {
                    let Some((_, _, bits)) = desired
                        .iter()
                        .find(|(output, key, _)| *output == group.output_name && *key == ws.key)
                    else {
                        continue;
                    };
                    if ws.sent_bits != *bits {
                        let was_active =
                            ws.sent_bits & crate::handlers::ext_workspace::WS_ACTIVE != 0;
                        let is_active = bits & crate::handlers::ext_workspace::WS_ACTIVE != 0;
                        ws.handle.state(
                            crate::handlers::ext_workspace::WsState::from_bits_truncate(*bits),
                        );
                        if is_active && !was_active {
                            group.handle.workspace_enter(&ws.handle);
                        } else if was_active && !is_active {
                            group.handle.workspace_leave(&ws.handle);
                        }
                        ws.sent_bits = *bits;
                        changed = true;
                    }
                }
            }
            if changed {
                manager.done();
            }
        }
    }
}

impl crate::handlers::output_management::OutputManagementHandler for Kitwm {
    fn output_management_state(
        &mut self,
    ) -> &mut crate::handlers::output_management::OutputManagementState {
        &mut self.output_management_state
    }
}

impl crate::handlers::ext_workspace::ExtWorkspaceHandler for Kitwm {
    fn ext_workspace_state(&mut self) -> &mut crate::handlers::ext_workspace::ExtWorkspaceState {
        &mut self.ext_workspace_state
    }

    fn ext_workspace_activate(&mut self, key: &crate::handlers::ext_workspace::WorkspaceKey) {
        use crate::handlers::ext_workspace::WorkspaceKey;
        match key {
            WorkspaceKey::Tag(index) => {
                if *index >= 1 {
                    self.switch_tag(index - 1);
                }
            }
            WorkspaceKey::Special(name) => self.toggle_special(name),
        }
    }

    fn ext_workspace_deactivate(&mut self) {
        let had_special = self
            .views
            .first()
            .is_some_and(|view| view.active_special.is_some());
        if had_special {
            let outcome = self.workspaces.hide_special();
            let restore_id = match outcome {
                crate::workspaces::SwitchOutcome::SpecialHidden { focus_restore, .. } => {
                    focus_restore
                }
                _ => None,
            };
            if let Some(view) = self.views.first_mut() {
                view.active_special = None;
            }
            self.arrange_views();
            let next = restore_id
                .and_then(|cid| self.window_for_client_id(cid))
                .or_else(|| {
                    self.views.first().and_then(|view| {
                        view.visible().last().map(|client| client.window.clone())
                    })
                });
            self.focus_window_inner(next, false);
        }
    }

    fn tearing_hint(
        &mut self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        tearing: bool,
    ) {
        use smithay::reexports::wayland_server::Resource as _;
        self.ext_workspace_state
            .tearing_hints
            .insert(surface.id(), tearing);
    }

    fn ext_workspace_bind(
        &mut self,
        manager: smithay::reexports::wayland_protocols::ext::workspace::v1::server::ext_workspace_manager_v1::ExtWorkspaceManagerV1,
        client: &smithay::reexports::wayland_server::Client,
        dh: &smithay::reexports::wayland_server::DisplayHandle,
    ) {
        use crate::handlers::ext_workspace::{
            GroupRes, GroupUserData, WorkspaceKey, WorkspaceUserData, WsRes,
        };
        use smithay::reexports::wayland_server::Resource as _;

        let version = manager.version();
        let mut groups = Vec::new();
        for view in &self.views {
            let output_name = view.output.name();
            let Ok(group) = client.create_resource::<
                smithay::reexports::wayland_protocols::ext::workspace::v1::server::ext_workspace_group_handle_v1::ExtWorkspaceGroupHandleV1,
                GroupUserData,
                Kitwm,
            >(
                dh,
                version,
                GroupUserData {
                    output_name: output_name.clone(),
                },
            ) else {
                continue;
            };
            manager.workspace_group(&group);
            if let Some(wl_output) = view.output.client_outputs(client).into_iter().next() {
                group.output_enter(&wl_output);
            }
            group.capabilities(crate::handlers::ext_workspace::GroupCapabilities::empty());
            let mut workspaces = Vec::new();
            let mut keys: Vec<WorkspaceKey> = (1..=view.tag_count).map(WorkspaceKey::Tag).collect();
            for name in &view.special_names {
                keys.push(WorkspaceKey::Special(name.clone()));
            }
            for key in keys {
                let Ok(ws) = client.create_resource::<
                    smithay::reexports::wayland_protocols::ext::workspace::v1::server::ext_workspace_handle_v1::ExtWorkspaceHandleV1,
                    WorkspaceUserData,
                    Kitwm,
                >(
                    dh,
                    version,
                    WorkspaceUserData { key: key.clone() },
                ) else {
                    continue;
                };
                manager.workspace(&ws);
                let (id, name, coords): (String, String, Vec<u32>) = match &key {
                    WorkspaceKey::Tag(index) => (
                        format!("{output_name}:{index}"),
                        index.to_string(),
                        vec![*index],
                    ),
                    WorkspaceKey::Special(name) => (
                        format!("{output_name}:special:{name}"),
                        format!("special:{name}"),
                        vec![0],
                    ),
                };
                ws.id(id);
                ws.name(name);
                let coord_bytes: Vec<u8> = coords.iter().flat_map(|c| c.to_ne_bytes()).collect();
                ws.coordinates(coord_bytes);
                group.workspace_enter(&ws);
                ws.capabilities(crate::handlers::ext_workspace::WorkspaceCapabilities::Activate);
                workspaces.push(WsRes {
                    key,
                    handle: ws,
                    sent_bits: u32::MAX,
                });
            }
            groups.push(GroupRes {
                output_name: output_name.clone(),
                handle: group,
                workspaces,
            });
        }
        self.ext_workspace_state
            .clients
            .push(crate::handlers::ext_workspace::ClientWorkspaces {
                manager: manager.downgrade(),
                groups,
            });
        self.ext_workspace_refresh();
    }
}

impl Kitwm {

    fn gesture_bind_for(
        &self,
        fingers: u32,
        direction: &str,
    ) -> Option<crate::settings::GestureBindConfig> {
        let (logo, ctrl, alt, shift) = self.kb_modifiers;
        let mods_ok = |mods: &[String]| {
            mods.iter().all(|m| match m.to_ascii_uppercase().as_str() {
                "SUPER" | "LOGO" | "MOD4" | "WIN" => logo,
                "CTRL" | "CONTROL" => ctrl,
                "ALT" | "MOD1" => alt,
                "SHIFT" => shift,
                _ => false,
            })
        };
        let dir_matches = |bind_dir: &str| {
            bind_dir == direction
                || bind_dir == "all"
                || (bind_dir == "horizontal" && matches!(direction, "left" | "right"))
                || (bind_dir == "vertical" && matches!(direction, "up" | "down"))
        };
        if let Some(bind) = self.settings.gestures.iter().find(|bind| {
            bind.fingers == fingers && dir_matches(&bind.direction) && mods_ok(&bind.mods)
        }) {
            return Some(bind.clone());
        }
        if fingers == 3
            && !self.kb_modifiers.0
            && !self.kb_modifiers.1
            && !self.kb_modifiers.2
            && !self.kb_modifiers.3
        {
            match direction {
                "left" | "right" | "horizontal" => {
                    return Some(crate::settings::GestureBindConfig {
                        fingers: 3,
                        direction: "horizontal".into(),
                        action: "workspace".into(),
                        ..Default::default()
                    });
                }
                "up" | "down" | "vertical" => {
                    return Some(crate::settings::GestureBindConfig {
                        fingers: 3,
                        direction: "vertical".into(),
                        action: "move".into(),
                        ..Default::default()
                    });
                }
                _ => {}
            }
        }
        None
    }

    pub fn gesture_swipe_begin(&mut self, fingers: u32) {
        self.gesture = Some(GestureState {
            fingers,
            accum: (0.0, 0.0),
            mode: GestureMode::Undecided,
        });
    }

    pub fn gesture_swipe_update(&mut self, dx: f64, dy: f64) {
        let Some(state) = self.gesture.as_mut() else {
            return;
        };
        state.accum.0 += dx;
        state.accum.1 += dy;
        let (ax, ay) = state.accum;
        let fingers = state.fingers;

        let (dominant, dir, axis_horizontal, _signed) = if ax.abs() >= ay.abs() {
            (ax.abs(), if ax < 0.0 { "left" } else { "right" }, true, ax)
        } else {
            (ay.abs(), if ay < 0.0 { "up" } else { "down" }, false, ay)
        };

        match &mut state.mode {
            GestureMode::Undecided => {
                if dominant < 24.0 || fingers < 2 {
                    return;
                }
                let lookup_dir = if self.settings.input.gesture_reverse && axis_horizontal {
                    if dir == "left" { "right" } else { "left" }
                } else {
                    dir
                };
                let bind = self.gesture_bind_for(fingers, lookup_dir);
                let action = bind.as_ref().map(|b| b.action.clone()).unwrap_or_default();
                let focused = self.focused.clone();
                let floating_focused = focused.as_ref().is_some_and(|window| {
                    self.views
                        .iter()
                        .flat_map(|view| view.clients.iter())
                        .find(|client| &client.window == window)
                        .is_some_and(|client| client.floating)
                });
                match action.as_str() {
                    "workspace" => {
                        let forward = if self.settings.input.gesture_reverse && axis_horizontal {
                            matches!(dir, "right" | "up")
                        } else {
                            matches!(dir, "left" | "up")
                        };
                        if self.gesture_begin_workspace(forward) {
                            let old_tags = self
                                .workspace_transition
                                .as_ref()
                                .map(|t| t.old_tags)
                                .unwrap_or(0);
                            let extent = self
                                .views
                                .first()
                                .and_then(|view| self.space.output_geometry(&view.output))
                                .map(|geo| f64::from(geo.size.w))
                                .unwrap_or(1280.0);
                            if let Some(state) = self.gesture.as_mut() {
                                state.mode = GestureMode::Workspace {
                                    forward,
                                    old_tags,
                                    horizontal: axis_horizontal,
                                    extent: extent.max(1.0),
                                };
                            }
                        } else if let Some(state) = self.gesture.as_mut() {
                            state.mode = GestureMode::ForwardOnly(bind);
                        }
                    }
                    "move" if floating_focused => {
                        if let (Some(state), Some(window)) = (self.gesture.as_mut(), focused) {
                            state.mode = GestureMode::DragWindow {
                                window,
                                remainder: (0.0, 0.0),
                            };
                        }
                    }
                    "resize" if floating_focused => {
                        if let (Some(state), Some(window)) = (self.gesture.as_mut(), focused) {
                            state.mode = GestureMode::ResizeWindow {
                                window,
                                remainder: (0.0, 0.0),
                            };
                        }
                    }
                    _ => {
                        if let Some(state) = self.gesture.as_mut() {
                            state.mode = GestureMode::ForwardOnly(bind);
                        }
                    }
                }
            }
            GestureMode::Workspace {
                forward,
                old_tags,
                horizontal,
                extent,
            } => {
                let signed_axis = if *horizontal { ax } else { ay };
                let toward = if *forward { -signed_axis } else { signed_axis };
                if toward < -24.0 {

                    let old = *old_tags;
                    if let Some(state) = self.gesture.as_mut() {
                        state.mode = GestureMode::Undecided;
                        state.accum = (0.0, 0.0);
                    }
                    self.gesture_cancel_workspace(old);
                    return;
                }
                let progress = (toward / *extent).clamp(0.0, 1.0);
                self.workspaces.update_swipe(f64::from(progress));
                if let Some(transition) = self.workspace_transition.as_mut() {
                    let back = std::time::Duration::from_millis((progress * 1000.0) as u64);
                    transition.started = std::time::Instant::now() - back;
                }
            }
            GestureMode::DragWindow { window, remainder } => {
                remainder.0 += dx;
                remainder.1 += dy;
                let ix = remainder.0.trunc() as i32;
                let iy = remainder.1.trunc() as i32;
                remainder.0 -= ix as f64;
                remainder.1 -= iy as f64;
                let window = window.clone();
                if ix != 0 || iy != 0 {
                    self.move_floating(&window, ix, iy);
                }
            }
            GestureMode::ResizeWindow { window, remainder } => {
                remainder.0 += dx;
                remainder.1 += dy;
                let ix = remainder.0.trunc() as i32;
                let iy = remainder.1.trunc() as i32;
                remainder.0 -= ix as f64;
                remainder.1 -= iy as f64;
                let window = window.clone();
                if ix != 0 || iy != 0 {
                    self.resize_floating(&window, ix, iy);
                }
            }
            GestureMode::ForwardOnly(_) => {}
        }
    }

    pub fn gesture_swipe_end(&mut self, cancelled: bool) {
        let Some(state) = self.gesture.take() else {
            return;
        };
        let (ax, ay) = state.accum;
        let dominant = ax.abs().max(ay.abs());
        match state.mode {
            GestureMode::Workspace {
                forward,
                old_tags,
                horizontal,
                extent,
            } => {
                let signed = if horizontal { ax } else { ay };
                let toward = if forward { -signed } else { signed };
                let progress = (toward / extent).clamp(0.0, 1.0);
                self.workspaces.update_swipe(f64::from(progress));
                let committed = matches!(
                    self.workspaces
                        .end_swipe(crate::workspaces::SWIPE_COMMIT_THRESHOLD),
                    Some(crate::workspaces::SwipeOutcome::Committed(_))
                );
                if !cancelled && (committed || toward >= 150.0) {

                    if let Some(transition) = self.workspace_transition.as_mut() {
                        transition.started =
                            std::time::Instant::now() - std::time::Duration::from_millis(850);
                    }
                } else {
                    self.gesture_cancel_workspace(old_tags);
                }
            }
            GestureMode::ForwardOnly(Some(bind)) => {
                if !cancelled && dominant >= 100.0 {
                    match bind.action.as_str() {
                        "move" => {
                            let dir = if ax.abs() >= ay.abs() {
                                if ax < 0.0 { "left" } else { "right" }
                            } else if ay < 0.0 {
                                "up"
                            } else {
                                "down"
                            };
                            if let Some(focused) = self.focused.clone() {
                                if let Some(other) = self.directional_window(&focused, dir) {
                                    self.swap_client_order(&focused, &other);
                                }
                            }
                        }
                        "resize" => {
                            if let Some(view) = self.views.first_mut() {
                                let delta = if ax.abs() >= ay.abs() {
                                    if ax < 0.0 { -0.05 } else { 0.05 }
                                } else if ay < 0.0 {
                                    -0.05
                                } else {
                                    0.05
                                };
                                view.options.master_factor =
                                    (view.options.master_factor + delta).clamp(0.1, 0.9);
                            }
                            self.arrange_views();
                        }
                        "workspace" => {
                            let forward = if ax.abs() >= ay.abs() {
                                if self.settings.input.gesture_reverse {
                                    ax > 0.0
                                } else {
                                    ax < 0.0
                                }
                            } else {
                                ay < 0.0
                            };
                            self.switch_adjacent_tag(forward, false);
                        }
                        _ => self.dispatch_binding(&bind.action, &bind.args),
                    }
                }
            }
            _ => {}
        }
    }

    pub fn gesture_pinch_end(&mut self, fingers: u32, scale: f64, cancelled: bool) {
        if cancelled {
            return;
        }
        let direction = if scale < 1.0 { "pinch_in" } else { "pinch_out" };
        let Some(bind) = self.gesture_bind_for(fingers, direction) else {
            return;
        };
        if scale < 0.92 || scale > 1.08 {
            match bind.action.as_str() {
                "workspace" => {
                    let forward = scale < 1.0;
                    self.switch_adjacent_tag(forward, false);
                }
                "resize" => {
                    if let Some(window) = self.focused.clone() {
                        let delta = ((scale - 1.0) * 200.0).round() as i32;
                        self.resize_floating(&window, delta, delta);
                    }
                }
                _ => self.dispatch_binding(&bind.action, &bind.args),
            }
        }
    }

    pub fn gesture_hold_begin(&mut self, fingers: u32) {
        if let Some(bind) = self.gesture_bind_for(fingers, "hold") {
            self.dispatch_binding(&bind.action.clone(), &bind.args.clone());
        }
    }

    fn gesture_begin_workspace(&mut self, forward: bool) -> bool {
        let Some(view) = self.views.first() else {
            return false;
        };
        let count = view.tag_count as i32;
        if count <= 1 || view.active_special.is_some() {
            return false;
        }
        let current = view.active_tags.trailing_zeros() as i32;
        let target = if forward {
            (current + 1) % count
        } else {
            (current - 1).rem_euclid(count)
        } as u32;
        let old_tags = view.active_tags;
        let new_tags = 1 << target;
        if new_tags == old_tags {
            return false;
        }
        let extent = self
            .space
            .output_geometry(&view.output)
            .map_or(1280.0, |geo| geo.size.w as f32);
        self.begin_workspace_switch(
            crate::workspace::PendingSwitch {
                old_tags,
                new_tags,
                duration: 1000,
                curve: crate::anim_tree::CurveKind::Bezier([0.0, 0.0, 1.0, 1.0]),
                vertical: false,
                extent,
                direction: if forward { -1.0 } else { 1.0 },
                fade: false,
            },
            false,
        );
        if let (Some(from), Some(to)) = (
            crate::workspaces::WorkspaceId::numbered(current as u32 + 1),
            crate::workspaces::WorkspaceId::numbered(target + 1),
        ) {
            self.workspaces.begin_swipe(&from, &to);
        }
        true
    }

    fn gesture_cancel_workspace(&mut self, old_tags: u32) {
        if let Some(view) = self.views.first_mut() {
            view.active_tags = old_tags;
        }
        self.workspace_transition = None;
        self.workspace_fade = None;
        self.pending_workspace_switch = None;
        self.arrange_views();
        let next = self
            .views
            .first()
            .and_then(|view| view.visible().last().map(|client| client.window.clone()));
        self.focus_window_inner(next, false);
    }
}

#[cfg(test)]
mod anim_helper_tests {
    use super::*;
    use std::time::Duration;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> smithay::utils::Rectangle<i32, Logical> {
        smithay::utils::Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn rect_geom_round_trip() {
        let r = rect(10, 20, 300, 200);
        assert_eq!(geom_to_rect(rect_to_geom(r)), r);
    }

    #[test]
    fn geom_to_rect_clamps_negative_size() {
        let geom = crate::anim_tree::WindowGeom::new(
            crate::anim_tree::Vec2::new(50.0, 50.0),
            crate::anim_tree::Vec2::new(-10.0, -5.0),
            1.0,
        );
        let r = geom_to_rect(geom);
        assert_eq!((r.loc.x, r.loc.y), (50, 50));
        assert_eq!((r.size.w, r.size.h), (1, 1));
    }

    #[test]
    fn eased_progress_overshoots_and_alpha_clamps() {

        let curve = crate::anim_tree::CurveKind::Bezier([0.05, 0.9, 0.1, 1.12]);
        let mut max = f32::MIN;
        for step in 0..=200 {
            let e = eased_progress_at(curve, Duration::from_millis(step * 280 / 200), 280);
            max = max.max(e);
        }
        assert!(max > 1.01, "expected overshoot, max={max}");

        let style = crate::anim_tree::AnimStyle::default();
        assert_eq!(crate::anim_tree::fade_in_alpha(&style, max), 1.0);
        assert_eq!(crate::anim_tree::fade_in_alpha(&style, 0.0), 0.0);
        assert_eq!(eased_progress_at(curve, Duration::ZERO, 280), 0.0);
        assert_eq!(
            eased_progress_at(curve, Duration::from_millis(280), 280),
            1.0
        );
    }

    #[test]
    fn open_scale_endpoints_overshoot_and_floor() {
        assert!((open_scale_at(0.85, 0.0) - 0.85).abs() < 1e-6);
        assert!((open_scale_at(0.85, 1.0) - 1.0).abs() < 1e-6);
        assert!(open_scale_at(0.85, 1.12) > 1.0);
        assert_eq!(open_scale_at(0.85, -10.0), 0.05);
    }

    #[test]
    fn geometry_bias_maps_chromium_reported_size_to_frame_size() {
        let frame = Size::from((500, 539));
        let bias = crate::view::GeometryBias::new(1, 1);
        let reported = size_plus_bias(frame, bias);
        assert_eq!((reported.w, reported.h), (501, 540));
        assert_eq!(size_without_bias(reported, bias), frame);
        assert!(sizes_near(reported, size_plus_bias(frame, bias), 1));
        assert!(sizes_near(
            Size::from((502, 541)),
            size_plus_bias(frame, bias),
            GEOMETRY_ROUNDING_TOLERANCE
        ));
        assert!(!sizes_near(
            Size::from((503, 540)),
            size_plus_bias(frame, bias),
            GEOMETRY_ROUNDING_TOLERANCE
        ));
        assert!(plausible_geometry_bias(size_difference(reported, frame)));
        assert!(plausible_geometry_bias(crate::view::GeometryBias::ZERO));
        assert!(!plausible_geometry_bias(crate::view::GeometryBias::new(2, 0)));

        let smaller = size_difference(Size::from((650, 450)), Size::from((700, 500)));
        assert_eq!((smaller.w, smaller.h), (-50, -50));
        assert!(!plausible_geometry_bias(smaller));
    }

    #[test]
    fn buffer_sized_apps_lock_to_committed_content() {
        assert!(uses_buffer_content_size("Windscribe"));
        assert!(uses_buffer_content_size("windscribe"));
        assert!(!uses_buffer_content_size("openchamber"));
        assert!(!uses_buffer_content_size(""));

        let content = Size::from((350, 240));
        assert_eq!(buffer_sized_window_size(content), Some(content));

        assert_eq!(buffer_sized_window_size(Size::from((0, 0))), None);
        assert_eq!(buffer_sized_window_size(Size::from((1, 1))), None);
        assert_eq!(buffer_sized_window_size(Size::from((7, 240))), None);

        assert_eq!(
            buffer_sized_window_size(Size::from((20000, 20000))),
            Some(Size::from((16384, 16384)))
        );
    }

    #[test]
    fn configure_history_recognizes_stale_ack_after_guard_expiry() {
        let now = std::time::Instant::now();
        let frame = Size::from((500, 539));
        let bias = crate::view::GeometryBias::new(1, 1);
        let history = vec![(frame, now)];
        assert!(reported_matches_configure_history(
            &history,
            Size::from((501, 540)),
            bias,
            now + Duration::from_secs(3)
        ));
        assert!(reported_matches_configure_history(
            &history,
            Size::from((502, 541)),
            bias,
            now + Duration::from_secs(3)
        ));
        assert!(!reported_matches_configure_history(
            &history,
            Size::from((574, 540)),
            bias,
            now + Duration::from_secs(3)
        ));
        assert!(!reported_matches_configure_history(
            &history,
            Size::from((501, 540)),
            bias,
            now + Duration::from_secs(11)
        ));
    }

    #[test]
    fn geometry_bias_supports_per_axis_offsets() {
        let frame = Size::from((700, 500));
        let bias = crate::view::GeometryBias::new(1, 0);
        let reported = size_plus_bias(frame, bias);
        assert_eq!((reported.w, reported.h), (701, 500));
        assert_eq!(size_without_bias(reported, bias), frame);
        assert!(plausible_geometry_bias(bias));
    }

    #[test]
    fn unfullscreen_move_start_restores_titlebar_before_animation() {
        let fullscreen = crate::view::WindowFrame {
            bar: None,
            content: rect(0, 0, 1920, 1080),
        };
        let target = crate::view::WindowFrame {
            bar: Some(rect(100, 50, 800, 32)),
            content: rect(100, 82, 800, 600),
        };
        let start = windows_move_start_frame(&fullscreen, &target);

        assert_eq!(start.bar, Some(rect(0, 0, 1920, 32)));
        assert_eq!(start.content, rect(0, 32, 1920, 1048));
        assert_eq!(start.outer(), fullscreen.outer());

        let start_dy = start.content.loc.y - start.bar.map_or(0, |b| b.loc.y);
        let target_dy = target.content.loc.y - target.bar.map_or(0, |b| b.loc.y);
        assert_eq!(start_dy, target_dy);
        assert_eq!(
            rect(
                target.content.loc.x,
                target.content.loc.y - start_dy,
                target.content.size.w,
                start_dy,
            ),
            target.bar.unwrap()
        );

        assert_eq!(windows_move_start_frame(&target, &target), target);
        assert_eq!(windows_move_start_frame(&target, &fullscreen), target);
    }

    #[test]
    fn maximize_rect_overshoots_goal_but_stays_positive() {
        let old = rect(0, 0, 100, 100);
        let new = rect(200, 200, 300, 300);
        let r = maximize_rect_at(old, new, 1.1);
        assert_eq!((r.loc.x, r.loc.y), (220, 220));
        assert_eq!((r.size.w, r.size.h), (320, 320));
        assert_eq!(maximize_rect_at(old, new, 0.0), old);
        assert_eq!(maximize_rect_at(old, new, 1.0), new);

        let shrunk = maximize_rect_at(new, old, 2.0);
        assert_eq!((shrunk.size.w, shrunk.size.h), (1, 1));
    }

    #[test]
    fn tiled_windows_never_leave_their_cell() {
        let cell = rect(100, 50, 800, 600);
        assert_eq!(fit_in_cell(cell, (0, 0).into(), 32), cell);
        assert_eq!(fit_in_cell(cell, (i32::MAX, i32::MAX).into(), 32), cell);
        assert_eq!(fit_in_cell(cell, (2000, 2000).into(), 32), cell);
        assert_eq!(
            fit_in_cell(cell, (400, 268).into(), 32),
            rect(300, 200, 400, 300)
        );
        assert_eq!(
            fit_in_cell(cell, (0, 268).into(), 32),
            rect(100, 200, 800, 300)
        );
    }

    #[test]
    fn only_fully_fixed_windows_count_as_fixed() {
        assert!(is_fixed_size((300, 200).into(), (300, 200).into()));
        assert!(!is_fixed_size((0, 0).into(), (0, 0).into()));
        assert!(!is_fixed_size((300, 200).into(), (300, 0).into()));
        assert!(!is_fixed_size((300, 200).into(), (400, 200).into()));
        assert!(!is_fixed_size((1, 1).into(), (i32::MAX, i32::MAX).into()));
    }

    #[test]
    fn dragging_out_of_the_layout_keeps_the_window_under_the_pointer() {
        let tile = rect(0, 0, 2000, 1000);
        assert_eq!(drag_offset(tile, tile, (1500.0, 10.0).into()), (0, 0).into());
        let small = rect(0, 0, 400, 300);
        assert_eq!(
            drag_offset(tile, small, (100.0, 10.0).into()),
            (0, 0).into()
        );
        assert_eq!(
            drag_offset(tile, small, (1500.0, 10.0).into()),
            (1200, 0).into()
        );
    }

    #[test]
    fn clamp_floating_content_y_keeps_window_clear_of_bar() {
        assert_eq!(clamp_floating_content_y(20, 400, 32, 48, 1080, false), 80);
        assert_eq!(clamp_floating_content_y(80, 400, 32, 48, 1080, false), 80);
        assert_eq!(clamp_floating_content_y(200, 400, 32, 48, 1080, false), 200);
        assert_eq!(clamp_floating_content_y(10, 400, 0, 48, 1080, false), 48);
        assert_eq!(clamp_floating_content_y(20, 400, 32, 48, 1040, true), 48);
        assert_eq!(clamp_floating_content_y(900, 400, 32, 48, 1040, true), 608);
    }
}
