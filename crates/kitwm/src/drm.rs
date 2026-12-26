//! DRM output backend.
//!
//! Opens a card node, takes DRM master, modesets a connected connector and
//! runs the compositor's scene on it. Rendering goes through the Vulkan
//! renderer into an offscreen target which is read back into a dumb buffer and
//! page-flipped. The readback is the bridge until the renderer can export
//! dmabufs for zero-copy scanout.

use std::{
    fs::{File, OpenOptions},
    io,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    },
    path::Path,
    time::Duration,
};

use anyhow::Context as _;
use glint::vulkan::{NativeBlur, NativeError, VulkanTexture, init_vulkan};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, ExportMem, damage::OutputDamageTracker,
        },
    },
    desktop::Window,
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::EventLoop,
        drm::{
            Device as _,
            buffer::{Buffer as _, DrmFourcc},
            control::{Device as ControlDevice, Event, PageFlipFlags, connector},
        },
    },
    utils::{Buffer, Rectangle, Size, Transform},
};

use crate::Kitwm;

/// Input device access through the logind/libseat session, with a direct
/// fallback for development VMs where no session manager is present.
enum Interface {
    Session(smithay::backend::session::libseat::LibSeatSession),
    Direct,
}

impl smithay::reexports::input::LibinputInterface for Interface {
    fn open_restricted(&mut self, path: &Path, flags: i32) -> Result<OwnedFd, i32> {
        match self {
            Self::Session(session) => {
                use smithay::backend::session::{AsErrno as _, Session as _};
                let flags =
                    smithay::reexports::rustix::fs::OFlags::from_bits_truncate(flags as u32);
                session
                    .open(path, flags)
                    .map_err(|err| err.as_errno().unwrap_or(-1))
            }
            Self::Direct => OpenOptions::new()
                .custom_flags(flags)
                .read(true)
                .write(true)
                .open(path)
                .map(Into::into)
                .map_err(|err| err.raw_os_error().unwrap_or(-1)),
        }
    }

    fn close_restricted(&mut self, fd: OwnedFd) {
        match self {
            Self::Session(session) => {
                use smithay::backend::session::Session as _;
                let _ = session.close(fd);
            }
            Self::Direct => drop(fd),
        }
    }
}

/// A DRM card node.
struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl smithay::reexports::drm::Device for Card {}
impl ControlDevice for Card {}

/// Copies tightly packed ARGB rows into a pitched dumb buffer.
fn blit(source: &[u8], destination: &mut [u8], pitch: usize, width: u32, height: u32) {
    let row = width as usize * 4;
    debug_assert!(pitch >= row);
    debug_assert!(source.len() >= row * height as usize);
    if pitch == row {
        // Common case (mode width * 4 is already the dumb pitch): one
        // memcpy for the whole frame instead of a call per row.
        let len = row * height as usize;
        destination[..len].copy_from_slice(&source[..len]);
        return;
    }
    for y in 0..height as usize {
        destination[y * pitch..y * pitch + row].copy_from_slice(&source[y * row..y * row + row]);
    }
}

