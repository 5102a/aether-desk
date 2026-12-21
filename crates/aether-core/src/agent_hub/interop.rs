//! Cross-framework A2A interoperability semantics and capability matrix (`HUB-03`).
//!
//! - Native A2A adapters (`codex-cli`, `claude-cli`, `agy-cli`, `custom-cli`) and the HTTP A2A
//!   bridge (`a2a-http`) share the same JSON-RPC surface via the Agent Hub.
//! - Capabilities that an adapter cannot honor are declared missing in the capability matrix and
//!   rejected with an explicit `unsupported` JSON-RPC error (`-32601`) instead of pretending to
//!   succeed.
//! - A dialogue-only upstream reply (plain chat `Message` without task `status`) is flagged as a
//!   non-takeover failure task (`metadata.dialogueOnly=true`, `metadata.takeover=false`) rather
//!   than being reported as a completed task.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agent_hub::a2a::{iso8601_now, JsonRpcResponse, TaskState};
use crate::agent_hub::adapters::AgentExecOverrides;
use crate::agent_hub::harness_discovery::HarnessKind;
use crate::app_config::{short_id, LocalAgentAdapter};

/// JSON-RPC error code used for unsupported capabilities (same code as unknown method).
pub const UNSUPPORTED_CAPABILITY_CODE: i64 = -32601;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum InteropFramework {
    NativeA2aAdapter,
    HttpA2aBridge,
}

impl InteropFramework {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NativeA2aAdapter => "native-a2a-adapter",
            Self::HttpA2aBridge => "http-a2a-bridge",
        }
    }

    pub fn for_adapter(adapter: LocalAgentAdapter) -> Self {
        if adapter == LocalAgentAdapter::A2aHttp {
            Self::HttpA2aBridge
        } else {
            Self::NativeA2aAdapter
        }
    }
}

/// How a capability is backed for a given adapter / harness.
///
/// - `Native`: implemented in the Hub/adapter code path (and covered by tests).
/// - `ProxyPassthrough`: forwarded to an upstream service (e.g. HTTP A2A bridge); success and
///   semantics depend on the upstream, so it is not a Hub-guaranteed native capability.
/// - `Unsupported`: not implemented; requests are rejected with an explicit `unsupported` error.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CapabilitySupport {
    Native,
    ProxyPassthrough,
    Unsupported,
}

/// Per-capability support classification for one adapter / harness.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapabilitySupportMatrix {
    pub task_submit: CapabilitySupport,
    pub task_query: CapabilitySupport,
    pub task_cancel: CapabilitySupport,
    pub streaming: CapabilitySupport,
    pub auto_wake: CapabilitySupport,
    pub model_override: CapabilitySupport,
    pub file_parts: CapabilitySupport,
    pub hitl_approval: CapabilitySupport,
    pub task_takeover: CapabilitySupport,
    pub dialogue_only_detection: CapabilitySupport,
}

impl CapabilitySupportMatrix {
    pub const fn unsupported_all() -> Self {
        Self {
            task_submit: CapabilitySupport::Unsupported,
            task_query: CapabilitySupport::Unsupported,
            task_cancel: CapabilitySupport::Unsupported,
            streaming: CapabilitySupport::Unsupported,
            auto_wake: CapabilitySupport::Unsupported,
            model_override: CapabilitySupport::Unsupported,
            file_parts: CapabilitySupport::Unsupported,
            hitl_approval: CapabilitySupport::Unsupported,
            task_takeover: CapabilitySupport::Unsupported,
            dialogue_only_detection: CapabilitySupport::Unsupported,
        }
    }
}

