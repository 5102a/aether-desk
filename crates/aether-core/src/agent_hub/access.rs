//! Three-tier caller permissions for the Agent Hub (`HUB-05`).
//!
//! Tiers are ordered and checked per request on the server side:
//! `read_only` < `dispatch` < `approve`.
//!
//! - `read_only`: read-only query methods (e.g. `tasks/get`) within the authorized agent scope.
//! - `dispatch`: plus task submission/control methods (`message/send`, `message/stream`,
//!   `tasks/cancel`, `tasks/resubscribe`) within scope.
//! - `approve`: plus approval decision handling (`on_approval_decision*`).
//!
//! Access grants and revocations are stored in memory and read on every request, so a revocation
//! takes effect on an already-established connection at the very next request; no connection
//! snapshot is cached.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::agent_hub::AgentHubService;
use crate::app_config::now_unix_secs;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AccessTier {
    ReadOnly,
    Dispatch,
    Approve,
}

impl AccessTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Dispatch => "dispatch",
            Self::Approve => "approve",
        }
    }

    pub fn parse_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read_only" | "readonly" | "read-only" | "read" => Some(Self::ReadOnly),
            "dispatch" | "worker" | "execute" => Some(Self::Dispatch),
            "approve" | "approver" | "admin" => Some(Self::Approve),
            _ => None,
        }
    }

    /// Whether holding this tier satisfies `required` (`ReadOnly < Dispatch < Approve`).
    pub fn satisfies(self, required: Self) -> bool {
        self >= required
    }
}

/// Explicit marker for an "all selected agents" allowlist. Passing `ALL_AGENTS` (an empty slice)
/// to `grant_access` means unrestricted agent scope; it is intentionally named so callers do not
/// mistake an empty list for "no agents".
pub const ALL_AGENTS: &[&str] = &[];

/// An explicit grant for one caller peer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccessGrant {
    pub tier: AccessTier,
    /// Empty (`ALL_AGENTS`) = all selected agents on this Host; otherwise explicit agent-id
    /// allowlist. Use `AccessGrant::allows_agent` rather than inspecting this vector directly.
    #[serde(default)]
    pub allowed_agents: Vec<String>,
    #[serde(default)]
    pub granted_at_unix: u64,
}

impl AccessGrant {
    pub fn new(tier: AccessTier, allowed_agents: &[&str]) -> Self {
        Self {
            tier,
            allowed_agents: allowed_agents
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            granted_at_unix: now_unix_secs(),
        }
    }