#[allow(dead_code)] // Shared retry helper retained for other Vulkan operation paths.
fn wait_busy<T>(
    what: &str,
    mut operation: impl FnMut() -> Result<T, NativeError>,
) -> anyhow::Result<T> {
    let deadline = std::time::Instant::now() + Duration::from_millis(500);
    loop {
        match operation() {
            Ok(value) => return Ok(value),
            Err(NativeError::Busy(kind)) if std::time::Instant::now() < deadline => {
                tracing::trace!(?kind, what, "waiting for Vulkan");
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(err) => return Err(err).context(what.to_string()),
        }
    }
}

fn write_ppm(
    dir: &std::path::Path,
    index: u64,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> std::io::Result<()> {
    use std::io::Write as _;
    let path = dir.join(format!("frame-{index:05}.ppm"));
    let mut body = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for pixel in pixels.chunks_exact(4) {
        // Vulkan readback was requested as ARGB8888, which is B,G,R,A on disk.
        body.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
    }
    let mut file = std::fs::File::create(path)?;
    write!(file, "P6\n{width} {height}\n255\n")?;
    file.write_all(&body)
}

/// Waits for the previous page-flip completion event. Returns `false` on
/// the bounded timeout (so callers can drop async/tearing mode if the driver
/// never delivers events for it).
fn wait_flip(card: &Card) -> io::Result<bool> {
    wait_flip_timeout(card, Duration::from_millis(120))
}

fn wait_flip_timeout(card: &Card, timeout: Duration) -> io::Result<bool> {
    // Short bound: a missing flip event must never freeze input or a
    // workspace switch. Normal vblank completions arrive in <= ~33ms.
    let deadline = std::time::Instant::now() + timeout;
    loop {
        // libseat/seatd hands us a non-blocking device fd, so an empty read is
        // reported as EAGAIN rather than an empty iterator.
        match card.receive_events() {
            Ok(events) => {
                for event in events {
                    match event {
                        Event::PageFlip(_) => return Ok(true),
                        Event::Vblank(_) | Event::Unknown(_) => {}
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
            Err(err) => return Err(err),
        }
        if std::time::Instant::now() > deadline {
            // A lost flip event must not freeze input, IPC or the cursor.
            // The next page flip will either queue or report EBUSY; either way
            // the event loop is allowed to make progress again.
            tracing::warn!("page flip completion timed out");
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Fullscreen clients are allowed immediate (async/tearing) flips for
/// lowest latency. Disable it during overview/switcher/workspace
/// transitions so switching away stays vsynced and responsive.
fn immediate_fullscreen_active(state: &Kitwm) -> bool {
    if std::env::var_os("KIT_NO_IMMEDIATE").is_some() {
        return false;
    }
    if state.session_locked
        || state.pending_workspace_switch.is_some()
        || state.workspace_transition.is_some()
        || state.overview.is_some()
        || state.switcher.is_some()
    {
        return false;
    }
    let Some(view) = state.views.first() else {
        return false;
    };
    let Some(focused) = state.focused.as_ref() else {
        return false;
    };
    view.clients.iter().any(|client| {
        &client.window == focused
            && client.fullscreen
            && !client.minimized
            && view.client_visible_on(client, view.active_tags)
    })
}

fn make_output(state: &mut Kitwm, mode: Mode) -> Output {
    state.present_interval = std::time::Duration::from_nanos(
        (1_000_000_000_000u64 / mode.refresh.max(1) as u64).min(100_000_000),
    );
    state.last_present_at = std::time::Instant::now();
    let output = Output::new(
        "drm".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Kit".into(),
            model: "DRM".into(),
            serial_number: "Unknown".into(),
        },
    );
    let _global = output.create_global::<Kitwm>(&state.display_handle);
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    state.add_output(output.clone());
    output
}

/// Runs Kit on a DRM output until the process is stopped.
pub fn run_drm(
    event_loop: &mut EventLoop<'static, Kitwm>,
    state: &mut Kitwm,
) -> Result<(), Box<dyn std::error::Error>> {
    inner(event_loop, state).map_err(|err| {
        Box::new(std::io::Error::other(format!("{err:#}"))) as Box<dyn std::error::Error>
    })
}

/// Picks the DRM card index from `(entry_name, status)` sysfs pairs:
/// the lowest card with a connected connector, if any.
fn connected_card_path<'a>(
    entries: impl Iterator<Item = &'a (String, String)>,
) -> Option<String> {
    let mut best: Option<u32> = None;
    for (name, status) in entries {
        if status != "connected" {
            continue;
        }
        let Some(card) = name.split('-').next() else {
            continue;
        };
        let Some(index) = card.strip_prefix("card").and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        best = Some(best.map_or(index, |b: u32| b.min(index)));
    }
    best.map(|index| format!("/dev/dri/card{index}"))
}

/// Default DRM device: `KIT_DRM_DEVICE` if set, else the first card
/// (in enumeration order) with a physically connected connector
/// according to sysfs, else `/dev/dri/card0`. The old hardcoded
/// card0 assumption breaks on hybrid-GPU laptops where the panel
/// hangs off the iGPU (card1) and card0 is the idle dGPU.
fn default_drm_path() -> String {
    if let Ok(path) = std::env::var("KIT_DRM_DEVICE") {
        return path;
    }
    let base = std::path::Path::new("/sys/class/drm");
    let mut entries: Vec<(String, String)> = Vec::new();
    if let Ok(read_dir) = std::fs::read_dir(base) {
        for entry in read_dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.contains('-') {
                continue;
            }
            if let Ok(status) = std::fs::read_to_string(entry.path().join("status")) {
                entries.push((name, status.trim().to_string()));
            }
        }
    }
    if let Some(path) = connected_card_path(entries.iter()) {
        tracing::info!(%path, "selected DRM device with connected display");
        return path;
    }
    "/dev/dri/card0".to_string()
}

/// Picks the render GPU for Vulkan, independently of the scanout
/// card. Hybrid laptops display from the iGPU (card1) but render far
/// better on the dGPU; forcing Vulkan onto the scanout card's node
/// (Intel ANV) made the native session sluggish and left custom
/// shader programs pending. Preference: `KIT_RENDER_NODE`, then a
/// NVIDIA render node, then amdgpu, then the Vulkan default.
// `struct hdr_output_metadata` (drm_mode.h): static-metadata type 1
// carrying an `hdr_metadata_infoframe` — PQ eotf, BT.2020 primaries
// in 0.00002 units, luminance in 1 cd/m2 (min in 0.0001 cd/m2).
#[repr(C)]
struct HdrOutputMetadata {
    metadata_type: u32,
    eotf: u8,
    infoframe_metadata_type: u8,
    display_primaries: [[u16; 2]; 3],
    white_point: [u16; 2],
    max_display_mastering_luminance: u16,
    min_display_mastering_luminance: u16,
    max_cll: u16,
    max_fall: u16,
}

fn setup_hdr_metadata(
    card: &Card,
    connector: connector::Handle,
) -> Option<(smithay::reexports::drm::control::property::Handle, u64)> {
    use smithay::reexports::drm::control::{Device as _, property};
    let props = card.get_properties(connector).ok()?;
    let map = props.as_hashmap(card).ok()?;
    let handle = map.get("HDR_OUTPUT_METADATA")?.handle();
    let metadata = HdrOutputMetadata {
        metadata_type: 1,
        eotf: 2,
        infoframe_metadata_type: 0,
        display_primaries: [[35400, 14600], [8500, 39850], [6550, 2300]],
        white_point: [15635, 16450],
        max_display_mastering_luminance: 1000,
        min_display_mastering_luminance: 0,
        max_cll: 1000,
        max_fall: 400,
    };
    match card.create_property_blob(&metadata) {
        Ok(property::Value::Blob(blob)) => {
            tracing::info!(blob, "HDR static metadata blob created");
            Some((handle, blob))
        }
        Ok(_) => {
            tracing::warn!("unexpected HDR metadata blob value; skipping");
            None
        }
        Err(err) => {
            tracing::warn!(?err, "HDR metadata blob creation failed; continuing without");
            None
        }
    }
}

fn apply_hdr_metadata(
    card: &Card,
    connector: connector::Handle,
    metadata: Option<(smithay::reexports::drm::control::property::Handle, u64)>,
) {
    use smithay::reexports::drm::control::Device as _;
    if let Some((prop, blob)) = metadata
        && let Err(err) = card.set_property(connector, prop, blob)
    {
        tracing::warn!(?err, "setting HDR output metadata failed");
    }
}

fn drm_node_pci_ids(node: &smithay::reexports::drm::node::DrmNode) -> Option<(u32, u32)> {
    let dev = node.dev_id();
    let major = libc::major(dev);
    let minor = libc::minor(dev);
    let uevent = std::fs::read_to_string(format!("/sys/dev/char/{major}:{minor}/device/uevent")).ok()?;
    let pci_id = uevent.lines().find_map(|line| line.strip_prefix("PCI_ID="))?;
    let (v, d) = pci_id.split_once(':')?;
    let vendor = u32::from_str_radix(v.trim(), 16).ok()?;
    let device = u32::from_str_radix(d.trim(), 16).ok()?;
    Some((vendor, device))
}

fn preferred_render_node() -> Option<smithay::reexports::drm::node::DrmNode> {
    use smithay::reexports::drm::node::DrmNode;
    if let Ok(path) = std::env::var("KIT_RENDER_NODE") {
        return DrmNode::from_path(&path).ok();
    }
    let base = std::path::Path::new("/sys/class/drm");
    let mut fallback: Option<String> = None;
    if let Ok(read_dir) = std::fs::read_dir(base) {
        let mut entries: Vec<(String, String)> = Vec::new();
        for entry in read_dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("renderD") {
                continue;
            }
            let driver = std::fs::read_to_string(entry.path().join("device/uevent"))
                .unwrap_or_default()
                .lines()
                .find_map(|line| line.strip_prefix("DRIVER="))
                .unwrap_or_default()
                .to_string();
            entries.push((name, driver));
        }
        entries.sort();
        for want in ["nvidia", "amdgpu"] {
            if let Some((name, _)) = entries.iter().find(|(_, d)| d == want) {
                return DrmNode::from_path(format!("/dev/dri/{name}")).ok();
            }
        }
        if let Some((name, _)) = entries.first() {
            fallback = Some(format!("/dev/dri/{name}"));
        }
    }
    match fallback {
        Some(path) => DrmNode::from_path(&path).ok(),
        None => None,
    }
}

/// Zero-copy GBM present state (PRIME): buffers allocated on the
/// scanout card, imported into the renderer's Vulkan device as
/// render targets, flipped directly. Any failure at probe time (or
/// on flip) falls back to the readback+dumb-buffer path.
struct GbmPresent {
    _allocator: smithay::backend::allocator::gbm::GbmAllocator<std::fs::File>,
    _buffers: Vec<smithay::backend::allocator::gbm::GbmBuffer>,
    textures: Vec<VulkanTexture>,
    framebuffers: Vec<smithay::reexports::drm::control::framebuffer::Handle>,
}

fn try_gbm_present(
    card: &Card,
    renderer: &mut glint::vulkan::NativeRenderer,
    width: u32,
    height: u32,
    format: smithay::backend::allocator::Fourcc,
    depth: u32,
    bpp: u32,
) -> Option<GbmPresent> {
    use smithay::backend::allocator::{
        Modifier,
        dmabuf::AsDmabuf as _,
        gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
    };
    use smithay::utils::Physical;
    use smithay::backend::renderer::{Bind as _, Frame as _, Renderer as _};
    let probe = |renderer: &mut glint::vulkan::NativeRenderer| -> Option<GbmPresent> {
        let device = GbmDevice::new(card.0.try_clone().ok()?).ok()?;
        let flags = GbmBufferFlags::SCANOUT | GbmBufferFlags::RENDERING;
        let mut allocator = GbmAllocator::new(device, flags);
        let mut buffers = Vec::new();
        let mut textures = Vec::new();
        let mut framebuffers = Vec::new();
        for _ in 0..3 {
            let bo = allocator
                .create_buffer_with_flags(
                    width,
                    height,
                    format,
                    &[Modifier::Linear],
                    flags,
                )
                .ok()?;
            let fb = card.add_framebuffer(&bo, depth, bpp).ok()?;
            let dmabuf = bo.export().ok()?;
            let texture = renderer.vulkan_mut().import_dmabuf_as_target(&dmabuf).ok()?;
            buffers.push(bo);
            textures.push(texture);
            framebuffers.push(fb);
        }
        // Probe: clear the first target and read back one pixel; a
        // cross-device import that lands wrong must never reach the
        // scanout path (silent garbage is the failure mode here).
        let size_i = Size::<i32, Physical>::from((width as i32, height as i32));
        let sync = {
            let mut fb = renderer.bind(&mut textures[0]).ok()?;
            // Format pipelines finish warming on the worker after
            // prepare_output_format: render() Busy-fails at startup.
            // Retry for a few seconds instead of giving up permanently.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut frame = loop {
                let _ = renderer.poll_shader_preparation();
                match renderer.render(&mut fb, size_i, Transform::Normal) {
                    Ok(frame) => break frame,
                    Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    Err(err) => {
                        atomical::log_warn_ii!("kitwm: GBM probe render failed: {err:?}");
                        return None;
                    }
                }
            };
            frame
                .clear(
                    [0.055, 0.055, 0.065, 1.0].into(),
                    &[Rectangle::from_size(size_i)],
                )
                .ok()?;
            frame.finish().ok()?
        };
        sync.wait().ok()?;
        let region = Rectangle::<i32, Buffer>::from_size(Size::<i32, Buffer>::from((1, 1)));
        let mapping = renderer.copy_texture(&textures[0], region, Fourcc::Argb8888).ok()?;
        let pixels = renderer.map_texture(&mapping).ok()?;
        // Argb8888 memory order is B,G,R,A; clear was (0.055, 0.055, 0.065).
        // The clear color may land raw or sRGB-converted depending
        // on the output color scope; garbage/uninitialized memory
        // fails alpha + greyness either way.
        let ok = pixels.len() >= 4
            && pixels[3] == 255
            && pixels[..3].iter().all(|&v| v <= 90)
            && (i32::from(pixels[0].max(pixels[1]).max(pixels[2]))
                - i32::from(pixels[0].min(pixels[1]).min(pixels[2])))
                <= 32;
        if !ok {
            atomical::log_warn_ii!("kitwm: GBM probe pixel mismatch {pixels:?}; using readback present");
            return None;
        }
        Some(GbmPresent {
            _allocator: allocator,
            _buffers: buffers,
            textures,
            framebuffers,
        })
    };
    match probe(renderer) {
        Some(gbm) => {
            atomical::log_prod!("kitwm: GBM zero-copy present active");
            Some(gbm)
        }
        None => {
            atomical::log_warn_ii!("kitwm: GBM zero-copy present unavailable; using readback present");
            None
        }
    }
}

/// Waits for all queued work into `target` to finish (queue-ordered
/// empty frame + fence wait) so the buffer is safe to scan out.
fn copy_full_texture(
    renderer: &mut glint::vulkan::NativeRenderer,
    dst: &mut VulkanTexture,
    src: &VulkanTexture,
) -> anyhow::Result<()> {
    use smithay::backend::renderer::{Bind as _, Frame as _, Renderer as _};
    use smithay::utils::Physical;
    let size = Size::<i32, Physical>::from((dst.width as i32, dst.height as i32));
    let full = [Rectangle::from_size(size)];
    let mut fb = renderer.bind(dst).context("binding copy target")?;
    let mut frame = renderer
        .render(&mut fb, size, Transform::Normal)
        .context("rendering copy frame")?;
    frame.render_texture_from_to(
        src,
        Rectangle::<f64, Buffer>::from_size((f64::from(src.width), f64::from(src.height)).into()),
        Rectangle::from_size(size),
        &full,
        &[],
        Transform::Normal,
        1.0,
    )?;
    let _ = frame.finish()?;
    Ok(())
}

fn wait_target_idle(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut VulkanTexture,
) -> anyhow::Result<()> {
    use smithay::backend::renderer::{Bind as _, Frame as _, Renderer as _};
    use smithay::utils::Physical;
    let size = Size::<i32, Physical>::from((target.width as i32, target.height as i32));
    let mut fb = renderer.bind(target).context("binding present target")?;
    let frame = renderer
        .render(&mut fb, size, Transform::Normal)
        .context("rendering present sync frame")?;
    let sync = frame.finish().context("finishing present sync frame")?;
    // Bounded poll instead of an unbounded fence wait: a wedged queue
    // used to freeze input dispatch until it drained. Timeout is an
    // error so the caller falls back to the readback present.
    // KIT_PRESENT_SYNC_WAIT_MS=0 restores the old blocking wait.
    let budget_ms: u64 = std::env::var("KIT_PRESENT_SYNC_WAIT_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100);
    if budget_ms == 0 {
        sync.wait()
            .map_err(|_| anyhow::anyhow!("present fence wait interrupted"))?;
        return Ok(());
    }
    let deadline = std::time::Instant::now() + Duration::from_millis(budget_ms);
    while !sync.is_reached() {
        if std::time::Instant::now() >= deadline {
            return Err(anyhow::anyhow!(
                "present fence not reached within {budget_ms}ms"
            ));
        }
        std::thread::sleep(Duration::from_micros(100));
    }
    Ok(())
}

fn inner(event_loop: &mut EventLoop<'static, Kitwm>, state: &mut Kitwm) -> anyhow::Result<()> {
    use smithay::backend::session::{Event as SessionEvent, Session as _, libseat::LibSeatSession};

    let path = default_drm_path();
    let direct = std::env::var_os("KIT_DRM_DIRECT").is_some();

    // Prefer a real session. libseat asks logind (or seatd) for the device and
    // keeps DRM master and /dev/input access scoped to the active VT. Running
    // the compositor therefore no longer needs root.
    let (session, notifier, card, interface, session_active, needs_modeset) = if direct {
        let card = Card(OpenOptions::new().read(true).write(true).open(&path)?);
        card.acquire_master_lock().context("acquiring DRM master")?;
        tracing::warn!(%path, "using direct DRM device access (KIT_DRM_DIRECT)");
        (
            None,
            None,
            card,
            Interface::Direct,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
    } else {
        match LibSeatSession::new() {
            Ok((mut session, notifier)) => {
                let fd = session
                    .open(
                        Path::new(&path),
                        smithay::reexports::rustix::fs::OFlags::RDWR,
                    )
                    .context("opening the DRM device through the session")?;
                let card = Card(File::from(fd));
                let active =
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(session.is_active()));
                let modeset = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                tracing::info!(
                    %path,
                    seat = %session.seat(),
                    active = session.is_active(),
                    "opened DRM device through libseat"
                );
                (
                    Some(session.clone()),
                    Some(notifier),
                    card,
                    Interface::Session(session),
                    active,
                    modeset,
                )
            }
            Err(err) => {
                if unsafe { libc::geteuid() } != 0
                    && std::env::var_os("KIT_ALLOW_DIRECT_DRM").is_none()
                {
                    anyhow::bail!(
                        "no session manager available ({err}); run from a logind/seatd session or set KIT_ALLOW_DIRECT_DRM=1"
                    );
                }
                tracing::warn!(
                    ?err,
                    "libseat unavailable; falling back to direct DRM access"
                );
                let card = Card(OpenOptions::new().read(true).write(true).open(&path)?);
                card.acquire_master_lock().context("acquiring DRM master")?;
                (
                    None,
                    None,
                    card,
                    Interface::Direct,
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                )
            }
        }
    };
    let input_needs_suspend = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let input_needs_resume = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _session = session;
    if let Some(notifier) = notifier {
        let active = session_active.clone();
        let modeset = needs_modeset.clone();
        let suspend_flag = input_needs_suspend.clone();
        let resume_flag = input_needs_resume.clone();
        event_loop
            .handle()
            .insert_source(notifier, move |event, _, _| match event {
                SessionEvent::ActivateSession => {
                    active.store(true, std::sync::atomic::Ordering::SeqCst);
                    modeset.store(true, std::sync::atomic::Ordering::SeqCst);
                    resume_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    tracing::info!("session activated");
                }
                SessionEvent::PauseSession => {
                    active.store(false, std::sync::atomic::Ordering::SeqCst);
                    suspend_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    resume_flag.store(false, std::sync::atomic::Ordering::SeqCst);
                    tracing::info!("session paused (VT switch)");
                }
            })
            .map_err(|err| anyhow::anyhow!("inserting the libseat session source: {err:?}"))?;
    }
    if !session_active.load(std::sync::atomic::Ordering::SeqCst) {
        anyhow::bail!("the session is not active; start Kit from its own VT");
    }

    let resources = card.resource_handles().context("DRM resource handles")?;
    let mut chosen = None;
    for handle in resources.connectors() {
        let info = card
            .get_connector(*handle, true)
            .context("reading connector")?;
        if info.state() != connector::State::Connected || info.modes().is_empty() {
            continue;
        }
        let Some(encoder) = info
            .current_encoder()
            .or_else(|| info.encoders().first().copied())
        else {
            continue;
        };
        let encoder = card.get_encoder(encoder).context("reading encoder")?;
        let Some(crtc) = encoder.crtc().or_else(|| {
            resources
                .filter_crtcs(encoder.possible_crtcs())
                .first()
                .copied()
        }) else {
            continue;
        };
        chosen = Some((*handle, crtc, info.modes()[0]));
        break;
    }
    let Some((connector_handle, crtc_handle, mode)) = chosen else {
        anyhow::bail!("no connected DRM connector with a mode");
    };
    let (width, height) = mode.size();
    let (width, height) = (u32::from(width), u32::from(height));
    tracing::info!(
        ?connector_handle,
        ?crtc_handle,
        width,
        height,
        refresh = mode.vrefresh(),
        "selected DRM output"
    );

    state.drm_session = _session.clone();
    let allow_software = std::env::var_os("KIT_ALLOW_SOFTWARE_VULKAN").is_some();
    // Render device is independent of scanout: prefer the discrete
    // GPU's render node (see preferred_render_node). The presented
    // target is read back to the scanout card's dumb buffers below.
    let render_node = if allow_software {
        None
    } else {
        preferred_render_node()
    };
    let mut renderer = init_vulkan(render_node.as_ref())
        .or_else(|err| {
            tracing::warn!(?err, "preferred render node failed; falling back to Vulkan default device");
            init_vulkan(None)
        })
        .context("initializing Vulkan renderer")?;
    if let (Some(atomical), Some(node)) = (&state.atomical, render_node.as_ref()) {
        if let Ok(mut writer) = atomical.lock() {
            let (vendor, device) = drm_node_pci_ids(node).unwrap_or((0, 0));
            let dev = node.dev_id();
            let major = libc::major(dev) as u32;
            let minor = libc::minor(dev) as u32;
            writer.set_gpu(vendor, device, major, minor);
        }
    }
    renderer
        .install_completion_wakeup(&event_loop.handle())
        .context("installing the Vulkan completion wakeup")?;
    state.genie_enabled = true;
    state.fade_capture_available = true;
    state.maximize_capture_available = true;
    let _ = renderer.animation_program(
        glint::vulkan::ProgramType::Open,
        crate::scene::LAYER_MASK_FRAGMENT,
    );
    let _ = renderer.animation_program(
        glint::vulkan::ProgramType::Close,
        crate::scene::POPUP_MASK_FRAGMENT,
    );
    let _ = renderer.animation_program(
        glint::vulkan::ProgramType::Resize,
        crate::genie::SHADOW_BLUR_FRAGMENT,
    );
    let size: Size<i32, Buffer> = (width as i32, height as i32).into();
    // HDR10 output: probe a 10-bit target and 10-bit GBM scanout. Any
    // failure falls back to the ordinary 8-bit sRGB path before the
    // first present, so a panel/driver without 10-bit never sees a
    // half-configured output.
    let hdr_requested = state.settings.appearance.hdr;
    let mut target_format = Fourcc::Argb8888;
    let mut target = None;
    if hdr_requested
        && renderer.prepare_output_format(Fourcc::Xrgb2101010).is_ok()
        && let Ok(texture) =
            renderer.create_exact_frame_target(Fourcc::Xrgb2101010, size)
    {
        target = Some(texture);
        target_format = Fourcc::Xrgb2101010;
    }
    let mut target = match target {
        Some(texture) => texture,
        None => {
            renderer
                .prepare_output_format(Fourcc::Argb8888)
                .context("preparing Vulkan output format")?;
            renderer
                .create_exact_frame_target(Fourcc::Argb8888, size)
                .context("creating Vulkan frame target")?
        }
    };

    let output = make_output(
        state,
        Mode {
            size: (width as i32, height as i32).into(),
            refresh: mode.vrefresh() as i32 * 1000,
        },
    );
    let mut damage = OutputDamageTracker::from_output(&output);

    let mut buffers = Vec::new();
    let mut framebuffers = Vec::new();

    // Zero-copy GBM present (probed; falls back to readback + dumb buffers).
    // Cursor-only replay is opt-in (KIT_CURSOR_ONLY). Sampling the GBM
    // scanout target into a scratch texture fails (the imported scanout
    // image is not a valid sample source), so the copy only runs when
    // the replay path that needs it is enabled.
    let cursor_only_enabled = std::env::var_os("KIT_CURSOR_ONLY").is_some();
    let mut clean_scene: Option<VulkanTexture> = if cursor_only_enabled {
        renderer.create_exact_frame_target(target_format, size).ok()
    } else {
        None
    };
    let gbm_fourcc = |format: Fourcc| {
        if format == Fourcc::Xrgb2101010 {
            smithay::backend::allocator::Fourcc::Xrgb2101010
        } else {
            smithay::backend::allocator::Fourcc::Argb8888
        }
    };
    let mut gbm_present = try_gbm_present(
        &card,
        &mut renderer,
        width,
        height,
        gbm_fourcc(target_format),
        if target_format == Fourcc::Xrgb2101010 { 30 } else { 24 },
        32,
    );
    if target_format == Fourcc::Xrgb2101010 && gbm_present.is_none() {
        tracing::warn!("10-bit scanout unavailable; falling back to 8-bit sRGB");
        target_format = Fourcc::Argb8888;
        renderer
            .prepare_output_format(Fourcc::Argb8888)
            .context("restoring the 8-bit output format")?;
        target = renderer
            .create_exact_frame_target(Fourcc::Argb8888, size)
            .context("recreating the 8-bit frame target")?;
        clean_scene = if cursor_only_enabled {
            renderer.create_exact_frame_target(Fourcc::Argb8888, size).ok()
        } else {
            None
        };
        gbm_present = try_gbm_present(
            &card,
            &mut renderer,
            width,
            height,
            smithay::backend::allocator::Fourcc::Argb8888,
            24,
            32,
        );
    }
    // Only allocate CPU-mapped dumb scanout buffers when GBM zero-copy is
    // unavailable (saves 24 MiB at 1080p / ~99 MiB at 4K on modern GPUs).
    if gbm_present.is_none() {
        for _ in 0..3 {
            let mut dumb = card
                .create_dumb_buffer((width, height), DrmFourcc::Xrgb8888, 32)
                .context("creating dumb buffer")?;
            let fb = card
                .add_framebuffer(&mut dumb, 24, 32)
                .context("adding framebuffer")?;
            buffers.push(dumb);
            framebuffers.push(fb);
        }
    }
    state.hdr_active = target_format == Fourcc::Xrgb2101010;
    // Without connector metadata the panel stays in SDR range even
    // on the 10-bit path; the blob is created once and re-applied
    // after every modeset (initial + VT resume).
    let hdr_metadata = if state.hdr_active {
        setup_hdr_metadata(&card, connector_handle)
    } else {
        None
    };

    // The path backend does not enumerate devices on its own; add every evdev
    // node explicitly.
    let mut libinput_context = smithay::reexports::input::Libinput::new_from_path(interface);
    let flat_accel = std::env::var_os("KIT_FLAT_ACCEL").is_some();
    let add_libinput_devices =
        |ctx: &mut smithay::reexports::input::Libinput| -> Vec<(smithay::reexports::input::Device, bool)> {
            let mut devices = Vec::new();
            let mut paths: Vec<_> = std::fs::read_dir("/dev/input")
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("event"))
                })
                .collect();
            paths.sort();
            for path in paths {
                if let Some(mut device) = ctx.path_add_device(&path.to_string_lossy()) {
                    if flat_accel {
                        let _ = device.config_accel_set_profile(
                            smithay::reexports::input::AccelProfile::Flat,
                        );
                    }
                    let is_touchpad = {
                        use smithay::reexports::input::DeviceCapability;
                        (device.has_capability(DeviceCapability::Pointer)
                            && device.has_capability(DeviceCapability::Gesture))
                            || (device.has_capability(DeviceCapability::Pointer) && {
                                let name = device.name().to_lowercase();
                                name.contains("touchpad")
                                    || name.contains("trackpad")
                                    || name.contains("synaptics")
                            })
                    };
                    devices.push((device, is_touchpad));
                    tracing::info!(path = %path.display(), "libinput device added");
                }
            }
            devices
        };
    // (device, is_touchpad)
    let mut libinput_devices = add_libinput_devices(&mut libinput_context);
    let mut applied_accel: Option<(bool, f64, f64)> = None;
    let mut applied_device: Option<(bool, bool, bool, bool)> = None;
    tracing::info!(added = libinput_devices.len(), "libinput path devices ready");
    // Clone shares the context (libinput_ref): the smithay backend only
    // exposes &context, but suspend/resume need &mut to close/reopen the
    // libseat device fds across VT switches and system suspend.
    let mut libinput_handle = libinput_context.clone();
    let libinput_backend = smithay::backend::libinput::LibinputInputBackend::new(libinput_context);
    let input_active = session_active.clone();
    event_loop
        .handle()
        .insert_source(
            libinput_backend,
            move |event, _, state| {
                if !input_active.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                tracing::debug!(?event, "libinput event");
                state.process_input_event(event);
            },
        )
        .map_err(|err| anyhow::anyhow!("inserting the libinput event source: {err:?}"))?;

    let saved_crtc = card.get_crtc(crtc_handle).ok();
    let initial_fb = gbm_present
        .as_ref()
        .map(|gbm| gbm.framebuffers[0])
        .or_else(|| framebuffers.first().copied());
    card.set_crtc(
        crtc_handle,
        initial_fb,
        (0, 0),
        &[connector_handle],
        Some(mode),
    )
    .context("setting CRTC")?;
    apply_hdr_metadata(&card, connector_handle, hdr_metadata);
    tracing::info!("modeset done; entering render loop");

    // SIGTERM/SIGINT/SIGHUP from the session manager or the user should leave
    // the VT cleanly rather than hanging until SDDM is killed.
    match smithay::reexports::calloop::signals::Signals::new(&[
        smithay::reexports::calloop::signals::Signal::SIGTERM,
        smithay::reexports::calloop::signals::Signal::SIGINT,
        smithay::reexports::calloop::signals::Signal::SIGHUP,
    ]) {
        Ok(signals) => {
            event_loop
                .handle()
                .insert_source(signals, |sig, _, state| {
                    // LoopSignal::stop only affects EventLoop::run; this
                    // manual loop polls quit_requested (below), so a
                    // session-manager SIGTERM must set the flag too or
                    // the compositor would keep spinning on its VT.
                    tracing::info!(?sig, "received termination signal; quitting");
                    state.quit_requested = true;
                    state.loop_signal.stop();
                })
                .map_err(|err| anyhow::anyhow!("inserting signal source: {err:?}"))?;
        }
        Err(err) => tracing::warn!(?err, "could not install signal handlers"),
    }

    let capture_dir = std::env::var_os("KIT_CAPTURE_DIR").map(std::path::PathBuf::from);
    let capture_trigger = std::env::var_os("KIT_CAPTURE_TRIGGER").map(std::path::PathBuf::from);
    let capture_every = std::env::var("KIT_CAPTURE_EVERY")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1)
        .max(1);
    let capture_limit = std::env::var("KIT_CAPTURE_LIMIT")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(240);
    let mut capture_index = 0u64;
    let mut frame_number = 0u64;
    let mut last_idle_frame_send: Option<std::time::Instant> = None;
    let mut last_flip_at: Option<std::time::Instant> = None;
    // Sharp snapshot of the target after the below-window bands;
    // xray blur samples it (shell wallpaper stack), never a
    // compositor-side builtin wallpaper.
    let mut blur = NativeBlur::default();
    if let Some(dir) = &capture_dir {
        std::fs::create_dir_all(dir).ok();
        tracing::info!(
            dir = %dir.display(),
            every = capture_every,
            limit = capture_limit,
            "frame capture armed"
        );
    }

    let mut current = 0usize;
    let mut libinput_suspended = false;
    let mut input_resume_retry_at: Option<std::time::Instant> = None;
    let mut input_resume_attempts = 0u32;
    // A page flip has been queued and its completion event not yet
    // consumed. Consumed lazily just before the next flip (below) so
    // the vblank wait overlaps this frame's render/readback instead
    // of serialising after it, and input dispatch resumes as soon as
    // the flip is queued.
    let mut flip_pending = false;
    // Consecutive GBM present failures; zero-copy is disabled for the
    // session only after repeated failures, not on the first one.
    let mut gbm_failures = 0u32;
    // Whether the DRM driver accepted ASYNC (immediate/tearing) flips.
    let mut async_flips = true;
    // Register the dmabuf global before spawning XWayland: XWayland
    // binds the Wayland globals once at startup and only enables its
    // GPU/dmabuf (DRI3/glamor) path when linux-dmabuf is already
    // advertised. Starting it earlier missed the global and left X11
    // games on SHM/llvmpipe compositing.
    let _ = renderer.poll_shader_preparation();
    state.ensure_dmabuf_global(&mut renderer);
    state.start_xwayland(event_loop);
    loop {
        state.poll_shm_commands();
        state.flush_window_sizes(false);
        crate::keybinds_sync::poll_media_repeat(state);
        // Wake immediately on input/Wayland/IPC via epoll and keep idle wait
        // short so lock-free SHM commands from Bwliss-Shell land in < 8 ms.
        let shm_pending = state
            .control_channel
            .as_ref()
            .is_some_and(|ch| ch.has_pending());
        let dispatch_timeout = if shm_pending {
            Duration::ZERO
        } else if state.frame_needed() || crate::keybinds_sync::media_repeat_active() {
            Duration::from_millis(4)
        } else {
            Duration::from_millis(8)
        };
        event_loop
            .dispatch(Some(dispatch_timeout), state)
            .context("dispatching compositor events")?;
        // calloop 0.13 LoopSignal::stop only affects EventLoop::run;
        // the manual DRM loop must poll the quit flag itself.
        if state.quit_requested {
            tracing::info!("quit requested; exiting cleanly");
            // Hard-exit watchdog so a stalled driver/libseat/Vulkan/PAM drop
            // or blocking atexit handler during logout can never leave the VT
            // stuck under SDDM.
            let _ = atomical::spawn_named("kit-exit-guard", || {
                std::thread::sleep(Duration::from_millis(600));
                // Safety: intentional immediate process termination on logout
                // timeout; bypasses potentially blocking Vulkan/driver atexit.
                unsafe {
                    libc::_exit(0);
                }
            });
            let active_at_exit = session_active.load(std::sync::atomic::Ordering::SeqCst);
            if flip_pending && active_at_exit {
                let _ = wait_flip_timeout(&card, Duration::from_millis(40));
            }
            libinput_handle.suspend();
            libinput_devices.clear();
            state.stop_python_config();
            state.xwm = None;
            if let Some(auth) = state.xauthority.take() {
                let _ = std::fs::remove_file(auth);
            }
            state.backdrop_cache.clear();
            state.layer_blur_cache.clear();
            if active_at_exit {
                let restored = saved_crtc.as_ref().is_some_and(|crtc| {
                    card.set_crtc(
                        crtc.handle(),
                        crtc.framebuffer(),
                        crtc.position(),
                        &[connector_handle],
                        crtc.mode(),
                    )
                    .is_ok()
                });
                if !restored {
                    let _ = card.set_crtc(crtc_handle, None, (0, 0), &[], None);
                }
            }
            if let Some(gbm) = gbm_present.take() {
                for fb in gbm.framebuffers {
                    let _ = card.destroy_framebuffer(fb);
                }
            }
            for fb in framebuffers {
                let _ = card.destroy_framebuffer(fb);
            }
            if let Some(sock) = state.ipc_path() {
                let _ = std::fs::remove_file(sock);
            }
            // Drop GPU resources before releasing the DRM master/session handle.
            drop(clean_scene);
            drop(target);
            drop(renderer);
            state.drm_session = None;
            drop(_session);
            if direct {
                let _ = card.release_master_lock();
            }
            drop(card);
            break Ok(());
        }
        let active_now = session_active.load(std::sync::atomic::Ordering::SeqCst);
        let saw_pause = input_needs_suspend.swap(false, std::sync::atomic::Ordering::SeqCst);
        let saw_activate = input_needs_resume.swap(false, std::sync::atomic::Ordering::SeqCst);
        // Handle PauseSession even if ActivateSession arrived in the exact
        // same dispatch batch (common across system suspend/resume): libseat
        // revoked every fd during the pause, so we must suspend before resume.
        if saw_pause || (!active_now && !libinput_suspended) {
            if !libinput_suspended {
                libinput_handle.suspend();
                libinput_suspended = true;
            }
            state.keys_down.clear();
            state.kb_modifiers = (false, false, false, false);
            tracing::info!("libinput suspended on session pause");
        }
        if !active_now {
            // The VT is switched away (or the machine is suspending).
            // Keep dispatching session/IPC events but do not touch the
            // card or input until logind hands them back.
            continue;
        }
        let retry_due = input_resume_retry_at.is_some_and(|at| std::time::Instant::now() >= at);
        if saw_activate || (libinput_suspended && retry_due) {
            if !libinput_suspended {
                libinput_handle.suspend();
                libinput_suspended = true;
            }
            match libinput_handle.resume() {
                Ok(()) => {
                    // Re-scan /dev/input only if a previous attempt dropped
                    // stale nodes, otherwise keep the freshly reopened set.
                    if libinput_devices.is_empty() {
                        libinput_devices = add_libinput_devices(&mut libinput_handle);
                    }
                    libinput_suspended = false;
                    input_resume_retry_at = None;
                    input_resume_attempts = 0;
                    applied_accel = None;
                    applied_device = None;
                    tracing::info!(
                        devices = libinput_devices.len(),
                        "libinput resumed after session activation"
                    );
                }
                Err(()) => {
                    input_resume_attempts = input_resume_attempts.saturating_add(1);
                    tracing::warn!(
                        attempt = input_resume_attempts,
                        "libinput resume failed after session activation; will retry"
                    );
                    // A device node may have disappeared or re-enumerated
                    // across suspend, causing libinput_resume() to fail for
                    // all remaining paths. Clear stale handles and re-add
                    // every live /dev/input/event* node.
                    for (dev, _) in libinput_devices.drain(..) {
                        libinput_handle.path_remove_device(dev);
                    }
                    let _ = libinput_handle.resume();
                    libinput_devices = add_libinput_devices(&mut libinput_handle);
                    if !libinput_devices.is_empty() {
                        libinput_suspended = false;
                        input_resume_retry_at = None;
                        input_resume_attempts = 0;
                        applied_accel = None;
                        applied_device = None;
                        tracing::info!(
                            devices = libinput_devices.len(),
                            "libinput recovered by rescanning /dev/input"
                        );
                    } else {
                        input_resume_retry_at =
                            Some(std::time::Instant::now() + Duration::from_millis(250));
                    }
                }
            }
        }
        if needs_modeset.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let fb = match &gbm_present {
                Some(gbm) => gbm.framebuffers[current],
                None => framebuffers[current],
            };
            // A failed restore must not kill the session on VT return:
            // log it and let the present path retry/skip frames.
            match card.set_crtc(
                crtc_handle,
                Some(fb),
                (0, 0),
                &[connector_handle],
                Some(mode),
            ) {
                Ok(()) => apply_hdr_metadata(&card, connector_handle, hdr_metadata),
                Err(err) => {
                    tracing::warn!(?err, "restoring the CRTC after session activation failed")
                }
            }
            // The modeset supersedes any flip queued before the VT
            // switch; its completion event may never arrive, so do
            // not wait for it before the next flip.
            flip_pending = false;
        }
        let _ = renderer.poll_shader_preparation();
        state.ensure_dmabuf_global(&mut renderer);
        state.poll_dmabuf_imports(&mut renderer);
        state.service_shm_captures(&mut renderer, &mut target);
        let scale = output.current_scale().fractional_scale();
        state.poll_config();
        state.poll_lock();
        // Output colour encoding for this frame: HDR10 (BT.2020/PQ)
        // when enabled and the renderer supports colour management,
        // ordinary sRGB otherwise. The scope stays alive through the
        // draws and restores the previous state on drop.
        let output_color = if state.hdr_active && renderer.supports_color_management() {
            Some(glint::vulkan::ColorDescription::bt2020_pq())
        } else {
            Some(glint::vulkan::ColorDescription::srgb())
        };
        let _color_scope = renderer.output_color_scope(output_color);
        let frame_start = std::time::Instant::now();
        let mut ph_layers_lo = 0u128;
        let mut ph_windows = 0u128;
        let mut ph_layers_top = 0u128;
        let mut ph_chrome = 0u128;
        let mut ph_clean = 0u128;
        let mut ph_dnd = 0u128;
        let mut ph_cursor = 0u128;
        let mut ph_captures = 0u128;
        let mut ph_exports = 0u128;
        let mut did_cursor_only = false;
        if let Some(gbm) = &gbm_present {
            let next = (current + 1) % gbm.textures.len();
            target = gbm.textures[next].clone();
        }
        if state.session_locked && !state.frame_needed() {
            // Locked and static: keep the last flipped lock frame
            // instead of re-rendering + readback every dispatch tick.
            let refresh_hz = u64::from(mode.vrefresh().max(1));
            let interval = Duration::from_millis((1000 + refresh_hz - 1) / refresh_hz);
            let callback_due = last_idle_frame_send
                .map_or(true, |sent_at| sent_at.elapsed() >= interval);
            if callback_due {
                last_idle_frame_send = Some(std::time::Instant::now());
                let covered = state.fullscreen_opaque_cover(&output);
                state.send_layer_frames_paced_covered(true, covered);
                let _ = state.display_handle.flush_clients();
            }
            continue;
        }
        if state.session_locked {
            crate::lock_screen::draw(&mut renderer, &mut target, state, scale)?;
            crate::cursor::draw_cursor(&mut renderer, &mut target, state, scale)?;
            state.confirm_lock();
        } else {
            if state.pending_maximize.is_some() {
                state.consume_pending_maximize(&mut renderer, &target, scale);
            }
            if let Some(pending) = state.pending_workspace_switch.take() {
                state.workspace_fade = None;
                state.begin_workspace_switch(pending, false);
            }
            state.tick_workspace_transition();
            {
                let accel = (
                    state.settings.input.cursor_accel_enabled,
                    state.settings.input.cursor_accel_speed,
                    state.settings.input.touchpad_accel_speed,
                );
                if applied_accel != Some(accel) {
                    applied_accel = Some(accel);
                    let profile = if accel.0 && !flat_accel {
                        smithay::reexports::input::AccelProfile::Adaptive
                    } else {
                        smithay::reexports::input::AccelProfile::Flat
                    };
                    for (device, is_touchpad) in &mut libinput_devices {
                        let _ = device.config_accel_set_profile(profile);
                        let _ = device.config_accel_set_speed(if *is_touchpad {
                            accel.2
                        } else {
                            accel.1
                        });
                    }
                }
                let device_cfg = (
                    state.settings.input.natural_scroll,
                    state.settings.input.left_handed,
                    state.settings.input.tap_to_click,
                    state.settings.input.disable_while_typing,
                );
                if applied_device != Some(device_cfg) {
                    applied_device = Some(device_cfg);
                    for (device, is_touchpad) in &mut libinput_devices {
                        let _ = device.config_scroll_set_natural_scroll_enabled(device_cfg.0);
                        let _ = device.config_left_handed_set(device_cfg.1);
                        if *is_touchpad {
                            let _ = device.config_tap_set_enabled(device_cfg.2);
                            let _ = device.config_tap_set_drag_enabled(device_cfg.2);
                            let _ = device.config_dwt_set_enabled(device_cfg.3);
                        }
                    }
                }
            }
            state.tick_move_animations();
            let _ = state.anim.tick_all(std::time::Instant::now());
            state.space.refresh();
            state.popups.cleanup();
            state.prune_dead_windows();
            if !state.frame_needed() {
                // Static desktop: keep the last flipped frame instead of
                // redrawing the whole scene every dispatch tick. Layer
                // frame callbacks are still sent (and flushed) so a
                // shell surface that requested a callback without a
                // dirtying commit wakes up and commits its next frame
                // instead of stalling until unrelated input arrives.
                // Pace these unpresented callbacks to the output refresh:
                // on the raw dispatch grid they would arrive far faster
                // than flips, and clients animate (and drop) steps the
                // display never shows.
                let refresh_hz = u64::from(mode.vrefresh().max(1));
                let interval = Duration::from_millis((1000 + refresh_hz - 1) / refresh_hz);
                let callback_due = last_idle_frame_send
                    .map_or(true, |sent_at| sent_at.elapsed() >= interval);
                if callback_due {
                    last_idle_frame_send = Some(std::time::Instant::now());
                    let covered = state.fullscreen_opaque_cover(&output);
                    state.send_layer_frames_paced_covered(true, covered);
                    let _ = state.display_handle.flush_clients();
                }
                continue;
            }

            // Cursor-only present: pure pointer motion replays the
            // cached cursor-free scene instead of a full render.
            let (_open_animating, animating) = {
                let open_ms = state.settings.effects.open_ms;
                let mut open_animating = false;
                let mut any_animating = false;
                for client in state.views.iter().flat_map(|view| view.clients.iter()) {
                    if open_ms > 0
                        && !open_animating
                        && !client.noanimation
                        && !client.game_mode_active()
                        && (client.first_presented_at.is_none()
                            || client
                                .first_presented_at
                                .or(client.opened_at)
                                .is_some_and(|t| t.elapsed().as_millis() < u128::from(open_ms)))
                    {
                        open_animating = true;
                    }
                    if client.maximize_anim.is_some()
                        || client.closing_since.is_some()
                        || client.fs_bar.is_some()
                        || client.titlebar.hover_animating()
                        || crate::state::dim_progress(
                            client,
                            &state.settings,
                            std::time::Instant::now(),
                        ) != client.dim_to
                    {
                        any_animating = true;
                    }
                    if open_animating && any_animating {
                        break;
                    }
                }
                let animating = open_animating
                    || any_animating
                    || state.workspace_transition.is_some()
                    || state.overview.is_some()
                    || state.switcher.is_some()
                    || state.genie.as_ref().is_some_and(|genie| genie.is_active());
                (open_animating, animating)
            };
            // One opaque fullscreen client covers the whole output and has
            // finished opening/fading: everything beneath the fullscreen
            // pass is invisible. Skipping those bands, normal windows and
            // all backdrop glass work keeps the compositor off the GPU the
            // game is trying to render with.
            let fullscreen_cover = state.fullscreen_opaque_cover(&output);
            did_cursor_only = cursor_only_enabled
                && !fullscreen_cover
                && state.motion_pure_cursor
                && clean_scene.is_some()
                && state.dnd_icon.is_none()
                && !animating
                && state.pending_maximize.is_none()
                && state.pending_workspace_switch.is_none()
                && state.pending_captures.is_empty()
                && state.pending_wlr_captures.is_empty()
                && state.pending_exports.is_empty()
                && state.pending_window_exports.is_empty();
            if did_cursor_only {
                let clean = clean_scene.as_ref().unwrap().clone();
                copy_full_texture(&mut renderer, &mut target, &clean)?;
                crate::cursor::draw_cursor(&mut renderer, &mut target, state, scale)?;
                state.fulfill_captures(&mut renderer, &mut target);
                state.fulfill_exports(&mut renderer, &mut target);
                state.fulfill_window_exports(&mut renderer, &mut target);
            }
            let mut phase_tp = std::time::Instant::now();
            if !did_cursor_only {
            let blur_xray = state.settings.effects.blur_xray;
            let layer_blur = state.settings.effects.blur_layers;
            let layer_xray = state.settings.effects.blur_layer_xray;
            let elements: Vec<
                crate::scene::KitRenderElements<
                    '_,
                    glint::vulkan::NativeRenderer,
                    <Window as smithay::backend::renderer::element::AsRenderElements<
                        glint::vulkan::NativeRenderer,
                    >>::RenderElement,
                >,
            > = Vec::new();
            // The damage pass only paints the clear colour: layer
            // surfaces own the desktop background (no compositor
            // wallpaper). Windows, decorations and titlebars are
            // drawn by the manual passes below, which can set
            // per-window rounded-corner radii. Xray blur sources a
            // snapshot of this target taken after the bands below
            // its consumer (see refresh_xray_blur below).
            {
                let mut framebuffer = renderer
                    .bind(&mut target)
                    .context("binding Vulkan target")?;
                // Full clear every present: the write target rotates
                // across the GBM buffer set, so any retained-pixel
                // scheme shows content from N-2 presents ago wherever
                // the damage accounting missed anything (ghost trails
                // while typing, interleaved stale frames under quick
                // committers). Every present is a complete composite;
                // nothing is retained, so stale pixels cannot survive
                // by construction. Idle frames are skipped by the
                // frame_needed gate instead.
                let deadline = std::time::Instant::now() + Duration::from_millis(500);
                let result = loop {
                    match damage.render_output(
                        &mut renderer,
                        &mut framebuffer,
                        0,
                        &elements,
                        [0.055, 0.055, 0.065, 1.0],
                    ) {
                        Ok(result) => break result,
                        Err(err)
                            if std::time::Instant::now() < deadline
                                && (format!("{err:?}").contains("pending")
                                    || format!("{err:?}").contains("Busy")) =>
                        {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(err) => {
                            return Err(anyhow::anyhow!("output render failed: {err:?}"))
                        }
                    }
                };
                let _ = result;
            }
            let mut xray_wall: Option<(
                glint::vulkan::VulkanTexture,
                glint::vulkan::VulkanTexture,
            )> = None;
            if !fullscreen_cover {
                crate::scene::draw_layers(
                    &mut renderer,
                    &mut target,
                    state,
                    &output,
                    smithay::wayland::shell::wlr_layer::Layer::Background,
                    None,
                    &mut blur,
                )?;
                if blur_xray || (layer_blur && layer_xray) {
                    xray_wall = crate::scene::refresh_xray_blur(
                        &mut renderer,
                        &mut target,
                        state,
                        &mut blur,
                        crate::scene::XrayCut::BackgroundOnly,
                    );
                }
                crate::scene::draw_layers(
                    &mut renderer,
                    &mut target,
                    state,
                    &output,
                    smithay::wayland::shell::wlr_layer::Layer::Bottom,
                    xray_wall.as_ref(),
                    &mut blur,
                )?;
            }
            ph_layers_lo = phase_tp.elapsed().as_millis();
            phase_tp = std::time::Instant::now();
            let present_now = std::time::Instant::now();
            if !fullscreen_cover {
                crate::scene::set_window_draw_filter(crate::scene::WindowDrawPass::Normal);
                if state.settings.effects.blur_enabled {
                    crate::scene::draw_windows_local_blur(
                        &mut renderer,
                        &mut target,
                        state,
                        xray_wall.as_ref(),
                        &mut blur,
                        scale,
                        present_now,
                    )?;
                } else {
                    crate::scene::draw_windows(&mut renderer, &mut target, state, scale, present_now)?;
                }
                crate::scene::set_window_draw_filter(crate::scene::WindowDrawPass::All);
            }
            ph_windows = phase_tp.elapsed().as_millis();
            phase_tp = std::time::Instant::now();
            // Top-layer shell chrome (bar/dock) sits above normal
            // windows, but real fullscreen windows cover it; Overlay
            // layers (OSD/notifications/launcher panels) stay above
            // fullscreen windows.
            if !fullscreen_cover {
                crate::scene::draw_layers(
                    &mut renderer,
                    &mut target,
                    state,
                    &output,
                    smithay::wayland::shell::wlr_layer::Layer::Top,
                    xray_wall.as_ref(),
                    &mut blur,
                )?;
            }
            if !fullscreen_cover && state.settings.effects.blur_enabled {
                crate::scene::draw_fullscreen_windows_blur(
                    &mut renderer,
                    &mut target,
                    state,
                    xray_wall.as_ref(),
                    &mut blur,
                    scale,
                    present_now,
                )?;
            } else {
                crate::scene::draw_fullscreen_windows(
                    &mut renderer,
                    &mut target,
                    state,
                    scale,
                    present_now,
                )?;
            }
            // Input-method popups belong to their window's stack
            // position (above the window plane, below Overlay layers).
            crate::scene::draw_im_popups(&mut renderer, &mut target, state, scale)?;
            // Genie flights and closing ghosts are windows: draw
            // them in the window plane (below Overlay), not above
            // every layer.
            crate::genie::draw(&mut renderer, &mut target, state, scale, &mut blur)?;
            crate::scene::draw_closing(
                &mut renderer,
                &mut target,
                state,
                scale,
                &mut blur,
                clean_scene.as_ref(),
            )?;
            crate::scene::draw_layers(
                &mut renderer,
                &mut target,
                state,
                &output,
                smithay::wayland::shell::wlr_layer::Layer::Overlay,
                xray_wall.as_ref(),
                &mut blur,
            )?;
            ph_layers_top = phase_tp.elapsed().as_millis();
            phase_tp = std::time::Instant::now();
            if !fullscreen_cover && state.settings.effects.blur_enabled {
                crate::scene::draw_overlay_windows_blur(
                    &mut renderer,
                    &mut target,
                    state,
                    xray_wall.as_ref(),
                    &mut blur,
                    scale,
                    present_now,
                )?;
            } else {
                crate::scene::draw_overlay_windows(&mut renderer, &mut target, state, scale, present_now)?;
            }
            crate::scene::draw_maximize(&mut renderer, &mut target, state, scale, present_now)?;
            crate::scene::draw_chrome(&mut renderer, &mut target, state, scale)?;
            crate::scene::draw_overview(&mut renderer, &mut target, state, scale)?;
            crate::scene::draw_switcher(&mut renderer, &mut target, state, scale)?;
            crate::workspace::draw_fade(&mut renderer, &mut target, state, scale)?;
            ph_chrome = phase_tp.elapsed().as_millis();
            if let Some(clean) = &mut clean_scene {
                let copy_tp = std::time::Instant::now();
                if let Err(err) = copy_full_texture(&mut renderer, clean, &target) {
                    tracing::warn!(?err, "clean scene copy failed");
                }
                ph_clean = copy_tp.elapsed().as_millis();
            }
            } // !did_cursor_only
            if !did_cursor_only {
            phase_tp = std::time::Instant::now();
            crate::scene::draw_dnd_icon(&mut renderer, &mut target, state, scale)?;
            ph_dnd = phase_tp.elapsed().as_millis();
            phase_tp = std::time::Instant::now();
            crate::cursor::draw_cursor(&mut renderer, &mut target, state, scale)?;
            ph_cursor = phase_tp.elapsed().as_millis();
            phase_tp = std::time::Instant::now();
            state.fulfill_captures(&mut renderer, &mut target);
            ph_captures = phase_tp.elapsed().as_millis();
            phase_tp = std::time::Instant::now();
            state.fulfill_exports(&mut renderer, &mut target);
            state.fulfill_window_exports(&mut renderer, &mut target);
            ph_exports = phase_tp.elapsed().as_millis();
            }
        }
        let region = Rectangle::<i32, Buffer>::from_size(size);
        let buf_count = gbm_present
            .as_ref()
            .map_or_else(|| framebuffers.len(), |gbm| gbm.framebuffers.len())
            .max(1);
        let next = (current + 1) % buf_count;
        let flip_wait_start = std::time::Instant::now();
        let mut gbm_failed = false;
        let mut presented_via_gbm = false;
        if let Some(gbm) = &gbm_present {
            // KIT_GBM_WAIT_IDLE=0 is a probing escape hatch only: flip
            // without draining the GPU queue. Risk: the kernel can scan
            // out a half-written buffer. Never enable blind.
            let wait_idle =
                std::env::var_os("KIT_GBM_WAIT_IDLE").is_none_or(|value| value != "0");
            match if wait_idle {
                wait_target_idle(&mut renderer, &mut target)
            } else {
                Ok(())
            } {
                Ok(()) => {
                    let mut immediate = async_flips && immediate_fullscreen_active(state);
                    if flip_pending {
                        match wait_flip(&card) {
                            Ok(true) => {}
                            Ok(false) if immediate => {
                                // Driver accepted ASYNC but isn't delivering
                                // completion events; fall back to vsync flips.
                                async_flips = false;
                                immediate = false;
                                tracing::warn!(
                                    "async page flip sent no completion event; using vsynced presentation"
                                );
                            }
                            Ok(false) => {}
                            Err(err) => tracing::warn!(?err, "waiting for previous GBM page flip"),
                        }
                    }
                    let mut flags = if immediate {
                        PageFlipFlags::EVENT | PageFlipFlags::ASYNC
                    } else {
                        PageFlipFlags::EVENT
                    };
                    let mut flip_result = card.page_flip(
                        crtc_handle,
                        gbm.framebuffers[next],
                        flags,
                        None,
                    );
                    if let Err(err) = &flip_result
                        && immediate
                        && matches!(
                            err.raw_os_error(),
                            Some(libc::EINVAL | libc::ENOTSUP | libc::ENOSYS)
                        )
                    {
                        async_flips = false;
                        flags = PageFlipFlags::EVENT;
                        tracing::warn!(?err, "async page flip unsupported; using vsynced presentation");
                        flip_result = card.page_flip(
                            crtc_handle,
                            gbm.framebuffers[next],
                            flags,
                            None,
                        );
                    }
                    if let Err(err) = &flip_result
                        && err.raw_os_error() == Some(libc::EBUSY)
                    {
                        let _ = wait_flip(&card);
                        flip_result = card.page_flip(
                            crtc_handle,
                            gbm.framebuffers[next],
                            flags,
                            None,
                        );
                    }
                    match flip_result {
                        Ok(()) => {
                            flip_pending = true;
                            current = next;
                            gbm_failures = 0;
                            presented_via_gbm = true;
                        }
                        Err(err) => {
                            tracing::warn!(?err, "GBM page flip failed; falling back to readback present");
                            gbm_failed = true;
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(?err, "GBM present sync failed; falling back to readback present");
                    gbm_failed = true;
                }
            }
        }
        if gbm_failed {
            // Fall back for this frame. The scene for this frame
            // lives in the GBM texture still bound to `target`, so
            // the readback path below presents it correctly. Only a
            // run of consecutive failures disables GBM for the
            // session: one fence interrupt or EBUSY is transient.
            gbm_failures += 1;
            if gbm_failures >= 5 {
                tracing::warn!("GBM zero-copy disabled for this session");
                gbm_present = None;
            }
        }
        if !presented_via_gbm {
        if buffers.is_empty() {
            for _ in 0..3 {
                let mut dumb = card
                    .create_dumb_buffer((width, height), DrmFourcc::Xrgb8888, 32)
                    .context("creating lazy dumb buffer")?;
                let fb = card
                    .add_framebuffer(&mut dumb, 24, 32)
                    .context("adding lazy framebuffer")?;
                buffers.push(dumb);
                framebuffers.push(fb);
            }
        }
        let pitch = buffers[next].pitch() as usize;
        {
            // Blit straight from the readback mapping: the previous
            // `.to_vec()` here copied the whole frame (8 MiB at
            // 1080p, 33 MiB at 4K) into a fresh allocation on every
            // presented frame before the dumb-buffer copy.
            let mapping = renderer
                .copy_texture(&target, region, Fourcc::Argb8888)
                .context("reading back the Vulkan target")?;
            let pixels = renderer
                .map_texture(&mapping)
                .context("mapping Vulkan readback")?;
            if let Some(dir) = &capture_dir {
                let active = capture_trigger
                    .as_ref()
                    .is_none_or(|trigger| trigger.exists());
                if active && capture_index < capture_limit && frame_number % capture_every == 0 {
                    if let Err(err) = write_ppm(dir, capture_index, pixels, width, height) {
                        tracing::warn!(?err, "frame capture failed");
                    }
                    capture_index += 1;
                }
                frame_number += 1;
            }
            let mut dumb = card
                .map_dumb_buffer(&mut buffers[next])
                .context("mapping dumb buffer")?;
            blit(pixels, dumb.as_mut(), pitch, width, height);
        }
        // Deferred flip wait: consume the previous flip's completion
        // only now, after this frame's render/readback/blit work has
        // overlapped it. Input dispatch resumes immediately after the
        // flip is queued instead of after the vblank it lands on.
        // A failed flip must never kill the session: log it, skip
        // this frame's present, and let the next frame retry.
        let flip_outcome = (|| -> anyhow::Result<()> {
            let mut immediate = async_flips && immediate_fullscreen_active(state);
            if flip_pending {
                let got = wait_flip(&card).context("waiting for previous page flip")?;
                if !got && immediate {
                    async_flips = false;
                    immediate = false;
                    tracing::warn!(
                        "async page flip sent no completion event; using vsynced presentation"
                    );
                }
            }
            let mut flags = if immediate {
                PageFlipFlags::EVENT | PageFlipFlags::ASYNC
            } else {
                PageFlipFlags::EVENT
            };
            let mut flip_result = card.page_flip(
                crtc_handle,
                framebuffers[next],
                flags,
                None,
            );
            if let Err(err) = &flip_result
                && immediate
                && matches!(
                    err.raw_os_error(),
                    Some(libc::EINVAL | libc::ENOTSUP | libc::ENOSYS)
                )
            {
                async_flips = false;
                flags = PageFlipFlags::EVENT;
                tracing::warn!(?err, "async page flip unsupported; using vsynced presentation");
                flip_result = card.page_flip(
                    crtc_handle,
                    framebuffers[next],
                    flags,
                    None,
                );
            }
            if let Err(err) = &flip_result {
                if err.raw_os_error() == Some(libc::EBUSY) {
                    // A flip is still in flight (e.g. its event was lost
                    // to the wait timeout above): wait for it and retry
                    // once instead of killing the session.
                    let _ = wait_flip(&card).context("waiting for previous page flip")?;
                    flip_result = card.page_flip(
                        crtc_handle,
                        framebuffers[next],
                        flags,
                        None,
                    );
                }
            }
            flip_result.context("queueing page flip")?;
            Ok(())
        })();
        match flip_outcome {
            Ok(()) => {
                flip_pending = true;
                current = next;
            }
            Err(err) => {
                tracing::warn!(?err, "readback page flip failed; skipping this frame");
            }
        }
        } // !presented_via_gbm
        if frame_start.elapsed() > Duration::from_millis(50) {
            tracing::warn!(
                total = ?frame_start.elapsed(),
                flip_wait = ?flip_wait_start.elapsed(),
                layers_lo = ph_layers_lo,
                windows = ph_windows,
                layers_top = ph_layers_top,
                chrome_ghosts = ph_chrome,
                clean_copy = ph_clean,
                dnd = ph_dnd,
                cursor = ph_cursor,
                captures = ph_captures,
                exports = ph_exports,
                cursor_only = did_cursor_only,
                "slow frame (drm)"
            );
        }
        // Stall isolation: after a badly overrunning frame, draw chrome
        // and layers without guest client content for a short window so
        // a wedged client buffer cannot keep the compositor frozen.
        if frame_start.elapsed() > Duration::from_millis(150) {
            state.guest_content_skip_until =
                Some(std::time::Instant::now() + Duration::from_millis(400));
            tracing::warn!(skip_ms = 400u64, "guest content skipped after stalled frame");
        } else if state
            .guest_content_skip_until
            .is_some_and(|until| until <= std::time::Instant::now())
        {
            state.guest_content_skip_until = None;
        }
        if Kitwm::zdebug() {
            let delta_ms = last_flip_at.map(|t| t.elapsed().as_millis());
            tracing::debug!(delta_ms = ?delta_ms, "flip pace");
        }
        last_flip_at = Some(std::time::Instant::now());
        state.last_present_at = last_flip_at.unwrap();

        // exactly one callback batch per queued flip, one timestamp
        // (sent at queue time now that the wait is deferred; the flip
        // lands on the next vblank, before the client-driven next
        // frame can be rendered and presented)
        let callback_time = state.start_time.elapsed();
        let covered_after = state.fullscreen_opaque_cover(&output);
        for window in state.space.elements() {
            if covered_after && !state.window_visible_under_fullscreen_cover(window) {
                continue;
            }
            window.send_frame(
                &output,
                callback_time,
                Some(Duration::ZERO),
                |_, _| Some(output.clone()),
            );
        }
        state.send_layer_frames_paced_covered(true, covered_after);
        state.present_feedback(&output);
        state.needs_redraw = false;
        let _ = state.display_handle.flush_clients();
    }
}

#[cfg(test)]
mod tests {
    use super::connected_card_path;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(n, s)| (n.to_string(), s.to_string()))
            .collect()
    }

    #[test]
    fn picks_the_connected_card() {
        // Hybrid laptop: dGPU card0 idle, panel on iGPU card1.
        let entries = pairs(&[
            ("card0-DP-1", "disconnected"),
            ("card0-HDMI-A-1", "disconnected"),
            ("card1-eDP-1", "connected"),
        ]);
        assert_eq!(
            connected_card_path(entries.iter()).as_deref(),
            Some("/dev/dri/card1")
        );
    }

    #[test]
    fn lowest_connected_card_wins() {
        let entries = pairs(&[
            ("card2-HDMI-A-1", "connected"),
            ("card1-eDP-1", "connected"),
        ]);
        assert_eq!(
            connected_card_path(entries.iter()).as_deref(),
            Some("/dev/dri/card1")
        );
    }

    #[test]
    fn none_connected() {
        let entries = pairs(&[("card0-DP-1", "disconnected")]);
        assert_eq!(connected_card_path(entries.iter()), None);
    }
}
