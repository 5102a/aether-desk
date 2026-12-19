//! Bidirectional A2A (Agent2Agent) Hub UniFFI bridge for `aether-mobile-ffi`.
//!
//! Exposes two capabilities over AetherDesk's E2EE QUIC tunnel (`ALPN_AETHER_TUNNEL_V1`):
//! 1. **Outbound A2A Client**: Discover remote peer agents (`AgentCatalog`), invoke unary
//!    JSON-RPC 2.0 calls (`AgentRpc`), and subscribe to streaming task events (`AgentRpcStream`).
//! 2. **Inbound A2A Peer Host**: Expose local mobile/XR agents (such as Pico Space Pro's built-in
//!    spatial voice assistant) on the shared `EndpointPool` (`Role::Host`) so authorized desktop
//!    AetherDesk peers automatically discover and invoke them via their native Agent Hub registry.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::{DeskAppConfig, LocalAgentAdapter, LocalAgentConfig};
use aether_core::protocol::agent::{
    AgentCardWire, AgentCatalogRequest, AgentCatalogResponse, AgentRpcRequest, AgentRpcResponse,
    AgentStreamFrame,
};
use aether_core::protocol::tunnel::TunnelCapabilities;
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::SecretKey;
use aether_core::tunnel::{serve_tunnel_connection, TunnelClient, TunnelHostContext};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch, Semaphore};
use tracing::{debug, warn};

use crate::client_endpoint::{EndpointPool, Role};
use crate::{
    build_target_addr, build_transport_config, os_kind_label, wait_mobile_stop, MobileError,
};

const MAX_CONCURRENT_BRIDGE_RPCS: usize = 8;
const STREAM_EVENT_IDLE_TIMEOUT: Duration = Duration::from_secs(180);

