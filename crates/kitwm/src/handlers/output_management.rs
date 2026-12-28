//! `wlr-output-management-unstable-v1`: lists the monitor's modes and switches between them.
//!
//! Requests are only validated here. The DRM backend takes them with
//! [`OutputManagementState::take_pending`] and answers through
//! [`OutputManagementState::finish`] once the modeset has succeeded or failed.

use std::sync::{Arc, Mutex};

use smithay::{
    output::Mode,
    reexports::wayland_server::{
        Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
        backend::{ClientId, GlobalId},
        protocol::wl_output::Transform,
    },
    wayland::{Dispatch2, GlobalDispatch2},
};
use wayland_protocols_wlr::output_management::v1::server::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, AdaptiveSyncState, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};

const VERSION: u32 = 4;
/// One step of the 24.8 fixed point format scales are sent in.
const SCALE_STEP: f64 = 1.0 / 256.0;

pub trait OutputManagementHandler {
    fn output_management_state(&mut self) -> &mut OutputManagementState;
}

#[derive(Clone, Debug)]
pub struct HeadInfo {
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    /// Millimetres, when the monitor reports it.
    pub physical_size: Option<(i32, i32)>,
    pub modes: Vec<HeadMode>,
    /// Index into `modes`.
    pub current: usize,
    pub scale: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct HeadMode {
    pub mode: Mode,
    pub preferred: bool,
}

#[derive(Debug)]
struct ManagerRes {
    manager: ZwlrOutputManagerV1,
    head: Option<(ZwlrOutputHeadV1, Vec<ZwlrOutputModeV1>)>,
}

/// A validated mode switch waiting for the backend.
#[derive(Debug)]
pub struct PendingConfiguration {
    config: ZwlrOutputConfigurationV1,
    serial: u32,
    /// Index into the mode list given in [`HeadInfo::modes`].
    pub mode: usize,
}

#[derive(Debug, Default)]
pub struct OutputManagementState {
    global: Option<GlobalId>,
    serial: u32,
    head: Option<HeadInfo>,
    managers: Vec<ManagerRes>,
    queue: Vec<PendingConfiguration>,
}

impl OutputManagementState {
    /// Starts offering the protocol for this monitor. Nested sessions have no
    /// modes to choose from, so they never call this.
    pub fn advertise<D>(&mut self, display: &DisplayHandle, head: HeadInfo)
    where
        D: GlobalDispatch<ZwlrOutputManagerV1, OutputManagementGlobalData> + 'static,
    {
        debug_assert!(self.global.is_none());
        debug_assert!(head.current < head.modes.len());
        self.head = Some(head);
        self.serial = 1;
        self.global = Some(
            display.create_global::<D, ZwlrOutputManagerV1, _>(VERSION, OutputManagementGlobalData),
        );
    }

    pub fn set_scale(&mut self, scale: f64) {
        let Some(head) = self.head.as_mut() else {
            return;
        };
        if head.scale.to_bits() == scale.to_bits() {
            return;
        }
        head.scale = scale;
        for (head, _) in self.live_heads() {
            head.scale(scale);
        }
        self.send_done();
    }

    /// The next switch to perform. Outdated and abandoned requests are dropped here.
    pub fn take_pending(&mut self) -> Option<PendingConfiguration> {
        while !self.queue.is_empty() {
            let pending = self.queue.remove(0);
            if !pending.config.is_alive() {
                continue;
            }
            if pending.serial != self.serial {
                pending.config.cancelled();
                continue;
            }
            return Some(pending);
        }
        None
    }

    /// Answers a request, and announces the new mode if it was applied.
    pub fn finish(&mut self, pending: PendingConfiguration, applied: bool) {
        if pending.config.is_alive() {
            if applied {
                pending.config.succeeded();
            } else {
                pending.config.failed();
            }
        }
        let Some(head) = self.head.as_mut().filter(|_| applied) else {
            return;
        };
        head.current = pending.mode;
        for (head, modes) in self.live_heads() {
            if let Some(mode) = modes.get(pending.mode).filter(|mode| mode.is_alive()) {
                head.current_mode(mode);
            }
        }
        self.send_done();
    }