    pub fn allows_agent(&self, agent_id: &str) -> bool {
        let trimmed = agent_id.trim();
        self.allowed_agents.is_empty()
            || self
                .allowed_agents
                .iter()
                .any(|a| a.eq_ignore_ascii_case(trimmed))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CallerAccess {
    Granted(AccessGrant),
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessDenial {
    Revoked,
    InsufficientTier {
        granted: AccessTier,
        required: AccessTier,
    },
    AgentOutOfScope {
        agent_id: String,
        tier: AccessTier,
    },
    AgentNotSelected {
        agent_id: String,
    },
}

impl AccessDenial {
    pub fn message(&self) -> String {
        match self {
            Self::Revoked => "caller access has been revoked".to_string(),
            Self::InsufficientTier { granted, required } => format!(
                "caller tier '{}' does not satisfy required tier '{}'",
                granted.as_str(),
                required.as_str()
            ),
            Self::AgentOutOfScope { agent_id, tier } => format!(
                "agent '{}' is outside the caller authorized scope for tier '{}'",
                agent_id,
                tier.as_str()
            ),
            Self::AgentNotSelected { agent_id } => {
                format!("agent '{}' is not selected on this Host", agent_id)
            }
        }
    }
}

/// Minimum permission tier required for an A2A JSON-RPC method.
pub fn required_tier_for_method(method: &str) -> AccessTier {
    match method.trim() {
        "tasks/get"
        | "acp.catalog"
        | "a2a.discover_agents"
        | "skills.list"
        | "workspace.get_state"
        | "workspace.list_capabilities" => AccessTier::ReadOnly,
        _ => AccessTier::Dispatch,
    }
}

impl AgentHubService {
    pub(crate) fn normalize_peer_key(caller_peer: &str) -> String {
        caller_peer.trim().to_ascii_lowercase()
    }

    pub(crate) fn caller_is_local_peer(&self, caller_peer: &str) -> bool {
        let trimmed = caller_peer.trim();
        trimmed.eq_ignore_ascii_case("local") || trimmed.eq_ignore_ascii_case(&self.endpoint_id)
    }

    /// Install (or replace) an explicit access grant for `caller_peer`.
    pub fn grant_access(
        &self,
        caller_peer: &str,
        tier: AccessTier,
        allowed_agents: &[&str],
    ) -> AccessGrant {
        let grant = AccessGrant::new(tier, allowed_agents);
        if let Ok(mut g) = self.caller_access.write() {
            g.insert(
                Self::normalize_peer_key(caller_peer),
                CallerAccess::Granted(grant.clone()),
            );
        }
        grant
    }

    /// Revoke all access for `caller_peer`; takes effect on its next request, even on an existing
    /// connection because access state is consulted per request.
    pub fn revoke_access(&self, caller_peer: &str) -> bool {
        if let Ok(mut g) = self.caller_access.write() {
            g.insert(Self::normalize_peer_key(caller_peer), CallerAccess::Revoked);
            true
        } else {
            false
        }
    }

    /// Remove an explicit grant/revocation so the default policy applies again.
    pub fn clear_access(&self, caller_peer: &str) -> bool {
        self.caller_access
            .write()
            .map(|mut g| g.remove(&Self::normalize_peer_key(caller_peer)).is_some())
            .unwrap_or(false)
    }

    /// Current access state for a caller. Without an explicit grant/revocation the security
    /// default is fail-closed:
    /// - trusted local callers (`"local"` or this Host's own endpoint id) keep the legacy
    ///   `Approve` tier over all selected agents;
    /// - any remote/unrecognized peer defaults to `ReadOnly` over all selected agents (read-only
    ///   queries only; dispatch, mutation, and approval decisions require an explicit grant).
    pub fn caller_access(&self, caller_peer: &str) -> CallerAccess {
        let key = Self::normalize_peer_key(caller_peer);
        if let Ok(g) = self.caller_access.read() {
            if let Some(entry) = g.get(&key) {
                return entry.clone();
            }
        }
        let tier = if self.caller_is_local_peer(caller_peer) {
            AccessTier::Approve
        } else {
            AccessTier::ReadOnly
        };
        CallerAccess::Granted(AccessGrant {
            tier,
            allowed_agents: Vec::new(),
            granted_at_unix: 0,
        })
    }

    /// Resolve the effective grant or a revocation denial.
    pub fn effective_access_grant(&self, caller_peer: &str) -> Result<AccessGrant, AccessDenial> {
        match self.caller_access(caller_peer) {
            CallerAccess::Granted(grant) => Ok(grant),
            CallerAccess::Revoked => Err(AccessDenial::Revoked),
        }
    }

    /// Enforce tier + agent scope for a JSON-RPC method on `agent_id`.
    pub fn check_caller_access(
        &self,
        caller_peer: &str,
        method: &str,
        agent_id: &str,
    ) -> Result<AccessGrant, AccessDenial> {
        let grant = self.effective_access_grant(caller_peer)?;
        let required = required_tier_for_method(method);
        if !grant.tier.satisfies(required) {
            return Err(AccessDenial::InsufficientTier {
                granted: grant.tier,
                required,
            });
        }
        if !grant.allows_agent(agent_id) {
            return Err(AccessDenial::AgentOutOfScope {
                agent_id: agent_id.trim().to_string(),
                tier: grant.tier,
            });
        }
        Ok(grant)
    }

    /// Approval decisions require the `approve` tier and, when the challenge is bound to an
    /// agent known to this Hub, that agent must still be inside the caller's allowlist and
    /// currently selected on this Host.
    pub fn check_approval_decision_access(
        &self,
        caller_peer: &str,
        challenge_id: &str,
    ) -> Result<(), AccessDenial> {
        let grant = self.effective_access_grant(caller_peer)?;
        if !grant.tier.satisfies(AccessTier::Approve) {
            return Err(AccessDenial::InsufficientTier {
                granted: grant.tier,
                required: AccessTier::Approve,
            });
        }
        self.check_challenge_agent_scope(caller_peer, &grant, challenge_id)
    }

    /// Approval status queries require at least the `read_only` tier, a non-revoked caller, and
    /// (when known) the challenge agent must be in scope and selected.
    pub fn check_approval_status_access(
        &self,
        caller_peer: &str,
        challenge_id: &str,
    ) -> Result<AccessGrant, AccessDenial> {
        let grant = self.effective_access_grant(caller_peer)?;
        if !grant.tier.satisfies(AccessTier::ReadOnly) {
            return Err(AccessDenial::InsufficientTier {
                granted: grant.tier,
                required: AccessTier::ReadOnly,
            });
        }
        self.check_challenge_agent_scope(caller_peer, &grant, challenge_id)?;
        Ok(grant)
    }

    fn check_challenge_agent_scope(
        &self,
        _caller_peer: &str,
        grant: &AccessGrant,
        challenge_id: &str,
    ) -> Result<(), AccessDenial> {
        let Some(agent_id) = self.challenge_agent_id(challenge_id) else {
            return Ok(());
        };
        if !grant.allows_agent(&agent_id) {
            return Err(AccessDenial::AgentOutOfScope {
                agent_id,
                tier: grant.tier,
            });
        }
        if !self.is_agent_selected(&agent_id) {
            return Err(AccessDenial::AgentNotSelected { agent_id });
        }
        Ok(())
    }

    /// Read-only introspection of all explicit access entries.
    pub fn access_grants_snapshot(&self) -> BTreeMap<String, CallerAccess> {
        self.caller_access
            .read()
            .map(|g| g.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }
}