// ============================================================================
// UniFFI Data Records & Callbacks
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAgentCard {
    pub id: String,
    pub name: String,
    pub description: String,
    pub adapter: String,
    pub skills: Vec<String>,
    pub streaming: bool,
    pub auto_wake: bool,
    pub available: bool,
    pub model: String,
    pub card_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAgentCatalog {
    pub ok: bool,
    pub hub_enabled: bool,
    pub device_name: String,
    pub endpoint_id: String,
    pub os: String,
    pub arch: String,
    pub agents: Vec<MobileAgentCard>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAgentRpcResponse {
    pub ok: bool,
    pub jsonrpc_body: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileLocalAgentSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    pub skills: Vec<String>,
    pub model: String,
    pub expose_to_peers: bool,
}

#[uniffi::export(callback_interface)]
pub trait MobileAgentStreamCallback: Send + Sync {
    fn on_event(&self, data_json: String);
    fn on_end(&self);
    fn on_error(&self, message: String);
}

#[uniffi::export(callback_interface)]
pub trait MobileAgentHostCallback: Send + Sync {
    fn on_status(
        &self,
        running: bool,
        endpoint_id: String,
        local_addrs: Vec<String>,
        message: String,
    );
    /// Handle an incoming A2A JSON-RPC 2.0 request targeting `agent_id` and return the JSON-RPC
    /// 2.0 response payload string. Invoked on a blocking worker thread (safe for JVM/Kotlin work).
    fn on_agent_rpc(&self, agent_id: String, jsonrpc_body: String) -> String;
}

// ============================================================================
// Wire Conversion Helpers
// ============================================================================

pub(crate) fn to_mobile_agent_card(wire: AgentCardWire) -> MobileAgentCard {
    MobileAgentCard {
        id: wire.id,
        name: wire.name,
        description: wire.description,
        adapter: wire.adapter,
        skills: wire.skills,
        streaming: wire.streaming,
        auto_wake: wire.auto_wake,
        available: wire.available,
        model: wire.model,
        card_json: wire.card_json,
    }
}

pub(crate) fn to_mobile_agent_catalog(resp: AgentCatalogResponse) -> MobileAgentCatalog {
    MobileAgentCatalog {
        ok: resp.ok,
        hub_enabled: resp.hub_enabled,
        device_name: resp.device_name,
        endpoint_id: resp.endpoint_id,
        os: os_kind_label(resp.os),
        arch: resp.arch,
        agents: resp.agents.into_iter().map(to_mobile_agent_card).collect(),
        error: resp.error,
    }
}

pub(crate) fn to_mobile_agent_rpc_response(resp: AgentRpcResponse) -> MobileAgentRpcResponse {
    MobileAgentRpcResponse {
        ok: resp.ok,
        jsonrpc_body: resp.jsonrpc_body,
        error: resp.error,
    }
}

fn dispatch_status_blocking(
    cb: Arc<dyn MobileAgentHostCallback>,
    running: bool,
    endpoint_id: String,
    local_addrs: Vec<String>,
    message: String,
) {
    tokio::task::spawn_blocking(move || cb.on_status(running, endpoint_id, local_addrs, message));
}

// ============================================================================
// Outbound A2A Helpers (used by MobileTunnelSession and AetherMobileCore)
// ============================================================================

pub(crate) async fn tunnel_query_agent_catalog(
    client: &TunnelClient,
    skill_filter: Option<String>,
) -> Result<MobileAgentCatalog, MobileError> {
    let resp = tokio::time::timeout(
        Duration::from_secs(12),
        client.query_agent_catalog(AgentCatalogRequest { skill_filter }),
    )
    .await
    .map_err(|_| MobileError::Message {
        msg: "查询远端 Agent 列表超时".to_string(),
    })?
    .map_err(|e| MobileError::Message {
        msg: format!("查询远端 Agent 列表失败：{e}"),
    })?;
    Ok(to_mobile_agent_catalog(resp))
}

pub(crate) async fn tunnel_call_agent_rpc(
    client: &TunnelClient,
    agent_id: String,
    jsonrpc_body: String,
    caller_agent: Option<String>,
    trace_id: Option<String>,
    hop_count: u8,
) -> Result<MobileAgentRpcResponse, MobileError> {
    let resp = tokio::time::timeout(
        Duration::from_secs(180),
        client.call_agent_rpc(AgentRpcRequest {
            agent_id,
            jsonrpc_body,
            caller_agent,
            trace_id,
            hop_count,
        }),
    )
    .await
    .map_err(|_| MobileError::Message {
        msg: "远端 Agent RPC 调用超时".to_string(),
    })?
    .map_err(|e| MobileError::Message {
        msg: format!("远端 Agent RPC 调用失败：{e}"),
    })?;
    Ok(to_mobile_agent_rpc_response(resp))
}

pub(crate) async fn tunnel_call_agent_rpc_stream(
    client: &TunnelClient,
    agent_id: String,
    jsonrpc_body: String,
    caller_agent: Option<String>,
    trace_id: Option<String>,
    hop_count: u8,
    callback: Arc<dyn MobileAgentStreamCallback>,
) -> Result<(), MobileError> {
    let (tx, mut rx) = mpsc::unbounded_channel::<AgentStreamFrame>();
    let cb_pump = Arc::clone(&callback);
    // Use a dedicated blocking worker for ordered UniFFI callbacks so Tokio workers never block.
    let (cb_tx, cb_rx) = std::sync::mpsc::channel::<AgentStreamFrame>();
    let blocking_dispatch = tokio::task::spawn_blocking(move || {
        for frame in cb_rx {
            match frame {
                AgentStreamFrame::Event { data_json } => cb_pump.on_event(data_json),
                AgentStreamFrame::End => {
                    cb_pump.on_end();
                    break;
                }
                AgentStreamFrame::Error { message } => {
                    cb_pump.on_error(message);
                    break;
                }
            }
        }
    });

    let cb_tx_pump = cb_tx.clone();
    let pump = tokio::spawn(async move {
        let mut terminated = false;
        while let Some(frame) = rx.recv().await {
            let is_terminal = matches!(
                frame,
                AgentStreamFrame::End | AgentStreamFrame::Error { .. }
            );
            let _ = cb_tx_pump.send(frame);
            if is_terminal {
                terminated = true;
                break;
            }
        }
        terminated
    });

    let stream_res = tokio::time::timeout(
        STREAM_EVENT_IDLE_TIMEOUT,
        client.call_agent_rpc_stream(
            AgentRpcRequest {
                agent_id,
                jsonrpc_body,
                caller_agent,
                trace_id,
                hop_count,
            },
            tx,
        ),
    )
    .await;

    let terminated = pump.await.unwrap_or(false);
    let final_result = match stream_res {
        Ok(Ok(())) => {
            if !terminated {
                let _ = cb_tx.send(AgentStreamFrame::End);
            }
            Ok(())
        }
        Ok(Err(e)) => {
            let msg = format!("远端 Agent 流式调用失败：{e}");
            if !terminated {
                let _ = cb_tx.send(AgentStreamFrame::Error {
                    message: msg.clone(),
                });
            }
            Err(MobileError::Message { msg })
        }
        Err(_) => {
            let msg = "远端 Agent 流式调用超时".to_string();
            if !terminated {
                let _ = cb_tx.send(AgentStreamFrame::Error {
                    message: msg.clone(),
                });
            }
            Err(MobileError::Message { msg })
        }
    };
    drop(cb_tx);
    let _ = blocking_dispatch.await;
    final_result
}

pub(crate) fn core_query_remote_agent_catalog(
    rt: &Runtime,
    pool: &Arc<EndpointPool>,
    host_id: String,
    direct_addr: String,
    relay_url: String,
    relay_token: String,
    skill_filter: Option<String>,
) -> Result<MobileAgentCatalog, MobileError> {
    let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
    let transport = build_transport_config(&relay_url, &relay_token);
    rt.block_on(async move {
        let endpoint = pool.acquire(&transport, Role::Client, None).await?;
        let conn = match tokio::time::timeout(
            Duration::from_secs(15),
            endpoint.connect_tunnel(target_addr),
        )
        .await
        {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: format!("连接 A2A 节点失败：{e}"),
                });
            }
            Err(_) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: "连接 A2A 节点超时".to_string(),
                });
            }
        };
        let client = TunnelClient::new(conn);
        let result = tunnel_query_agent_catalog(&client, skill_filter).await;
        client.close();
        endpoint.release().await;
        result
    })
}