    fn live_heads(&self) -> impl Iterator<Item = &(ZwlrOutputHeadV1, Vec<ZwlrOutputModeV1>)> {
        self.managers
            .iter()
            .filter(|entry| entry.manager.is_alive())
            .filter_map(|entry| entry.head.as_ref())
            .filter(|(head, _)| head.is_alive())
    }

    fn send_done(&mut self) {
        self.serial = self.serial.wrapping_add(1);
        for entry in self.managers.iter().filter(|entry| entry.manager.is_alive()) {
            entry.manager.done(self.serial);
        }
    }

    fn add_manager<D>(&mut self, manager: ZwlrOutputManagerV1, client: &Client, dh: &DisplayHandle)
    where
        D: Dispatch<ZwlrOutputHeadV1, HeadData> + Dispatch<ZwlrOutputModeV1, ModeData> + 'static,
    {
        let head = self
            .head
            .as_ref()
            .and_then(|info| announce_head::<D>(info, &manager, client, dh));
        manager.done(self.serial);
        self.managers.push(ManagerRes { manager, head });
    }
}

fn announce_head<D>(
    info: &HeadInfo,
    manager: &ZwlrOutputManagerV1,
    client: &Client,
    dh: &DisplayHandle,
) -> Option<(ZwlrOutputHeadV1, Vec<ZwlrOutputModeV1>)>
where
    D: Dispatch<ZwlrOutputHeadV1, HeadData> + Dispatch<ZwlrOutputModeV1, ModeData> + 'static,
{
    let version = manager.version();
    let head = client
        .create_resource::<ZwlrOutputHeadV1, _, D>(dh, version, HeadData)
        .ok()?;
    manager.head(&head);
    head.name(info.name.clone());
    head.description(info.description.clone());
    if let Some((width, height)) = info.physical_size {
        head.physical_size(width, height);
    }
    if version >= zwlr_output_head_v1::EVT_MAKE_SINCE {
        head.make(info.make.clone());
        head.model(info.model.clone());
    }
    let mode_version = version.min(ZwlrOutputModeV1::interface().version);
    let mut modes = Vec::with_capacity(info.modes.len());
    for (index, entry) in info.modes.iter().enumerate() {
        let mode = client
            .create_resource::<ZwlrOutputModeV1, _, D>(dh, mode_version, ModeData { index })
            .ok()?;
        head.mode(&mode);
        mode.size(entry.mode.size.w, entry.mode.size.h);
        mode.refresh(entry.mode.refresh);
        if entry.preferred {
            mode.preferred();
        }
        modes.push(mode);
    }
    head.enabled(1);
    if let Some(mode) = modes.get(info.current) {
        head.current_mode(mode);
    }
    head.position(0, 0);
    head.transform(Transform::Normal);
    head.scale(info.scale);
    if version >= zwlr_output_head_v1::EVT_ADAPTIVE_SYNC_SINCE {
        head.adaptive_sync(AdaptiveSyncState::Disabled);
    }
    Some((head, modes))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModeRequest {
    Listed(usize),
    Custom { width: i32, height: i32, refresh: i32 },
}

/// What a client asked of the head. `None` leaves that property as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct HeadRequest {
    disable: bool,
    mode: Option<ModeRequest>,
    position: Option<(i32, i32)>,
    transform: Option<Transform>,
    scale: Option<f64>,
    adaptive_sync: Option<bool>,
}

impl HeadRequest {
    /// The mode to use, or `None` if the request needs something Kit can't do.
    ///
    /// Tools such as `wlr-randr` repeat every current property, so those are
    /// accepted as long as they don't change anything.
    fn resolve(&self, head: &HeadInfo) -> Option<usize> {
        if self.disable
            || self.position.is_some_and(|position| position != (0, 0))
            || self.transform.is_some_and(|transform| transform != Transform::Normal)
            || self.scale.is_some_and(|scale| (scale - head.scale).abs() > SCALE_STEP)
            || self.adaptive_sync == Some(true)
        {
            return None;
        }
        let current = head.modes.get(head.current)?.mode;
        let index = match self.mode {
            None => head.current,
            Some(ModeRequest::Listed(index)) => index,
            Some(ModeRequest::Custom { width, height, refresh }) => {
                if refresh == 0 && current.size == (width, height).into() {
                    head.current
                } else {
                    head.modes.iter().position(|entry| {
                        entry.mode.size == (width, height).into() && entry.mode.refresh == refresh
                    })?
                }
            }
        };
        // Buffers keep their size, so only the refresh rate can change.
        (head.modes.get(index)?.mode.size == current.size).then_some(index)
    }
}

#[derive(Debug, Default)]
struct ConfigState {
    used: bool,
    head: Option<HeadRequest>,
}

#[derive(Debug)]
pub struct OutputManagementGlobalData;

#[derive(Debug)]
pub struct ManagerData;

#[derive(Debug)]
pub struct HeadData;

#[derive(Debug)]
pub struct ModeData {
    index: usize,
}

#[derive(Debug)]
pub struct ConfigData {
    serial: u32,
    state: Arc<Mutex<ConfigState>>,
}

#[derive(Debug)]
pub struct ConfigHeadData {
    state: Arc<Mutex<ConfigState>>,
}

impl<D> GlobalDispatch2<ZwlrOutputManagerV1, D> for OutputManagementGlobalData
where
    D: OutputManagementHandler
        + Dispatch<ZwlrOutputManagerV1, ManagerData>
        + Dispatch<ZwlrOutputHeadV1, HeadData>
        + Dispatch<ZwlrOutputModeV1, ModeData>
        + 'static,
{
    fn bind(
        &self,
        state: &mut D,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        let manager = data_init.init(resource, ManagerData);
        state
            .output_management_state()
            .add_manager::<D>(manager, client, dh);
    }
}

impl<D> Dispatch2<ZwlrOutputManagerV1, D> for ManagerData
where
    D: OutputManagementHandler + Dispatch<ZwlrOutputConfigurationV1, ConfigData> + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        manager: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                data_init.init(
                    id,
                    ConfigData {
                        serial,
                        state: Arc::default(),
                    },
                );
            }
            zwlr_output_manager_v1::Request::Stop => {
                state
                    .output_management_state()
                    .managers
                    .retain(|entry| &entry.manager != manager);
                manager.finished();
            }
            _ => {}
        }
    }

    // No events from here: the client may be disconnecting.
    fn destroyed(&self, state: &mut D, _client: ClientId, manager: &ZwlrOutputManagerV1) {
        state
            .output_management_state()
            .managers
            .retain(|entry| &entry.manager != manager);
    }
}

