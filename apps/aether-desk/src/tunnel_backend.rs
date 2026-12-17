//! Thin `winit::EventLoopProxy` adapter over framework-agnostic `aether_desk_runtime::tunnel_backend`.

use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::SecretKey;
use tokio::runtime::Handle;
use winit::event_loop::EventLoopProxy;

pub use aether_desk_runtime::tunnel_backend::{
    GuiForwardEntry, GuiForwardKind, TunnelConnectedInfo, TunnelWorkspaceCmd, TunnelWorkspaceHandle,
};

use crate::backend::{runtime_sender, AppEvent};
use crate::storage::AppConfig;

pub fn start_tunnel_workspace(
    rt: &Handle,
    secret_key: SecretKey,
    shared_endpoint: Option<AetherEndpoint>,
    cfg: AppConfig,
    target_id_str: String,
    direct_addr_str: String,
    proxy: EventLoopProxy<AppEvent>,
) -> anyhow::Result<TunnelWorkspaceHandle> {
    aether_desk_runtime::tunnel_backend::start_tunnel_workspace(
        rt,
        secret_key,
        shared_endpoint,
        cfg,
        target_id_str,
        direct_addr_str,
        runtime_sender(proxy),
    )
}