// reason: Internal UniFFI helper forwards flat FFI parameters alongside Tokio runtime and pool.
#[allow(clippy::too_many_arguments)]
pub(crate) fn core_call_remote_agent_rpc(
    rt: &Runtime,
    pool: &Arc<EndpointPool>,
    host_id: String,
    direct_addr: String,
    relay_url: String,
    relay_token: String,
    agent_id: String,
    jsonrpc_body: String,
    caller_agent: Option<String>,
) -> Result<MobileAgentRpcResponse, MobileError> {
    let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
    let transport = build_transport_config(&relay_url, &relay_token);
    rt.block_on(async move {
        let endpoint = pool.acquire(&transport, Role::Client, None).await?;
        let conn = match tokio::time::timeout(
            Duration::from_secs(15),
            endpoint.connect_tunnel(target_addr),
        )
        .await
        {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: format!("连接 A2A 节点失败：{e}"),
                });
            }
            Err(_) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: "连接 A2A 节点超时".to_string(),
                });
            }
        };
        let client = TunnelClient::new(conn);
        let result =
            tunnel_call_agent_rpc(&client, agent_id, jsonrpc_body, caller_agent, None, 1).await;
        client.close();
        endpoint.release().await;
        result
    })
}

// reason: Internal UniFFI helper forwards flat FFI parameters alongside Tokio runtime, pool, and stream callback.
#[allow(clippy::too_many_arguments)]
pub(crate) fn core_call_remote_agent_rpc_stream(
    rt: &Runtime,
    pool: &Arc<EndpointPool>,
    host_id: String,
    direct_addr: String,
    relay_url: String,
    relay_token: String,
    agent_id: String,
    jsonrpc_body: String,
    caller_agent: Option<String>,
    callback: Box<dyn MobileAgentStreamCallback>,
) -> Result<(), MobileError> {
    let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
    let transport = build_transport_config(&relay_url, &relay_token);
    let cb: Arc<dyn MobileAgentStreamCallback> = Arc::from(callback);
    rt.block_on(async move {
        let endpoint = pool.acquire(&transport, Role::Client, None).await?;
        let conn = match tokio::time::timeout(
            Duration::from_secs(15),
            endpoint.connect_tunnel(target_addr),
        )
        .await
        {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: format!("连接 A2A 节点失败：{e}"),
                });
            }
            Err(_) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: "连接 A2A 节点超时".to_string(),
                });
            }
        };
        let client = TunnelClient::new(conn);
        let result = tunnel_call_agent_rpc_stream(
            &client,
            agent_id,
            jsonrpc_body,
            caller_agent,
            None,
            1,
            cb,
        )
        .await;
        client.close();
        endpoint.release().await;
        result
    })
}

// ============================================================================
// Inbound A2A Peer Host Session (`MobileAgentHostSession`)
// ============================================================================

#[derive(uniffi::Object)]
pub struct MobileAgentHostSession {
    _runtime: Arc<Runtime>,
    stop_tx: watch::Sender<bool>,
    endpoint_id: String,
    bridge_base_url: String,
    bridge_token: String,
    hub: Arc<AgentHubService>,
    shared_endpoint: Arc<Mutex<Option<AetherEndpoint>>>,
    desired_allowed_peers: Arc<Mutex<Vec<String>>>,
    local_addrs: Arc<Mutex<Vec<String>>>,
}