impl<D> Dispatch2<ZwlrOutputHeadV1, D> for HeadData {
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _head: &ZwlrOutputHeadV1,
        _request: zwlr_output_head_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
    }
}

impl<D> Dispatch2<ZwlrOutputModeV1, D> for ModeData {
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _mode: &ZwlrOutputModeV1,
        _request: zwlr_output_mode_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
    }
}

impl<D> Dispatch2<ZwlrOutputConfigurationV1, D> for ConfigData
where
    D: OutputManagementHandler
        + Dispatch<ZwlrOutputConfigurationHeadV1, ConfigHeadData>
        + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        config: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        use zwlr_output_configuration_v1::{Error, Request};

        let mut own = self.state.lock().unwrap();
        let used = own.used;
        let reject_used =
            || config.post_error(Error::AlreadyUsed, "the configuration was already used");
        match request {
            Request::EnableHead { id, head: _ } => {
                data_init.init(
                    id,
                    ConfigHeadData {
                        state: self.state.clone(),
                    },
                );
                if used {
                    reject_used();
                } else if own.head.replace(HeadRequest::default()).is_some() {
                    config.post_error(Error::AlreadyConfiguredHead, "head configured twice");
                }
            }
            Request::DisableHead { head: _ } => {
                let request = HeadRequest {
                    disable: true,
                    ..HeadRequest::default()
                };
                if used {
                    reject_used();
                } else if own.head.replace(request).is_some() {
                    config.post_error(Error::AlreadyConfiguredHead, "head configured twice");
                }
            }
            Request::Apply | Request::Test => {
                if used {
                    reject_used();
                    return;
                }
                own.used = true;
                let outputs = state.output_management_state();
                if self.serial != outputs.serial {
                    config.cancelled();
                    return;
                }
                let Some(head) = outputs.head.as_ref() else {
                    config.succeeded();
                    return;
                };
                let Some(wanted) = own.head else {
                    config.post_error(Error::UnconfiguredHead, "a head was left out");
                    return;
                };
                match wanted.resolve(head) {
                    None => config.failed(),
                    Some(mode) if mode == head.current || matches!(request, Request::Test) => {
                        config.succeeded();
                    }
                    Some(mode) => outputs.queue.push(PendingConfiguration {
                        config: config.clone(),
                        serial: self.serial,
                        mode,
                    }),
                }
            }
            _ => {}
        }
    }
}

