//! `ext-workspace-v1` and `wp-tearing-control-v1`.
//!
//! Smithay has no states for either, so both are hand-rolled globals here
//! (same pattern as wlr-screencopy). Workspaces map 1:1 onto Kit tags plus
//! one workspace per registered special; state events are diffed per client.

use std::collections::HashMap;

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols::{
            ext::workspace::v1::server::{
                ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
                ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
                ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
            },
            wp::tearing_control::v1::server::{
                wp_tearing_control_manager_v1::{self, WpTearingControlManagerV1},
                wp_tearing_control_v1::{self, WpTearingControlV1},
            },
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, WEnum,
            backend::GlobalId,
            protocol::{wl_output::WlOutput, wl_surface::WlSurface},
        },
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

/// Handler implemented by the compositor state.
pub trait ExtWorkspaceHandler {
    fn ext_workspace_state(&mut self) -> &mut ExtWorkspaceState;
    fn ext_workspace_activate(&mut self, key: &WorkspaceKey);
    fn ext_workspace_deactivate(&mut self);
    fn tearing_hint(&mut self, surface: &WlSurface, tearing: bool);
    fn ext_workspace_bind(
        &mut self,
        manager: ExtWorkspaceManagerV1,
        client: &Client,
        dh: &DisplayHandle,
    );
}

/// One workspace identity: a regular tag or a named special.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WorkspaceKey {
    Tag(u32),
    Special(String),
}

/// Per-client workspace resources and last-sent state bits.
#[derive(Debug)]
pub struct ClientWorkspaces {
    pub manager: smithay::reexports::wayland_server::Weak<ExtWorkspaceManagerV1>,
    pub groups: Vec<GroupRes>,
}

#[derive(Debug)]
pub struct GroupRes {
    pub output_name: String,
    pub handle: ExtWorkspaceGroupHandleV1,
    pub workspaces: Vec<WsRes>,
}

#[derive(Debug)]
pub struct WsRes {
    pub key: WorkspaceKey,
    pub handle: ExtWorkspaceHandleV1,
    pub sent_bits: u32,
}

/// Delegate state for ext-workspace + tearing control.
#[derive(Debug, Default)]
pub struct ExtWorkspaceState {
    pub manager_global: Option<GlobalId>,
    pub tearing_global: Option<GlobalId>,
    pub clients: Vec<ClientWorkspaces>,
    /// Tearing hints by surface id.
    pub tearing_hints: HashMap<smithay::reexports::wayland_server::backend::ObjectId, bool>,
}

impl ExtWorkspaceState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<ExtWorkspaceManagerV1, ExtWorkspaceGlobalData>,
        D: Dispatch<ExtWorkspaceManagerV1, ExtWorkspaceGlobalData>,
        D: Dispatch<ExtWorkspaceGroupHandleV1, GroupUserData>,
        D: Dispatch<ExtWorkspaceHandleV1, WorkspaceUserData>,
        D: GlobalDispatch<WpTearingControlManagerV1, TearingGlobalData>,
        D: Dispatch<WpTearingControlManagerV1, TearingGlobalData>,
        D: Dispatch<WpTearingControlV1, TearingUserData>,
        D: 'static,
    {
        let manager_global =
            display.create_global::<D, ExtWorkspaceManagerV1, _>(1, ExtWorkspaceGlobalData);
        let tearing_global =
            display.create_global::<D, WpTearingControlManagerV1, _>(1, TearingGlobalData);
        Self {
            manager_global: Some(manager_global),
            tearing_global: Some(tearing_global),
            clients: Vec::new(),
            tearing_hints: HashMap::new(),
        }
    }
}

#[derive(Debug)]
pub struct ExtWorkspaceGlobalData;

#[derive(Debug, Clone)]
pub struct GroupUserData {
    pub output_name: String,
}

#[derive(Debug, Clone)]
pub struct WorkspaceUserData {
    pub key: WorkspaceKey,
}

#[derive(Debug)]
pub struct TearingGlobalData;