/// Capability matrix for one adapter / harness framework. `false` means explicitly unsupported
/// and surfaced as `missing_capabilities()`. `support` records whether each `true` capability is
/// native to the Hub or only proxied to an upstream.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapabilityMatrix {
    pub task_submit: bool,
    pub task_query: bool,
    pub task_cancel: bool,
    pub streaming: bool,
    pub auto_wake: bool,
    pub model_override: bool,
    pub file_parts: bool,
    pub hitl_approval: bool,
    pub task_takeover: bool,
    pub dialogue_only_detection: bool,
    /// Per-capability backing level (`Native` / `ProxyPassthrough` / `Unsupported`).
    pub support: CapabilitySupportMatrix,
}

impl CapabilityMatrix {
    pub const fn unsupported_all() -> Self {
        Self {
            task_submit: false,
            task_query: false,
            task_cancel: false,
            streaming: false,
            auto_wake: false,
            model_override: false,
            file_parts: false,
            hitl_approval: false,
            task_takeover: false,
            dialogue_only_detection: false,
            support: CapabilitySupportMatrix::unsupported_all(),
        }
    }

    pub fn missing_capabilities(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if !self.task_submit {
            out.push("task_submit");
        }
        if !self.task_query {
            out.push("task_query");
        }
        if !self.task_cancel {
            out.push("task_cancel");
        }
        if !self.streaming {
            out.push("streaming");
        }
        if !self.auto_wake {
            out.push("auto_wake");
        }
        if !self.model_override {
            out.push("model_override");
        }
        if !self.file_parts {
            out.push("file_parts");
        }
        if !self.hitl_approval {
            out.push("hitl_approval");
        }
        if !self.task_takeover {
            out.push("task_takeover");
        }
        if !self.dialogue_only_detection {
            out.push("dialogue_only_detection");
        }
        out
    }

    pub fn all_supported(&self) -> bool {
        self.missing_capabilities().is_empty()
    }
}

/// A2A JSON-RPC methods that the HTTP bridge proxy may forward upstream: task
/// lifecycle/control methods plus the read-only Hub query methods. Unknown/administrative
/// methods are rejected before any network I/O.
pub const A2A_BRIDGE_ALLOWED_METHODS: &[&str] = &[
    "message/send",
    "message/stream",
    "tasks/get",
    "tasks/cancel",
    "tasks/resubscribe",
    "acp.catalog",
    "a2a.discover_agents",
    "skills.list",
    "workspace.get_state",
    "workspace.list_capabilities",
];

/// Whether `method` is in the HTTP bridge proxy allowlist.
pub fn bridge_method_allowed(method: &str) -> bool {
    A2A_BRIDGE_ALLOWED_METHODS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(method.trim()))
}

/// Capability matrix for a registered Hub adapter.
///
/// Local CLI adapters execute natively in the Hub, but they do **not** implement dialogue-only
/// detection/normalization (that normalization exists only for the HTTP A2A bridge response path).
/// The HTTP A2A bridge forwards most operations to an upstream service, so its true capabilities
/// are marked `ProxyPassthrough` rather than native guarantees.
pub fn capability_matrix_for_adapter(adapter: LocalAgentAdapter) -> CapabilityMatrix {
    if adapter == LocalAgentAdapter::A2aHttp {
        let support = CapabilitySupportMatrix {
            task_submit: CapabilitySupport::ProxyPassthrough,
            task_query: CapabilitySupport::ProxyPassthrough,
            task_cancel: CapabilitySupport::ProxyPassthrough,
            streaming: CapabilitySupport::ProxyPassthrough,
            auto_wake: CapabilitySupport::ProxyPassthrough,
            model_override: CapabilitySupport::Unsupported,
            file_parts: CapabilitySupport::ProxyPassthrough,
            hitl_approval: CapabilitySupport::ProxyPassthrough,
            task_takeover: CapabilitySupport::ProxyPassthrough,
            dialogue_only_detection: CapabilitySupport::Native,
        };
        return CapabilityMatrix {
            task_submit: true,
            task_query: true,
            task_cancel: true,
            streaming: true,
            auto_wake: true,
            model_override: false,
            file_parts: true,
            hitl_approval: true,
            task_takeover: true,
            dialogue_only_detection: true,
            support,
        };
    }
    let model_override = !matches!(adapter, LocalAgentAdapter::CustomCli);
    let native = CapabilitySupport::Native;
    let support = CapabilitySupportMatrix {
        task_submit: native,
        task_query: native,
        task_cancel: native,
        streaming: native,
        auto_wake: native,
        model_override: if model_override {
            native
        } else {
            CapabilitySupport::Unsupported
        },
        file_parts: native,
        hitl_approval: native,
        task_takeover: native,
        // Local CLI adapters return their ordinary task result shape; there is no local
        // dialogue-only detection/normalization implementation.
        dialogue_only_detection: CapabilitySupport::Unsupported,
    };
    CapabilityMatrix {
        task_submit: true,
        task_query: true,
        task_cancel: true,
        streaming: true,
        auto_wake: true,
        model_override,
        file_parts: true,
        hitl_approval: true,
        task_takeover: true,
        dialogue_only_detection: false,
        support,
    }
}