impl<D> Dispatch2<ZwlrOutputConfigurationHeadV1, D> for ConfigHeadData {
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        use zwlr_output_configuration_head_v1::{Error, Request};

        let mut own = self.state.lock().unwrap();
        if own.used {
            return;
        }
        let Some(head) = own.head.as_mut() else {
            return;
        };
        let already_set = match request {
            Request::SetMode { mode } => {
                let Some(data) = mode.data::<ModeData>() else {
                    resource.post_error(Error::InvalidMode, "unknown mode");
                    return;
                };
                head.mode.replace(ModeRequest::Listed(data.index)).is_some()
            }
            Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                if width <= 0 || height <= 0 || refresh < 0 {
                    resource.post_error(Error::InvalidCustomMode, "invalid custom mode");
                    return;
                }
                let mode = ModeRequest::Custom {
                    width,
                    height,
                    refresh,
                };
                head.mode.replace(mode).is_some()
            }
            Request::SetPosition { x, y } => head.position.replace((x, y)).is_some(),
            Request::SetTransform { transform } => {
                let WEnum::Value(transform) = transform else {
                    resource.post_error(Error::InvalidTransform, "invalid transform");
                    return;
                };
                head.transform.replace(transform).is_some()
            }
            Request::SetScale { scale } => {
                if scale <= 0.0 {
                    resource.post_error(Error::InvalidScale, "scale must be positive");
                    return;
                }
                head.scale.replace(scale).is_some()
            }
            Request::SetAdaptiveSync { state } => {
                let WEnum::Value(state) = state else {
                    resource.post_error(Error::InvalidAdaptiveSyncState, "invalid state");
                    return;
                };
                head.adaptive_sync
                    .replace(state == AdaptiveSyncState::Enabled)
                    .is_some()
            }
            _ => false,
        };
        if already_set {
            resource.post_error(Error::AlreadySet, "property set twice");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use smithay::reexports::wayland_server::{Display, backend::ClientData};
    use wayland_client::{
        Connection, EventQueue, Proxy, QueueHandle, event_created_child,
        protocol::{wl_output, wl_registry},
    };
    use wayland_protocols_wlr::output_management::v1::client::{
        zwlr_output_configuration_head_v1 as c_config_head,
        zwlr_output_configuration_v1 as c_config, zwlr_output_head_v1 as c_head,
        zwlr_output_manager_v1 as c_manager, zwlr_output_mode_v1 as c_mode,
    };

    use super::*;

    struct Server {
        outputs: OutputManagementState,
    }

    impl OutputManagementHandler for Server {
        fn output_management_state(&mut self) -> &mut OutputManagementState {
            &mut self.outputs
        }
    }

    smithay::delegate_dispatch2!(Server);

    struct NoData;
    impl ClientData for NoData {}

    #[derive(Default)]
    struct App {
        manager: Option<c_manager::ZwlrOutputManagerV1>,
        head: Option<c_head::ZwlrOutputHeadV1>,
        name: String,
        enabled: bool,
        modes: Vec<(c_mode::ZwlrOutputModeV1, i32, bool)>,
        current: Option<c_mode::ZwlrOutputModeV1>,
        serial: u32,
        answers: Vec<&'static str>,
    }

    impl App {
        fn refresh(&self) -> i32 {
            let current = self.current.as_ref().unwrap();
            self.modes.iter().find(|mode| &mode.0 == current).unwrap().1
        }
    }

    impl wayland_client::Dispatch<wl_registry::WlRegistry, ()> for App {
        fn event(
            app: &mut Self,
            registry: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            (): &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global { name, version, .. } = event {
                app.manager = Some(registry.bind(name, version, qh, ()));
            }
        }
    }

    impl wayland_client::Dispatch<c_manager::ZwlrOutputManagerV1, ()> for App {
        fn event(
            app: &mut Self,
            _: &c_manager::ZwlrOutputManagerV1,
            event: c_manager::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                c_manager::Event::Head { head } => app.head = Some(head),
                c_manager::Event::Done { serial } => app.serial = serial,
                c_manager::Event::Finished => app.answers.push("finished"),
                _ => {}
            }
        }
        event_created_child!(App, c_manager::ZwlrOutputManagerV1, [
            c_manager::EVT_HEAD_OPCODE => (c_head::ZwlrOutputHeadV1, ()),
        ]);
    }

    impl wayland_client::Dispatch<c_head::ZwlrOutputHeadV1, ()> for App {
        fn event(
            app: &mut Self,
            _: &c_head::ZwlrOutputHeadV1,
            event: c_head::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                c_head::Event::Name { name } => app.name = name,
                c_head::Event::Enabled { enabled } => app.enabled = enabled != 0,
                c_head::Event::Mode { mode } => app.modes.push((mode, 0, false)),
                c_head::Event::CurrentMode { mode } => app.current = Some(mode),
                _ => {}
            }
        }
        event_created_child!(App, c_head::ZwlrOutputHeadV1, [
            c_head::EVT_MODE_OPCODE => (c_mode::ZwlrOutputModeV1, ()),
        ]);
    }

    impl wayland_client::Dispatch<c_mode::ZwlrOutputModeV1, ()> for App {
        fn event(
            app: &mut Self,
            object: &c_mode::ZwlrOutputModeV1,
            event: c_mode::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let mode = app.modes.iter_mut().find(|mode| &mode.0 == object).unwrap();
            match event {
                c_mode::Event::Refresh { refresh } => mode.1 = refresh,
                c_mode::Event::Preferred => mode.2 = true,
                _ => {}
            }
        }
    }

    impl wayland_client::Dispatch<c_config::ZwlrOutputConfigurationV1, ()> for App {
        fn event(
            app: &mut Self,
            _: &c_config::ZwlrOutputConfigurationV1,
            event: c_config::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            app.answers.push(match event {
                c_config::Event::Succeeded => "succeeded",
                c_config::Event::Failed => "failed",
                c_config::Event::Cancelled => "cancelled",
                _ => unreachable!(),
            });
        }
    }

    impl wayland_client::Dispatch<c_config_head::ZwlrOutputConfigurationHeadV1, ()> for App {
        fn event(
            _: &mut Self,
            _: &c_config_head::ZwlrOutputConfigurationHeadV1,
            _: c_config_head::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    struct Fixture {
        display: Display<Server>,
        server: Server,
    }

    struct TestClient {
        connection: Connection,
        queue: EventQueue<App>,
        app: App,
    }

    fn mode(width: i32, height: i32, refresh: i32, preferred: bool) -> HeadMode {
        HeadMode {
            mode: Mode {
                size: (width, height).into(),
                refresh,
            },
            preferred,
        }
    }

    fn head_info() -> HeadInfo {
        HeadInfo {
            name: "DP-3".into(),
            description: "Kit - DRM - DP-3".into(),
            make: "Kit".into(),
            model: "DRM".into(),
            physical_size: Some((600, 340)),
            modes: vec![
                mode(2560, 1440, 59_951, true),
                mode(2560, 1440, 60_000, false),
                mode(2560, 1440, 143_998, false),
                mode(1920, 1080, 60_000, false),
            ],
            current: 0,
            scale: 1.25,
        }
    }

    impl Fixture {
        fn new() -> Self {
            let display = Display::new().unwrap();
            let mut outputs = OutputManagementState::default();
            outputs.advertise::<Server>(&display.handle(), head_info());
            Self {
                display,
                server: Server { outputs },
            }
        }

        fn connect(&mut self) -> TestClient {
            let (ours, theirs) = UnixStream::pair().unwrap();
            self.display
                .handle()
                .insert_client(ours, Arc::new(NoData))
                .unwrap();
            let connection = Connection::from_socket(theirs).unwrap();
            let queue = connection.new_event_queue();
            connection.display().get_registry(&queue.handle(), ());
            let mut client = TestClient {
                connection,
                queue,
                app: App::default(),
            };
            self.settle(&mut client);
            self.settle(&mut client);
            client
        }

        fn settle(&mut self, client: &mut TestClient) {
            let _ = client.connection.flush();
            self.display.dispatch_clients(&mut self.server).unwrap();
            self.display.flush_clients().unwrap();
            if let Some(guard) = client.connection.prepare_read() {
                let _ = guard.read();
            }
            let _ = client.queue.dispatch_pending(&mut client.app);
        }
    }

    impl TestClient {
        fn configure(
            &self,
            set: impl FnOnce(&c_config_head::ZwlrOutputConfigurationHeadV1),
        ) -> c_config::ZwlrOutputConfigurationV1 {
            let qh = self.queue.handle();
            let manager = self.app.manager.as_ref().unwrap();
            let config = manager.create_configuration(self.app.serial, &qh, ());
            set(&config.enable_head(self.app.head.as_ref().unwrap(), &qh, ()));
            config
        }

        fn apply_mode(&self, index: usize) -> c_config::ZwlrOutputConfigurationV1 {
            let config = self.configure(|head| head.set_mode(&self.app.modes[index].0));
            config.apply();
            config
        }
    }

    #[test]
    fn head_lists_exact_modes() {
        let mut fixture = Fixture::new();
        let client = fixture.connect();
        assert_eq!(client.app.manager.as_ref().unwrap().version(), VERSION);
        assert_eq!(client.app.name, "DP-3");
        assert!(client.app.enabled);
        let modes: Vec<_> = client.app.modes.iter().map(|mode| (mode.1, mode.2)).collect();
        assert_eq!(
            modes,
            [(59_951, true), (60_000, false), (143_998, false), (60_000, false)]
        );
        assert_eq!(client.app.refresh(), 59_951);
    }

    #[test]
    fn applied_mode_is_announced_to_every_client() {
        let mut fixture = Fixture::new();
        let mut client = fixture.connect();
        let mut other = fixture.connect();
        let old_serial = client.app.serial;
        client.apply_mode(2);
        fixture.settle(&mut client);
        assert!(client.app.answers.is_empty(), "answered before the modeset");

        let pending = fixture.server.outputs.take_pending().unwrap();
        assert_eq!(pending.mode, 2);
        fixture.server.outputs.finish(pending, true);
        fixture.settle(&mut client);
        fixture.settle(&mut other);
        assert_eq!(client.app.answers, ["succeeded"]);
        for app in [&client.app, &other.app] {
            assert_eq!(app.refresh(), 143_998);
            assert_ne!(app.serial, old_serial);
        }
    }

    #[test]
    fn refused_mode_leaves_everything_as_it_was() {
        let mut fixture = Fixture::new();
        let mut client = fixture.connect();
        let serial = client.app.serial;
        client.apply_mode(2);
        fixture.settle(&mut client);
        let pending = fixture.server.outputs.take_pending().unwrap();
        fixture.server.outputs.finish(pending, false);
        fixture.settle(&mut client);
        assert_eq!(client.app.answers, ["failed"]);
        assert_eq!(client.app.refresh(), 59_951);
        assert_eq!(client.app.serial, serial);
    }

    #[test]
    fn unsupported_changes_fail_and_repeated_properties_pass() {
        let mut fixture = Fixture::new();
        let mut client = fixture.connect();
        client.apply_mode(3);
        client.configure(|head| head.set_scale(2.0)).apply();
        client.configure(|head| head.set_position(10, 0)).apply();
        client.configure(|_| {}).apply();
        client
            .configure(|head| {
                head.set_mode(&client.app.modes[0].0);
                head.set_position(0, 0);
                head.set_transform(wl_output::Transform::Normal);
                head.set_scale(1.25);
                head.set_adaptive_sync(c_head::AdaptiveSyncState::Disabled);
            })
            .apply();
        client
            .configure(|head| head.set_custom_mode(2560, 1440, 143_998))
            .test();
        client
            .configure(|head| head.set_custom_mode(2560, 1440, 100_000))
            .apply();
        fixture.settle(&mut client);
        assert_eq!(
            client.app.answers,
            ["failed", "failed", "failed", "succeeded", "succeeded", "succeeded", "failed"]
        );
        assert!(fixture.server.outputs.take_pending().is_none());
    }

    #[test]
    fn outdated_serials_are_cancelled() {
        let mut fixture = Fixture::new();
        let mut client = fixture.connect();
        client.apply_mode(1);
        client.apply_mode(2);
        fixture.settle(&mut client);
        let first = fixture.server.outputs.take_pending().unwrap();
        fixture.server.outputs.finish(first, true);
        assert!(fixture.server.outputs.take_pending().is_none());
        // Still holds the old serial.
        client.apply_mode(2);
        fixture.settle(&mut client);
        assert_eq!(client.app.answers, ["succeeded", "cancelled", "cancelled"]);
        assert_eq!(client.app.refresh(), 60_000);
    }

    #[test]
    fn abandoned_requests_are_never_applied() {
        let mut fixture = Fixture::new();
        let mut client = fixture.connect();
        let config = client.apply_mode(2);
        fixture.settle(&mut client);
        config.destroy();
        fixture.settle(&mut client);
        assert!(fixture.server.outputs.take_pending().is_none());
    }

    #[test]
    fn clients_can_vanish_during_a_switch() {
        let mut fixture = Fixture::new();
        let mut client = fixture.connect();
        let mut other = fixture.connect();
        client.apply_mode(2);
        fixture.settle(&mut client);
        let pending = fixture.server.outputs.take_pending().unwrap();
        drop(client);
        fixture.settle(&mut other);
        fixture.server.outputs.finish(pending, true);
        fixture.settle(&mut other);
        assert_eq!(other.app.refresh(), 143_998);
        assert_eq!(fixture.server.outputs.managers.len(), 1);
    }

    #[test]
    fn stopped_managers_get_nothing_more() {
        let mut fixture = Fixture::new();
        let mut client = fixture.connect();
        let serial = client.app.serial;
        client.app.manager.as_ref().unwrap().stop();
        fixture.settle(&mut client);
        fixture.server.outputs.set_scale(2.0);
        fixture.settle(&mut client);
        assert_eq!(client.app.answers, ["finished"]);
        assert_eq!(client.app.serial, serial);
    }

    #[test]
    fn leaving_out_the_head_is_a_protocol_error() {
        let mut fixture = Fixture::new();
        let mut client = fixture.connect();
        let qh = client.queue.handle();
        client
            .app
            .manager
            .as_ref()
            .unwrap()
            .create_configuration(client.app.serial, &qh, ())
            .apply();
        fixture.settle(&mut client);
        fixture.settle(&mut client);
        assert_eq!(client.connection.protocol_error().unwrap().code, 2);
    }
}
