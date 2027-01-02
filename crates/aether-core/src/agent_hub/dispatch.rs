//! Targeted single-chat and authorized-scope broadcast dispatch (`HUB-04`).
//!
//! Each recipient instance receives an independent status receipt (`Delivered` / `Offline` /
//! `Denied` / `Unsupported` / `Failed`). Offline or unauthorized recipients never block other
//! recipients. Replaying the same request/task idempotency key returns the cached receipt with
//! `Duplicate` statuses and does not re-execute any recipient or consume approval tickets.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use aether_protocol::approval::{
    AgentRpcRequestV2, AgentRpcResponseV2, ApprovalTicket, CallerKind, AGENT_RPC_V2_VERSION,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agent_hub::a2a::{JsonRpcRequest, TaskState};
use crate::agent_hub::access::{AccessDenial, AccessGrant, AccessTier};
use crate::agent_hub::adapters::probe_local_agent;
use crate::agent_hub::interop::{parse_task_state, unsupported_capability};
use crate::agent_hub::AgentHubService;
use crate::audit::sha256_hex;
use aether_protocol::approval::HitlErrorCode;

/// ASCII-only short hash used in derived task/request/trace ids. `short_id` may include a
/// Unicode ellipsis, which is invalid in HTTP headers when dispatch targets an `a2a-http` bridge.
fn ascii_short_hash(input: &str) -> String {
    sha256_hex(input.as_bytes())[..16].to_string()
}

/// Maximum number of cached dispatch receipts retained in memory. Once exceeded, the oldest
/// receipt is evicted; a later replay of an evicted key is treated as a new dispatch and may
/// execute again (documented idempotency window).
pub const MAX_DISPATCH_RECEIPTS: usize = 1024;

/// Cached dispatch receipt plus the request fingerprint it was produced from. `base_fingerprint`
/// excludes approval tickets so a request that was parked on `ApprovalRequired` can be retried
/// with a newly minted bound ticket without triggering a false idempotency conflict.
#[derive(Debug, Clone)]
pub struct DispatchCacheEntry {
    pub fingerprint: String,
    pub base_fingerprint: String,
    pub receipt: DispatchReceipt,
}

/// Shared dispatch idempotency state: cache lookup and in-flight registration happen under one
/// mutex so concurrent identical keys cannot slip past each other (no TOCTOU).
#[derive(Debug, Default)]
pub struct DispatchState {
    pub receipts: HashMap<String, DispatchCacheEntry>,
    pub order: VecDeque<String>,
    pub in_flight: HashMap<String, String>,
}

impl DispatchState {
    pub fn insert_receipt(&mut self, key: String, entry: DispatchCacheEntry) {
        if !self.receipts.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        self.receipts.insert(key, entry);
        while self.receipts.len() > MAX_DISPATCH_RECEIPTS {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            self.receipts.remove(&old);
        }
    }

    pub fn remove_in_flight(&mut self, key: &str) {
        self.in_flight.remove(key);
    }
}

/// RAII guard that clears an in-flight dispatch key when the future is canceled, dropped, or
/// panics before execution finishes.
struct InFlightGuard {
    service: Arc<AgentHubService>,
    key: String,
    armed: bool,
}

impl InFlightGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if self.armed {
            if let Ok(mut st) = self.service.dispatch_state.lock() {
                st.remove_in_flight(&self.key);
            }
        }
    }
}

fn default_dispatch_method() -> String {
    "message/send".to_string()
}

/// One recipient instance: a specific peer + agent + instance identifier.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchTarget {
    pub instance_id: String,
    pub peer_id: String,
    pub agent_id: String,
}

