//! Built-in P2P A2A (Agent2Agent) Hub & Bridge for AetherDesk.
//!
//! Runs directly inside AetherDesk's unified core service (`aether-desk` GUI and `aether-host`
//! daemon), turning every authorized AetherDesk device into a zero-trust A2A node:
//! - Registers & auto-wakes local CLI/HTTP agents (`codex`, `claude`, `agy`, `a2a-http`, `custom-cli`).
//! - Discovers exposed agents on enabled `saved_hosts` over existing E2EE QUIC tunnels
//!   (`DirectP2p` preferred, `iroh-relay` ciphertext fallback — zero relay server changes).
//! - Exposes a local authenticated A2A HTTP/JSON-RPC 2.0 + SSE Gateway (`127.0.0.1:<port>`)
//!   described in `<config_dir>/agent-hub.json` so local agents and `aether-viewer mcp-hub`
//!   can transparently address both local and remote agents.

pub mod a2a;
pub mod adapters;
pub mod artifacts;
pub mod gateway;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use aether_protocol::agent::{
    AgentArtifactFetchRequest, AgentCardWire, AgentCatalogRequest, AgentCatalogResponse,
    AgentRpcRequest, AgentRpcResponse, AgentStreamFrame,
};
use aether_protocol::control::OsKind;
use aether_transport::identity::parse_endpoint_id;
use aether_transport::iroh_backend::AetherEndpoint;
use aether_transport::{EndpointAddr, RelayUrl, SecretKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{debug, info};

use crate::agent_hub::a2a::{
    build_agent_card, build_agent_card_wire, iso8601_now, parse_artifact_uri,
    parse_message_from_params, A2aArtifact, A2aMessage, A2aPart, A2aTask, AgentCard,
    JsonRpcRequest, JsonRpcResponse, TaskState, TaskStatus, TaskStatusUpdateEvent,
};
use crate::agent_hub::adapters::{
    execute_cli_agent, probe_local_agent, probe_local_agents, proxy_http_a2a, AgentExecOverrides,
    LocalAgentProbe,
};
use crate::agent_hub::artifacts::{ArtifactStore, StagedArtifact};
use crate::app_config::{
    now_unix_secs, short_id, AgentHubConfig, DeskAppConfig, LocalAgentAdapter, LocalAgentConfig,
    SavedHost,
};
use crate::audit::AuditLogger;
use crate::tunnel::TunnelClient;
use crate::CoreError;

const MAX_RETAINED_TASKS: usize = 200;

/// Descriptor written atomically to `<config_dir>/agent-hub.json` (`0600` on Unix) while the
/// local A2A HTTP/SSE Gateway is running.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentHubDescriptor {
    pub pid: u32,
    pub bind_addr: String,
    pub base_url: String,
    pub auth_token: String,
    pub endpoint_id: String,
    pub device_name: String,
    pub app_version: String,
}

impl AgentHubDescriptor {
    pub fn load(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }
}

/// Discovered remote peer's A2A Agent catalog cached in memory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemotePeerCatalog {
    pub peer_id: String,
    pub peer_label: String,
    pub device_name: String,
    pub os: String,
    pub arch: String,
    pub online: bool,
    pub hub_enabled: bool,
    pub discovery_enabled: bool,
    pub last_refreshed_unix: u64,
    pub error: Option<String>,
    pub agents: Vec<AgentCardWire>,
}

/// Summary record of a local or cross-device A2A task for UI & CLI inspection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubTaskSummary {
    pub task_id: String,
    pub context_id: String,
    pub target_peer: String,
    pub target_agent: String,
    pub caller_peer: String,
    pub caller_agent: String,
    pub state: TaskState,
    pub prompt_preview: String,
    pub output_preview: String,
    pub updated_at_unix: u64,
    pub artifacts_count: usize,
}

/// Snapshot of the entire Agent Hub state (used by Desktop UI and `/hub/v1/status`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentHubSnapshot {
    pub enabled: bool,
    pub expose_to_peers: bool,
    pub auto_wake_agents: bool,
    pub gateway_running: bool,
    pub gateway_url: Option<String>,
    pub endpoint_id: String,
    pub device_name: String,
    pub local_probes: Vec<LocalAgentProbe>,
    pub remote_peers: Vec<RemotePeerCatalog>,
    pub recent_tasks: Vec<HubTaskSummary>,
}

struct ManagedTask {
    task: A2aTask,
    target_peer: String,
    target_agent: String,
    caller_peer: String,
    caller_agent: String,
    prompt_preview: String,
    updated_at_unix: u64,
    cancel_tx: watch::Sender<bool>,
    events_tx: broadcast::Sender<String>,
}

/// Central P2P A2A Agent Hub service shared across the daemon, QUIC tunnel host, GUI, and HTTP gateway.
pub struct AgentHubService {
    endpoint_id: String,
    device_name: RwLock<String>,
    config: RwLock<AgentHubConfig>,
    saved_hosts: RwLock<Vec<SavedHost>>,
    app_config_snapshot: RwLock<DeskAppConfig>,
    outbound_key: Mutex<Option<SecretKey>>,
    shared_endpoint: Mutex<Option<AetherEndpoint>>,
    gateway_descriptor: RwLock<Option<AgentHubDescriptor>>,
    artifacts: ArtifactStore,
    audit_logger: Option<AuditLogger>,
    tasks: RwLock<HashMap<String, ManagedTask>>,
    remote_catalogs: RwLock<HashMap<String, RemotePeerCatalog>>,
}

impl AgentHubService {
    pub fn new(
        endpoint_id: String,
        cfg: &DeskAppConfig,
        outbound_key: Option<SecretKey>,
        artifacts_dir: PathBuf,
        audit_logger: Option<AuditLogger>,
    ) -> Arc<Self> {
        Arc::new(Self {
            endpoint_id,
            device_name: RwLock::new(cfg.effective_device_name()),
            config: RwLock::new(cfg.agent_hub.clone()),
            saved_hosts: RwLock::new(cfg.saved_hosts.clone()),
            app_config_snapshot: RwLock::new(cfg.clone()),
            outbound_key: Mutex::new(outbound_key),
            shared_endpoint: Mutex::new(None),
            gateway_descriptor: RwLock::new(None),
            artifacts: ArtifactStore::new(artifacts_dir),
            audit_logger,
            tasks: RwLock::new(HashMap::new()),
            remote_catalogs: RwLock::new(HashMap::new()),
        })
    }

    pub fn endpoint_id(&self) -> &str {
        &self.endpoint_id
    }

