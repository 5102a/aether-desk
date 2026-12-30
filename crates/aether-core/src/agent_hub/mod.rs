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
pub mod access;
pub mod adapters;
pub mod approval;
pub mod artifacts;
pub mod dispatch;
pub mod gateway;
pub mod harness_discovery;
pub mod interop;
pub mod sessions;
pub mod tasks;

use std::collections::{BTreeSet, HashMap};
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
    JsonRpcRequest, JsonRpcResponse, TaskAuthorization, TaskState, TaskStatus,
    TaskStatusUpdateEvent,
};
use crate::agent_hub::access::CallerAccess;
use crate::agent_hub::adapters::{
    execute_cli_agent_approved, probe_local_agent, probe_local_agents, proxy_http_a2a_with_context,
    AgentExecOverrides, LocalAgentProbe,
};
use crate::agent_hub::approval::{
    ApprovalGate, GateError, GatePermit, GateRequest, RiskClassifier,
};
use crate::agent_hub::artifacts::{ArtifactStore, StagedArtifact};
use crate::agent_hub::dispatch::DispatchState;
use crate::agent_hub::sessions::HubSessionRegistry;
use crate::app_config::{
    now_unix_secs, short_id, AgentHubConfig, DeskAppConfig, LocalAgentAdapter, LocalAgentConfig,
    SavedHost,
};
use crate::audit::{AuditLogger, ResilientAuditSink};
use crate::tunnel::TunnelClient;
use crate::CoreError;
use aether_protocol::approval::{
    AgentRpcRequestV2, AgentRpcResponseV2, ApprovalChallenge, ApprovalDecisionPayload,
    ApprovalMode, ApprovalState, ApprovalStatusEvent, ApprovalStatusQuery, CallerKind,
    ConfirmationChannel, HitlErrorCode, RiskTier, AGENT_RPC_V2_VERSION,
};

const MAX_RETAINED_TASKS: usize = 200;

/// Outcome of the atomic task claim performed before artifact materialization/execution.
enum TaskClaimOutcome {
    /// The task id was free (or an existing terminal task was superseded); the task is claimed.
    Claimed,
    /// An equivalent duplicate request found the existing task; return this snapshot as-is.
    Duplicate(Box<A2aTask>),
}

/// Failure modes of the atomic task claim.
enum TaskClaimError {
    /// The caller is neither local nor the recorded owner of the existing task.
    NotOwner(String),
    /// A non-equivalent request targeted an existing non-terminal task id.
    Conflict(String),
    /// The task store lock was poisoned.
    Unavailable(String),
}

/// Whether two inbound task requests carry the same content/params for duplicate-taskId
/// idempotency. Per-request identifiers (`message_id` and the JSON-RPC `id`) are ignored.
fn message_requests_equivalent(existing: &A2aMessage, incoming: &A2aMessage) -> bool {
    existing.role.eq_ignore_ascii_case(&incoming.role)
        && existing.parts == incoming.parts
        && existing.context_id == incoming.context_id
        && existing.task_id == incoming.task_id
        && existing.metadata == incoming.metadata
}

fn owner_peer_from_metadata(meta: &Value) -> Option<String> {
    for key in ["ownerPeerId", "owner_peer_id", "ownerPeer", "owner_peer"] {
        if let Some(s) = meta.get(key).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s.trim().to_string());
            }
        }
    }
    None
}

fn extract_task_id_for_method(method: &str, params: &Value) -> Option<String> {
    let from = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    match method {
        "message/send" | "message/stream" => from(
            params
                .get("message")
                .and_then(|m| m.get("taskId").or_else(|| m.get("task_id"))),
        )
        .or_else(|| from(params.get("taskId").or_else(|| params.get("task_id")))),
        "tasks/get" | "tasks/cancel" | "tasks/resubscribe" => from(
            params
                .get("id")
                .or_else(|| params.get("taskId"))
                .or_else(|| params.get("task_id")),
        ),
        _ => from(params.get("taskId").or_else(|| params.get("task_id")))
            .or_else(|| from(params.get("id"))),
    }
}

fn extract_task_id_from_body(rpc_body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(rpc_body).ok()?;
    let method = v.get("method").and_then(Value::as_str).unwrap_or("");
    let params = v.get("params")?;
    extract_task_id_for_method(method, params)
}

fn extract_rpc_error_status(body: &str) -> (bool, Option<i64>, Option<String>) {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return (
            false,
            None,
            Some("invalid JSON-RPC response body".to_string()),
        );
    };
    let Some(err) = value.get("error") else {
        return (true, None, None);
    };
    let code = err.get("code").and_then(Value::as_i64);
    let message = err
        .get("message")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    (false, code, message)
}

fn jsonrpc_error_with_data(
    id: Value,
    code: i64,
    message: impl Into<String>,
    data: Option<Value>,
) -> String {
    let response = JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(crate::agent_hub::a2a::JsonRpcError {
            code,
            message: message.into(),
            data,
        }),
    };
    serde_json::to_string(&response).unwrap_or_default()
}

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
    owner_peer: Option<String>,
}

/// Observer hook notified by `AgentHubService` when a HITL approval challenge is emitted or a
/// pending approval / active task is canceled.
pub trait ApprovalObserver: Send + Sync {
    fn on_approval_required(&self, challenge: &ApprovalChallenge);
    fn on_cancel_rpc(&self, request_id: &str, task_id: &str, reason: &str);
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
    approval_gate: Arc<ApprovalGate>,
    approval_observer: RwLock<Option<Arc<dyn ApprovalObserver>>>,
    tasks: RwLock<HashMap<String, ManagedTask>>,
    remote_catalogs: RwLock<HashMap<String, RemotePeerCatalog>>,
    /// Explicit selected agent ids (`None` = legacy default: all enabled agents selected).
    agent_selection: RwLock<Option<BTreeSet<String>>>,
    /// Explicit per-caller access grants / revocations (HUB-05).
    caller_access: RwLock<HashMap<String, CallerAccess>>,
    /// Idempotent dispatch cache + in-flight keys under one mutex (HUB-04).
    dispatch_state: Mutex<DispatchState>,
    /// Challenge id -> agent id mapping for approval scope/selection checks (HUB-05).
    challenge_agents: RwLock<HashMap<String, String>>,
    hub_sessions: Arc<Mutex<HubSessionRegistry>>,
}