/// Capability matrix for the five discovered CLI harnesses. Pi and OMP are discovery-only in this
/// slice (no native Hub adapter binding yet), so all execution capabilities are explicitly false.
pub fn capability_matrix_for_harness(kind: HarnessKind) -> CapabilityMatrix {
    match kind {
        HarnessKind::Codex => capability_matrix_for_adapter(LocalAgentAdapter::CodexCli),
        HarnessKind::ClaudeCode => capability_matrix_for_adapter(LocalAgentAdapter::ClaudeCli),
        HarnessKind::Antigravity => capability_matrix_for_adapter(LocalAgentAdapter::AgyCli),
        HarnessKind::Pi | HarnessKind::Omp => CapabilityMatrix::unsupported_all(),
    }
}

/// Return the missing capability name if this adapter cannot honor a request, otherwise `None`.
pub fn unsupported_capability(
    adapter: LocalAgentAdapter,
    method: &str,
    params: &Value,
) -> Option<&'static str> {
    let caps = capability_matrix_for_adapter(adapter);
    let method = method.trim();
    if adapter == LocalAgentAdapter::A2aHttp && !bridge_method_allowed(method) {
        return Some("method");
    }
    match method {
        "message/send" | "message/stream" => {
            if !caps.task_submit {
                return Some("task_submit");
            }
            if method == "message/stream" && !caps.streaming {
                return Some("streaming");
            }
            let meta = params
                .get("message")
                .and_then(|m| m.get("metadata"))
                .or_else(|| params.get("metadata"));
            let overrides = AgentExecOverrides::from_metadata(meta);
            if (overrides.model.is_some() || overrides.reasoning_effort.is_some())
                && !caps.model_override
            {
                return Some("model_override");
            }
            if !caps.task_takeover {
                return Some("task_takeover");
            }
            None
        }
        "tasks/get" => (!caps.task_query).then_some("task_query"),
        "tasks/cancel" => (!caps.task_cancel).then_some("task_cancel"),
        "tasks/resubscribe" => (!caps.streaming).then_some("streaming"),
        _ => None,
    }
}

/// Normalized semantic classification of a JSON-RPC response body from a peer/framework.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InteropOutcome {
    Task {
        state: TaskState,
        task_id: Option<String>,
    },
    DialogueOnly {
        text: String,
    },
    Error {
        code: i64,
        message: String,
    },
    Invalid {
        message: String,
    },
}

pub(crate) fn parse_task_state(raw: &str) -> Option<TaskState> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "submitted" => Some(TaskState::Submitted),
        "working" => Some(TaskState::Working),
        "input-required" | "inputrequired" | "input_required" => Some(TaskState::InputRequired),
        "completed" => Some(TaskState::Completed),
        "failed" => Some(TaskState::Failed),
        "canceled" | "cancelled" => Some(TaskState::Canceled),
        _ => None,
    }
}