impl DispatchTarget {
    pub fn local(instance_id: impl Into<String>, agent_id: impl Into<String>) -> Self {
        Self {
            instance_id: instance_id.into(),
            peer_id: "local".to_string(),
            agent_id: agent_id.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecipientStatus {
    Delivered,
    Offline,
    Denied,
    Unsupported,
    Duplicate,
    Conflict,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecipientReceipt {
    pub instance_id: String,
    pub peer_id: String,
    pub agent_id: String,
    pub status: RecipientStatus,
    /// True only when this dispatch caused an agent-side task execution/takeover.
    pub executed: bool,
    pub task_id: Option<String>,
    pub task_state: Option<TaskState>,
    pub detail: String,
    /// True when this recipient is parked on HITL approval (`-32005`) and the dispatch is
    /// retryable after the Host approves the challenge; such receipts are never served as
    /// terminal `Duplicate` replays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approval_required: bool,
    /// Challenge id returned by the Host for an approval-required recipient, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchRequest {
    /// Caller-chosen request identifier (part of the idempotency key).
    pub request_id: String,
    /// Optional caller-chosen task identifier (base id; multi-target broadcasts derive per-instance
    /// task ids deterministically).
    #[serde(default)]
    pub task_id: Option<String>,
    pub caller_peer: String,
    /// `false` = single-chat (must have exactly one target); `true` = broadcast within scope.
    pub broadcast: bool,
    #[serde(default = "default_dispatch_method")]
    pub method: String,
    /// Base A2A JSON-RPC body; per-target task/request ids are injected deterministically.
    pub rpc_body: String,
    pub targets: Vec<DispatchTarget>,
    /// Optional pre-approved HITL tickets keyed by `instance_id` (bound to the exact inner call
    /// produced by `build_dispatch_agent_request`).
    #[serde(default)]
    pub approval_tickets: BTreeMap<String, ApprovalTicket>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchReceipt {
    pub idempotency_key: String,
    pub broadcast: bool,
    pub duplicate: bool,
    /// True when the same idempotency key was reused with different request content; no target
    /// was executed and the previous receipt is intentionally not returned.
    #[serde(default)]
    pub conflict: bool,
    pub results: Vec<RecipientReceipt>,
    pub executed_count: usize,
}

impl DispatchReceipt {
    /// True when at least one recipient is parked on HITL approval and must be retryable.
    pub fn requires_approval_retry(&self) -> bool {
        self.results.iter().any(|r| r.approval_required)
    }
}

impl AgentHubService {
    /// Stable idempotency key combining caller peer, request id, task id, and (if both empty)
    /// the full request content fingerprint. Content (method, canonical `rpc_body`, targets,
    /// broadcast flag, approval tickets) is also bound in the cached entry fingerprint so the
    /// same key with different content is rejected as an explicit conflict.
    pub fn dispatch_idempotency_key(&self, req: &DispatchRequest) -> String {
        let peer = Self::normalize_peer_key(&req.caller_peer);
        let req_id = req.request_id.trim();
        let task_id = req.task_id.as_deref().map(str::trim).unwrap_or("");
        if !req_id.is_empty() {
            format!("{peer}:req:{req_id}:task:{task_id}")
        } else if !task_id.is_empty() {
            format!("{peer}:task:{task_id}")
        } else {
            format!("{peer}:body:{}", self.dispatch_request_fingerprint(req))
        }
    }

    /// Content fingerprint bound to a dispatch idempotency entry: method, canonicalized
    /// `rpc_body` digest, broadcast flag, ordered targets, and approval tickets.
    pub fn dispatch_request_fingerprint(&self, req: &DispatchRequest) -> String {
        self.dispatch_fingerprint_inner(req, true)
    }

    /// Request-content fingerprint excluding approval tickets. Used only to authorize a retry
    /// of a request already parked on `ApprovalRequired`, so adding a bound ticket does not turn
    /// the retry into a conflict while any body/target/broadcast change still does.
    pub fn dispatch_base_fingerprint(&self, req: &DispatchRequest) -> String {
        self.dispatch_fingerprint_inner(req, false)
    }

    fn dispatch_fingerprint_inner(&self, req: &DispatchRequest, include_tickets: bool) -> String {
        let method = if req.method.trim().is_empty() {
            "message/send"
        } else {
            req.method.trim()
        };
        let body_digest = match serde_json::from_str::<Value>(&req.rpc_body) {
            Ok(value) => serde_json::to_string(&value)
                .map(|canonical| sha256_hex(canonical.as_bytes()))
                .unwrap_or_else(|_| sha256_hex(req.rpc_body.as_bytes())),
            Err(_) => sha256_hex(req.rpc_body.as_bytes()),
        };
        let targets = req
            .targets
            .iter()
            .map(|t| format!("{}|{}|{}", t.instance_id, t.peer_id, t.agent_id))
            .collect::<Vec<_>>()
            .join(";");
        let tickets = if include_tickets {
            serde_json::to_string(&req.approval_tickets).unwrap_or_default()
        } else {
            String::new()
        };
        let material = format!(
            "dispatch-fp-v1\nmethod={method}\nbody={body_digest}\nbroadcast={}\ntargets={targets}\ntickets={tickets}",
            req.broadcast
        );
        sha256_hex(material.as_bytes())
    }

    /// Per-target task id: the caller's `task_id` directly for single-chat, or a deterministic
    /// `{task_id}:{instance_id}` suffix for multi-target broadcasts; derived when absent.
    pub fn dispatch_task_id(&self, req: &DispatchRequest, target: &DispatchTarget) -> String {
        let key = self.dispatch_idempotency_key(req);
        if let Some(base) = req
            .task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if req.targets.len() <= 1 {
                base.to_string()
            } else {
                format!(
                    "{base}:{}",
                    ascii_short_hash(&format!("{key}:{}", target.instance_id))
                )
            }
        } else {
            format!(
                "dpt-{}",
                ascii_short_hash(&format!("{key}:{}", target.instance_id))
            )
        }
    }

    /// Build the exact inner v2 RPC request that `dispatch_targets` will execute for `target`.
    /// Exposed so an owner UI can mint per-recipient HITL tickets for that exact bound request.
    pub fn build_dispatch_agent_request(
        &self,
        req: &DispatchRequest,
        target: &DispatchTarget,
    ) -> Result<AgentRpcRequestV2, String> {
        let method = if req.method.trim().is_empty() {
            "message/send"
        } else {
            req.method.trim()
        };
        if !matches!(method, "message/send" | "message/stream") {
            return Err(format!(
                "unsupported dispatch method '{method}' (expected message/send or message/stream)"
            ));
        }
        let mut rpc: JsonRpcRequest = serde_json::from_str(&req.rpc_body)
            .map_err(|e| format!("invalid base rpc_body JSON: {e}"))?;
        if !rpc.params.is_object() {
            rpc.params = json!({});
        }
        let task_id = self.dispatch_task_id(req, target);
        let key_hash = ascii_short_hash(&self.dispatch_idempotency_key(req));
        let inst_hash = ascii_short_hash(&format!(
            "{}:{}:{}",
            target.instance_id, target.peer_id, target.agent_id
        ));
        let request_id = format!("dreq_{key_hash}_{inst_hash}");
        let trace_id = format!("dtrace_{key_hash}_{inst_hash}");

        rpc.id = Value::String(request_id.clone());
        rpc.method = method.to_string();
        if let Some(obj) = rpc.params.as_object_mut() {
            obj.insert("taskId".to_string(), Value::String(task_id.clone()));
            if let Some(msg) = obj.get_mut("message").and_then(Value::as_object_mut) {
                msg.insert("taskId".to_string(), Value::String(task_id));
            }
        }
        let jsonrpc_body = serde_json::to_string(&rpc)
            .map_err(|e| format!("failed to serialize dispatch rpc_body: {e}"))?;
        let caller_kind = if self.caller_is_local_peer(&req.caller_peer) {
            CallerKind::LocalUser
        } else {
            CallerKind::RemotePeer
        };
        Ok(AgentRpcRequestV2 {
            protocol_version: AGENT_RPC_V2_VERSION,
            request_id,
            agent_id: target.agent_id.clone(),
            jsonrpc_body,
            caller_peer: req.caller_peer.clone(),
            caller_agent: Some("hub-dispatch".to_string()),
            caller_kind,
            trace_id,
            hop_count: 0,
            approval_ticket: req.approval_tickets.get(&target.instance_id).cloned(),
            peer_supports_v2: true,
        })
    }

    /// Execute a single-chat or broadcast dispatch. Returns per-recipient receipts; replaying the
    /// same idempotency key returns cached receipts marked `Duplicate` without re-execution.
    /// A request parked on HITL `ApprovalRequired` is never terminal: replaying the same request
    /// after Host approval re-executes only the pending recipients, while already-finalized
    /// recipients are reused without re-execution.
    pub async fn dispatch_targets(
        self: &std::sync::Arc<Self>,
        req: DispatchRequest,
    ) -> DispatchReceipt {
        let key = self.dispatch_idempotency_key(&req);
        let fingerprint = self.dispatch_request_fingerprint(&req);
        let base_fingerprint = self.dispatch_base_fingerprint(&req);
        let mut pending_prior: Option<DispatchReceipt> = None;

        // Atomic check-and-register: cache lookup, fingerprint comparison, and in-flight
        // registration all happen under the same mutex.
        {
            let Ok(mut st) = self.dispatch_state.lock() else {
                return error_receipt(
                    &req,
                    key,
                    "dispatch state lock poisoned; request not executed",
                );
            };
            if let Some(existing) = st.receipts.get(&key) {
                let exact_match = existing.fingerprint == fingerprint;
                let approval_retry = existing.receipt.requires_approval_retry()
                    && existing.base_fingerprint == base_fingerprint;
                if exact_match || approval_retry {
                    if !existing.receipt.requires_approval_retry() {
                        return duplicate_of(&existing.receipt);
                    }
                    pending_prior = Some(existing.receipt.clone());
                } else {
                    let receipt = conflict_receipt(
                        &req,
                        key,
                        "idempotency key conflict: same key reused with different request content; previous receipt withheld and request not executed",
                    );
                    self.record_audit(
                        &req.caller_peer,
                        "agent_hub_dispatch_conflict",
                        format!(
                            "request={} reason=fingerprint_mismatch_cached",
                            receipt.idempotency_key
                        ),
                        false,
                    );
                    return receipt;
                }
            }
            if let Some(inflight_fp) = st.in_flight.get(&key) {
                if *inflight_fp == fingerprint {
                    let results = req
                        .targets
                        .iter()
                        .map(|t| RecipientReceipt {
                            instance_id: t.instance_id.clone(),
                            peer_id: t.peer_id.clone(),
                            agent_id: t.agent_id.clone(),
                            status: RecipientStatus::Duplicate,
                            executed: false,
                            task_id: None,
                            task_state: None,
                            detail:
                                "identical dispatch request is already in flight; not re-executed"
                                    .to_string(),
                            approval_required: false,
                            challenge_id: None,
                        })
                        .collect();
                    return DispatchReceipt {
                        idempotency_key: key,
                        broadcast: req.broadcast,
                        duplicate: true,
                        conflict: false,
                        results,
                        executed_count: 0,
                    };
                }
                let receipt = conflict_receipt(
                    &req,
                    key,
                    "idempotency key conflict: same key is in flight with different request content; request not executed",
                );
                self.record_audit(
                    &req.caller_peer,
                    "agent_hub_dispatch_conflict",
                    format!(
                        "request={} reason=fingerprint_mismatch_in_flight",
                        receipt.idempotency_key
                    ),
                    false,
                );
                return receipt;
            }
            st.in_flight.insert(key.clone(), fingerprint.clone());
        }

        let mut guard = InFlightGuard {
            service: Arc::clone(self),
            key: key.clone(),
            armed: true,
        };
        let receipt = self
            .execute_dispatch(&req, &key, pending_prior.as_ref())
            .await;
        if let Ok(mut st) = self.dispatch_state.lock() {
            st.remove_in_flight(&key);
            st.insert_receipt(
                key.clone(),
                DispatchCacheEntry {
                    fingerprint,
                    base_fingerprint,
                    receipt: receipt.clone(),
                },
            );
            guard.disarm();
        }
        receipt
    }

    async fn execute_dispatch(
        self: &std::sync::Arc<Self>,
        req: &DispatchRequest,
        key: &str,
        prior: Option<&DispatchReceipt>,
    ) -> DispatchReceipt {
        let method = if req.method.trim().is_empty() {
            "message/send"
        } else {
            req.method.trim()
        };
        let grant = self.effective_access_grant(&req.caller_peer);
        let mut results = Vec::with_capacity(req.targets.len());

        for target in &req.targets {
            let prior_result = prior.and_then(|p| {
                p.results.iter().find(|r| {
                    r.instance_id == target.instance_id
                        && r.peer_id == target.peer_id
                        && r.agent_id == target.agent_id
                })
            });
            if let Some(prev) = prior_result {
                if !prev.approval_required {
                    // Already finalized in an earlier attempt of this idempotency key: never
                    // re-execute or re-audit; report its terminal state with executed=false.
                    results.push(RecipientReceipt {
                        instance_id: prev.instance_id.clone(),
                        peer_id: prev.peer_id.clone(),
                        agent_id: prev.agent_id.clone(),
                        status: prev.status,
                        executed: false,
                        task_id: prev.task_id.clone(),
                        task_state: prev.task_state,
                        detail: format!("already finalized in earlier attempt: {}", prev.detail),
                        approval_required: false,
                        challenge_id: prev.challenge_id.clone(),
                    });
                    continue;
                }
            }
            let mut receipt = self.dispatch_one(req, target, method, &grant).await;
            if receipt.approval_required && receipt.challenge_id.is_none() {
                receipt.challenge_id = prior_result.and_then(|p| p.challenge_id.clone());
            }
            let allowed = receipt.status == RecipientStatus::Delivered;
            self.record_audit(
                &req.caller_peer,
                "agent_hub_dispatch",
                format!(
                    "request={key} task={} instance={} peer={} agent={} status={:?} executed={} approval_required={} detail={}",
                    receipt.task_id.as_deref().unwrap_or(""),
                    receipt.instance_id,
                    receipt.peer_id,
                    receipt.agent_id,
                    receipt.status,
                    receipt.executed,
                    receipt.approval_required,
                    receipt.detail
                ),
                allowed,
            );
            results.push(receipt);
        }

        let executed_count = results.iter().filter(|r| r.executed).count();
        DispatchReceipt {
            idempotency_key: key.to_string(),
            broadcast: req.broadcast,
            duplicate: false,
            conflict: false,
            results,
            executed_count,
        }
    }

    async fn dispatch_one(
        self: &std::sync::Arc<Self>,
        req: &DispatchRequest,
        target: &DispatchTarget,
        method: &str,
        grant: &Result<AccessGrant, AccessDenial>,
    ) -> RecipientReceipt {
        let make = |status: RecipientStatus,
                    executed: bool,
                    task_id: Option<String>,
                    task_state: Option<TaskState>,
                    detail: String| RecipientReceipt {
            instance_id: target.instance_id.clone(),
            peer_id: target.peer_id.clone(),
            agent_id: target.agent_id.clone(),
            status,
            executed,
            task_id,
            task_state,
            detail,
            approval_required: false,
            challenge_id: None,
        };

        // Single-chat / broadcast shape validation.
        if !req.broadcast && req.targets.len() != 1 {
            return make(
                RecipientStatus::Denied,
                false,
                None,
                None,
                format!(
                    "single-chat dispatch requires exactly one target (got {}); set broadcast=true",
                    req.targets.len()
                ),
            );
        }
        if !matches!(method, "message/send" | "message/stream") {
            return make(
                RecipientStatus::Unsupported,
                false,
                None,
                None,
                format!("unsupported dispatch method '{method}'"),
            );
        }

        // Caller-level tier / revocation check.
        let grant = match grant {
            Ok(grant) => grant.clone(),
            Err(denial) => {
                return make(RecipientStatus::Denied, false, None, None, denial.message());
            }
        };
        if !grant.tier.satisfies(AccessTier::Dispatch) {
            let denial = AccessDenial::InsufficientTier {
                granted: grant.tier,
                required: AccessTier::Dispatch,
            };
            return make(RecipientStatus::Denied, false, None, None, denial.message());
        }

        // Authorized scope check (agent allowlist).
        if !grant.allows_agent(&target.agent_id) {
            let denial = AccessDenial::AgentOutOfScope {
                agent_id: target.agent_id.clone(),
                tier: grant.tier,
            };
            return make(RecipientStatus::Denied, false, None, None, denial.message());
        }

        let is_local_peer = target.peer_id.trim().is_empty()
            || target.peer_id.eq_ignore_ascii_case("local")
            || target
                .peer_id
                .trim()
                .eq_ignore_ascii_case(&self.endpoint_id);
        if !is_local_peer {
            // Cross-device dispatch only to paired saved hosts over the existing E2EE QUIC tunnel.
            // The remote Host independently enforces its PeerAcl, HUB-05 access grant, selection,
            // expose-to-peers flag and HITL approval; this layer only maps its reply to a receipt.
            let Some(saved) = self.resolve_saved_host(&target.peer_id) else {
                return make(
                    RecipientStatus::Offline,
                    false,
                    None,
                    None,
                    format!(
                        "remote peer '{}' is not paired in saved hosts",
                        target.peer_id
                    ),
                );
            };
            if !saved.agent_discovery_enabled {
                return make(
                    RecipientStatus::Denied,
                    false,
                    None,
                    None,
                    format!(
                        "Agent Hub dispatch is disabled for saved peer '{}'",
                        saved.label
                    ),
                );
            }
            let call = match self.build_dispatch_agent_request(req, target) {
                Ok(call) => call,
                Err(e) => {
                    return make(RecipientStatus::Failed, false, None, None, e);
                }
            };
            let task_id = self.dispatch_task_id(req, target);
            let resp = match self
                .call_remote_agent_rpc_v2_with_request_id(
                    &saved.id,
                    &call.agent_id,
                    call.jsonrpc_body,
                    call.caller_agent,
                    Some(call.trace_id),
                    call.hop_count,
                    call.approval_ticket,
                    true,
                    Some(call.request_id),
                )
                .await
            {
                Ok(resp) => resp,
                Err(e) => {
                    return make(
                        RecipientStatus::Offline,
                        false,
                        Some(task_id),
                        None,
                        format!(
                            "remote peer '{}' is unreachable over E2EE tunnel: {e}",
                            saved.label
                        ),
                    );
                }
            };
            return receipt_from_rpc_response(target, task_id, &resp);
        }

        // Resolve registered agent configuration.
        let hub_cfg = self.hub_config();
        let Some(agent_cfg) = hub_cfg
            .agents
            .iter()
            .find(|a| a.enabled && a.id.eq_ignore_ascii_case(target.agent_id.trim()))
            .cloned()
        else {
            return make(
                RecipientStatus::Offline,
                false,
                None,
                None,
                format!(
                    "agent '{}' is not registered or is disabled on this Host",
                    target.agent_id
                ),
            );
        };

        // HUB-02 selection enforcement.
        if !self.is_agent_selected(&agent_cfg.id) {
            return make(
                RecipientStatus::Denied,
                false,
                None,
                None,
                format!("agent '{}' is not selected on this Host", agent_cfg.id),
            );
        }
        // Remote expose enforcement.
        if !self.caller_is_local_peer(&req.caller_peer) && !agent_cfg.expose_to_peers {
            return make(
                RecipientStatus::Denied,
                false,
                None,
                None,
                format!("agent '{}' is not exposed to remote peers", agent_cfg.id),
            );
        }

        // Offline probe check (executable missing / endpoint not configured).
        let probe = probe_local_agent(&agent_cfg);
        if !probe.available {
            return make(
                RecipientStatus::Offline,
                false,
                None,
                None,
                format!(
                    "agent '{}' harness unavailable: {}",
                    agent_cfg.id, probe.detail
                ),
            );
        }

        let call = match self.build_dispatch_agent_request(req, target) {
            Ok(call) => call,
            Err(e) => {
                return make(RecipientStatus::Failed, false, None, None, e);
            }
        };
        let task_id = self.dispatch_task_id(req, target);

        // Capability matrix enforcement (`unsupported` instead of fake success).
        if let Ok(inner) = serde_json::from_str::<JsonRpcRequest>(&call.jsonrpc_body) {
            if let Some(cap) =
                unsupported_capability(agent_cfg.adapter, &inner.method, &inner.params)
            {
                return make(
                    RecipientStatus::Unsupported,
                    false,
                    Some(task_id),
                    None,
                    format!(
                        "unsupported capability '{cap}' for adapter '{}'",
                        agent_cfg.adapter.as_str()
                    ),
                );
            }
        }

        let resp = self.on_agent_rpc_v2(call).await;
        receipt_from_rpc_response(target, task_id, &resp)
    }
}

fn receipt_from_rpc_response(
    target: &DispatchTarget,
    task_id: String,
    resp: &AgentRpcResponseV2,
) -> RecipientReceipt {
    let make = |status: RecipientStatus,
                executed: bool,
                task_id: Option<String>,
                task_state: Option<TaskState>,
                detail: String| RecipientReceipt {
        instance_id: target.instance_id.clone(),
        peer_id: target.peer_id.clone(),
        agent_id: target.agent_id.clone(),
        status,
        executed,
        task_id,
        task_state,
        detail,
        approval_required: false,
        challenge_id: None,
    };
    if resp.ok {
        let result = serde_json::from_str::<Value>(&resp.jsonrpc_body)
            .ok()
            .and_then(|v| v.get("result").cloned())
            .unwrap_or(Value::Null);
        let dialogue_only = result
            .get("metadata")
            .and_then(|m| m.get("dialogueOnly"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let state = parse_task_state_value(&result);
        let returned_task_id = result
            .get("id")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or(task_id);
        if dialogue_only {
            return make(
                RecipientStatus::Failed,
                false,
                Some(returned_task_id),
                state,
                "upstream returned a dialogue-only reply; task not taken over".to_string(),
            );
        }
        let status = match state {
            Some(TaskState::Failed) | Some(TaskState::Canceled) => RecipientStatus::Failed,
            _ => RecipientStatus::Delivered,
        };
        let detail = match state {
            Some(st) => format!("agent task finished with state '{}'", st.as_str()),
            None => "agent task accepted".to_string(),
        };
        return make(status, true, Some(returned_task_id), state, detail);
    }

    let code = resp.error_code;
    let detail = resp
        .error
        .clone()
        .unwrap_or_else(|| "agent RPC returned an error".to_string());
    let status = match code {
        Some(c) if c == HitlErrorCode::ApprovalRequired.code() => RecipientStatus::Denied,
        Some(c) if c == HitlErrorCode::ApprovalDenied.code() => RecipientStatus::Denied,
        Some(c) if c == HitlErrorCode::ApprovalBypassRejected.code() => RecipientStatus::Denied,
        Some(-32003) => RecipientStatus::Denied,
        Some(-32601) => RecipientStatus::Unsupported,
        Some(-32002) => RecipientStatus::Offline,
        _ => RecipientStatus::Failed,
    };
    let approval_required = code == Some(HitlErrorCode::ApprovalRequired.code())
        || (code == Some(HitlErrorCode::ApprovalBypassRejected.code())
            && detail
                .to_ascii_lowercase()
                .contains("pending approval challenge"));
    let challenge_id = resp
        .challenge
        .as_ref()
        .map(|challenge| challenge.challenge_id.clone());
    let detail = if approval_required {
        format!(
            "HITL approval required (host-held approval; retry the same dispatch request after host approval): {detail}"
        )
    } else {
        detail
    };
    let mut receipt = make(status, false, Some(task_id), None, detail);
    receipt.approval_required = approval_required;
    receipt.challenge_id = challenge_id;
    receipt
}

fn parse_task_state_value(result: &Value) -> Option<TaskState> {
    result
        .get("status")
        .and_then(|s| s.get("state"))
        .and_then(Value::as_str)
        .and_then(parse_task_state)
}

fn duplicate_of(receipt: &DispatchReceipt) -> DispatchReceipt {
    let results = receipt
        .results
        .iter()
        .map(|r| RecipientReceipt {
            instance_id: r.instance_id.clone(),
            peer_id: r.peer_id.clone(),
            agent_id: r.agent_id.clone(),
            status: RecipientStatus::Duplicate,
            executed: false,
            task_id: r.task_id.clone(),
            task_state: r.task_state,
            detail: format!(
                "duplicate replay of idempotent dispatch (original status {:?}, executed={})",
                r.status, r.executed
            ),
            approval_required: false,
            challenge_id: r.challenge_id.clone(),
        })
        .collect();
    DispatchReceipt {
        idempotency_key: receipt.idempotency_key.clone(),
        broadcast: receipt.broadcast,
        duplicate: true,
        conflict: false,
        results,
        executed_count: 0,
    }
}

fn conflict_receipt(req: &DispatchRequest, key: String, detail: &str) -> DispatchReceipt {
    let results = req
        .targets
        .iter()
        .map(|t| RecipientReceipt {
            instance_id: t.instance_id.clone(),
            peer_id: t.peer_id.clone(),
            agent_id: t.agent_id.clone(),
            status: RecipientStatus::Conflict,
            executed: false,
            task_id: None,
            task_state: None,
            detail: detail.to_string(),
            approval_required: false,
            challenge_id: None,
        })
        .collect();
    DispatchReceipt {
        idempotency_key: key,
        broadcast: req.broadcast,
        duplicate: false,
        conflict: true,
        results,
        executed_count: 0,
    }
}

fn error_receipt(req: &DispatchRequest, key: String, detail: &str) -> DispatchReceipt {
    let results = req
        .targets
        .iter()
        .map(|t| RecipientReceipt {
            instance_id: t.instance_id.clone(),
            peer_id: t.peer_id.clone(),
            agent_id: t.agent_id.clone(),
            status: RecipientStatus::Failed,
            executed: false,
            task_id: None,
            task_state: None,
            detail: detail.to_string(),
            approval_required: false,
            challenge_id: None,
        })
        .collect();
    DispatchReceipt {
        idempotency_key: key,
        broadcast: req.broadcast,
        duplicate: false,
        conflict: false,
        results,
        executed_count: 0,
    }
}
