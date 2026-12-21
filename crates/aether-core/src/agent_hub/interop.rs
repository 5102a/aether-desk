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

/// Capability matrix for one adapter / harness framework. `false` means explicitly unsupported
/// and surfaced as `missing_capabilities()`.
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

/// Capability matrix for a registered Hub adapter.
pub fn capability_matrix_for_adapter(adapter: LocalAgentAdapter) -> CapabilityMatrix {
    let mut caps = CapabilityMatrix {
        task_submit: true,
        task_query: true,
        task_cancel: true,
        streaming: true,
        auto_wake: true,
        model_override: true,
        file_parts: true,
        hitl_approval: true,
        task_takeover: true,
        dialogue_only_detection: true,
    };
    if matches!(
        adapter,
        LocalAgentAdapter::CustomCli | LocalAgentAdapter::A2aHttp
    ) {
        // The Hub cannot guarantee model/reasoningEffort overrides for custom scripts or remote
        // HTTP A2A upstreams; such overrides are rejected as explicitly unsupported.
        caps.model_override = false;
    }
    caps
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
    match method.trim() {
        "message/send" | "message/stream" => {
            if method.trim() == "message/stream" && !caps.streaming {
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