fn extract_parts_text(value: &Value) -> String {
    let mut texts = Vec::new();
    if let Some(parts) = value.get("parts").and_then(Value::as_array) {
        for part in parts {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                if !text.trim().is_empty() {
                    texts.push(text.trim().to_string());
                }
            }
        }
    }
    texts.join("\n")
}

/// Classify a raw JSON-RPC response body into a normalized interop outcome.
pub fn classify_jsonrpc_response(raw_body: &str) -> InteropOutcome {
    let Ok(value) = serde_json::from_str::<Value>(raw_body) else {
        return InteropOutcome::Invalid {
            message: "response body is not valid JSON".to_string(),
        };
    };
    if let Some(err) = value.get("error") {
        return InteropOutcome::Error {
            code: err.get("code").and_then(Value::as_i64).unwrap_or(-1),
            message: err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_string(),
        };
    }
    let Some(result) = value.get("result") else {
        return InteropOutcome::Invalid {
            message: "JSON-RPC response has neither result nor error".to_string(),
        };
    };
    if let Some(state_str) = result
        .get("status")
        .and_then(|s| s.get("state"))
        .and_then(Value::as_str)
    {
        if let Some(state) = parse_task_state(state_str) {
            return InteropOutcome::Task {
                state,
                task_id: result
                    .get("id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
            };
        }
    }
    if let Some(text) = result.as_str() {
        return InteropOutcome::DialogueOnly {
            text: text.to_string(),
        };
    }
    if result.get("role").is_some() || result.get("parts").is_some() {
        return InteropOutcome::DialogueOnly {
            text: extract_parts_text(result),
        };
    }
    InteropOutcome::Invalid {
        message: "unrecognized A2A result shape".to_string(),
    }
}

/// Normalize an HTTP A2A bridge upstream response for `message/send` / `message/stream`.
///
/// Task-shaped responses pass through unchanged; dialogue-only responses (A2A `Message` or plain
/// string) are converted into an explicit non-takeover failed task with `metadata.dialogueOnly =
/// true` and `metadata.takeover = false`. Error responses pass through unchanged.
pub fn normalize_bridge_response(
    method: &str,
    request_id: &Value,
    raw_body: &str,
    fallback_task_id: &str,
) -> String {
    if !matches!(method.trim(), "message/send" | "message/stream") {
        return raw_body.to_string();
    }
    let Ok(value) = serde_json::from_str::<Value>(raw_body) else {
        return raw_body.to_string();
    };
    if value.get("error").is_some() {
        return raw_body.to_string();
    }
    let outcome = classify_jsonrpc_response(raw_body);
    let InteropOutcome::DialogueOnly { text } = outcome else {
        return raw_body.to_string();
    };
    let task_id = if fallback_task_id.trim().is_empty() {
        format!("dialogue-{}", short_id(&text))
    } else {
        fallback_task_id.trim().to_string()
    };
    let note = format!(
        "dialogue-only reply (not a task takeover): {}",
        if text.trim().is_empty() {
            "(empty)"
        } else {
            text.trim()
        }
    );
    let task = json!({
        "id": task_id,
        "contextId": format!("ctx-dialogue-{}", short_id(&task_id)),
        "status": {
            "state": TaskState::Failed.as_str(),
            "message": {
                "role": "agent",
                "parts": [{ "kind": "text", "text": note }],
                "metadata": { "dialogueOnly": true, "takeover": false }
            },
            "timestamp": iso8601_now()
        },
        "artifacts": [],
        "history": [],
        "metadata": {
            "dialogueOnly": true,
            "takeover": false,
            "failedReason": "dialogue_only_not_task_takeover",
            "framework": InteropFramework::HttpA2aBridge.as_str()
        }
    });
    serde_json::to_string(&JsonRpcResponse::ok(request_id.clone(), task))
        .unwrap_or_else(|_| raw_body.to_string())
}