    pub fn device_name(&self) -> String {
        self.device_name
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "AetherDesk".to_string())
    }

    pub fn hub_config(&self) -> AgentHubConfig {
        self.config.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn artifacts(&self) -> &ArtifactStore {
        &self.artifacts
    }

    /// Synchronize live settings when `DeskAppConfig` changes (e.g. GUI toggle or `UpdateConfig` IPC).
    pub fn sync_app_config(&self, cfg: &DeskAppConfig) {
        if let Ok(mut g) = self.device_name.write() {
            *g = cfg.effective_device_name();
        }
        if let Ok(mut g) = self.config.write() {
            *g = cfg.agent_hub.clone();
        }
        if let Ok(mut g) = self.saved_hosts.write() {
            *g = cfg.saved_hosts.clone();
        }
        if let Ok(mut g) = self.app_config_snapshot.write() {
            *g = cfg.clone();
        }
        // Keep remote catalog discovery flags aligned with saved_hosts immediately.
        if let Ok(mut cats) = self.remote_catalogs.write() {
            for host in &cfg.saved_hosts {
                if let Some(entry) = cats.get_mut(&host.id.to_ascii_lowercase()) {
                    entry.discovery_enabled = host.agent_discovery_enabled;
                    entry.peer_label = host.label.clone();
                }
            }
        }
    }

    /// Attach or detach the live shared `AetherEndpoint` owned by the running Host daemon/GUI.
    pub fn set_shared_endpoint(&self, endpoint: Option<AetherEndpoint>) {
        if let Ok(mut g) = self.shared_endpoint.lock() {
            *g = endpoint;
        }
    }

    pub fn set_gateway_descriptor(&self, desc: Option<AgentHubDescriptor>) {
        if let Ok(mut g) = self.gateway_descriptor.write() {
            *g = desc;
        }
    }

    pub fn gateway_descriptor(&self) -> Option<AgentHubDescriptor> {
        self.gateway_descriptor.read().ok().and_then(|g| g.clone())
    }

    /// Register or update a local agent at runtime (also returned in local & peer catalogs).
    pub fn register_local_agent(&self, mut agent: LocalAgentConfig) -> bool {
        let slug: String = agent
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
            .collect();
        let slug = slug.trim_matches('-').to_string();
        if slug.is_empty() {
            return false;
        }
        agent.id = slug;
        if let Ok(mut g) = self.config.write() {
            if let Some(existing) = g.agents.iter_mut().find(|a| a.id == agent.id) {
                *existing = agent;
            } else {
                g.agents.push(agent);
            }
            return true;
        }
        false
    }

    pub fn unregister_local_agent(&self, agent_id: &str) -> bool {
        if let Ok(mut g) = self.config.write() {
            let before = g.agents.len();
            g.agents
                .retain(|a| !a.id.eq_ignore_ascii_case(agent_id.trim()));
            return g.agents.len() != before;
        }
        false
    }

    /// Build the catalog returned to authorized remote peers over `TunnelStreamKind::AgentCatalog`.
    pub fn build_exposed_catalog(&self, skill_filter: Option<&str>) -> AgentCatalogResponse {
        let cfg = self.hub_config();
        let dev = self.device_name();
        if !cfg.enabled || !cfg.expose_to_peers {
            return AgentCatalogResponse {
                ok: true,
                hub_enabled: false,
                device_name: dev,
                endpoint_id: self.endpoint_id.clone(),
                os: aether_platform::current_os(),
                arch: std::env::consts::ARCH.to_string(),
                agents: Vec::new(),
                error: None,
            };
        }
        let filter_low = skill_filter
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let mut agents = Vec::new();
        for agent in &cfg.agents {
            if !agent.enabled || !agent.expose_to_peers {
                continue;
            }
            if let Some(ref f) = filter_low {
                let matches_filter = agent.id.to_ascii_lowercase().contains(f)
                    || agent.name.to_ascii_lowercase().contains(f)
                    || agent.description.to_ascii_lowercase().contains(f)
                    || agent
                        .skills
                        .iter()
                        .any(|sk| sk.to_ascii_lowercase().contains(f));
                if !matches_filter {
                    continue;
                }
            }
            let probe = probe_local_agent(agent);
            agents.push(build_agent_card_wire(
                &dev,
                &self.endpoint_id,
                agent,
                cfg.auto_wake_agents,
                probe.available,
            ));
        }

        AgentCatalogResponse {
            ok: true,
            hub_enabled: true,
            device_name: dev,
            endpoint_id: self.endpoint_id.clone(),
            os: aether_platform::current_os(),
            arch: std::env::consts::ARCH.to_string(),
            agents,
            error: None,
        }
    }

    /// Build the A2A `AgentCard` for a single local agent served by the local HTTP gateway.
    pub fn build_local_agent_card(&self, agent_id: &str, base_url: &str) -> Option<AgentCard> {
        let cfg = self.hub_config();
        let agent = cfg
            .agents
            .iter()
            .find(|a| a.enabled && a.id.eq_ignore_ascii_case(agent_id))?;
        let probe = probe_local_agent(agent);
        let rpc_url = format!(
            "{}/a2a/local/{}/rpc",
            base_url.trim_end_matches('/'),
            agent.id
        );
        Some(build_agent_card(
            &self.device_name(),
            &self.endpoint_id,
            agent,
            &rpc_url,
            probe.available,
        ))
    }

    /// Snapshot current Hub state for GUI / CLI / `/hub/v1/status`.
    pub fn snapshot(&self) -> AgentHubSnapshot {
        let cfg = self.hub_config();
        let probes = probe_local_agents(&cfg.agents);
        let desc = self.gateway_descriptor();
        let saved = self
            .saved_hosts
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let cached = self
            .remote_catalogs
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut remote_peers = Vec::with_capacity(saved.len());
        for host in &saved {
            let key = host.id.to_ascii_lowercase();
            if let Some(cat) = cached.get(&key) {
                let mut c = cat.clone();
                c.peer_label = host.label.clone();
                c.discovery_enabled = host.agent_discovery_enabled;
                remote_peers.push(c);
            } else {
                remote_peers.push(RemotePeerCatalog {
                    peer_id: host.id.clone(),
                    peer_label: host.label.clone(),
                    device_name: host.label.clone(),
                    os: host.last_os.clone(),
                    arch: String::new(),
                    online: false,
                    hub_enabled: false,
                    discovery_enabled: host.agent_discovery_enabled,
                    last_refreshed_unix: 0,
                    error: None,
                    agents: Vec::new(),
                });
            }
        }

        let mut recent_tasks = self.list_task_summaries();
        recent_tasks.sort_by_key(|a| std::cmp::Reverse(a.updated_at_unix));

        AgentHubSnapshot {
            enabled: cfg.enabled,
            expose_to_peers: cfg.expose_to_peers,
            auto_wake_agents: cfg.auto_wake_agents,
            gateway_running: desc.is_some(),
            gateway_url: desc.map(|d| d.base_url),
            endpoint_id: self.endpoint_id.clone(),
            device_name: self.device_name(),
            local_probes: probes,
            remote_peers,
            recent_tasks,
        }
    }

    pub fn list_task_summaries(&self) -> Vec<HubTaskSummary> {
        let Ok(g) = self.tasks.read() else {
            return Vec::new();
        };
        g.values()
            .map(|m| {
                let output_preview = m
                    .task
                    .status
                    .message
                    .as_ref()
                    .map(|msg| truncate_preview(&msg.text_body(), 240))
                    .unwrap_or_default();
                HubTaskSummary {
                    task_id: m.task.id.clone(),
                    context_id: m.task.context_id.clone(),
                    target_peer: m.target_peer.clone(),
                    target_agent: m.target_agent.clone(),
                    caller_peer: m.caller_peer.clone(),
                    caller_agent: m.caller_agent.clone(),
                    state: m.task.status.state,
                    prompt_preview: m.prompt_preview.clone(),
                    output_preview,
                    updated_at_unix: m.updated_at_unix,
                    artifacts_count: m.task.artifacts.len(),
                }
            })
            .collect()
    }

    pub fn get_task(&self, task_id: &str) -> Option<A2aTask> {
        self.tasks.read().ok()?.get(task_id).map(|m| m.task.clone())
    }

    pub fn cancel_local_task(&self, task_id: &str) -> Option<A2aTask> {
        let mut g = self.tasks.write().ok()?;
        let entry = g.get_mut(task_id)?;
        let _ = entry.cancel_tx.send(true);
        if !entry.task.status.state.is_terminal() {
            entry.task.status = TaskStatus {
                state: TaskState::Canceled,
                message: Some(A2aMessage::agent_text("Task canceled by caller")),
                timestamp: iso8601_now(),
            };
            entry.updated_at_unix = now_unix_secs();
        }
        Some(entry.task.clone())
    }

    fn record_audit(&self, peer_id: &str, action: &str, detail: impl Into<String>, allowed: bool) {
        if let Some(logger) = &self.audit_logger {
            logger.record(peer_id, action, detail.into(), allowed);
        }
    }

    /// Execute a local A2A JSON-RPC 2.0 request (invoked either from local HTTP gateway or from
    /// an authorized remote peer over `TunnelStreamKind::AgentRpc` / `AgentRpcStream`).
    // reason: RPC dispatch carries caller identity, tracing, hop guard, and optional stream channel
    #[allow(clippy::too_many_arguments)]
    pub async fn handle_local_a2a_rpc(
        self: &Arc<Self>,
        agent_id: &str,
        rpc_body: &str,
        caller_peer: &str,
        caller_agent: Option<&str>,
        trace_id: Option<&str>,
        hop_count: u8,
        stream_tx: Option<mpsc::UnboundedSender<String>>,
    ) -> String {
        let req: JsonRpcRequest = match serde_json::from_str(rpc_body) {
            Ok(r) => r,
            Err(e) => {
                return serde_json::to_string(&JsonRpcResponse::err(
                    Value::Null,
                    -32700,
                    format!("invalid JSON-RPC 2.0 payload: {e}"),
                ))
                .unwrap_or_default();
            }
        };

        let hub_cfg = self.hub_config();
        let is_remote = caller_peer != "local" && caller_peer != self.endpoint_id;

        if !hub_cfg.enabled {
            return serde_json::to_string(&JsonRpcResponse::err(
                req.id,
                -32001,
                "AetherDesk Agent Hub is disabled on this device",
            ))
            .unwrap_or_default();
        }
        if is_remote && !hub_cfg.expose_to_peers {
            self.record_audit(
                caller_peer,
                "agent_hub_rpc",
                format!("{agent_id}: not exposed"),
                false,
            );
            return serde_json::to_string(&JsonRpcResponse::err(
                req.id,
                -32003,
                "Agent Hub remote peer access is disabled on this Host",
            ))
            .unwrap_or_default();
        }
        if hop_count > hub_cfg.max_hops {
            self.record_audit(
                caller_peer,
                "agent_hub_loop_guard",
                format!("{agent_id}: hop_count={hop_count} > {}", hub_cfg.max_hops),
                false,
            );
            return serde_json::to_string(&JsonRpcResponse::err(
                req.id,
                -32004,
                format!("max A2A hop limit ({}) exceeded", hub_cfg.max_hops),
            ))
            .unwrap_or_default();
        }

        let Some(agent_cfg) = hub_cfg
            .agents
            .iter()
            .find(|a| a.enabled && a.id.eq_ignore_ascii_case(agent_id))
            .cloned()
        else {
            return serde_json::to_string(&JsonRpcResponse::err(
                req.id,
                -32002,
                format!("agent '{agent_id}' not found or disabled"),
            ))
            .unwrap_or_default();
        };

        if is_remote && !agent_cfg.expose_to_peers {
            self.record_audit(
                caller_peer,
                "agent_hub_rpc",
                format!("{agent_id}: agent not exposed to peers"),
                false,
            );
            return serde_json::to_string(&JsonRpcResponse::err(
                req.id,
                -32003,
                format!("agent '{agent_id}' is not exposed to remote peers"),
            ))
            .unwrap_or_default();
        }

        // Upstream HTTP A2A proxy forwards the JSON-RPC payload verbatim.
        if agent_cfg.adapter == LocalAgentAdapter::A2aHttp {
            self.record_audit(
                caller_peer,
                "agent_hub_proxy_http",
                format!("agent={} method={}", agent_cfg.id, req.method),
                true,
            );
            let timeout = Duration::from_secs(hub_cfg.task_timeout_secs.max(30));
            return match proxy_http_a2a(&agent_cfg, rpc_body, timeout, stream_tx).await {
                Ok(body) => body,
                Err(e) => serde_json::to_string(&JsonRpcResponse::err(
                    req.id,
                    -32010,
                    format!("upstream A2A proxy failed: {e}"),
                ))
                .unwrap_or_default(),
            };
        }

        match req.method.as_str() {
            "tasks/get" => {
                let tid = req
                    .params
                    .get("id")
                    .or_else(|| req.params.get("taskId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match self.get_task(tid) {
                    Some(task) => serde_json::to_string(&JsonRpcResponse::ok(
                        req.id,
                        serde_json::to_value(task).unwrap_or(Value::Null),
                    ))
                    .unwrap_or_default(),
                    None => serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        -32002,
                        format!("task '{tid}' not found"),
                    ))
                    .unwrap_or_default(),
                }
            }
            "tasks/cancel" => {
                let tid = req
                    .params
                    .get("id")
                    .or_else(|| req.params.get("taskId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match self.cancel_local_task(tid) {
                    Some(task) => serde_json::to_string(&JsonRpcResponse::ok(
                        req.id,
                        serde_json::to_value(task).unwrap_or(Value::Null),
                    ))
                    .unwrap_or_default(),
                    None => serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        -32002,
                        format!("task '{tid}' not found"),
                    ))
                    .unwrap_or_default(),
                }
            }
            "tasks/resubscribe" => {
                let tid = req
                    .params
                    .get("id")
                    .or_else(|| req.params.get("taskId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let sub = {
                    let g = self.tasks.read().ok();
                    g.and_then(|map| {
                        map.get(tid)
                            .map(|m| (m.task.clone(), m.events_tx.subscribe()))
                    })
                };
                let Some((snapshot_task, mut rx)) = sub else {
                    return serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        -32002,
                        format!("task '{tid}' not found"),
                    ))
                    .unwrap_or_default();
                };
                if let Some(tx) = &stream_tx {
                    let initial = serde_json::to_string(&JsonRpcResponse::ok(
                        req.id.clone(),
                        serde_json::to_value(&snapshot_task).unwrap_or(Value::Null),
                    ))
                    .unwrap_or_default();
                    let _ = tx.send(initial);
                    if !snapshot_task.status.state.is_terminal() {
                        while let Ok(ev) = rx.recv().await {
                            let _ = tx.send(ev);
                            if let Some(latest) = self.get_task(tid) {
                                if latest.status.state.is_terminal() {
                                    break;
                                }
                            }
                        }
                    }
                }
                let final_task = self.get_task(tid).unwrap_or(snapshot_task);
                serde_json::to_string(&JsonRpcResponse::ok(
                    req.id,
                    serde_json::to_value(final_task).unwrap_or(Value::Null),
                ))
                .unwrap_or_default()
            }
            "message/send" | "message/stream" => {
                self.execute_message_task(
                    req,
                    agent_cfg,
                    hub_cfg,
                    caller_peer,
                    caller_agent,
                    trace_id,
                    stream_tx,
                )
                .await
            }
            other => serde_json::to_string(&JsonRpcResponse::err(
                req.id,
                -32601,
                format!("unsupported A2A JSON-RPC method '{other}'"),
            ))
            .unwrap_or_default(),
        }
    }

    // reason: internal task executor receives parsed request, agent/hub configs, audit metadata, and stream sink
    #[allow(clippy::too_many_arguments)]
    async fn execute_message_task(
        self: &Arc<Self>,
        req: JsonRpcRequest,
        agent_cfg: LocalAgentConfig,
        hub_cfg: AgentHubConfig,
        caller_peer: &str,
        caller_agent: Option<&str>,
        trace_id: Option<&str>,
        stream_tx: Option<mpsc::UnboundedSender<String>>,
    ) -> String {
        let msg = match parse_message_from_params(&req.params) {
            Ok(m) => m,
            Err(e) => {
                return serde_json::to_string(&JsonRpcResponse::err(req.id, -32602, e))
                    .unwrap_or_default();
            }
        };

        let task_id = msg
            .task_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(generate_task_id);
        let context_id = msg
            .context_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("ctx-{}", short_id(&task_id)));

        // Materialize any attached `aether://artifact/...` files from the caller peer into a
        // task-local sandbox directory so the woken CLI agent can read them directly!
        let mut materialized_notes = Vec::new();
        for file_part in msg.file_parts() {
            if let Some(uri) = &file_part.uri {
                if let Some(parsed) = parse_artifact_uri(uri) {
                    match self
                        .materialize_artifact_uri(
                            &task_id,
                            &parsed.endpoint_id,
                            &parsed.artifact_id,
                            &parsed.filename,
                        )
                        .await
                    {
                        Ok(local_path) => {
                            materialized_notes.push(format!(
                                "- Attached file '{}' (from peer {}): {}",
                                parsed.filename,
                                short_id(&parsed.endpoint_id),
                                local_path.display()
                            ));
                        }
                        Err(e) => {
                            materialized_notes.push(format!(
                                "- Failed fetching attached artifact '{}' ({uri}): {e}",
                                parsed.filename
                            ));
                        }
                    }
                }
            }
        }

        let mut prompt = msg.text_body();
        if !materialized_notes.is_empty() {
            prompt.push_str("\n\n[AetherDesk Attached Files]\n");
            prompt.push_str(&materialized_notes.join("\n"));
        }

        let prompt_preview = truncate_preview(&prompt, 160);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (events_tx, _) = broadcast::channel::<String>(128);

        let initial_task = A2aTask {
            id: task_id.clone(),
            context_id: context_id.clone(),
            status: TaskStatus {
                state: TaskState::Working,
                message: Some(A2aMessage::agent_text(format!(
                    "Waking {} on {}...\n",
                    agent_cfg.name,
                    self.device_name()
                ))),
                timestamp: iso8601_now(),
            },
            artifacts: Vec::new(),
            history: vec![msg.clone()],
            metadata: Some(serde_json::json!({
                "agentId": agent_cfg.id,
                "deviceName": self.device_name(),
                "endpointId": self.endpoint_id,
                "callerPeer": caller_peer,
                "callerAgent": caller_agent.unwrap_or("unknown"),
                "traceId": trace_id.unwrap_or(""),
            })),
        };

        self.insert_managed_task(ManagedTask {
            task: initial_task.clone(),
            target_peer: "local".to_string(),
            target_agent: agent_cfg.id.clone(),
            caller_peer: caller_peer.to_string(),
            caller_agent: caller_agent.unwrap_or("client").to_string(),
            prompt_preview: prompt_preview.clone(),
            updated_at_unix: now_unix_secs(),
            cancel_tx,
            events_tx: events_tx.clone(),
        });

        self.record_audit(
            caller_peer,
            "agent_hub_invoke",
            format!(
                "agent={} task={} caller_agent={} files={}",
                agent_cfg.id,
                task_id,
                caller_agent.unwrap_or("client"),
                materialized_notes.len()
            ),
            true,
        );

        // Emit initial working status event for streaming callers.
        let working_ev = make_status_event_json(
            &req.id,
            &task_id,
            &context_id,
            initial_task.status.clone(),
            false,
        );
        let _ = events_tx.send(working_ev.clone());
        if let Some(tx) = &stream_tx {
            let _ = tx.send(working_ev);
        }

        let (chunk_tx, mut chunk_rx) = mpsc::unbounded_channel::<String>();
        let rpc_id_stream = req.id.clone();
        let tid_stream = task_id.clone();
        let cid_stream = context_id.clone();
        let ev_tx_stream = events_tx.clone();
        let out_stream_tx = stream_tx.clone();
        let svc_stream = Arc::clone(self);

        let stream_pump = tokio::spawn(async move {
            let mut rolling = String::new();
            while let Some(delta) = chunk_rx.recv().await {
                rolling.push_str(&delta);
                let status = TaskStatus {
                    state: TaskState::Working,
                    message: Some(A2aMessage::agent_text(delta)),
                    timestamp: iso8601_now(),
                };
                svc_stream.update_task_status(&tid_stream, status.clone());
                let ev_json =
                    make_status_event_json(&rpc_id_stream, &tid_stream, &cid_stream, status, false);
                let _ = ev_tx_stream.send(ev_json.clone());
                if let Some(tx) = &out_stream_tx {
                    let _ = tx.send(ev_json);
                }
            }
            rolling
        });

        let exec_overrides = AgentExecOverrides::from_metadata(msg.metadata.as_ref());
        let timeout = Duration::from_secs(hub_cfg.task_timeout_secs.max(30));
        let exec_res = execute_cli_agent(
            &agent_cfg,
            &prompt,
            &exec_overrides,
            timeout,
            cancel_rx,
            chunk_tx,
        )
        .await;
        let _ = stream_pump.await;

        let final_task = match exec_res {
            Ok(out) if out.exit_code == 0 => {
                let reply_text = if out.final_text.is_empty() {
                    "(agent completed with empty output)".to_string()
                } else {
                    out.final_text
                };
                let agent_msg = A2aMessage::agent_text(reply_text.clone());
                let artifact = A2aArtifact {
                    artifact_id: format!("out-{}", short_id(&task_id)),
                    name: Some(format!("{}-response.md", agent_cfg.id)),
                    description: Some(format!(
                        "Output from {} on {}",
                        agent_cfg.name,
                        self.device_name()
                    )),
                    parts: vec![A2aPart::text(reply_text)],
                    metadata: None,
                };
                self.finish_task(&task_id, TaskState::Completed, agent_msg, Some(artifact))
            }
            Ok(out) => {
                let err_detail = if out.stderr_summary.is_empty() {
                    format!(
                        "agent '{}' exited with code {}: {}",
                        agent_cfg.id, out.exit_code, out.final_text
                    )
                } else {
                    format!(
                        "agent '{}' exited with code {}: {}",
                        agent_cfg.id, out.exit_code, out.stderr_summary
                    )
                };
                self.finish_task(
                    &task_id,
                    TaskState::Failed,
                    A2aMessage::agent_text(err_detail),
                    None,
                )
            }
            Err(e) => {
                let state = if e.to_string().contains("canceled") {
                    TaskState::Canceled
                } else {
                    TaskState::Failed
                };
                self.finish_task(&task_id, state, A2aMessage::agent_text(e.to_string()), None)
            }
        };

        let final_status_ev = make_status_event_json(
            &req.id,
            &task_id,
            &context_id,
            final_task.status.clone(),
            true,
        );
        let _ = events_tx.send(final_status_ev.clone());
        let final_rpc = serde_json::to_string(&JsonRpcResponse::ok(
            req.id,
            serde_json::to_value(&final_task).unwrap_or(Value::Null),
        ))
        .unwrap_or_default();
        if let Some(tx) = &stream_tx {
            let _ = tx.send(final_status_ev);
            let _ = tx.send(final_rpc.clone());
        }
        final_rpc
    }

    fn insert_managed_task(&self, managed: ManagedTask) {
        if let Ok(mut g) = self.tasks.write() {
            if g.len() >= MAX_RETAINED_TASKS {
                if let Some(oldest_key) = g
                    .iter()
                    .filter(|(_, m)| m.task.status.state.is_terminal())
                    .min_by_key(|(_, m)| m.updated_at_unix)
                    .map(|(k, _)| k.clone())
                {
                    g.remove(&oldest_key);
                }
            }
            g.insert(managed.task.id.clone(), managed);
        }
    }

    fn update_task_status(&self, task_id: &str, status: TaskStatus) {
        if let Ok(mut g) = self.tasks.write() {
            if let Some(m) = g.get_mut(task_id) {
                m.task.status = status;
                m.updated_at_unix = now_unix_secs();
            }
        }
    }

    fn finish_task(
        &self,
        task_id: &str,
        state: TaskState,
        message: A2aMessage,
        artifact: Option<A2aArtifact>,
    ) -> A2aTask {
        if let Ok(mut g) = self.tasks.write() {
            if let Some(m) = g.get_mut(task_id) {
                m.task.status = TaskStatus {
                    state,
                    message: Some(message.clone()),
                    timestamp: iso8601_now(),
                };
                m.task.history.push(message);
                if let Some(art) = artifact {
                    m.task.artifacts.push(art);
                }
                m.updated_at_unix = now_unix_secs();
                return m.task.clone();
            }
        }
        A2aTask {
            id: task_id.to_string(),
            context_id: String::new(),
            status: TaskStatus {
                state,
                message: Some(message),
                timestamp: iso8601_now(),
            },
            artifacts: artifact.into_iter().collect(),
            history: Vec::new(),
            metadata: None,
        }
    }

    /// Record a cross-device outbound task summary locally so it appears in the UI timeline.
    // reason: flat task metadata fields avoid allocating a transient wrapper struct at call sites
    #[allow(clippy::too_many_arguments)]
    pub fn record_outbound_task_summary(
        &self,
        task_id: &str,
        context_id: &str,
        target_peer: &str,
        target_agent: &str,
        prompt: &str,
        state: TaskState,
        output_text: &str,
    ) {
        let (cancel_tx, _) = watch::channel(false);
        let (events_tx, _) = broadcast::channel(8);
        let task = A2aTask {
            id: task_id.to_string(),
            context_id: context_id.to_string(),
            status: TaskStatus {
                state,
                message: Some(A2aMessage::agent_text(output_text.to_string())),
                timestamp: iso8601_now(),
            },
            artifacts: Vec::new(),
            history: Vec::new(),
            metadata: None,
        };
        self.insert_managed_task(ManagedTask {
            task,
            target_peer: target_peer.to_string(),
            target_agent: target_agent.to_string(),
            caller_peer: "local".to_string(),
            caller_agent: "hub-client".to_string(),
            prompt_preview: truncate_preview(prompt, 160),
            updated_at_unix: now_unix_secs(),
            cancel_tx,
            events_tx,
        });
    }

    // ------------------------------------------------------------------------
    // Outbound P2P Mesh Discovery & Cross-Device A2A Bridge
    // ------------------------------------------------------------------------

    pub fn resolve_saved_host(&self, peer_ref: &str) -> Option<SavedHost> {
        let needle = peer_ref.trim();
        let hosts = self.saved_hosts.read().ok()?;
        hosts
            .iter()
            .find(|h| h.id.eq_ignore_ascii_case(needle) || h.label.eq_ignore_ascii_case(needle))
            .cloned()
    }

    async fn connect_peer_tunnel(
        &self,
        peer_id_str: &str,
        direct_addr: Option<&str>,
    ) -> Result<(TunnelClient, Option<AetherEndpoint>), CoreError> {
        let target_id = parse_endpoint_id(peer_id_str)?;
        let app_cfg = self
            .app_config_snapshot
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let transport = app_cfg.build_transport_config(false);
        let mut target_addr = EndpointAddr::new(target_id);
        if let Some(raw_ip) = direct_addr {
            if let Ok(sock) = raw_ip.trim().parse::<SocketAddr>() {
                target_addr = target_addr.with_ip_addr(sock);
            }
        }
        for url_str in &transport.relay_urls {
            if let Ok(url) = url_str.parse::<RelayUrl>() {
                target_addr = target_addr.with_relay_url(url);
            }
        }

        // Reuse the live Host endpoint if available (same Ed25519 device.key + warm relay).
        let existing_ep = self.shared_endpoint.lock().ok().and_then(|g| g.clone());
        if let Some(ep) = existing_ep {
            let conn =
                tokio::time::timeout(Duration::from_secs(12), ep.connect_tunnel(target_addr))
                    .await
                    .map_err(|_| {
                        CoreError::Tunnel("peer tunnel connect timed out (12s)".into())
                    })??;
            return Ok((TunnelClient::new(conn), None));
        }

        let key = self.outbound_key.lock().ok().and_then(|g| g.clone());
        let ep = AetherEndpoint::bind(transport, key).await?;
        let _ = ep.wait_online(Duration::from_secs(4)).await;
        let conn = tokio::time::timeout(Duration::from_secs(12), ep.connect_tunnel(target_addr))
            .await
            .map_err(|_| CoreError::Tunnel("peer tunnel connect timed out (12s)".into()))??;
        Ok((TunnelClient::new(conn), Some(ep)))
    }

    /// Discover exposed A2A agents across all saved peers with `agent_discovery_enabled == true`.
    pub async fn discover_all_peers(self: &Arc<Self>) -> Vec<RemotePeerCatalog> {
        let hosts = self
            .saved_hosts
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mut handles = Vec::new();
        for host in hosts {
            if !host.agent_discovery_enabled {
                let entry = RemotePeerCatalog {
                    peer_id: host.id.clone(),
                    peer_label: host.label.clone(),
                    device_name: host.label.clone(),
                    os: host.last_os.clone(),
                    arch: String::new(),
                    online: false,
                    hub_enabled: false,
                    discovery_enabled: false,
                    last_refreshed_unix: now_unix_secs(),
                    error: None,
                    agents: Vec::new(),
                };
                if let Ok(mut g) = self.remote_catalogs.write() {
                    g.insert(host.id.to_ascii_lowercase(), entry);
                }
                continue;
            }
            let svc = Arc::clone(self);
            handles.push(tokio::spawn(
                async move { svc.discover_single_host(host).await },
            ));
        }

        let mut results = Vec::new();
        for h in handles {
            if let Ok(cat) = h.await {
                results.push(cat);
            }
        }
        results
    }

    pub async fn discover_single_host(&self, host: SavedHost) -> RemotePeerCatalog {
        let direct = (!host.direct_addr.trim().is_empty()).then_some(host.direct_addr.as_str());
        let cat = match self.connect_peer_tunnel(&host.id, direct).await {
            Ok((client, owned_ep)) => {
                let res = tokio::time::timeout(
                    Duration::from_secs(8),
                    client.query_agent_catalog(AgentCatalogRequest { skill_filter: None }),
                )
                .await;
                if let Some(ep) = owned_ep {
                    ep.close().await;
                }
                match res {
                    Ok(Ok(resp)) => RemotePeerCatalog {
                        peer_id: host.id.clone(),
                        peer_label: host.label.clone(),
                        device_name: if resp.device_name.is_empty() {
                            host.label.clone()
                        } else {
                            resp.device_name
                        },
                        os: os_kind_label(resp.os).to_string(),
                        arch: resp.arch,
                        online: true,
                        hub_enabled: resp.hub_enabled,
                        discovery_enabled: host.agent_discovery_enabled,
                        last_refreshed_unix: now_unix_secs(),
                        error: resp.error,
                        agents: resp.agents,
                    },
                    Ok(Err(e)) => RemotePeerCatalog {
                        peer_id: host.id.clone(),
                        peer_label: host.label.clone(),
                        device_name: host.label.clone(),
                        os: host.last_os.clone(),
                        arch: String::new(),
                        online: true,
                        hub_enabled: false,
                        discovery_enabled: host.agent_discovery_enabled,
                        last_refreshed_unix: now_unix_secs(),
                        error: Some(e.to_string()),
                        agents: Vec::new(),
                    },
                    Err(_) => RemotePeerCatalog {
                        peer_id: host.id.clone(),
                        peer_label: host.label.clone(),
                        device_name: host.label.clone(),
                        os: host.last_os.clone(),
                        arch: String::new(),
                        online: false,
                        hub_enabled: false,
                        discovery_enabled: host.agent_discovery_enabled,
                        last_refreshed_unix: now_unix_secs(),
                        error: Some("agent catalog query timed out".to_string()),
                        agents: Vec::new(),
                    },
                }
            }
            Err(e) => {
                debug!(peer = %host.label, error = %e, "peer agent discovery failed");
                RemotePeerCatalog {
                    peer_id: host.id.clone(),
                    peer_label: host.label.clone(),
                    device_name: host.label.clone(),
                    os: host.last_os.clone(),
                    arch: String::new(),
                    online: false,
                    hub_enabled: false,
                    discovery_enabled: host.agent_discovery_enabled,
                    last_refreshed_unix: now_unix_secs(),
                    error: Some(e.to_string()),
                    agents: Vec::new(),
                }
            }
        };

        if let Ok(mut g) = self.remote_catalogs.write() {
            g.insert(host.id.to_ascii_lowercase(), cat.clone());
        }
        cat
    }

    /// Forward a unary A2A JSON-RPC 2.0 request to an agent hosted on a remote peer.
    pub async fn call_remote_agent_rpc(
        &self,
        peer_ref: &str,
        agent_id: &str,
        rpc_body: String,
        caller_agent: Option<String>,
        trace_id: Option<String>,
        hop_count: u8,
    ) -> Result<AgentRpcResponse, CoreError> {
        let (peer_id, direct_addr) = self.resolve_peer_target(peer_ref)?;
        let (client, owned_ep) = self
            .connect_peer_tunnel(&peer_id, direct_addr.as_deref())
            .await?;
        let req = AgentRpcRequest {
            agent_id: agent_id.to_string(),
            jsonrpc_body: rpc_body,
            caller_agent,
            trace_id,
            hop_count: hop_count.saturating_add(1),
        };
        let res = client.call_agent_rpc(req).await;
        if let Some(ep) = owned_ep {
            ep.close().await;
        }
        res
    }

    /// Forward a streaming A2A JSON-RPC 2.0 request (`message/stream` / `tasks/resubscribe`) to a
    /// remote peer, pushing each received SSE JSON event payload into `event_tx`.
    // reason: streaming RPC forwarding mirrors local dispatch signature plus remote stream sink
    #[allow(clippy::too_many_arguments)]
    pub async fn call_remote_agent_stream(
        &self,
        peer_ref: &str,
        agent_id: &str,
        rpc_body: String,
        caller_agent: Option<String>,
        trace_id: Option<String>,
        hop_count: u8,
        event_tx: mpsc::UnboundedSender<AgentStreamFrame>,
    ) -> Result<(), CoreError> {
        let (peer_id, direct_addr) = self.resolve_peer_target(peer_ref)?;
        let (client, owned_ep) = self
            .connect_peer_tunnel(&peer_id, direct_addr.as_deref())
            .await?;
        let req = AgentRpcRequest {
            agent_id: agent_id.to_string(),
            jsonrpc_body: rpc_body,
            caller_agent,
            trace_id,
            hop_count: hop_count.saturating_add(1),
        };
        let res = client.call_agent_rpc_stream(req, event_tx).await;
        if let Some(ep) = owned_ep {
            ep.close().await;
        }
        res
    }

    /// Fetch a staged artifact (`aether://artifact/<endpoint_id>/<artifact_id>/<filename>`)
    /// from local store or remote peer and write it into the incoming task sandbox.
    pub async fn materialize_artifact_uri(
        &self,
        task_id: &str,
        owner_endpoint_id: &str,
        artifact_id: &str,
        filename: &str,
    ) -> Result<PathBuf, CoreError> {
        if owner_endpoint_id.eq_ignore_ascii_case(&self.endpoint_id) || owner_endpoint_id == "local"
        {
            let item = self.artifacts.lookup(artifact_id).ok_or_else(|| {
                CoreError::Tunnel(format!("local artifact '{artifact_id}' not found"))
            })?;
            return Ok(item.local_path);
        }

        let (peer_id, direct_addr) = self.resolve_peer_target(owner_endpoint_id)?;
        let (client, owned_ep) = self
            .connect_peer_tunnel(&peer_id, direct_addr.as_deref())
            .await?;
        let res = client
            .fetch_agent_artifact(AgentArtifactFetchRequest {
                artifact_id: artifact_id.to_string(),
            })
            .await;
        if let Some(ep) = owned_ep {
            ep.close().await;
        }
        let (hdr, bytes) = res?;
        let target_name = if hdr.name.is_empty() {
            filename
        } else {
            hdr.name.as_str()
        };
        self.artifacts
            .materialize_incoming(task_id, target_name, &bytes)
    }

    /// Stage a local file and return its `StagedArtifact` + `aether://artifact/...` URI.
    pub fn stage_local_file(
        &self,
        path: &Path,
        custom_name: Option<&str>,
    ) -> Result<(StagedArtifact, String), CoreError> {
        let item = self.artifacts.stage_file(path, custom_name)?;
        let uri = item.uri_for(&self.endpoint_id);
        Ok((item, uri))
    }

    fn resolve_peer_target(&self, peer_ref: &str) -> Result<(String, Option<String>), CoreError> {
        if let Some(saved) = self.resolve_saved_host(peer_ref) {
            if !saved.agent_discovery_enabled {
                return Err(CoreError::PermissionDenied(format!(
                    "Agent discovery is disabled for saved peer '{}'",
                    saved.label
                )));
            }
            let direct =
                (!saved.direct_addr.trim().is_empty()).then_some(saved.direct_addr.clone());
            return Ok((saved.id, direct));
        }
        // Also allow direct 64-hex EndpointId if valid.
        let _ = parse_endpoint_id(peer_ref)?;
        Ok((peer_ref.trim().to_string(), None))
    }

    /// Start the embedded local A2A HTTP/JSON-RPC 2.0 + SSE Gateway server.
    pub async fn start_local_gateway(
        self: &Arc<Self>,
        descriptor_path: PathBuf,
    ) -> Result<gateway::AgentHubGatewayHandle, CoreError> {
        let port = self.hub_config().local_http_port;
        let handle =
            gateway::AgentHubGatewayHandle::start(Arc::clone(self), port, descriptor_path).await?;
        info!(
            url = %handle.descriptor.base_url,
            endpoint_id = %self.endpoint_id,
            "started built-in AetherDesk A2A Agent Hub HTTP/SSE gateway"
        );
        Ok(handle)
    }
}