#[uniffi::export]
impl MobileAgentHostSession {
    pub fn endpoint_id(&self) -> String {
        self.endpoint_id.clone()
    }

    pub fn local_addrs(&self) -> Vec<String> {
        self.local_addrs
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Update allowed peers immediately AND persist in `desired_allowed_peers` so calls made
    /// before `EndpointPool::acquire` finishes are never silently dropped.
    pub fn set_allowed_peers(&self, peer_ids: Vec<String>) {
        if let Ok(mut desired) = self.desired_allowed_peers.lock() {
            *desired = peer_ids.clone();
        }
        if let Ok(guard) = self.shared_endpoint.lock() {
            if let Some(ep) = guard.as_ref() {
                ep.set_allowed_peer_ids(peer_ids);
            }
        }
    }

    pub fn register_agent(&self, spec: MobileLocalAgentSpec) -> bool {
        let cfg = to_local_agent_config(&spec, &self.bridge_base_url, &self.bridge_token);
        self.hub.register_local_agent(cfg)
    }

    pub fn unregister_agent(&self, agent_id: String) -> bool {
        self.hub.unregister_local_agent(&agent_id)
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

impl Drop for MobileAgentHostSession {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
    }
}

fn generate_ephemeral_token() -> String {
    let bytes = SecretKey::generate().to_bytes();
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn json_escape_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn to_local_agent_config(
    spec: &MobileLocalAgentSpec,
    bridge_base_url: &str,
    bridge_token: &str,
) -> LocalAgentConfig {
    let slug: String = spec
        .id
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let final_id = if slug.is_empty() {
        "spatial-assistant".to_string()
    } else {
        slug
    };
    LocalAgentConfig {
        id: final_id.clone(),
        name: if spec.name.trim().is_empty() {
            final_id.clone()
        } else {
            spec.name.trim().to_string()
        },
        description: spec.description.trim().to_string(),
        adapter: LocalAgentAdapter::A2aHttp,
        enabled: true,
        expose_to_peers: spec.expose_to_peers,
        executable: String::new(),
        endpoint_url: format!("{bridge_base_url}/a2a/{final_id}/rpc"),
        auth_token: bridge_token.to_string(),
        default_cwd: String::new(),
        model: spec.model.trim().to_string(),
        extra_args: Vec::new(),
        skills: if spec.skills.is_empty() {
            vec!["spatial".to_string(), "voice".to_string()]
        } else {
            spec.skills.clone()
        },
        auto_approve: false,
    }
}

// reason: Internal UniFFI host starter threads runtime, endpoint pool, identity, and flat FFI config arguments.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start_agent_hub_host_impl(
    rt: Arc<Runtime>,
    pool: Arc<EndpointPool>,
    secret_key: SecretKey,
    device_name: String,
    artifacts_dir: PathBuf,
    relay_url: String,
    relay_token: String,
    allowed_peer_ids: Vec<String>,
    agents: Vec<MobileLocalAgentSpec>,
    callback: Box<dyn MobileAgentHostCallback>,
) -> Result<Arc<MobileAgentHostSession>, MobileError> {
    let mut transport = build_transport_config(&relay_url, &relay_token);
    transport.allowed_peer_ids = allowed_peer_ids.clone();

    let endpoint_id = secret_key.public().to_string();
    let bridge_token = generate_ephemeral_token();
    let cb: Arc<dyn MobileAgentHostCallback> = Arc::from(callback);

    // Bind the private loopback HTTP bridge synchronously so we know the exact ephemeral port.
    let (listener, bound_addr) = rt.block_on(async {
        let l = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| MobileError::Message {
                msg: format!("初始化本地 A2A 桥接监听失败：{e}"),
            })?;
        let addr = l.local_addr().map_err(|e| MobileError::Message {
            msg: format!("读取本地 A2A 桥接端口失败：{e}"),
        })?;
        Ok::<_, MobileError>((l, addr))
    })?;
    let bridge_base_url = format!("http://{bound_addr}");

    let mut desk_cfg = DeskAppConfig {
        device_name: device_name.clone(),
        ..Default::default()
    };
    desk_cfg.agent_hub.enabled = true;
    desk_cfg.agent_hub.expose_to_peers = true;
    desk_cfg.agent_hub.auto_wake_agents = true;
    desk_cfg.agent_hub.local_http_port = 0;
    desk_cfg.agent_hub.agents = agents
        .iter()
        .map(|a| to_local_agent_config(a, &bridge_base_url, &bridge_token))
        .collect();

    let hub = AgentHubService::new(
        endpoint_id.clone(),
        &desk_cfg,
        Some(secret_key),
        artifacts_dir,
        None,
    );

    let (stop_tx, stop_rx) = watch::channel(false);
    let shared_endpoint: Arc<Mutex<Option<AetherEndpoint>>> = Arc::new(Mutex::new(None));
    let desired_allowed_peers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(allowed_peer_ids));
    let local_addrs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let bridge_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_BRIDGE_RPCS));

    // Spawn the bounded loopback HTTP-to-Kotlin callback bridge.
    let mut http_stop = stop_rx.clone();
    let cb_http = Arc::clone(&cb);
    let token_http = bridge_token.clone();
    let sem_http = Arc::clone(&bridge_sem);
    rt.spawn(async move {
        loop {
            let accepted = tokio::select! {
                biased;
                _ = wait_mobile_stop(&mut http_stop) => break,
                res = listener.accept() => res,
            };
            let Ok((stream, _)) = accepted else { break };
            let _ = stream.set_nodelay(true);
            let cb_conn = Arc::clone(&cb_http);
            let tok_conn = token_http.clone();
            let sem_conn = Arc::clone(&sem_http);
            tokio::spawn(async move {
                if let Err(e) =
                    handle_loopback_a2a_bridge(stream, &tok_conn, cb_conn, sem_conn).await
                {
                    debug!(error = %e, "mobile A2A loopback bridge conn ended");
                }
            });
        }
    });

    // Spawn the QUIC Host accept loop serving `ALPN_AETHER_TUNNEL_V1` with `AgentHubService`.
    let pool_loop = Arc::clone(&pool);
    let ep_slot = Arc::clone(&shared_endpoint);
    let desired_slot = Arc::clone(&desired_allowed_peers);
    let addrs_slot = Arc::clone(&local_addrs);
    let hub_loop = Arc::clone(&hub);
    let cb_loop = Arc::clone(&cb);
    let ep_id_loop = endpoint_id.clone();
    let dev_loop = device_name;
    let stop_tx_loop = stop_tx.clone();
    let mut quic_stop = stop_rx;
    rt.spawn(async move {
        dispatch_status_blocking(
            Arc::clone(&cb_loop),
            true,
            ep_id_loop.clone(),
            Vec::new(),
            "正在启动 A2A Hub 节点…".to_string(),
        );
        let endpoint = match pool_loop
            .acquire(&transport, Role::Host, Some(quic_stop.clone()))
            .await
        {
            Ok(ep) => ep,
            Err(e) => {
                // Stop loopback bridge listener immediately so it never leaks on startup failure.
                let _ = stop_tx_loop.send(true);
                dispatch_status_blocking(
                    Arc::clone(&cb_loop),
                    false,
                    ep_id_loop,
                    Vec::new(),
                    format!("A2A 节点启动失败：{e}"),
                );
                return;
            }
        };
        // Re-apply latest desired_allowed_peers in case set_allowed_peers raced with acquire().
        let latest_peers = desired_slot.lock().map(|g| g.clone()).unwrap_or_default();
        endpoint.set_allowed_peer_ids(latest_peers);
        if let Ok(mut g) = ep_slot.lock() {
            *g = Some(endpoint.clone());
        }
        hub_loop.set_shared_endpoint(Some(endpoint.clone()));

        let relay_online = tokio::select! {
            online = endpoint.wait_online(Duration::from_secs(5)) => online,
            _ = wait_mobile_stop(&mut quic_stop) => {
                hub_loop.set_shared_endpoint(None);
                if let Ok(mut g) = ep_slot.lock() {
                    *g = None;
                }
                endpoint.release().await;
                dispatch_status_blocking(
                    Arc::clone(&cb_loop),
                    false,
                    ep_id_loop,
                    Vec::new(),
                    "A2A 节点已停止".to_string(),
                );
                return;
            }
        };

        let addrs: Vec<String> = endpoint
            .endpoint_addr()
            .ip_addrs()
            .map(|a| a.to_string())
            .collect();
        if let Ok(mut g) = addrs_slot.lock() {
            *g = addrs.clone();
        }
        dispatch_status_blocking(
            Arc::clone(&cb_loop),
            true,
            ep_id_loop.clone(),
            addrs,
            if relay_online {
                "A2A Hub 节点已就绪（局域网 + 中继）".to_string()
            } else {
                "A2A Hub 节点已就绪（局域网直连）".to_string()
            },
        );

        let caps = TunnelCapabilities {
            allow_port_forward: false,
            allow_lan_forward_targets: false,
            allow_remote_terminal: false,
            allow_file_transfer: false,
        };
        let tunnel_ctx = TunnelHostContext::new(dev_loop, Arc::new(RwLock::new(caps)), None)
            .with_agent_hub(Arc::clone(&hub_loop));

        let mut inbound = tokio::task::JoinSet::new();
        let (host_lifetime, _) = watch::channel(());

        loop {
            while inbound.try_join_next().is_some() {}
            let conn = tokio::select! {
                biased;
                _ = wait_mobile_stop(&mut quic_stop) => break,
                accepted = endpoint.accept_authorized() => match accepted {
                    Ok(c) => c,
                    Err(e) => {
                        warn!(error = %e, "mobile A2A host accept loop ended");
                        break;
                    }
                }
            };
            if conn.is_tunnel() {
                let ctx_c = tunnel_ctx.clone();
                let mut shutdown = host_lifetime.subscribe();
                inbound.spawn(async move {
                    tokio::select! {
                        _ = serve_tunnel_connection(conn.clone(), ctx_c) => {},
                        _ = shutdown.changed() => conn.close(0, b"mobile a2a host stopped"),
                    }
                });
            } else {
                conn.close(0, b"desktop capture not hosted on A2A-only node");
            }
        }

        let _ = stop_tx_loop.send(true);
        hub_loop.set_shared_endpoint(None);
        if let Ok(mut g) = ep_slot.lock() {
            *g = None;
        }
        endpoint.set_allowed_peer_ids(Vec::new());
        drop(host_lifetime);
        let _ = tokio::time::timeout(Duration::from_secs(4), async {
            while inbound.join_next().await.is_some() {}
        })
        .await;
        endpoint.release().await;
        dispatch_status_blocking(
            cb_loop,
            false,
            ep_id_loop,
            Vec::new(),
            "A2A 节点已停止".to_string(),
        );
    });

    Ok(Arc::new(MobileAgentHostSession {
        _runtime: rt,
        stop_tx,
        endpoint_id,
        bridge_base_url,
        bridge_token,
        hub,
        shared_endpoint,
        desired_allowed_peers,
        local_addrs,
    }))
}