impl AgentHubService {
    pub fn new(
        endpoint_id: String,
        cfg: &DeskAppConfig,
        outbound_key: Option<SecretKey>,
        artifacts_dir: PathBuf,
        audit_logger: Option<AuditLogger>,
    ) -> Arc<Self> {
        let hub_sessions = {
            let mut registry = HubSessionRegistry::new();
            if let Some(logger) = &audit_logger {
                registry.set_audit_logger(logger.clone());
            }
            Arc::new(Mutex::new(registry))
        };
        let sink = match &audit_logger {
            Some(logger) => ResilientAuditSink::new(Arc::new(logger.clone())),
            None => {
                // No configured logger: use an unavailable sink so T2/T3 fail closed (-32008)
                // while T0 can still buffer in memory with a warning.
                return Arc::new(Self {
                    endpoint_id: endpoint_id.clone(),
                    device_name: RwLock::new(cfg.effective_device_name()),
                    config: RwLock::new(cfg.agent_hub.clone()),
                    saved_hosts: RwLock::new(cfg.saved_hosts.clone()),
                    app_config_snapshot: RwLock::new(cfg.clone()),
                    outbound_key: Mutex::new(outbound_key),
                    shared_endpoint: Mutex::new(None),
                    gateway_descriptor: RwLock::new(None),
                    artifacts: ArtifactStore::new(artifacts_dir),
                    audit_logger,
                    approval_gate: Arc::new(ApprovalGate::new_without_audit_sink(endpoint_id)),
                    approval_observer: RwLock::new(None),
                    tasks: RwLock::new(HashMap::new()),
                    remote_catalogs: RwLock::new(HashMap::new()),
                    agent_selection: RwLock::new(None),
                    caller_access: RwLock::new(HashMap::new()),
                    dispatch_state: Mutex::new(DispatchState::default()),
                    challenge_agents: RwLock::new(HashMap::new()),
                    hub_sessions,
                });
            }
        };
        Arc::new(Self {
            endpoint_id: endpoint_id.clone(),
            device_name: RwLock::new(cfg.effective_device_name()),
            config: RwLock::new(cfg.agent_hub.clone()),
            saved_hosts: RwLock::new(cfg.saved_hosts.clone()),
            app_config_snapshot: RwLock::new(cfg.clone()),
            outbound_key: Mutex::new(outbound_key),
            shared_endpoint: Mutex::new(None),
            gateway_descriptor: RwLock::new(None),
            artifacts: ArtifactStore::new(artifacts_dir),
            audit_logger,
            approval_gate: Arc::new(ApprovalGate::new(endpoint_id, sink)),
            approval_observer: RwLock::new(None),
            tasks: RwLock::new(HashMap::new()),
            remote_catalogs: RwLock::new(HashMap::new()),
            agent_selection: RwLock::new(None),
            caller_access: RwLock::new(HashMap::new()),
            dispatch_state: Mutex::new(DispatchState::default()),
            challenge_agents: RwLock::new(HashMap::new()),
            hub_sessions,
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

    /// Shared offline session/instance registry (KR1.9 SESSION-01..05). Callers persist it
    /// explicitly via `save_snapshot` / `load_snapshot`; it is not yet wired into tunnel RPC.
    pub fn hub_sessions(&self) -> Arc<Mutex<HubSessionRegistry>> {
        Arc::clone(&self.hub_sessions)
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

    /// HUB-02: replace the explicit selected harness/agent set with canonical configured ids.
    /// Unknown or disabled ids are rejected. An empty slice is valid (explicitly nothing selected).
    pub fn set_agent_selection(&self, agent_ids: &[&str]) -> Result<Vec<String>, String> {
        let cfg = self.hub_config();
        let mut canonical = BTreeSet::new();
        let mut normalized = Vec::new();
        let mut unknown = Vec::new();
        for raw in agent_ids {
            let id = raw.trim();
            if id.is_empty() {
                continue;
            }
            match cfg
                .agents
                .iter()
                .find(|a| a.enabled && a.id.eq_ignore_ascii_case(id))
            {
                Some(agent) => {
                    canonical.insert(agent.id.clone());
                    normalized.push(agent.id.clone());
                }
                None => unknown.push(id.to_string()),
            }
        }
        if !unknown.is_empty() {
            return Err(format!(
                "unknown or disabled agent id(s): {}",
                unknown.join(", ")
            ));
        }
        if let Ok(mut g) = self.agent_selection.write() {
            *g = Some(canonical);
            normalized.sort();
            normalized.dedup();
            Ok(normalized)
        } else {
            Err("agent selection lock poisoned".to_string())
        }
    }

    /// HUB-02: select one configured agent (materializes the current enabled set if unset).
    pub fn select_agent(&self, agent_id: &str) -> bool {
        let cfg = self.hub_config();
        let Some(agent) = cfg
            .agents
            .iter()
            .find(|a| a.enabled && a.id.eq_ignore_ascii_case(agent_id.trim()))
        else {
            return false;
        };
        if let Ok(mut g) = self.agent_selection.write() {
            let set = g.get_or_insert_with(|| {
                cfg.agents
                    .iter()
                    .filter(|a| a.enabled)
                    .map(|a| a.id.clone())
                    .collect()
            });
            set.insert(agent.id.clone());
            true
        } else {
            false
        }
    }

    /// HUB-02 revocation: deselect one agent; returns true if it was selected before.
    pub fn deselect_agent(&self, agent_id: &str) -> bool {
        let cfg = self.hub_config();
        let target = cfg
            .agents
            .iter()
            .find(|a| a.id.eq_ignore_ascii_case(agent_id.trim()))
            .map(|a| a.id.clone())
            .unwrap_or_else(|| agent_id.trim().to_string());
        if let Ok(mut g) = self.agent_selection.write() {
            let set = g.get_or_insert_with(|| {
                cfg.agents
                    .iter()
                    .filter(|a| a.enabled)
                    .map(|a| a.id.clone())
                    .collect()
            });
            let existing = set
                .iter()
                .find(|s| s.eq_ignore_ascii_case(&target))
                .cloned();
            match existing {
                Some(id) => {
                    set.remove(&id);
                    true
                }
                None => false,
            }
        } else {
            false
        }
    }

    /// Reset selection to the legacy default (all enabled agents selected).
    pub fn reset_agent_selection(&self) {
        if let Ok(mut g) = self.agent_selection.write() {
            *g = None;
        }
    }

    /// Whether `agent_id` is an enabled, selected agent. Fail-closed on unknown agents/locks.
    pub fn is_agent_selected(&self, agent_id: &str) -> bool {
        let cfg = self.hub_config();
        let Some(agent) = cfg
            .agents
            .iter()
            .find(|a| a.enabled && a.id.eq_ignore_ascii_case(agent_id.trim()))
        else {
            return false;
        };
        match self.agent_selection.read() {
            Ok(g) => match g.as_ref() {
                None => true,
                Some(set) => set.iter().any(|s| s.eq_ignore_ascii_case(&agent.id)),
            },
            Err(_) => false,
        }
    }

    /// Canonical list of currently selected enabled agent ids.
    pub fn selected_agent_ids(&self) -> Vec<String> {
        let cfg = self.hub_config();
        let mut ids: Vec<String> = cfg
            .agents
            .iter()
            .filter(|a| a.enabled && self.is_agent_selected(&a.id))
            .map(|a| a.id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Denial reason if `agent_id` resolves to a configured but unselected agent.
    fn selection_denial(&self, agent_id: &str) -> Option<String> {
        let cfg = self.hub_config();
        let agent = cfg
            .agents
            .iter()
            .find(|a| a.enabled && a.id.eq_ignore_ascii_case(agent_id.trim()))?;
        if self.is_agent_selected(&agent.id) {
            None
        } else {
            Some(format!("agent '{}' is not selected on this Host", agent.id))
        }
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
            if !agent.enabled || !agent.expose_to_peers || !self.is_agent_selected(&agent.id) {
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
        if !self.is_agent_selected(&agent.id) {
            return None;
        }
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

    pub fn approval_gate(&self) -> &Arc<ApprovalGate> {
        &self.approval_gate
    }

    pub fn audit_logger(&self) -> Option<&AuditLogger> {
        self.audit_logger.as_ref()
    }

    pub fn set_approval_observer(&self, observer: Option<Arc<dyn ApprovalObserver>>) {
        if let Ok(mut g) = self.approval_observer.write() {
            *g = observer;
        }
    }

    fn notify_approval_required(&self, challenge: &ApprovalChallenge) {
        let obs = self.approval_observer.read().ok().and_then(|g| g.clone());
        if let Some(observer) = obs {
            observer.on_approval_required(challenge);
        }
    }

    fn notify_cancel_rpc(&self, request_id: &str, task_id: &str, reason: &str) {
        let obs = self.approval_observer.read().ok().and_then(|g| g.clone());
        if let Some(observer) = obs {
            observer.on_cancel_rpc(request_id, task_id, reason);
        }
    }

    pub fn cancel_approval_by_task(&self, task_id: &str) -> Option<ApprovalStatusEvent> {
        let ev = self.approval_gate.cancel_by_task(task_id)?;
        self.notify_cancel_rpc(
            &ev.request_id,
            &ev.task_id,
            ev.message.as_deref().unwrap_or("canceled"),
        );
        Some(ev)
    }

    pub fn cancel_local_task(&self, task_id: &str) -> Option<A2aTask> {
        let _ = self.cancel_approval_by_task(task_id);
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

    fn caller_kind_for(&self, caller_peer: &str) -> CallerKind {
        if caller_peer == "local" || caller_peer.eq_ignore_ascii_case(&self.endpoint_id) {
            CallerKind::LocalUser
        } else {
            CallerKind::RemotePeer
        }
    }

    fn task_owner(&self, task_id: &str) -> Option<String> {
        let g = self.tasks.read().ok()?;
        let m = g.get(task_id)?;
        m.owner_peer
            .clone()
            .or_else(|| m.task.metadata.as_ref().and_then(owner_peer_from_metadata))
            .or_else(|| {
                if m.caller_peer.is_empty() {
                    None
                } else {
                    Some(m.caller_peer.clone())
                }
            })
    }

    pub(crate) fn record_challenge_agent(&self, challenge_id: &str, agent_id: &str) {
        let challenge_id = challenge_id.trim();
        let agent_id = agent_id.trim();
        if challenge_id.is_empty() || agent_id.is_empty() {
            return;
        }
        if let Ok(mut g) = self.challenge_agents.write() {
            if g.len() >= 1024 {
                if let Some(oldest) = g.keys().next().cloned() {
                    g.remove(&oldest);
                }
            }
            g.insert(challenge_id.to_string(), agent_id.to_string());
        }
    }

    pub(crate) fn challenge_agent_id(&self, challenge_id: &str) -> Option<String> {
        self.challenge_agents
            .read()
            .ok()
            .and_then(|g| g.get(challenge_id.trim()).cloned())
    }

    fn caller_owns_task(&self, task_id: &str, caller_peer: &str) -> bool {
        if self.caller_is_local_peer(caller_peer) {
            return true;
        }
        match self.task_owner(task_id) {
            Some(owner) => owner.eq_ignore_ascii_case(caller_peer),
            None => false,
        }
    }

    fn record_task_access_denied(
        &self,
        caller_peer: &str,
        method: &str,
        task_id: &str,
        agent_id: &str,
        detail: &str,
    ) {
        self.record_audit(
            caller_peer,
            "agent_hub_task_denied",
            format!("agent={agent_id} method={method} task={task_id}: {detail}"),
            false,
        );
    }

    fn caller_is_authorized_viewer(
        &self,
        task_id: &str,
        caller_peer: &str,
        require_cancel: bool,
    ) -> bool {
        let g = self.tasks.read().ok();
        let Some(managed) = g.as_ref().and_then(|map| map.get(task_id)) else {
            return false;
        };
        managed.task.authorizations.iter().any(|auth| {
            !auth.revoked
                && auth.peer_id.eq_ignore_ascii_case(caller_peer)
                && (!require_cancel || auth.can_cancel)
        })
    }

    fn caller_can_view_task(&self, task_id: &str, caller_peer: &str) -> bool {
        self.caller_owns_task(task_id, caller_peer)
            || self.caller_is_authorized_viewer(task_id, caller_peer, false)
    }

    fn caller_can_cancel_task(&self, task_id: &str, caller_peer: &str) -> bool {
        self.caller_owns_task(task_id, caller_peer)
            || self.caller_is_authorized_viewer(task_id, caller_peer, true)
    }

    fn gate_error_response(
        &self,
        request_id: &str,
        trace_id: &str,
        rpc_id: Value,
        err: GateError,
    ) -> AgentRpcResponseV2 {
        let mut data = serde_json::Map::new();
        if let Some(task_state) = TaskState::from_hitl_error_code(err.code) {
            data.insert(
                "taskState".to_string(),
                Value::String(task_state.as_str().to_string()),
            );
        }
        if let Some(challenge) = &err.challenge {
            data.insert(
                "challenge".to_string(),
                serde_json::to_value(challenge.as_ref()).unwrap_or(Value::Null),
            );
        }
        if let Some(anchor) = &err.audit_anchor {
            data.insert(
                "audit_anchor_hash".to_string(),
                Value::String(anchor.tail_hash.clone()),
            );
        }
        let error_data = (!data.is_empty()).then_some(Value::Object(data));
        let jsonrpc_body =
            jsonrpc_error_with_data(rpc_id, err.code.code(), err.message.clone(), error_data);
        AgentRpcResponseV2 {
            protocol_version: AGENT_RPC_V2_VERSION,
            request_id: request_id.to_string(),
            trace_id: trace_id.to_string(),
            ok: false,
            jsonrpc_body,
            error_code: Some(err.code.code()),
            error: Some(err.message),
            challenge: err.challenge.map(|c| *c),
            audit_anchor_hash: err.audit_anchor.map(|a| a.tail_hash),
        }
    }

    fn v2_error_reply(
        &self,
        req: &AgentRpcRequestV2,
        rpc_id: Value,
        message: String,
        error_code: i64,
        data: Option<Value>,
    ) -> AgentRpcResponseV2 {
        AgentRpcResponseV2 {
            protocol_version: AGENT_RPC_V2_VERSION,
            request_id: req.request_id.clone(),
            trace_id: req.trace_id.clone(),
            ok: false,
            jsonrpc_body: jsonrpc_error_with_data(rpc_id, error_code, message.clone(), data),
            error_code: Some(error_code),
            error: Some(message),
            challenge: None,
            audit_anchor_hash: None,
        }
    }

    /// HITL v2 RPC entry point. Enforces risk classification and approval tickets before any
    /// agent wake, CLI execution, HTTP proxy, or task mutation.
    pub async fn on_agent_rpc_v2(self: &Arc<Self>, req: AgentRpcRequestV2) -> AgentRpcResponseV2 {
        self.authorize_and_execute_v2(req, None).await
    }

    /// Internal HITL v2 entry point shared by unary tunnel calls, local gateway calls, and
    /// streaming gateway calls. Public callers keep `on_agent_rpc_v2` unchanged.
    pub(crate) async fn authorize_and_execute_v2(
        self: &Arc<Self>,
        req: AgentRpcRequestV2,
        stream_tx: Option<mpsc::UnboundedSender<String>>,
    ) -> AgentRpcResponseV2 {
        if req.protocol_version != AGENT_RPC_V2_VERSION {
            let msg = format!(
                "unsupported HITL RPC protocol_version {} (expected {})",
                req.protocol_version, AGENT_RPC_V2_VERSION
            );
            return AgentRpcResponseV2 {
                protocol_version: AGENT_RPC_V2_VERSION,
                request_id: req.request_id.clone(),
                trace_id: req.trace_id.clone(),
                ok: false,
                jsonrpc_body: serde_json::to_string(&JsonRpcResponse::err(
                    Value::String(req.request_id),
                    HitlErrorCode::ApprovalBypassRejected.code(),
                    msg.clone(),
                ))
                .unwrap_or_default(),
                error_code: Some(HitlErrorCode::ApprovalBypassRejected.code()),
                error: Some(msg),
                challenge: None,
                audit_anchor_hash: None,
            };
        }
        let parsed: Result<JsonRpcRequest, _> = serde_json::from_str(&req.jsonrpc_body);
        let (method, params, rpc_id) = match parsed {
            Ok(r) => (r.method, r.params, r.id),
            Err(e) => {
                let msg = format!("invalid JSON-RPC 2.0 payload: {e}");
                return AgentRpcResponseV2 {
                    protocol_version: AGENT_RPC_V2_VERSION,
                    request_id: req.request_id,
                    trace_id: req.trace_id,
                    ok: false,
                    jsonrpc_body: serde_json::to_string(&JsonRpcResponse::err(
                        Value::Null,
                        -32700,
                        msg.clone(),
                    ))
                    .unwrap_or_default(),
                    error_code: None,
                    error: Some(msg),
                    challenge: None,
                    audit_anchor_hash: None,
                };
            }
        };

        // Trust boundary: the caller identity is derived from the authenticated transport peer
        // (or explicit local gateway marker), never from a self-declared wire `caller_kind`.
        let caller_kind = if req.caller_kind == CallerKind::UnverifiedPeer {
            CallerKind::UnverifiedPeer
        } else {
            self.caller_kind_for(&req.caller_peer)
        };
        let is_remote = caller_kind.is_remote_or_unverified();
        let hub_cfg = self.hub_config();
        if !hub_cfg.enabled {
            let msg = "AetherDesk Agent Hub is disabled on this device".to_string();
            return AgentRpcResponseV2 {
                protocol_version: AGENT_RPC_V2_VERSION,
                request_id: req.request_id,
                trace_id: req.trace_id,
                ok: false,
                jsonrpc_body: serde_json::to_string(&JsonRpcResponse::err(
                    rpc_id,
                    -32001,
                    msg.clone(),
                ))
                .unwrap_or_default(),
                error_code: Some(-32001),
                error: Some(msg),
                challenge: None,
                audit_anchor_hash: None,
            };
        }
        if is_remote && !hub_cfg.expose_to_peers {
            let msg = "Agent Hub remote peer access is disabled on this Host".to_string();
            return AgentRpcResponseV2 {
                protocol_version: AGENT_RPC_V2_VERSION,
                request_id: req.request_id,
                trace_id: req.trace_id,
                ok: false,
                jsonrpc_body: serde_json::to_string(&JsonRpcResponse::err(
                    rpc_id,
                    -32003,
                    msg.clone(),
                ))
                .unwrap_or_default(),
                error_code: Some(-32003),
                error: Some(msg),
                challenge: None,
                audit_anchor_hash: None,
            };
        }

        // HUB-05: per-request permission tier, caller agent scope, and revocation check. This runs
        // before any HITL challenge, task mutation, or agent execution.
        if let Err(denial) = self.check_caller_access(&req.caller_peer, &method, &req.agent_id) {
            let reason = denial.message();
            self.record_audit(
                &req.caller_peer,
                "agent_hub_access_denied",
                format!("agent={} method={method} reason={reason}", req.agent_id),
                false,
            );
            return self.v2_error_reply(
                &req,
                rpc_id,
                format!("access denied: {reason}"),
                HitlErrorCode::ApprovalDenied.code(),
                None,
            );
        }
        // HUB-02: only selected agents are callable; even a known unselected agent id is denied
        // before the approval gate or any execution side effect.
        if let Some(reason) = self.selection_denial(&req.agent_id) {
            self.record_audit(
                &req.caller_peer,
                "agent_hub_selection_denied",
                format!("agent={} method={method} reason={reason}", req.agent_id),
                false,
            );
            return self.v2_error_reply(
                &req,
                rpc_id,
                format!("agent selection denied: {reason}"),
                HitlErrorCode::ApprovalDenied.code(),
                None,
            );
        }
        // HUB-03: reject explicitly unsupported capabilities instead of faking success.
        if let Some(agent_cfg) = hub_cfg
            .agents
            .iter()
            .find(|a| a.enabled && a.id.eq_ignore_ascii_case(req.agent_id.trim()))
        {
            if let Some(cap) = crate::agent_hub::interop::unsupported_capability(
                agent_cfg.adapter,
                &method,
                &params,
            ) {
                let msg = format!(
                    "unsupported capability '{cap}' for adapter '{}'",
                    agent_cfg.adapter.as_str()
                );
                self.record_audit(
                    &req.caller_peer,
                    "agent_hub_unsupported_capability",
                    format!("agent={} method={method} capability={cap}", agent_cfg.id),
                    false,
                );
                let data = Some(serde_json::json!({
                    "unsupported": cap,
                    "adapter": agent_cfg.adapter.as_str(),
                    "framework": crate::agent_hub::interop::InteropFramework::for_adapter(agent_cfg.adapter).as_str(),
                }));
                return self.v2_error_reply(
                    &req,
                    rpc_id,
                    msg,
                    crate::agent_hub::interop::UNSUPPORTED_CAPABILITY_CODE,
                    data,
                );
            }
        }

        let explicit_task_id = extract_task_id_for_method(&method, &params);
        let is_message_method = matches!(method.as_str(), "message/send" | "message/stream");
        let task_id = explicit_task_id
            .clone()
            .unwrap_or_else(|| req.request_id.clone());
        let local_auto = self
            .hub_config()
            .agents
            .iter()
            .find(|a| a.id.eq_ignore_ascii_case(&req.agent_id))
            .is_some_and(|a| a.auto_approve);
        let gate_req = GateRequest {
            request_id: &req.request_id,
            task_id: &task_id,
            trace_id: &req.trace_id,
            caller_peer: &req.caller_peer,
            caller_kind,
            method: &method,
            params: &params,
            peer_supports_v2: req.peer_supports_v2,
            approval_ticket: req.approval_ticket.as_ref(),
            local_auto_approve: local_auto,
        };
        let permit = match self.approval_gate.authorize_or_challenge(gate_req) {
            Ok(p) => p,
            Err(e) => {
                if let Some(ch) = &e.challenge {
                    self.record_challenge_agent(&ch.challenge_id, &req.agent_id);
                }
                if let Some(task_state) = TaskState::from_hitl_error_code(e.code) {
                    if let Some(ch) = &e.challenge {
                        // A pending approval must not resurrect a terminal task, must not
                        // overwrite an existing task snapshot for an idempotent message/send
                        // replay, and control RPCs (authorize/cancel) must never change the
                        // task's execution status.
                        let should_update = is_message_method
                            && match self.get_task(&ch.task_id) {
                                None => true,
                                Some(existing) => !existing.status.state.is_terminal(),
                            };
                        if should_update {
                            self.update_task_status(
                                &ch.task_id,
                                TaskStatus {
                                    state: task_state,
                                    message: Some(A2aMessage::agent_text(e.message.clone())),
                                    timestamp: iso8601_now(),
                                },
                            );
                        }
                    }
                }
                if e.code == HitlErrorCode::ApprovalRequired {
                    if let Some(ch) = &e.challenge {
                        self.notify_approval_required(ch);
                    }
                }
                let resp = self.gate_error_response(&req.request_id, &req.trace_id, rpc_id, e);
                if let Some(tx) = &stream_tx {
                    let _ = tx.send(resp.jsonrpc_body.clone());
                }
                return resp;
            }
        };

        let execution_authorized = matches!(
            permit,
            GatePermit::AllowedT0 { .. }
                | GatePermit::AutoApproved { .. }
                | GatePermit::TicketConsumed { .. }
        );
        let dangerous_cli_flags_allowed = matches!(permit, GatePermit::TicketConsumed { .. });
        let (permit_tier, permit_anchor) = match &permit {
            GatePermit::AllowedT0 { tier, audit_anchor }
            | GatePermit::AutoApproved { tier, audit_anchor }
            | GatePermit::TicketConsumed {
                tier, audit_anchor, ..
            } => (*tier, audit_anchor.as_ref().map(|a| a.tail_hash.clone())),
        };
        let resolved_anchor = permit_anchor.or_else(|| self.approval_gate.tail_hash());
        let args_sha256 = crate::audit::canonical_args_sha256(&params.to_string());
        let caller_kind_str = match caller_kind {
            CallerKind::LocalUser => "local_user",
            CallerKind::LocalSubagent => "local_subagent",
            CallerKind::RemotePeer => "remote_peer",
            CallerKind::UnverifiedPeer => "unverified_peer",
        };
        let proxy_meta = (
            caller_kind_str,
            permit_tier.as_str(),
            args_sha256.as_str(),
            resolved_anchor.as_deref(),
        );

        let caller_peer = req.caller_peer.clone();
        let caller_agent = req.caller_agent.clone();
        let trace_id = req.trace_id.clone();
        let rpc_body = req.jsonrpc_body.clone();
        let agent_id = req.agent_id.clone();
        let request_id = req.request_id.clone();
        let body = self
            .execute_authorized_rpc_with_meta(
                &agent_id,
                &rpc_body,
                &caller_peer,
                caller_agent.as_deref(),
                Some(trace_id.as_str()),
                req.hop_count,
                stream_tx,
                execution_authorized,
                dangerous_cli_flags_allowed,
                task_id.clone(),
                Some(request_id.as_str()),
                is_message_method.then_some(task_id.as_str()),
                Some(proxy_meta),
            )
            .await;
        let (ok, error_code, error) = extract_rpc_error_status(&body);
        AgentRpcResponseV2 {
            protocol_version: AGENT_RPC_V2_VERSION,
            request_id: req.request_id,
            trace_id: req.trace_id,
            ok,
            jsonrpc_body: body,
            error_code,
            error,
            challenge: None,
            audit_anchor_hash: resolved_anchor,
        }
    }

    /// Process a human approval decision from a trusted local caller.
    pub fn on_approval_decision(&self, decision: ApprovalDecisionPayload) -> ApprovalStatusEvent {
        self.on_approval_decision_for_peer(decision, "local")
    }

    /// Process an approval decision over `TunnelStreamKind::ApprovalDecision` (`0x1C`),
    /// enforcing that `caller_peer` owns the referenced challenge.
    pub fn on_approval_decision_for_peer(
        &self,
        decision: ApprovalDecisionPayload,
        caller_peer: &str,
    ) -> ApprovalStatusEvent {
        let challenge_id = decision.challenge_id.clone();
        let request_id = decision.request_id.clone();
        // OKR6: approval is exclusively a Host-local act. A remote peer, whatever its tier or
        // ownership, may only Deny or Cancel without claiming a physical confirmation; the
        // ApprovalGate enforces the same rule in-process and `tunnel.rs` on the wire.
        if !self.caller_is_local_peer(caller_peer)
            && (!matches!(decision.mode, ApprovalMode::Deny | ApprovalMode::Cancel)
                || decision.channel == ConfirmationChannel::PhysicalConfirm)
        {
            let reason = "remote peer may only deny or cancel without physical confirmation";
            self.record_audit(
                caller_peer,
                "agent_hub_approval_decision_denied",
                format!(
                    "challenge={challenge_id} request={request_id} mode={:?} channel={:?} reason={reason}",
                    decision.mode, decision.channel
                ),
                false,
            );
            return ApprovalStatusEvent {
                challenge_id,
                request_id,
                task_id: String::new(),
                trace_id: String::new(),
                state: ApprovalState::Denied,
                ticket: None,
                error_code: Some(HitlErrorCode::ApprovalBypassRejected.code()),
                message: Some(format!("approval rejected: {reason}")),
                updated_at_unix_ms: self.approval_gate.now_ms(),
            };
        }
        // HUB-05: approval decisions require the `approve` tier plus challenge agent scope and
        // current selection.
        if let Err(denial) = self.check_approval_decision_access(caller_peer, &challenge_id) {
            let reason = denial.message();
            self.record_audit(
                caller_peer,
                "agent_hub_approval_decision_denied",
                format!("challenge={challenge_id} request={request_id} reason={reason}"),
                false,
            );
            return ApprovalStatusEvent {
                challenge_id,
                request_id,
                task_id: String::new(),
                trace_id: String::new(),
                state: ApprovalState::Denied,
                ticket: None,
                error_code: Some(HitlErrorCode::ApprovalDenied.code()),
                message: Some(format!("approval denied: {reason}")),
                updated_at_unix_ms: self.approval_gate.now_ms(),
            };
        }
        match self.approval_gate.decide_for_peer(decision, caller_peer) {
            Ok(ev) => {
                if ev.state == ApprovalState::Canceled {
                    self.notify_cancel_rpc(
                        &ev.request_id,
                        &ev.task_id,
                        ev.message.as_deref().unwrap_or("approval canceled"),
                    );
                }
                ev
            }
            Err(err) => {
                let state = match err.code {
                    HitlErrorCode::ApprovalExpired => ApprovalState::Expired,
                    HitlErrorCode::ApprovalDenied => ApprovalState::Denied,
                    HitlErrorCode::RequestCanceledOrTimedOut => ApprovalState::Canceled,
                    _ => ApprovalState::Denied,
                };
                ApprovalStatusEvent {
                    challenge_id,
                    request_id,
                    task_id: String::new(),
                    trace_id: String::new(),
                    state,
                    ticket: None,
                    error_code: Some(err.code.code()),
                    message: Some(err.message),
                    updated_at_unix_ms: self.approval_gate.now_ms(),
                }
            }
        }
    }

    /// Query an approval challenge state on behalf of a trusted local caller.
    pub fn on_approval_status(&self, query: ApprovalStatusQuery) -> ApprovalStatusEvent {
        self.on_approval_status_for_peer(query, "local")
    }

    /// Query an approval challenge state over `TunnelStreamKind::ApprovalStatus` (`0x1D`),
    /// enforcing that only the owning peer (or trusted local host) can inspect it. The signed
    /// approval ticket is released to the local host only; remote callers receive state alone.
    pub fn on_approval_status_for_peer(
        &self,
        query: ApprovalStatusQuery,
        caller_peer: &str,
    ) -> ApprovalStatusEvent {
        let challenge_id = query.challenge_id;
        let request_id = query.request_id;
        // HUB-05: status queries require at least the read-only tier, a non-revoked caller, and
        // challenge agent scope/selection.
        if let Err(denial) = self.check_approval_status_access(caller_peer, &challenge_id) {
            let reason = denial.message();
            self.record_audit(
                caller_peer,
                "agent_hub_approval_status_denied",
                format!("challenge={challenge_id} request={request_id} reason={reason}"),
                false,
            );
            return ApprovalStatusEvent {
                challenge_id,
                request_id,
                task_id: String::new(),
                trace_id: String::new(),
                state: ApprovalState::Denied,
                ticket: None,
                error_code: Some(HitlErrorCode::ApprovalDenied.code()),
                message: Some(format!("approval status denied: {reason}")),
                updated_at_unix_ms: self.approval_gate.now_ms(),
            };
        }
        let is_local = self.caller_is_local_peer(caller_peer);
        match self
            .approval_gate
            .query_status_for_peer(&challenge_id, &request_id, caller_peer)
        {
            Ok(mut ev) => {
                // OKR6: the signed ticket never leaves this Host. The gate already withholds it
                // for remote callers; the Hub strips it again so no in-process caller can relay
                // a ticket obtained through a remote identity.
                if !is_local {
                    if ev.ticket.take().is_some() {
                        self.record_audit(
                            caller_peer,
                            "agent_hub_approval_status_ticket_withheld",
                            format!(
                                "challenge={challenge_id} request={request_id} reason=ticket_withheld_remote_peer"
                            ),
                            false,
                        );
                    }
                    if ev.state == ApprovalState::Approved {
                        ev.message =
                            Some("approval ticket is issued only to the local host".to_string());
                    }
                }
                ev
            }
            Err(err) => {
                let state = match err.code {
                    HitlErrorCode::ApprovalExpired => ApprovalState::Expired,
                    HitlErrorCode::RequestCanceledOrTimedOut => ApprovalState::Canceled,
                    _ => ApprovalState::Denied,
                };
                ApprovalStatusEvent {
                    challenge_id,
                    request_id,
                    task_id: String::new(),
                    trace_id: String::new(),
                    state,
                    ticket: None,
                    error_code: Some(err.code.code()),
                    message: Some(err.message),
                    updated_at_unix_ms: self.approval_gate.now_ms(),
                }
            }
        }
    }

    /// Inspect the authorization state for a remote caller identity. Unverified peers (not paired
    /// or not explicitly allowed) are marked so downstream policy never auto-approves them.
    pub fn caller_kind_for_peer(&self, caller_peer: &str, verified: bool) -> CallerKind {
        if !verified
            && caller_peer != "local"
            && !caller_peer.eq_ignore_ascii_case(&self.endpoint_id)
        {
            CallerKind::UnverifiedPeer
        } else {
            self.caller_kind_for(caller_peer)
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
        // Legacy/v1 local entry point: peers that have not negotiated HITL v2 are restricted to
        // T0 read-only methods; anything else is rejected with -32011 (no auto-approve fallback).
        self.execute_authorized_rpc(
            agent_id,
            rpc_body,
            caller_peer,
            caller_agent,
            trace_id,
            hop_count,
            stream_tx,
            false,
            false,
            extract_task_id_from_body(rpc_body).unwrap_or_default(),
            None,
            None,
        )
        .await
    }

    /// HITL v2 local entry point for trusted in-process callers (Desktop GUI, CLI, MCP hub).
    /// Local callers are trusted as `CallerKind::LocalUser` but still pass through the same
    /// risk classification and approval gate as remote v2 requests (T2/T3 require HITL).
    // reason: local v2 dispatch carries agent identity plus optional stream and approval ticket
    #[allow(clippy::too_many_arguments)]
    pub async fn handle_local_a2a_rpc_v2(
        self: &Arc<Self>,
        agent_id: &str,
        rpc_body: &str,
        caller_agent: Option<&str>,
        trace_id: Option<&str>,
        hop_count: u8,
        approval_ticket: Option<aether_protocol::approval::ApprovalTicket>,
        stream_tx: Option<mpsc::UnboundedSender<String>>,
    ) -> AgentRpcResponseV2 {
        let trace_id = trace_id
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("trace_{}", short_id(&format!("{agent_id}:{rpc_body}"))));
        let request_id = format!(
            "req_{}",
            short_id(&format!("{agent_id}:{trace_id}:{rpc_body}"))
        );
        let req = AgentRpcRequestV2 {
            protocol_version: AGENT_RPC_V2_VERSION,
            request_id,
            agent_id: agent_id.to_string(),
            jsonrpc_body: rpc_body.to_string(),
            caller_peer: "local".to_string(),
            caller_agent: caller_agent.map(ToString::to_string),
            caller_kind: CallerKind::LocalUser,
            trace_id,
            hop_count,
            approval_ticket,
            peer_supports_v2: true,
        };
        self.authorize_and_execute_v2(req, stream_tx).await
    }

    // reason: authorized dispatch shares the legacy signature plus approval context flags
    #[allow(clippy::too_many_arguments)]
    async fn execute_authorized_rpc(
        self: &Arc<Self>,
        agent_id: &str,
        rpc_body: &str,
        caller_peer: &str,
        caller_agent: Option<&str>,
        trace_id: Option<&str>,
        hop_count: u8,
        stream_tx: Option<mpsc::UnboundedSender<String>>,
        execution_authorized: bool,
        dangerous_cli_flags_allowed: bool,
        approval_task_id: String,
        v2_request_id: Option<&str>,
        approval_task_id_override: Option<&str>,
    ) -> String {
        self.execute_authorized_rpc_with_meta(
            agent_id,
            rpc_body,
            caller_peer,
            caller_agent,
            trace_id,
            hop_count,
            stream_tx,
            execution_authorized,
            dangerous_cli_flags_allowed,
            approval_task_id,
            v2_request_id,
            approval_task_id_override,
            None,
        )
        .await
    }

    // reason: internal v2 dispatch forwards HITL risk/digest/anchor headers to A2aHttp bridges
    #[allow(clippy::too_many_arguments)]
    async fn execute_authorized_rpc_with_meta(
        self: &Arc<Self>,
        agent_id: &str,
        rpc_body: &str,
        caller_peer: &str,
        caller_agent: Option<&str>,
        trace_id: Option<&str>,
        hop_count: u8,
        stream_tx: Option<mpsc::UnboundedSender<String>>,
        execution_authorized: bool,
        dangerous_cli_flags_allowed: bool,
        approval_task_id: String,
        v2_request_id: Option<&str>,
        approval_task_id_override: Option<&str>,
        proxy_meta: Option<(&str, &str, &str, Option<&str>)>,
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

        if !execution_authorized {
            // v1 callers never get auto-approval: classify under peer_supports_v2=false and only
            // T0 read-only is permitted; writes/high-risk are rejected with -32011.
            let cls = RiskClassifier.classify(
                &req.method,
                &req.params,
                self.caller_kind_for(caller_peer),
                false,
            );
            if cls.tier != RiskTier::T0ReadOnly
                || cls.disposition != aether_protocol::approval::ApprovalDisposition::Allow
            {
                let msg = "HITL v2 approval protocol is required for non-T0 operations";
                self.record_audit(
                    caller_peer,
                    "agent_hub_v1_reject",
                    format!(
                        "agent={agent_id} method={} tier={} code={}",
                        req.method,
                        cls.tier.as_str(),
                        HitlErrorCode::ApprovalBypassRejected.code()
                    ),
                    false,
                );
                return serde_json::to_string(&JsonRpcResponse::err(
                    req.id,
                    HitlErrorCode::ApprovalBypassRejected.code(),
                    msg,
                ))
                .unwrap_or_default();
            }
        }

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

        // HUB-05: re-check per-request access tier/scope/revocation immediately before execution
        // (covers v1 callers and any revocation racing an in-flight gate check).
        if let Err(denial) = self.check_caller_access(caller_peer, &req.method, agent_id) {
            let reason = denial.message();
            self.record_audit(
                caller_peer,
                "agent_hub_access_denied",
                format!("agent={agent_id} method={} reason={reason}", req.method),
                false,
            );
            return serde_json::to_string(&JsonRpcResponse::err(
                req.id,
                HitlErrorCode::ApprovalDenied.code(),
                format!("access denied: {reason}"),
            ))
            .unwrap_or_default();
        }
        // HUB-02: only selected agents are callable.
        if let Some(reason) = self.selection_denial(agent_id) {
            self.record_audit(
                caller_peer,
                "agent_hub_selection_denied",
                format!("agent={agent_id} method={} reason={reason}", req.method),
                false,
            );
            return serde_json::to_string(&JsonRpcResponse::err(
                req.id,
                HitlErrorCode::ApprovalDenied.code(),
                format!("agent selection denied: {reason}"),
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

        // HUB-03: adapters declare missing capabilities explicitly; never fake success.
        if let Some(cap) = crate::agent_hub::interop::unsupported_capability(
            agent_cfg.adapter,
            &req.method,
            &req.params,
        ) {
            let msg = format!(
                "unsupported capability '{cap}' for adapter '{}'",
                agent_cfg.adapter.as_str()
            );
            self.record_audit(
                caller_peer,
                "agent_hub_unsupported_capability",
                format!(
                    "agent={} method={} capability={cap}",
                    agent_cfg.id, req.method
                ),
                false,
            );
            let data = Some(serde_json::json!({
                "unsupported": cap,
                "adapter": agent_cfg.adapter.as_str(),
                "framework": crate::agent_hub::interop::InteropFramework::for_adapter(agent_cfg.adapter).as_str(),
            }));
            return jsonrpc_error_with_data(
                req.id,
                crate::agent_hub::interop::UNSUPPORTED_CAPABILITY_CODE,
                msg,
                data,
            );
        }

        // Upstream HTTP A2A proxy forwards the JSON-RPC payload; dialogue-only replies are
        // normalized into an explicit non-takeover failure task (HUB-03).
        if agent_cfg.adapter == LocalAgentAdapter::A2aHttp {
            self.record_audit(
                caller_peer,
                "agent_hub_proxy_http",
                format!("agent={} method={}", agent_cfg.id, req.method),
                true,
            );
            let timeout = Duration::from_secs(hub_cfg.task_timeout_secs.max(30));
            let (meta_caller_kind, meta_risk_tier, meta_args_sha256, meta_audit_anchor) =
                proxy_meta.unwrap_or(("", "", "", None));
            let ctx = crate::agent_hub::adapters::A2aHttpProxyContext {
                caller_peer: caller_peer.to_string(),
                caller_agent: caller_agent.unwrap_or("").to_string(),
                caller_kind: meta_caller_kind.to_string(),
                trace_id: trace_id.unwrap_or("").to_string(),
                hop_count,
                request_id: v2_request_id
                    .map(ToString::to_string)
                    .or_else(|| req.id.as_str().map(ToString::to_string))
                    .unwrap_or_else(|| approval_task_id.clone()),
                risk_tier: meta_risk_tier.to_string(),
                canonical_args_sha256: meta_args_sha256.to_string(),
                audit_anchor_hash: meta_audit_anchor.unwrap_or("").to_string(),
            };
            let fallback_task_id = extract_task_id_for_method(&req.method, &req.params)
                .or_else(|| v2_request_id.map(ToString::to_string))
                .unwrap_or_else(|| approval_task_id.clone());
            let norm_rpc_id = req.id.clone();
            return match proxy_http_a2a_with_context(&agent_cfg, rpc_body, timeout, stream_tx, &ctx)
                .await
            {
                Ok(body) => crate::agent_hub::interop::normalize_bridge_response(
                    &req.method,
                    &norm_rpc_id,
                    &body,
                    &fallback_task_id,
                ),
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
                if !self.caller_can_view_task(tid, caller_peer) {
                    self.record_task_access_denied(
                        caller_peer,
                        "tasks/get",
                        tid,
                        agent_id,
                        "caller peer is not the owner or an authorized viewer of this task",
                    );
                    return serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        HitlErrorCode::ApprovalDenied.code(),
                        "caller peer is not the owner or an authorized viewer of this task",
                    ))
                    .unwrap_or_default();
                }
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
                if !self.caller_can_cancel_task(tid, caller_peer) {
                    self.record_task_access_denied(
                        caller_peer,
                        "tasks/cancel",
                        tid,
                        agent_id,
                        "caller peer is not the owner or a cancel-authorized participant",
                    );
                    return serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        HitlErrorCode::ApprovalDenied.code(),
                        "caller peer is not the owner or a cancel-authorized participant",
                    ))
                    .unwrap_or_default();
                }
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
                if !self.caller_can_view_task(tid, caller_peer) {
                    self.record_task_access_denied(
                        caller_peer,
                        "tasks/resubscribe",
                        tid,
                        agent_id,
                        "caller peer is not the owner or an authorized viewer of this task",
                    );
                    return serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        HitlErrorCode::ApprovalDenied.code(),
                        "caller peer is not the owner or an authorized viewer of this task",
                    ))
                    .unwrap_or_default();
                }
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
            "tasks/authorize" => {
                let tid = req
                    .params
                    .get("id")
                    .or_else(|| req.params.get("taskId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !self.caller_owns_task(tid, caller_peer) {
                    self.record_task_access_denied(
                        caller_peer,
                        "tasks/authorize",
                        tid,
                        agent_id,
                        "only the owning peer or local user may authorize viewers",
                    );
                    return serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        HitlErrorCode::ApprovalDenied.code(),
                        "only the owning peer or local user may authorize viewers",
                    ))
                    .unwrap_or_default();
                }
                let viewer_peer = req
                    .params
                    .get("viewerPeerId")
                    .or_else(|| req.params.get("viewer_peer_id"))
                    .or_else(|| req.params.get("peerId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if viewer_peer.is_empty()
                    || viewer_peer.eq_ignore_ascii_case("local")
                    || viewer_peer.eq_ignore_ascii_case(&self.endpoint_id)
                {
                    return serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        -32602,
                        "viewerPeerId must name a remote peer distinct from the host",
                    ))
                    .unwrap_or_default();
                }
                if self
                    .task_owner(tid)
                    .is_some_and(|owner| owner.eq_ignore_ascii_case(viewer_peer))
                {
                    return serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        -32602,
                        "viewerPeerId must differ from the task owner",
                    ))
                    .unwrap_or_default();
                }
                let can_cancel = req
                    .params
                    .get("canCancel")
                    .or_else(|| req.params.get("can_cancel"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let revoked = req
                    .params
                    .get("revoked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let effective_can_cancel = can_cancel && !revoked;
                let mut updated_task = None;
                if let Ok(mut g) = self.tasks.write() {
                    if let Some(managed) = g.get_mut(tid) {
                        let now = now_unix_secs();
                        if let Some(existing) = managed
                            .task
                            .authorizations
                            .iter_mut()
                            .find(|auth| auth.peer_id.eq_ignore_ascii_case(viewer_peer))
                        {
                            existing.can_cancel = effective_can_cancel;
                            existing.revoked = revoked;
                            existing.granted_by = Some(caller_peer.to_string());
                            existing.granted_at_unix = now;
                        } else {
                            managed.task.authorizations.push(TaskAuthorization {
                                peer_id: viewer_peer.to_string(),
                                can_cancel: effective_can_cancel,
                                granted_by: Some(caller_peer.to_string()),
                                granted_at_unix: now,
                                revoked,
                            });
                        }
                        managed.updated_at_unix = now;
                        updated_task = Some(managed.task.clone());
                    }
                }
                let Some(task) = updated_task else {
                    return serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        -32002,
                        format!("task '{tid}' not found"),
                    ))
                    .unwrap_or_default();
                };
                let audit_action = if revoked {
                    "agent_hub_task_revoke"
                } else {
                    "agent_hub_task_authorize"
                };
                self.record_audit(
                    caller_peer,
                    audit_action,
                    format!(
                        "agent={agent_id} task={tid} viewer={viewer_peer} can_cancel={effective_can_cancel} revoked={revoked}"
                    ),
                    true,
                );
                serde_json::to_string(&JsonRpcResponse::ok(
                    req.id,
                    serde_json::to_value(task).unwrap_or(Value::Null),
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
                    dangerous_cli_flags_allowed,
                    approval_task_id_override,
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
        dangerous_cli_flags_allowed: bool,
        approval_task_id_override: Option<&str>,
    ) -> String {
        // Screen forbidden CLI approval-bypass flags before parsing the message, materializing
        // artifacts, or inserting a managed task. A rejected request must have zero side effects.
        if let Some(flag) =
            crate::agent_hub::approval::detect_forbidden_bypass_flag(&agent_cfg.extra_args)
        {
            return serde_json::to_string(&JsonRpcResponse::err(
                req.id,
                HitlErrorCode::ApprovalBypassRejected.code(),
                format!("forbidden CLI approval bypass flag rejected: {flag}"),
            ))
            .unwrap_or_default();
        }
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
            .or_else(|| approval_task_id_override.map(ToString::to_string))
            .unwrap_or_else(generate_task_id);
        let requested_owner = msg
            .metadata
            .as_ref()
            .and_then(owner_peer_from_metadata)
            .or_else(|| {
                req.params
                    .get("ownerPeerId")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            });
        let owner_peer = match requested_owner {
            Some(raw) if !raw.trim().is_empty() => {
                let trimmed = raw.trim().to_string();
                if self.caller_is_local_peer(caller_peer)
                    || trimmed.eq_ignore_ascii_case(caller_peer)
                {
                    trimmed
                } else {
                    // Reject remote callers claiming another peer (including "local") as owner.
                    let reason = "ownerPeerId does not match caller peer";
                    self.record_task_access_denied(
                        caller_peer,
                        req.method.as_str(),
                        &task_id,
                        &agent_cfg.id,
                        reason,
                    );
                    return serde_json::to_string(&JsonRpcResponse::err(
                        req.id,
                        HitlErrorCode::ApprovalDenied.code(),
                        reason,
                    ))
                    .unwrap_or_default();
                }
            }
            _ => caller_peer.to_string(),
        };
        let context_id = msg
            .context_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("ctx-{}", short_id(&task_id)));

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
                "ownerPeerId": owner_peer,
            })),
            authorizations: Vec::new(),
        };

        // Atomically claim/insert the task under the tasks write lock before any artifact
        // materialization or agent execution. Owner mismatch is rejected (and audited); an
        // equivalent duplicate submission is idempotent; a non-equivalent update of a
        // non-terminal task is rejected without overwriting it.
        match self.claim_managed_task(
            ManagedTask {
                task: initial_task.clone(),
                target_peer: "local".to_string(),
                target_agent: agent_cfg.id.clone(),
                caller_peer: caller_peer.to_string(),
                caller_agent: caller_agent.unwrap_or("client").to_string(),
                prompt_preview: truncate_preview(&msg.text_body(), 160),
                updated_at_unix: now_unix_secs(),
                cancel_tx,
                events_tx: events_tx.clone(),
                owner_peer: Some(owner_peer.clone()),
            },
            caller_peer,
            &msg,
        ) {
            Ok(TaskClaimOutcome::Claimed) => {}
            Ok(TaskClaimOutcome::Duplicate(existing)) => {
                self.record_audit(
                    caller_peer,
                    "agent_hub_task_deduplicated",
                    format!(
                        "agent={} task={} state={}",
                        agent_cfg.id,
                        task_id,
                        existing.status.state.as_str()
                    ),
                    true,
                );
                return serde_json::to_string(&JsonRpcResponse::ok(
                    req.id,
                    serde_json::to_value(existing).unwrap_or(Value::Null),
                ))
                .unwrap_or_default();
            }
            Err(TaskClaimError::NotOwner(reason)) => {
                self.record_task_access_denied(
                    caller_peer,
                    req.method.as_str(),
                    &task_id,
                    &agent_cfg.id,
                    &reason,
                );
                return serde_json::to_string(&JsonRpcResponse::err(
                    req.id,
                    HitlErrorCode::ApprovalDenied.code(),
                    reason,
                ))
                .unwrap_or_default();
            }
            Err(TaskClaimError::Conflict(reason)) | Err(TaskClaimError::Unavailable(reason)) => {
                return serde_json::to_string(&JsonRpcResponse::err(
                    req.id,
                    HitlErrorCode::ApprovalDenied.code(),
                    reason,
                ))
                .unwrap_or_default();
            }
        }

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
        if let Ok(mut g) = self.tasks.write() {
            if let Some(m) = g.get_mut(&task_id) {
                m.prompt_preview = prompt_preview;
            }
        }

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
        let exec_res = execute_cli_agent_approved(
            &agent_cfg,
            &prompt,
            &exec_overrides,
            timeout,
            cancel_rx,
            chunk_tx,
            dangerous_cli_flags_allowed,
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

    fn claim_managed_task(
        &self,
        managed: ManagedTask,
        caller_peer: &str,
        request_msg: &A2aMessage,
    ) -> Result<TaskClaimOutcome, TaskClaimError> {
        let mut g = self
            .tasks
            .write()
            .map_err(|_| TaskClaimError::Unavailable("task store lock poisoned".to_string()))?;
        let task_id = managed.task.id.clone();
        if let Some(existing) = g.get(&task_id) {
            let owner = existing
                .owner_peer
                .clone()
                .or_else(|| {
                    existing
                        .task
                        .metadata
                        .as_ref()
                        .and_then(owner_peer_from_metadata)
                })
                .or_else(|| {
                    if existing.caller_peer.is_empty() {
                        None
                    } else {
                        Some(existing.caller_peer.clone())
                    }
                });
            let owned_by_caller = owner
                .as_deref()
                .is_some_and(|o| o.eq_ignore_ascii_case(caller_peer));
            if !self.caller_is_local_peer(caller_peer) && !owned_by_caller {
                return Err(TaskClaimError::NotOwner(
                    "caller peer is not the owner of this task".to_string(),
                ));
            }
            // Equivalent duplicate submission (same agent, same taskId, same request content /
            // params; per-request message/rpc ids are ignored) is idempotent: return the existing
            // task snapshot without re-materializing or re-executing.
            let equivalent = existing
                .target_agent
                .eq_ignore_ascii_case(&managed.target_agent)
                && existing
                    .task
                    .history
                    .first()
                    .is_some_and(|original| message_requests_equivalent(original, request_msg));
            if equivalent {
                return Ok(TaskClaimOutcome::Duplicate(Box::new(existing.task.clone())));
            }
            if !existing.task.status.state.is_terminal() {
                return Err(TaskClaimError::Conflict(
                    "task is already in progress; concurrent update rejected".to_string(),
                ));
            }
        } else if g.len() >= MAX_RETAINED_TASKS {
            if let Some(oldest_key) = g
                .iter()
                .filter(|(_, m)| m.task.status.state.is_terminal())
                .min_by_key(|(_, m)| m.updated_at_unix)
                .map(|(k, _)| k.clone())
            {
                g.remove(&oldest_key);
            }
        }
        g.insert(task_id, managed);
        Ok(TaskClaimOutcome::Claimed)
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
            authorizations: Vec::new(),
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
            authorizations: Vec::new(),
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
            owner_peer: None,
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

    /// Forward a HITL v2 A2A JSON-RPC 2.0 request to a remote peer. The caller identity is bound
    /// to this endpoint and the request carries the explicit v2 capability flag and optional
    /// one-time approval ticket (never an implicit auto-approve fallback).
    // reason: preserves flat explicit v2 RPC forwarding parameters matching gateway and tunnel call sites
    #[allow(clippy::too_many_arguments)]
    pub async fn call_remote_agent_rpc_v2(
        &self,
        peer_ref: &str,
        agent_id: &str,
        rpc_body: String,
        caller_agent: Option<String>,
        trace_id: Option<String>,
        hop_count: u8,
        approval_ticket: Option<aether_protocol::approval::ApprovalTicket>,
        peer_supports_v2: bool,
    ) -> Result<AgentRpcResponseV2, CoreError> {
        self.call_remote_agent_rpc_v2_with_request_id(
            peer_ref,
            agent_id,
            rpc_body,
            caller_agent,
            trace_id,
            hop_count,
            approval_ticket,
            peer_supports_v2,
            None,
        )
        .await
    }

    /// Same as `call_remote_agent_rpc_v2`, but lets a caller pin a stable request_id across a
    /// challenge response and the subsequent approved retry. This is required so a one-time
    /// ticket remains bound to the exact original request instead of a newly derived ID.
    // reason: extends call_remote_agent_rpc_v2 with explicit request_id to keep ticket binding visible
    #[allow(clippy::too_many_arguments)]
    pub async fn call_remote_agent_rpc_v2_with_request_id(
        &self,
        peer_ref: &str,
        agent_id: &str,
        rpc_body: String,
        caller_agent: Option<String>,
        trace_id: Option<String>,
        hop_count: u8,
        approval_ticket: Option<aether_protocol::approval::ApprovalTicket>,
        peer_supports_v2: bool,
        request_id: Option<String>,
    ) -> Result<AgentRpcResponseV2, CoreError> {
        let (peer_id, direct_addr) = self.resolve_peer_target(peer_ref)?;
        let (client, owned_ep) = self
            .connect_peer_tunnel(&peer_id, direct_addr.as_deref())
            .await?;
        let request_id = request_id.unwrap_or_else(|| {
            format!(
                "req_{}",
                short_id(&format!("{peer_id}:{agent_id}:{trace_id:?}"))
            )
        });
        let req = AgentRpcRequestV2 {
            protocol_version: AGENT_RPC_V2_VERSION,
            request_id,
            agent_id: agent_id.to_string(),
            jsonrpc_body: rpc_body,
            caller_peer: self.endpoint_id.clone(),
            caller_agent,
            caller_kind: CallerKind::RemotePeer,
            trace_id: trace_id.unwrap_or_default(),
            hop_count: hop_count.saturating_add(1),
            approval_ticket,
            peer_supports_v2,
        };
        let res = client.call_agent_rpc_v2(req).await;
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

    /// Forward a streaming A2A JSON-RPC 2.0 request through the HITL v2 unary gate, then emit the
    /// approved JSON-RPC result as SSE frames. This guarantees streaming paths cannot bypass
    /// approval or auto-approve fallback.
    // reason: mirrors call_remote_agent_rpc_v2 plus stream sender to keep streaming v2 gate explicit
    #[allow(clippy::too_many_arguments)]
    pub async fn call_remote_agent_stream_v2(
        &self,
        peer_ref: &str,
        agent_id: &str,
        rpc_body: String,
        caller_agent: Option<String>,
        trace_id: Option<String>,
        hop_count: u8,
        approval_ticket: Option<aether_protocol::approval::ApprovalTicket>,
        peer_supports_v2: bool,
        event_tx: mpsc::UnboundedSender<AgentStreamFrame>,
    ) -> Result<(), CoreError> {
        self.call_remote_agent_stream_v2_with_request_id(
            peer_ref,
            agent_id,
            rpc_body,
            caller_agent,
            trace_id,
            hop_count,
            approval_ticket,
            peer_supports_v2,
            None,
            event_tx,
        )
        .await
    }

    /// Same as `call_remote_agent_stream_v2`, with a stable request_id shared by the gateway's
    /// challenge retry and streaming execution.
    // reason: extends call_remote_agent_stream_v2 with explicit request_id for challenge retry binding
    #[allow(clippy::too_many_arguments)]
    pub async fn call_remote_agent_stream_v2_with_request_id(
        &self,
        peer_ref: &str,
        agent_id: &str,
        rpc_body: String,
        caller_agent: Option<String>,
        trace_id: Option<String>,
        hop_count: u8,
        approval_ticket: Option<aether_protocol::approval::ApprovalTicket>,
        peer_supports_v2: bool,
        request_id: Option<String>,
        event_tx: mpsc::UnboundedSender<AgentStreamFrame>,
    ) -> Result<(), CoreError> {
        let resp = self
            .call_remote_agent_rpc_v2_with_request_id(
                peer_ref,
                agent_id,
                rpc_body,
                caller_agent,
                trace_id,
                hop_count,
                approval_ticket,
                peer_supports_v2,
                request_id,
            )
            .await?;
        if resp.ok {
            let _ = event_tx.send(AgentStreamFrame::Event {
                data_json: resp.jsonrpc_body,
            });
            let _ = event_tx.send(AgentStreamFrame::End);
        } else {
            // Preserve the canonical JSON-RPC error body (code, message, challenge/anchor data)
            // verbatim instead of collapsing it into a transport error.
            let body = if resp.jsonrpc_body.trim().is_empty() {
                jsonrpc_error_with_data(
                    Value::Null,
                    resp.error_code.unwrap_or(-32020),
                    resp.error
                        .unwrap_or_else(|| "remote agent RPC rejected".to_string()),
                    None,
                )
            } else {
                resp.jsonrpc_body
            };
            let _ = event_tx.send(AgentStreamFrame::Error { message: body });
        }
        Ok(())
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
        gateway_get_json, gateway_post_raw, gateway_post_raw_with_headers,
        load_live_gateway_descriptor, GatewayRequestHeaders,
    };
    use crate::tunnel::{serve_tunnel_connection, TunnelHostContext};
    use aether_protocol::approval::ApprovalDecisionPayload;

    #[tokio::test]
    async fn p2p_quic_a2a_discovery_rpc_artifact_and_http_gateway_e2e() {
        let tmp_root = std::env::temp_dir().join(format!(
            "aether-agent-hub-e2e-{}-{}",
            std::process::id(),
            now_unix_secs()
        ));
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

        let host_audit = AuditLogger::new(tmp_root.join("host-audit").join("audit.jsonl"));
        let host_hub = AgentHubService::new(
            host_id.clone(),
            &host_cfg,
            Some(host_key),
            host_art_dir,
            Some(host_audit),
        );
        host_hub.set_shared_endpoint(Some(host_ep.clone()));
        // F2 fail-closed default: explicitly grant the remote client the approve tier over the
        // echo agent so this test still exercises the remote HITL approval flow.
        host_hub.grant_access(
            &client_id,
            crate::agent_hub::access::AccessTier::Approve,
            &["echo"],
        );

        let mut acl = crate::peer_acl::PeerAcl::default();
        acl.insert(
            &client_id.to_ascii_lowercase(),
            aether_protocol::tunnel::PeerPermissions::default(),
            None,
        );
        let host_ctx = TunnelHostContext::new(
            "Remote-Mac-Test",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_peer_acl(Arc::new(RwLock::new(acl)))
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
        let pending_headers = GatewayRequestHeaders {
            caller_agent: Some("win-codex".to_string()),
            trace_id: Some("trace-e2e-rpc-1".to_string()),
            request_id: Some("req-e2e-rpc-1".to_string()),
            hop_count: Some(0),
            approval_ticket: None,
        };
        let pending_raw = gateway_post_raw_with_headers(
            &live,
            "/a2a/peers/Remote-Mac/echo/rpc",
            rpc_req.clone(),
            &pending_headers,
            Duration::from_secs(20),
        )
        .await
        .expect("remote A2A message/send pending approval");
        let pending_resp: Value = serde_json::from_str(&pending_raw).expect("parse pending resp");
        assert_eq!(
            pending_resp["error"]["code"].as_i64(),
            Some(HitlErrorCode::ApprovalRequired.code()),
            "unapproved remote T2 call must return -32005: {pending_raw}"
        );
        assert_eq!(
            pending_resp["error"]["data"]["taskState"].as_str(),
            Some("input-required"),
            "HITL -32005 must expose A2A TaskState::InputRequired: {pending_raw}"
        );
        let challenge_value = &pending_resp["error"]["data"]["challenge"];
        let challenge: aether_protocol::approval::ApprovalChallenge =
            serde_json::from_value(challenge_value.clone()).expect("challenge in error.data");
        assert_eq!(
            challenge.risk_tier,
            aether_protocol::approval::RiskTier::T2RemoteControl
        );
        assert_eq!(host_hub.approval_gate().pending_count(), 1);

        let status = host_hub.on_approval_decision(ApprovalDecisionPayload {
            challenge_id: challenge.challenge_id.clone(),
            request_id: challenge.request_id.clone(),
            mode: ApprovalMode::ApproveOnce,
            channel: ConfirmationChannel::PhysicalConfirm,
            approver_id: "local-owner".to_string(),
            decided_at_unix_ms: now_unix_secs() * 1000,
            reason: Some("e2e physical confirmation".to_string()),
        });
        assert_eq!(
            status.state,
            ApprovalState::Approved,
            "decision status: {status:?}"
        );
        let ticket = status.ticket.expect("approved ticket");
        assert_eq!(ticket.request_id, "req-e2e-rpc-1");

        let approved_headers = GatewayRequestHeaders {
            approval_ticket: Some(ticket),
            ..pending_headers.clone()
        };
        let approved_raw = gateway_post_raw_with_headers(
            &live,
            "/a2a/peers/Remote-Mac/echo/rpc",
            rpc_req.clone(),
            &approved_headers,
            Duration::from_secs(20),
        )
        .await
        .expect("approved remote A2A message/send");
        let approved_resp: Value = serde_json::from_str(&approved_raw).expect("parse rpc resp");
        assert_eq!(
            approved_resp["result"]["status"]["state"].as_str(),
            Some("completed"),
            "approved response: {approved_raw}"
        );
        let reply_text = approved_resp["result"]["status"]["message"]["parts"][0]["text"]
            .as_str()
            .unwrap_or("");
        assert!(
            reply_text.contains("ECHO:ping from windows agent"),
            "unexpected echo reply: {reply_text}"
        );
        // Replaying the same one-time ticket must be rejected with -32011.
        let replay_raw = gateway_post_raw_with_headers(
            &live,
            "/a2a/peers/Remote-Mac/echo/rpc",
            rpc_req,
            &approved_headers,
            Duration::from_secs(20),
        )
        .await
        .expect("replay should return JSON-RPC error");
        let replay_val: Value = serde_json::from_str(&replay_raw).expect("parse replay resp");
        assert_eq!(
            replay_val["error"]["code"].as_i64(),
            Some(HitlErrorCode::ApprovalBypassRejected.code())
        );

        // 5. Verify hop limit loop guard rejects excessive hop_count on a T0 read so the
        // approval gate (which runs first for T2/T3) cannot mask the hop guard.
        let loop_body = serde_json::to_string(&JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Value::String("loop-1".to_string()),
            method: "tasks/get".to_string(),
            params: serde_json::json!({ "id": "loop-task" }),
        })
        .unwrap();
        let loop_resp = host_hub
            .on_agent_rpc_v2(AgentRpcRequestV2 {
                protocol_version: AGENT_RPC_V2_VERSION,
                request_id: "loop-1".to_string(),
                agent_id: "echo".to_string(),
                jsonrpc_body: loop_body,
                caller_peer: client_id.clone(),
                caller_agent: Some("loop-agent".to_string()),
                caller_kind: CallerKind::RemotePeer,
                trace_id: "trace-loop-1".to_string(),
                hop_count: 99,
                approval_ticket: None,
                peer_supports_v2: true,
            })
            .await;
        assert!(
            loop_resp.jsonrpc_body.contains("hop limit"),
            "expected hop limit error: {}",
            loop_resp.jsonrpc_body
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

    fn v2_request(
        request_id: &str,
        agent_id: &str,
        jsonrpc_body: &str,
        caller_peer: &str,
        ticket: Option<aether_protocol::approval::ApprovalTicket>,
    ) -> AgentRpcRequestV2 {
        AgentRpcRequestV2 {
            protocol_version: AGENT_RPC_V2_VERSION,
            request_id: request_id.to_string(),
            agent_id: agent_id.to_string(),
            jsonrpc_body: jsonrpc_body.to_string(),
            caller_peer: caller_peer.to_string(),
            caller_agent: Some(format!(
                "peer-agent-{}",
                &caller_peer[..caller_peer.len().min(8)]
            )),
            caller_kind: CallerKind::RemotePeer,
            trace_id: format!("trace-{request_id}"),
            hop_count: 0,
            approval_ticket: ticket,
            peer_supports_v2: true,
        }
    }

    fn cancel_body_for_test(task_id: &str) -> String {
        serde_json::to_string(&JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Value::String("cancel-b".to_string()),
            method: "tasks/cancel".to_string(),
            params: serde_json::json!({ "id": task_id }),
        })
        .unwrap()
    }

    async fn approve_v2_call(
        host_hub: &Arc<AgentHubService>,
        first: AgentRpcResponseV2,
    ) -> aether_protocol::approval::ApprovalTicket {
        assert_eq!(
            first.error_code,
            Some(HitlErrorCode::ApprovalRequired.code()),
            "expected HITL approval challenge, body: {}",
            first.jsonrpc_body
        );
        let challenge = first.challenge.expect("challenge in v2 response");
        let status = host_hub.on_approval_decision(ApprovalDecisionPayload {
            challenge_id: challenge.challenge_id.clone(),
            request_id: challenge.request_id.clone(),
            mode: ApprovalMode::ApproveOnce,
            channel: ConfirmationChannel::PhysicalConfirm,
            approver_id: "local-owner".to_string(),
            decided_at_unix_ms: now_unix_secs() * 1000,
            reason: Some("sdk-04 authorization test".to_string()),
        });
        assert_eq!(status.state, ApprovalState::Approved, "status: {status:?}");
        status.ticket.expect("approved ticket")
    }

    #[tokio::test]
    async fn sdk04_three_peer_task_authorization_cancel_denial_and_idempotent_launch() {
        let tmp_root = std::env::temp_dir().join(format!(
            "aether-sdk04-three-peer-{}-{}",
            std::process::id(),
            now_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&tmp_root);
        std::fs::create_dir_all(&tmp_root).unwrap();
        let counter_path = tmp_root.join("launch-count.log");
        let counter_display = counter_path.to_string_lossy().to_string();
        #[cfg(target_os = "windows")]
        let counter_arg = counter_display.replace('\'', "''");

        #[cfg(target_os = "windows")]
        let (agent_exe, agent_args) = (
            "powershell.exe".to_string(),
            vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                format!(
                    "$in = [Console]::In.ReadToEnd(); Add-Content -LiteralPath '{counter_arg}' -Value 'launch'; Start-Sleep -Milliseconds 700; Write-Output ('SDK04:' + $in.Trim())"
                ),
            ],
        );
        #[cfg(not(target_os = "windows"))]
        let (agent_exe, agent_args) = (
            "/bin/sh".to_string(),
            vec![
                "-c".to_string(),
                format!("echo launch >> '{counter_display}'; sleep 0.7; printf 'SDK04:DONE'"),
            ],
        );

        let host_key = SecretKey::generate();
        let host_id = host_key.public().to_string();
        let peer_a = SecretKey::generate().public().to_string();
        let peer_b = SecretKey::generate().public().to_string();
        let peer_c = SecretKey::generate().public().to_string();

        let mut host_cfg = DeskAppConfig {
            device_name: "SDK04-Host".into(),
            ..Default::default()
        };
        host_cfg.agent_hub.local_http_port = 0;
        host_cfg.agent_hub.agents = vec![LocalAgentConfig {
            id: "echo".into(),
            name: "SDK04 Echo".into(),
            description: "Counts launches and returns a deterministic artifact".into(),
            adapter: LocalAgentAdapter::CustomCli,
            enabled: true,
            expose_to_peers: true,
            executable: agent_exe,
            extra_args: agent_args,
            skills: vec!["testing".into()],
            ..Default::default()
        }];

        let host_audit_path = tmp_root.join("host-audit").join("audit.jsonl");
        let host_audit = AuditLogger::new(host_audit_path.clone());
        let host_hub = AgentHubService::new(
            host_id.clone(),
            &host_cfg,
            Some(host_key),
            tmp_root.join("host-art"),
            Some(host_audit.clone()),
        );
        // HUB-05 fail-closed default: explicitly grant the three remote peers the dispatch tier
        // over ["echo"] so this fixture reaches the task-ownership/authorization checks instead
        // of the default read-only denial. Assertions on those denials are unchanged.
        for peer in [&peer_a, &peer_b, &peer_c] {
            host_hub.grant_access(
                peer,
                crate::agent_hub::access::AccessTier::Dispatch,
                &["echo"],
            );
        }

        // ── Peer A (owner) dispatches a task (T2 HITL ticket consumed). ───────────────
        let task_id = "task-sdk04-owned";
        let send_body = build_message_rpc_request(
            "send-1",
            "message/send",
            "report status",
            vec![],
            Some(task_id),
            None,
        );
        let send_req = v2_request("req-send-1", "echo", &send_body, &peer_a, None);
        let pending = host_hub.on_agent_rpc_v2(send_req.clone()).await;
        let ticket = approve_v2_call(&host_hub, pending).await;
        let send_req_approved = v2_request("req-send-1", "echo", &send_body, &peer_a, Some(ticket));
        let mut send_task = Some(tokio::spawn({
            let hub = Arc::clone(&host_hub);
            async move { hub.on_agent_rpc_v2(send_req_approved).await }
        }));

        // Wait until the managed task is visible (working), then owner authorizes Peer B.
        let mut saw_working = false;
        let mut early_response = None;
        for _ in 0..100 {
            if let Some(task) = host_hub.get_task(task_id) {
                saw_working = task.status.state == TaskState::Working;
                break;
            }
            if send_task.as_ref().is_some_and(|h| h.is_finished()) {
                early_response = Some(send_task.take().unwrap().await.unwrap());
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if !saw_working {
            panic!(
                "task should become visible in Working state; early_response={early_response:?}; summaries={:?}",
                host_hub.list_task_summaries()
            );
        }
        let send_task = send_task.take().expect("send task still running");

        let authorize_body = serde_json::to_string(&JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Value::String("authorize-1".to_string()),
            method: "tasks/authorize".to_string(),
            params: serde_json::json!({
                "id": task_id,
                "viewerPeerId": peer_b,
                "canCancel": false,
            }),
        })
        .unwrap();
        let auth_pending = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-auth-1",
                "echo",
                &authorize_body,
                &peer_a,
                None,
            ))
            .await;
        let auth_ticket = approve_v2_call(&host_hub, auth_pending).await;
        let auth_ok = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-auth-1",
                "echo",
                &authorize_body,
                &peer_a,
                Some(auth_ticket),
            ))
            .await;
        assert!(
            auth_ok.ok,
            "owner authorize failed: {}",
            auth_ok.jsonrpc_body
        );
        let auth_val: Value = serde_json::from_str(&auth_ok.jsonrpc_body).unwrap();
        let auth_record = &auth_val["result"]["authorizations"][0];
        assert_eq!(auth_record["peerId"].as_str(), Some(peer_b.as_str()));
        assert_eq!(auth_record["grantedBy"].as_str(), Some(peer_a.as_str()));
        assert_eq!(auth_record["canCancel"].as_bool(), Some(false));

        // Peer B reads the same task while working (same task id and owner metadata).
        let get_body = serde_json::to_string(&JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Value::String("get-b-1".to_string()),
            method: "tasks/get".to_string(),
            params: serde_json::json!({ "id": task_id }),
        })
        .unwrap();
        let b_get = host_hub
            .on_agent_rpc_v2(v2_request("req-get-b-1", "echo", &get_body, &peer_b, None))
            .await;
        assert!(
            b_get.ok,
            "authorized peer B get failed: {}",
            b_get.jsonrpc_body
        );
        let b_val: Value = serde_json::from_str(&b_get.jsonrpc_body).unwrap();
        assert_eq!(b_val["result"]["id"].as_str(), Some(task_id));
        assert_eq!(
            b_val["result"]["status"]["state"].as_str(),
            Some("working"),
            "authorized viewer must observe the same in-progress state"
        );
        assert_eq!(
            b_val["result"]["metadata"]["ownerPeerId"].as_str(),
            Some(peer_a.as_str())
        );

        // Owner's send completes and exposes the artifact.
        let send_resp = send_task.await.unwrap();
        assert!(
            send_resp.ok,
            "owner send failed: {}",
            send_resp.jsonrpc_body
        );
        let send_val: Value = serde_json::from_str(&send_resp.jsonrpc_body).unwrap();
        assert_eq!(
            send_val["result"]["status"]["state"].as_str(),
            Some("completed")
        );
        let owner_artifact = send_val["result"]["artifacts"][0]["artifactId"]
            .as_str()
            .unwrap()
            .to_string();

        // Peer B reads the completed task and sees the same artifact output.
        let b_get_done = host_hub
            .on_agent_rpc_v2(v2_request("req-get-b-2", "echo", &get_body, &peer_b, None))
            .await;
        assert!(b_get_done.ok, "peer B completed read failed");
        let b_done_val: Value = serde_json::from_str(&b_get_done.jsonrpc_body).unwrap();
        assert_eq!(
            b_done_val["result"]["status"]["state"].as_str(),
            Some("completed")
        );
        assert_eq!(
            b_done_val["result"]["artifacts"][0]["artifactId"].as_str(),
            Some(owner_artifact.as_str())
        );
        assert_eq!(
            b_done_val["result"]["id"].as_str(),
            send_val["result"]["id"].as_str()
        );

        // Owner revokes Peer B's viewer authorization. Revocation is persisted on the
        // authorization record, audited as agent_hub_task_revoke, and denies B's subsequent
        // tasks/get, tasks/cancel, and tasks/resubscribe calls.
        let revoke_body = serde_json::to_string(&JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Value::String("revoke-b".to_string()),
            method: "tasks/authorize".to_string(),
            params: serde_json::json!({
                "id": task_id,
                "viewerPeerId": peer_b,
                "canCancel": true,
                "revoked": true,
            }),
        })
        .unwrap();
        let revoke_pending = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-revoke-b",
                "echo",
                &revoke_body,
                &peer_a,
                None,
            ))
            .await;
        let revoke_ticket = approve_v2_call(&host_hub, revoke_pending).await;
        let revoke_resp = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-revoke-b",
                "echo",
                &revoke_body,
                &peer_a,
                Some(revoke_ticket),
            ))
            .await;
        assert!(
            revoke_resp.ok,
            "owner revoke failed: {}",
            revoke_resp.jsonrpc_body
        );
        let revoke_val: Value = serde_json::from_str(&revoke_resp.jsonrpc_body).unwrap();
        let revoked_record = &revoke_val["result"]["authorizations"][0];
        assert_eq!(revoked_record["peerId"].as_str(), Some(peer_b.as_str()));
        assert_eq!(revoked_record["revoked"].as_bool(), Some(true));
        assert_eq!(revoked_record["canCancel"].as_bool(), Some(false));

        let b_get_revoked = host_hub
            .on_agent_rpc_v2(v2_request("req-get-b-3", "echo", &get_body, &peer_b, None))
            .await;
        assert_eq!(
            b_get_revoked.error_code,
            Some(HitlErrorCode::ApprovalDenied.code()),
            "revoked peer B get must be denied: {}",
            b_get_revoked.jsonrpc_body
        );

        let cancel_b_pending = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-cancel-b",
                "echo",
                &cancel_body_for_test(task_id),
                &peer_b,
                None,
            ))
            .await;
        let cancel_b_ticket = approve_v2_call(&host_hub, cancel_b_pending).await;
        let cancel_b = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-cancel-b",
                "echo",
                &cancel_body_for_test(task_id),
                &peer_b,
                Some(cancel_b_ticket),
            ))
            .await;
        assert_eq!(
            cancel_b.error_code,
            Some(HitlErrorCode::ApprovalDenied.code()),
            "revoked peer B cancel must be denied: {}",
            cancel_b.jsonrpc_body
        );

        let resubscribe_body = serde_json::to_string(&JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Value::String("resub-b".to_string()),
            method: "tasks/resubscribe".to_string(),
            params: serde_json::json!({ "id": task_id }),
        })
        .unwrap();
        let resub_pending = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-resub-b",
                "echo",
                &resubscribe_body,
                &peer_b,
                None,
            ))
            .await;
        let resub_ticket = approve_v2_call(&host_hub, resub_pending).await;
        let resub_b = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-resub-b",
                "echo",
                &resubscribe_body,
                &peer_b,
                Some(resub_ticket),
            ))
            .await;
        assert_eq!(
            resub_b.error_code,
            Some(HitlErrorCode::ApprovalDenied.code()),
            "revoked peer B resubscribe must be denied: {}",
            resub_b.jsonrpc_body
        );

        // A non-owner peer cannot revoke another viewer's authorization.
        let c_revoke_pending = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-revoke-c",
                "echo",
                &revoke_body,
                &peer_c,
                None,
            ))
            .await;
        let c_revoke_ticket = approve_v2_call(&host_hub, c_revoke_pending).await;
        let c_revoke = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-revoke-c",
                "echo",
                &revoke_body,
                &peer_c,
                Some(c_revoke_ticket),
            ))
            .await;
        assert_eq!(
            c_revoke.error_code,
            Some(HitlErrorCode::ApprovalDenied.code()),
            "non-owner revoke must be denied: {}",
            c_revoke.jsonrpc_body
        );

        // Peer C is neither owner nor authorized: reads are refused and cancel is refused even
        // after a HITL ticket is granted, with a structured denial audit record.
        let c_get = host_hub
            .on_agent_rpc_v2(v2_request("req-get-c-1", "echo", &get_body, &peer_c, None))
            .await;
        assert_eq!(
            c_get.error_code,
            Some(HitlErrorCode::ApprovalDenied.code()),
            "unauthorized peer C get must be denied: {}",
            c_get.jsonrpc_body
        );

        let cancel_body = serde_json::to_string(&JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Value::String("cancel-c".to_string()),
            method: "tasks/cancel".to_string(),
            params: serde_json::json!({ "id": task_id }),
        })
        .unwrap();
        let c_cancel_pending = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-cancel-c",
                "echo",
                &cancel_body,
                &peer_c,
                None,
            ))
            .await;
        let c_cancel_ticket = approve_v2_call(&host_hub, c_cancel_pending).await;
        let c_cancel = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-cancel-c",
                "echo",
                &cancel_body,
                &peer_c,
                Some(c_cancel_ticket),
            ))
            .await;
        assert_eq!(
            c_cancel.error_code,
            Some(HitlErrorCode::ApprovalDenied.code()),
            "unauthorized peer C cancel must be denied: {}",
            c_cancel.jsonrpc_body
        );
        assert!(c_cancel.jsonrpc_body.contains("not the owner"));

        let audit_entries = host_audit.read_recent(400);
        assert!(
            audit_entries.iter().any(|e| {
                e.action == "agent_hub_task_denied"
                    && !e.allowed
                    && e.peer_id == peer_c
                    && e.detail.contains("method=tasks/cancel")
            }),
            "expected audited denial for peer C cancel, entries: {audit_entries:?}"
        );
        assert!(
            audit_entries.iter().any(|e| {
                e.action == "agent_hub_task_authorize" && e.allowed && e.detail.contains(&peer_b)
            }),
            "expected audited authorization grant for peer B"
        );
        assert!(
            audit_entries.iter().any(|e| {
                e.action == "agent_hub_task_revoke"
                    && e.allowed
                    && e.detail.contains(&peer_b)
                    && e.detail.contains("revoked=true")
            }),
            "expected audited revocation for peer B, entries: {audit_entries:?}"
        );
        for denied_method in ["tasks/get", "tasks/cancel", "tasks/resubscribe"] {
            assert!(
                audit_entries.iter().any(|e| {
                    e.action == "agent_hub_task_denied"
                        && !e.allowed
                        && e.peer_id == peer_b
                        && e.detail.contains(&format!("method={denied_method}"))
                }),
                "expected audited denial for revoked peer B {denied_method}, entries: {audit_entries:?}"
            );
        }
        assert!(
            audit_entries.iter().any(|e| {
                e.action == "agent_hub_task_denied"
                    && !e.allowed
                    && e.peer_id == peer_c
                    && e.detail.contains("method=tasks/authorize")
            }),
            "expected audited denial for non-owner revoke, entries: {audit_entries:?}"
        );

        // Duplicate owner submission with the same task id (e.g. UI refresh) must return the
        // same completed task and never launch the agent a second time.
        let duplicate_body = build_message_rpc_request(
            "send-2",
            "message/send",
            "report status",
            vec![],
            Some(task_id),
            None,
        );
        let dup_pending = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-send-2",
                "echo",
                &duplicate_body,
                &peer_a,
                None,
            ))
            .await;
        let dup_ticket = approve_v2_call(&host_hub, dup_pending).await;
        let dup_resp = host_hub
            .on_agent_rpc_v2(v2_request(
                "req-send-2",
                "echo",
                &duplicate_body,
                &peer_a,
                Some(dup_ticket),
            ))
            .await;
        assert!(
            dup_resp.ok,
            "duplicate send failed: {}",
            dup_resp.jsonrpc_body
        );
        let dup_val: Value = serde_json::from_str(&dup_resp.jsonrpc_body).unwrap();
        assert_eq!(dup_val["result"]["id"].as_str(), Some(task_id));
        assert_eq!(
            dup_val["result"]["status"]["state"].as_str(),
            Some("completed")
        );
        assert_eq!(
            dup_val["result"]["authorizations"][0]["revoked"].as_bool(),
            Some(true),
            "duplicate owner replay must not clear the revocation state"
        );

        let launch_count = std::fs::read_to_string(&counter_path)
            .expect("launch counter file")
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
        assert_eq!(launch_count, 1, "agent process must launch exactly once");
        let dedup_audit = host_audit.read_recent(400);
        assert!(
            dedup_audit
                .iter()
                .any(|e| e.action == "agent_hub_task_deduplicated" && e.allowed),
            "expected deduplication audit record"
        );

        let _ = std::fs::remove_dir_all(&tmp_root);
    }
}