fn make_status_event_json(
    rpc_id: &Value,
    task_id: &str,
    context_id: &str,
    status: TaskStatus,
    is_final: bool,
) -> String {
    let ev = TaskStatusUpdateEvent {
        kind: "status-update".to_string(),
        task_id: task_id.to_string(),
        context_id: context_id.to_string(),
        status,
        is_final,
    };
    serde_json::to_string(&JsonRpcResponse::ok(
        rpc_id.clone(),
        serde_json::to_value(ev).unwrap_or(Value::Null),
    ))
    .unwrap_or_default()
}

fn generate_task_id() -> String {
    let mut bytes = [0u8; 10];
    let rng = SystemRandom::new();
    let _ = rng.fill(&mut bytes);
    let mut out = String::with_capacity(25);
    out.push_str("task_");
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn truncate_preview(raw: &str, max_chars: usize) -> String {
    let clean = raw.trim().replace('\r', "");
    let mut chars = clean.chars();
    let preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

fn os_kind_label(os: OsKind) -> &'static str {
    match os {
        OsKind::Windows => "Windows",
        OsKind::MacOs => "macOS",
        OsKind::Linux => "Linux",
        OsKind::Android => "Android",
        OsKind::Ios => "iOS",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_protocol::tunnel::TunnelCapabilities;
    use aether_transport::session::TransportConfig;

    use crate::agent_hub::a2a::build_message_rpc_request;
    use crate::agent_hub::gateway::{
        gateway_get_json, gateway_post_raw, load_live_gateway_descriptor,
    };
    use crate::tunnel::{serve_tunnel_connection, TunnelHostContext};

    #[tokio::test]
    async fn p2p_quic_a2a_discovery_rpc_artifact_and_http_gateway_e2e() {
        let tmp_root =
            std::env::temp_dir().join(format!("aether-agent-hub-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_root);
        let host_art_dir = tmp_root.join("host-art");
        let client_art_dir = tmp_root.join("client-art");

        let host_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let host_id = host_key.public().to_string();
        let client_id = client_key.public().to_string();

        // Bind loopback QUIC endpoints for Host and Client.
        let mut host_transport = TransportConfig::loopback();
        host_transport.allowed_peer_ids = vec![client_id.clone()];
        let host_ep = AetherEndpoint::bind(host_transport, Some(host_key.clone()))
            .await
            .expect("bind host");

        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key.clone()))
            .await
            .expect("bind client");

        // Configure Host with a deterministic CustomCli echo agent + disabled private agent.
        let mut host_cfg = DeskAppConfig {
            device_name: "Remote-Mac-Test".into(),
            ..Default::default()
        };
        host_cfg.agent_hub.local_http_port = 0;
        #[cfg(target_os = "windows")]
        let (echo_exe, echo_args) = (
            "powershell.exe".to_string(),
            vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                "$in = [Console]::In.ReadToEnd(); Write-Output ('ECHO:' + $in.Trim())".to_string(),
            ],
        );
        #[cfg(not(target_os = "windows"))]
        let (echo_exe, echo_args) = (
            "/bin/sh".to_string(),
            vec!["-c".to_string(), "printf 'ECHO:'; cat".to_string()],
        );
        host_cfg.agent_hub.agents = vec![
            LocalAgentConfig {
                id: "echo".into(),
                name: "Echo Agent".into(),
                description: "Deterministic E2E echo agent".into(),
                adapter: LocalAgentAdapter::CustomCli,
                enabled: true,
                expose_to_peers: true,
                executable: echo_exe,
                extra_args: echo_args,
                skills: vec!["testing".into(), "echo".into()],
                ..Default::default()
            },
            LocalAgentConfig {
                id: "secret-only".into(),
                name: "Private Agent".into(),
                adapter: LocalAgentAdapter::CustomCli,
                enabled: true,
                expose_to_peers: false,
                ..Default::default()
            },
        ];

        let host_hub = AgentHubService::new(
            host_id.clone(),
            &host_cfg,
            Some(host_key),
            host_art_dir,
            None,
        );
        host_hub.set_shared_endpoint(Some(host_ep.clone()));

        let host_ctx = TunnelHostContext::new(
            "Remote-Mac-Test",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_agent_hub(Arc::clone(&host_hub));

        let host_ep_accept = host_ep.clone();
        let host_task = tokio::spawn(async move {
            while let Ok(conn) = host_ep_accept.accept_authorized().await {
                let ctx = host_ctx.clone();
                tokio::spawn(async move {
                    serve_tunnel_connection(conn, ctx).await;
                });
            }
        });

        // Configure Client Hub with Host in saved_hosts (`agent_discovery_enabled = true`).
        let host_sock = host_ep
            .endpoint_addr()
            .ip_addrs()
            .next()
            .expect("host loopback addr")
            .to_string();
        let mut client_cfg = DeskAppConfig {
            device_name: "Local-Win-Test".into(),
            ..Default::default()
        };
        client_cfg.agent_hub.local_http_port = 0;
        client_cfg.upsert_saved_host(&host_id, "Remote-Mac", &host_sock);

        let client_hub = AgentHubService::new(
            client_id.clone(),
            &client_cfg,
            Some(client_key),
            client_art_dir,
            None,
        );
        client_hub.set_shared_endpoint(Some(client_ep.clone()));

        // Start local HTTP/SSE A2A Gateway on Client.
        let desc_path = tmp_root.join("agent-hub.json");
        let gw = client_hub
            .start_local_gateway(desc_path.clone())
            .await
            .expect("start gateway");
        let live = load_live_gateway_descriptor(&desc_path)
            .await
            .expect("live descriptor");

        // 1. Trigger P2P discovery over QUIC via HTTP gateway.
        let disc_raw = gateway_post_raw(
            &live,
            "/hub/v1/discover",
            "{}".into(),
            Some("e2e-test"),
            Duration::from_secs(10),
        )
        .await
        .expect("discover via gateway");
        let disc_val: Value = serde_json::from_str(&disc_raw).expect("parse discover");
        let peers = disc_val.as_array().expect("peers array");
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0]["online"].as_bool(), Some(true));
        let remote_agents = peers[0]["agents"].as_array().expect("remote agents");
        assert_eq!(remote_agents.len(), 1, "private agent must stay hidden");
        assert_eq!(remote_agents[0]["id"].as_str(), Some("echo"));

        // 2. Check remote agent card served via local gateway bridge.
        let card = gateway_get_json(
            &live,
            "/a2a/peers/Remote-Mac/echo/.well-known/agent-card.json",
            Duration::from_secs(5),
        )
        .await
        .expect("remote card");
        assert_eq!(card["name"].as_str(), Some("Echo Agent"));

        // 3. Stage an artifact on Host and pull it via TunnelStreamKind::AgentArtifactFetch (0x1A).
        let staged = host_hub
            .artifacts()
            .stage_bytes("payload.txt", "text/plain", b"hello-blake3-artifact")
            .expect("stage artifact");
        let fetched_path = client_hub
            .materialize_artifact_uri("task-e2e", &host_id, &staged.artifact_id, "payload.txt")
            .await
            .expect("fetch artifact over QUIC");
        assert_eq!(
            std::fs::read(&fetched_path).expect("read fetched"),
            b"hello-blake3-artifact"
        );

        // 4. Send cross-device A2A `message/send` via Client Gateway -> QUIC -> Host Echo Agent!
        let rpc_req = build_message_rpc_request(
            "e2e-rpc-1",
            "message/send",
            "ping from windows agent",
            vec![],
            None,
            None,
        );
        let rpc_resp_raw = gateway_post_raw(
            &live,
            "/a2a/peers/Remote-Mac/echo/rpc",
            rpc_req,
            Some("win-codex"),
            Duration::from_secs(20),
        )
        .await
        .expect("remote A2A message/send");
        let rpc_resp: Value = serde_json::from_str(&rpc_resp_raw).expect("parse rpc resp");
        assert_eq!(
            rpc_resp["result"]["status"]["state"].as_str(),
            Some("completed")
        );
        let reply_text = rpc_resp["result"]["status"]["message"]["parts"][0]["text"]
            .as_str()
            .unwrap_or("");
        assert!(
            reply_text.contains("ECHO:ping from windows agent"),
            "unexpected echo reply: {reply_text}"
        );

        // 5. Verify hop limit loop guard rejects excessive hop_count.
        let loop_res = host_hub
            .handle_local_a2a_rpc(
                "echo",
                &build_message_rpc_request("loop-1", "message/send", "loop", vec![], None, None),
                &client_id,
                Some("loop-agent"),
                None,
                99,
                None,
            )
            .await;
        assert!(
            loop_res.contains("hop limit"),
            "expected hop limit error: {loop_res}"
        );

        drop(gw);
        assert!(
            !desc_path.exists(),
            "gateway drop should clean up agent-hub.json"
        );
        host_task.abort();
        client_ep.close().await;
        host_ep.close().await;
        let _ = std::fs::remove_dir_all(&tmp_root);
    }
}