async fn handle_loopback_a2a_bridge(
    mut stream: TcpStream,
    expected_token: &str,
    callback: Arc<dyn MobileAgentHostCallback>,
    concurrency: Arc<Semaphore>,
) -> anyhow::Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        if buf.len() > 32 * 1024 {
            write_http(&mut stream, "431 Request Header Fields Too Large", b"{}").await?;
            return Ok(());
        }
        let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut tmp)).await??;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/").split('?').next().unwrap_or("/");

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let auth_ok = headers
        .get("authorization")
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .is_some_and(|tok| constant_time_eq(tok.trim().as_bytes(), expected_token.as_bytes()));
    if !auth_ok {
        write_http(
            &mut stream,
            "401 Unauthorized",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32001,"message":"unauthorized"}}"#,
        )
        .await?;
        return Ok(());
    }

    if headers
        .get("transfer-encoding")
        .is_some_and(|te| te.to_ascii_lowercase().contains("chunked"))
    {
        write_http(
            &mut stream,
            "501 Not Implemented",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"chunked transfer encoding not supported"}}"#,
        )
        .await?;
        return Ok(());
    }

    let Some(content_len) = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    else {
        write_http(
            &mut stream,
            "411 Length Required",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"missing Content-Length"}}"#,
        )
        .await?;
        return Ok(());
    };
    if content_len > 8 * 1024 * 1024 {
        write_http(
            &mut stream,
            "413 Payload Too Large",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"body too large"}}"#,
        )
        .await?;
        return Ok(());
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let to_read = (content_len - body.len()).min(tmp.len());
        let n = tokio::time::timeout(Duration::from_secs(30), stream.read(&mut tmp[..to_read]))
            .await??;
        if n == 0 {
            write_http(
                &mut stream,
                "400 Bad Request",
                br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"truncated HTTP request body"}}"#,
            )
            .await?;
            return Ok(());
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    // Expected path: `/a2a/<agent_id>/rpc`
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    if method != "POST" || segs.len() != 3 || segs[0] != "a2a" || segs[2] != "rpc" {
        write_http(
            &mut stream,
            "404 Not Found",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32601,"message":"route not found"}}"#,
        )
        .await?;
        return Ok(());
    }

    let Ok(_permit) = concurrency.acquire_owned().await else {
        write_http(
            &mut stream,
            "503 Service Unavailable",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32010,"message":"bridge shutting down"}}"#,
        )
        .await?;
        return Ok(());
    };

    let agent_id = segs[1].to_string();
    let rpc_body = String::from_utf8_lossy(&body).to_string();
    let reply = tokio::task::spawn_blocking(move || callback.on_agent_rpc(agent_id, rpc_body))
        .await
        .unwrap_or_else(|e| {
            let escaped = json_escape_str(&format!("agent callback panicked: {e}"));
            format!(
                r#"{{"jsonrpc":"2.0","id":null,"error":{{"code":-32010,"message":{escaped}}}}}"#
            )
        });
    write_http(&mut stream, "200 OK", reply.as_bytes()).await?;
    Ok(())
}