#[derive(Debug, Clone)]
pub struct TearingUserData {
    pub surface: WlSurface,
}

impl<D> GlobalDispatch2<ExtWorkspaceManagerV1, D> for ExtWorkspaceGlobalData
where
    D: ExtWorkspaceHandler + Dispatch<ExtWorkspaceManagerV1, ExtWorkspaceGlobalData> + 'static,
{
    fn bind(
        &self,
        state: &mut D,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ExtWorkspaceManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        let manager = data_init.init(resource, ExtWorkspaceGlobalData);
        state.ext_workspace_bind(manager, client, dh);
    }
}

impl<D> Dispatch2<ExtWorkspaceManagerV1, D> for ExtWorkspaceGlobalData
where
    D: ExtWorkspaceHandler + 'static,
{
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _manager: &ExtWorkspaceManagerV1,
        request: ext_workspace_manager_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_workspace_manager_v1::Request::Commit => {}
            ext_workspace_manager_v1::Request::Stop => {}
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch2<ExtWorkspaceGroupHandleV1, D> for GroupUserData
where
    D: ExtWorkspaceHandler + 'static,
{
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _group: &ExtWorkspaceGroupHandleV1,
        request: ext_workspace_group_handle_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            // Client-created workspaces are not supported (fixed tag set);
            // ignore rather than erroring the connection.
            ext_workspace_group_handle_v1::Request::CreateWorkspace { .. } => {}
            ext_workspace_group_handle_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch2<ExtWorkspaceHandleV1, D> for WorkspaceUserData
where
    D: ExtWorkspaceHandler + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _workspace: &ExtWorkspaceHandleV1,
        request: ext_workspace_handle_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_workspace_handle_v1::Request::Activate => {
                state.ext_workspace_activate(&self.key);
            }
            ext_workspace_handle_v1::Request::Deactivate => {
                state.ext_workspace_deactivate();
            }
            ext_workspace_handle_v1::Request::Assign { .. }
            | ext_workspace_handle_v1::Request::Remove
            | ext_workspace_handle_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl<D> GlobalDispatch2<WpTearingControlManagerV1, D> for TearingGlobalData
where
    D: Dispatch<WpTearingControlManagerV1, TearingGlobalData> + 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<WpTearingControlManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, TearingGlobalData);
    }
}

impl<D> Dispatch2<WpTearingControlManagerV1, D> for TearingGlobalData
where
    D: ExtWorkspaceHandler + Dispatch<WpTearingControlV1, TearingUserData> + 'static,
{
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _manager: &WpTearingControlManagerV1,
        request: wp_tearing_control_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wp_tearing_control_manager_v1::Request::GetTearingControl { id, surface } => {
                data_init.init(id, TearingUserData { surface });
            }
            wp_tearing_control_manager_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch2<WpTearingControlV1, D> for TearingUserData
where
    D: ExtWorkspaceHandler + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _control: &WpTearingControlV1,
        request: wp_tearing_control_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wp_tearing_control_v1::Request::SetPresentationHint { hint } => {
                let tearing = matches!(
                    hint,
                    WEnum::Value(wp_tearing_control_v1::PresentationHint::Async)
                );
                state.tearing_hint(&self.surface, tearing);
            }
            wp_tearing_control_v1::Request::Destroy => {
                state.tearing_hint(&self.surface, false);
            }
            _ => unreachable!(),
        }
    }
}

pub use smithay::reexports::wayland_protocols::ext::workspace::v1::server::ext_workspace_group_handle_v1::GroupCapabilities;
pub use smithay::reexports::wayland_protocols::ext::workspace::v1::server::ext_workspace_handle_v1::{
    State as WsState, WorkspaceCapabilities,
};

/// State bits for a workspace.
pub const WS_ACTIVE: u32 = 1;
#[allow(dead_code)] // Defined by the protocol for future urgency state publication.
pub const WS_URGENT: u32 = 2;
pub const WS_HIDDEN: u32 = 4;

#[allow(unused)]
fn _markers(_: Option<Output>, _: Option<&WlOutput>) {}