async fn write_http(stream: &mut TcpStream, status: &str, body: &[u8]) -> anyhow::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         Cache-Control: no-store\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AetherMobileCore;

    struct EchoHostCallback {
        ready_tx: Mutex<Option<std::sync::mpsc::Sender<Vec<String>>>>,
        rpc_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl MobileAgentHostCallback for EchoHostCallback {
        fn on_status(
            &self,
            running: bool,
            _endpoint_id: String,
            local_addrs: Vec<String>,
            _message: String,
        ) {
            if running && !local_addrs.is_empty() {
                if let Some(tx) = self.ready_tx.lock().ok().and_then(|mut g| g.take()) {
                    let _ = tx.send(local_addrs);
                }
            }
        }

        fn on_agent_rpc(&self, agent_id: String, jsonrpc_body: String) -> String {
            self.rpc_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            format!(
                r#"{{"jsonrpc":"2.0","id":"1","result":{{"id":"task_mobile_1","contextId":"ctx_1","status":{{"state":"completed","message":{{"role":"agent","parts":[{{"kind":"text","text":"mobile:{agent_id}:ok ({} bytes)"}}]}},"timestamp":"0"}}}}}}"#,
                jsonrpc_body.len()
            )
        }
    }

    #[test]
    fn mobile_agent_host_and_client_roundtrip_over_quic() {
        let base =
            std::env::temp_dir().join(format!("aether-mobile-a2a-test-{}", std::process::id()));
        let host_dir = base.join("host");
        let client_dir = base.join("client");
        let unauth_dir = base.join("unauth");
        let _ = std::fs::remove_dir_all(&base);

        let host_core =
            AetherMobileCore::new(host_dir.to_string_lossy().into(), "Pico-Test".into())
                .expect("host core");
        let client_core =
            AetherMobileCore::new(client_dir.to_string_lossy().into(), "PC-Test".into())
                .expect("client core");
        let unauth_core =
            AetherMobileCore::new(unauth_dir.to_string_lossy().into(), "Stranger".into())
                .expect("unauth core");

        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let rpc_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // Start with empty allowlist, then call set_allowed_peers immediately (exercises pre-acquire sync).
        let host_session = host_core
            .start_agent_hub_host(
                String::new(),
                String::new(),
                Vec::new(),
                vec![MobileLocalAgentSpec {
                    id: "spatial-assistant".into(),
                    name: "Spatial Voice Assistant".into(),
                    description: "Pico Space Pro built-in Pi-Core voice agent".into(),
                    skills: vec!["spatial".into(), "voice".into(), "acp".into()],
                    model: "pi-core".into(),
                    expose_to_peers: true,
                }],
                Box::new(EchoHostCallback {
                    ready_tx: Mutex::new(Some(ready_tx)),
                    rpc_calls: Arc::clone(&rpc_calls),
                }),
            )
            .expect("start mobile agent host");
        host_session.set_allowed_peers(vec![client_core.local_endpoint_id()]);

        let addrs = ready_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("host local addrs ready");
        let direct_addr = addrs
            .iter()
            .find(|a| a.starts_with("127.0.0.1:") || !a.contains('['))
            .cloned()
            .unwrap_or_else(|| addrs[0].clone());

        // Unauthorized peer must be rejected.
        assert!(unauth_core
            .query_remote_agent_catalog(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                None,
            )
            .is_err());

        let catalog = client_core
            .query_remote_agent_catalog(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                None,
            )
            .expect("query catalog over QUIC");
        assert!(catalog.ok && catalog.hub_enabled);
        assert_eq!(catalog.agents.len(), 1);
        assert_eq!(catalog.agents[0].id, "spatial-assistant");

        // T2 mutating RPC (`message/send`) over v1 `AgentRpc (0x18)` must be rejected with -32011
        // and must NOT invoke the host callback (v2 FFI approval API is scheduled for T+2).
        let t2_rpc_body = r#"{"jsonrpc":"2.0","id":"1","method":"message/send","params":{"message":{"role":"user","parts":[{"kind":"text","text":"switch to cinema"}]}}}"#;
        let t2_resp = client_core
            .call_remote_agent_rpc(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t2_rpc_body.into(),
                Some("codex".into()),
            )
            .expect("v1 T2 RPC framed response over QUIC");
        let expected_bypass_code =
            aether_core::protocol::approval::HitlErrorCode::ApprovalBypassRejected.code();
        assert_eq!(expected_bypass_code, -32011);
        assert!(
            !t2_resp.ok,
            "v1 T2 message/send must be rejected, got ok=true: {t2_resp:?}"
        );
        assert!(
            t2_resp
                .jsonrpc_body
                .contains(&format!(r#""code":{expected_bypass_code}"#)),
            "expected JSON-RPC error code -32011, got: {}",
            t2_resp.jsonrpc_body
        );
        assert!(
            t2_resp.error.is_some(),
            "expected non-empty error summary on v1 rejection: {t2_resp:?}"
        );
        assert_eq!(
            rpc_calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "rejected v1 T2 request must not invoke host callback"
        );

        // T0 read-only RPC (`workspace.get_state`) over v1 `AgentRpc (0x18)` must complete a full
        // QUIC -> Host -> loopback HTTP bridge -> host callback roundtrip.
        let t0_rpc_body =
            r#"{"jsonrpc":"2.0","id":"2","method":"workspace.get_state","params":{}}"#;
        let t0_resp = client_core
            .call_remote_agent_rpc(
                host_core.local_endpoint_id(),
                direct_addr,
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t0_rpc_body.into(),
                Some("codex".into()),
            )
            .expect("v1 T0 RPC roundtrip over QUIC");
        assert!(
            t0_resp.ok,
            "T0 read-only RPC must succeed over v1: {t0_resp:?}"
        );
        assert!(t0_resp.jsonrpc_body.contains("mobile:spatial-assistant:ok"));
        assert_eq!(
            rpc_calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "allowed T0 request must invoke host callback exactly once"
        );

        host_session.stop();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn loopback_bridge_rejects_unauthorized_missing_len_and_truncated_body() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let sem = Arc::new(Semaphore::new(2));
            let cb: Arc<dyn MobileAgentHostCallback> = Arc::new(EchoHostCallback {
                ready_tx: Mutex::new(None),
                rpc_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            });

            let server = tokio::spawn(async move {
                for _ in 0..3 {
                    let (stream, _) = listener.accept().await.unwrap();
                    let _ = handle_loopback_a2a_bridge(
                        stream,
                        "secret-token",
                        Arc::clone(&cb),
                        Arc::clone(&sem),
                    )
                    .await;
                }
            });

            // 1. Unauthorized -> 401
            let mut s1 = TcpStream::connect(addr).await.unwrap();
            s1.write_all(b"POST /a2a/test/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\n\r\n{}")
                .await
                .unwrap();
            let mut r1 = String::new();
            s1.read_to_string(&mut r1).await.unwrap();
            assert!(r1.starts_with("HTTP/1.1 401"));

            // 2. Missing Content-Length -> 411
            let mut s2 = TcpStream::connect(addr).await.unwrap();
            s2.write_all(
                b"POST /a2a/test/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret-token\r\n\r\n",
            )
            .await
            .unwrap();
            let mut r2 = String::new();
            s2.read_to_string(&mut r2).await.unwrap();
            assert!(r2.starts_with("HTTP/1.1 411"));

            // 3. Truncated body (EOF before Content-Length) -> 400
            let mut s3 = TcpStream::connect(addr).await.unwrap();
            s3.write_all(
                b"POST /a2a/test/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret-token\r\nContent-Length: 50\r\n\r\n{partial",
            )
            .await
            .unwrap();
            s3.shutdown().await.unwrap();
            let mut r3 = String::new();
            s3.read_to_string(&mut r3).await.unwrap();
            assert!(r3.starts_with("HTTP/1.1 400"));

            server.await.unwrap();
        });
    }
}
