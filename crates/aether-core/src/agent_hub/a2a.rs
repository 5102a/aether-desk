//! A2A (Agent2Agent) protocol canonical JSON data model & JSON-RPC 2.0 helpers.
//!
//! Aligned with the open Agent2Agent specification:
//! - Discovery: `AgentCard` (`/.well-known/agent-card.json`)
//! - Stateful tasks: `A2aTask`, `TaskState` (`submitted`, `working`, `input-required`,
//!   `completed`, `failed`, `canceled`), `TaskStatus`, `A2aArtifact`
//! - Multimodal parts: `A2aPart::Text`, `A2aPart::Data`, `A2aPart::File` (inline base64 or
//!   zero-copy `aether://artifact/<endpoint_id>/<artifact_id>/<filename>` URI)
//! - JSON-RPC 2.0 methods: `message/send`, `message/stream`, `tasks/get`, `tasks/cancel`,
//!   `tasks/resubscribe`

use std::collections::BTreeMap;

use aether_protocol::agent::AgentCardWire;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app_config::LocalAgentConfig;

/// AetherDesk A2A Extension URI advertised in `AgentCapabilities.extensions`.
pub const AETHER_A2A_EXT_URI: &str = "urn:aetherdesk:a2a:ext:v1";

/// Protocol version advertised in `AgentCard`.
pub const A2A_PROTOCOL_VERSION: &str = "0.3.0";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentProvider {
    pub organization: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentExtension {
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub push_notifications: bool,
    #[serde(default)]
    pub state_transition_history: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<AgentExtension>,
}

impl Default for AgentCapabilities {
    fn default() -> Self {
        Self {
            streaming: true,
            push_notifications: false,
            state_transition_history: true,
            extensions: vec![AgentExtension {
                uri: AETHER_A2A_EXT_URI.to_string(),
                description: Some(
                    "AetherDesk E2EE P2P QUIC transport & zero-copy BLAKE3 artifact URIs"
                        .to_string(),
                ),
                required: false,
                params: None,
            }],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentCard {
    pub protocol_version: String,
    pub name: String,
    pub description: String,
    pub url: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<AgentProvider>,
    pub capabilities: AgentCapabilities,
    #[serde(default)]
    pub default_input_modes: Vec<String>,
    #[serde(default)]
    pub default_output_modes: Vec<String>,
    #[serde(default)]
    pub skills: Vec<AgentSkill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum TaskState {
    Submitted,
    Working,
    InputRequired,
    Completed,
    Failed,
    Canceled,
}

impl TaskState {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Canceled)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Working => "working",
            Self::InputRequired => "input-required",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }

    /// Map an A2A task state to its canonical HITL JSON-RPC error code, if any.
    pub const fn hitl_error_code(self) -> Option<aether_protocol::approval::HitlErrorCode> {
        match self {
            Self::InputRequired => Some(aether_protocol::approval::HitlErrorCode::ApprovalRequired),
            _ => None,
        }
    }

    /// Map a canonical HITL JSON-RPC error code to its corresponding A2A task state, if any.
    pub const fn from_hitl_error_code(
        code: aether_protocol::approval::HitlErrorCode,
    ) -> Option<Self> {
        match code {
            aether_protocol::approval::HitlErrorCode::ApprovalRequired => Some(Self::InputRequired),
            aether_protocol::approval::HitlErrorCode::RequestCanceledOrTimedOut => {
                Some(Self::Canceled)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct A2aFileContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum A2aPart {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<Value>,
    },
    File {
        file: A2aFileContent,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<Value>,
    },
    Data {
        data: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<Value>,
    },
}

impl A2aPart {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            metadata: None,
        }
    }

    pub fn file_uri(
        name: impl Into<String>,
        mime_type: impl Into<String>,
        uri: impl Into<String>,
    ) -> Self {
        Self::File {
            file: A2aFileContent {
                name: Some(name.into()),
                mime_type: Some(mime_type.into()),
                bytes: None,
                uri: Some(uri.into()),
            },
            metadata: None,
        }
    }
}

/// Deserializer helper accepting both `kind: "text"` (A2A v0.3+) and `type: "text"` (A2A v0.2).
pub fn parse_parts_lenient(parts_val: &[Value]) -> Vec<A2aPart> {
    let mut out = Vec::with_capacity(parts_val.len());
    for v in parts_val {
        if let Ok(p) = serde_json::from_value::<A2aPart>(v.clone()) {
            out.push(p);
            continue;
        }
        // Fallback for A2A v0.2 `"type": "text" | "file" | "data"`
        let kind = v
            .get("type")
            .or_else(|| v.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("");
        match kind {
            "text" => {
                if let Some(t) = v.get("text").and_then(Value::as_str) {
                    out.push(A2aPart::text(t));
                }
            }
            "file" => {
                if let Some(f) = v.get("file") {
                    if let Ok(file) = serde_json::from_value::<A2aFileContent>(f.clone()) {
                        out.push(A2aPart::File {
                            file,
                            metadata: v.get("metadata").cloned(),
                        });
                    }
                }
            }
            "data" => {
                if let Some(d) = v.get("data") {
                    out.push(A2aPart::Data {
                        data: d.clone(),
                        metadata: v.get("metadata").cloned(),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct A2aMessage {
    pub role: String,
    #[serde(default)]
    pub parts: Vec<A2aPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

impl A2aMessage {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            parts: vec![A2aPart::text(text)],
            message_id: None,
            context_id: None,
            task_id: None,
            metadata: None,
        }
    }

    pub fn agent_text(text: impl Into<String>) -> Self {
        Self {
            role: "agent".to_string(),
            parts: vec![A2aPart::text(text)],
            message_id: None,
            context_id: None,
            task_id: None,
            metadata: None,
        }
    }

    pub fn text_body(&self) -> String {
        let mut chunks = Vec::new();
        for part in &self.parts {
            match part {
                A2aPart::Text { text, .. } => chunks.push(text.as_str().to_string()),
                A2aPart::Data { data, .. } => {
                    if let Ok(s) = serde_json::to_string_pretty(data) {
                        chunks.push(format!("[Data]\n{s}"));
                    }
                }
                A2aPart::File { .. } => {}
            }
        }
        chunks.join("\n\n")
    }

    pub fn file_parts(&self) -> Vec<A2aFileContent> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                A2aPart::File { file, .. } => Some(file.clone()),
                _ => None,
            })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskStatus {
    pub state: TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<A2aMessage>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct A2aArtifact {
    pub artifact_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub parts: Vec<A2aPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

/// Explicit authorization for another peer to observe (and optionally cancel) a task.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TaskAuthorization {
    pub peer_id: String,
    #[serde(default)]
    pub can_cancel: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_by: Option<String>,
    #[serde(default)]
    pub granted_at_unix: u64,
    #[serde(default)]
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct A2aTask {
    pub id: String,
    pub context_id: String,
    pub status: TaskStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<A2aArtifact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<A2aMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authorizations: Vec<TaskAuthorization>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStatusUpdateEvent {
    pub kind: String,
    pub task_id: String,
    pub context_id: String,
    pub status: TaskStatus,
    #[serde(rename = "final")]
    pub is_final: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskArtifactUpdateEvent {
    pub kind: String,
    pub task_id: String,
    pub context_id: String,
    pub artifact: A2aArtifact,
    #[serde(default)]
    pub append: bool,
    #[serde(default)]
    pub last_chunk: bool,
}

/// Parsed zero-copy `aether://artifact/<endpoint_id>/<artifact_id>/<filename>` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedArtifactUri {
    pub endpoint_id: String,
    pub artifact_id: String,
    pub filename: String,
}

pub fn build_artifact_uri(endpoint_id: &str, artifact_id: &str, filename: &str) -> String {
    let safe_name = filename
        .trim()
        .replace(['\\', '/', '\0'], "_")
        .trim_matches('.')
        .to_string();
    let final_name = if safe_name.is_empty() {
        "artifact.bin".to_string()
    } else {
        safe_name
    };
    format!("aether://artifact/{endpoint_id}/{artifact_id}/{final_name}")
}

pub fn parse_artifact_uri(uri: &str) -> Option<ParsedArtifactUri> {
    let rest = uri.trim().strip_prefix("aether://artifact/")?;
    let mut parts = rest.splitn(3, '/');
    let endpoint_id = parts.next()?.trim();
    let artifact_id = parts.next()?.trim();
    let filename = parts.next().unwrap_or("artifact.bin").trim();
    if endpoint_id.is_empty()
        || artifact_id.is_empty()
        || !artifact_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return None;
    }
    Some(ParsedArtifactUri {
        endpoint_id: endpoint_id.to_string(),
        artifact_id: artifact_id.to_string(),
        filename: if filename.is_empty() {
            "artifact.bin".to_string()
        } else {
            filename.to_string()
        },
    })
}

pub fn iso8601_now() -> String {
    let secs = crate::app_config::now_unix_secs();
    format!("{secs}")
}

pub fn build_agent_card(
    device_name: &str,
    endpoint_id: &str,
    agent: &LocalAgentConfig,
    rpc_url: &str,
    available: bool,
) -> AgentCard {
    let skills: Vec<AgentSkill> = if agent.skills.is_empty() {
        vec![AgentSkill {
            id: agent.id.clone(),
            name: agent.name.clone(),
            description: agent.description.clone(),
            tags: vec![agent.adapter.as_str().to_string()],
            examples: vec![],
        }]
    } else {
        agent
            .skills
            .iter()
            .map(|tag| AgentSkill {
                id: format!("{}-{}", agent.id, tag),
                name: tag.clone(),
                description: format!("{} ({})", agent.description, tag),
                tags: vec![tag.clone(), agent.adapter.as_str().to_string()],
                examples: vec![],
            })
            .collect()
    };

    let mut metadata = BTreeMap::new();
    metadata.insert(
        "deviceName".to_string(),
        Value::String(device_name.to_string()),
    );
    metadata.insert(
        "endpointId".to_string(),
        Value::String(endpoint_id.to_string()),
    );
    metadata.insert(
        "adapter".to_string(),
        Value::String(agent.adapter.as_str().to_string()),
    );
    metadata.insert("available".to_string(), Value::Bool(available));
    metadata.insert(
        "os".to_string(),
        Value::String(format!("{:?}", aether_platform::current_os())),
    );
    metadata.insert(
        "arch".to_string(),
        Value::String(std::env::consts::ARCH.to_string()),
    );
    if !agent.model.trim().is_empty() {
        metadata.insert("model".to_string(), Value::String(agent.model.clone()));
    }

    AgentCard {
        protocol_version: A2A_PROTOCOL_VERSION.to_string(),
        name: agent.name.clone(),
        description: agent.description.clone(),
        url: rpc_url.to_string(),
        version: crate::version::APP_VERSION.to_string(),
        provider: Some(AgentProvider {
            organization: format!("AetherDesk ({device_name})"),
            url: None,
        }),
        capabilities: AgentCapabilities::default(),
        default_input_modes: vec![
            "text/plain".to_string(),
            "application/json".to_string(),
            "application/octet-stream".to_string(),
        ],
        default_output_modes: vec![
            "text/plain".to_string(),
            "application/json".to_string(),
            "application/octet-stream".to_string(),
        ],
        skills,
        metadata: Some(metadata),
    }
}

pub fn build_agent_card_wire(
    device_name: &str,
    endpoint_id: &str,
    agent: &LocalAgentConfig,
    auto_wake: bool,
    available: bool,
) -> AgentCardWire {
    let virtual_url = format!("aether://{endpoint_id}/a2a/{}", agent.id);
    let card = build_agent_card(device_name, endpoint_id, agent, &virtual_url, available);
    let card_json = serde_json::to_string(&card).unwrap_or_else(|_| "{}".to_string());
    AgentCardWire {
        id: agent.id.clone(),
        name: agent.name.clone(),
        description: agent.description.clone(),
        adapter: agent.adapter.as_str().to_string(),
        skills: agent.skills.clone(),
        streaming: true,
        auto_wake,
        available,
        model: agent.model.clone(),
        card_json,
    }
}

/// Extract a lenient `A2aMessage` from JSON-RPC `message/send` or `message/stream` params.
pub fn parse_message_from_params(params: &Value) -> Result<A2aMessage, String> {
    let msg_val = params
        .get("message")
        .ok_or_else(|| "missing required 'params.message' object".to_string())?;
    let role = msg_val
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("user")
        .to_string();
    let parts_slice = msg_val
        .get("parts")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing required 'params.message.parts' array".to_string())?;
    let parts = parse_parts_lenient(parts_slice);
    Ok(A2aMessage {
        role,
        parts,
        message_id: msg_val
            .get("messageId")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        context_id: msg_val
            .get("contextId")
            .or_else(|| params.get("contextId"))
            .and_then(Value::as_str)
            .map(ToString::to_string),
        task_id: msg_val
            .get("taskId")
            .or_else(|| params.get("taskId"))
            .or_else(|| params.get("id"))
            .and_then(Value::as_str)
            .map(ToString::to_string),
        metadata: msg_val
            .get("metadata")
            .or_else(|| params.get("metadata"))
            .cloned(),
    })
}

/// Build a canonical A2A JSON-RPC 2.0 `message/send` or `message/stream` request string.
pub fn build_message_rpc_request(
    rpc_id: &str,
    method: &str,
    prompt: &str,
    file_parts: Vec<A2aFileContent>,
    task_id: Option<&str>,
    context_id: Option<&str>,
) -> String {
    let mut parts = vec![A2aPart::text(prompt)];
    for file in file_parts {
        parts.push(A2aPart::File {
            file,
            metadata: None,
        });
    }
    let message = A2aMessage {
        role: "user".to_string(),
        parts,
        message_id: Some(format!("msg-{}", crate::app_config::now_unix_secs())),
        context_id: context_id.map(ToString::to_string),
        task_id: task_id.map(ToString::to_string),
        metadata: None,
    };
    let mut params = serde_json::json!({ "message": message });
    if let Some(tid) = task_id {
        params["taskId"] = Value::String(tid.to_string());
    }
    if let Some(cid) = context_id {
        params["contextId"] = Value::String(cid.to_string());
    }
    let req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Value::String(rpc_id.to_string()),
        method: method.to_string(),
        params,
    };
    serde_json::to_string(&req).unwrap_or_else(|_| "{}".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_uri_roundtrip_and_traversal_rejected() {
        let uri = build_artifact_uri("peer1234", "art_01ab", "build/report.pdf");
        assert_eq!(uri, "aether://artifact/peer1234/art_01ab/build_report.pdf");
        let parsed = parse_artifact_uri(&uri).expect("valid uri");
        assert_eq!(parsed.endpoint_id, "peer1234");
        assert_eq!(parsed.artifact_id, "art_01ab");
        assert_eq!(parsed.filename, "build_report.pdf");
        assert!(parse_artifact_uri("aether://artifact/peer1234/../etc/passwd").is_none());
    }

    #[test]
    fn task_state_input_required_maps_to_hitl_approval_required() {
        use aether_protocol::approval::HitlErrorCode;
        assert_eq!(
            TaskState::InputRequired.hitl_error_code(),
            Some(HitlErrorCode::ApprovalRequired)
        );
        assert_eq!(
            TaskState::from_hitl_error_code(HitlErrorCode::ApprovalRequired),
            Some(TaskState::InputRequired)
        );
        assert_eq!(
            TaskState::from_hitl_error_code(HitlErrorCode::RequestCanceledOrTimedOut),
            Some(TaskState::Canceled)
        );
        assert_eq!(TaskState::Completed.hitl_error_code(), None);
        assert_eq!(
            TaskState::from_hitl_error_code(HitlErrorCode::ApprovalBypassRejected),
            None
        );
    }

    #[test]
    fn parses_both_v02_and_v03_a2a_parts() {
        let params = serde_json::json!({
            "message": {
                "role": "user",
                "parts": [
                    { "type": "text", "text": "hello v02" },
                    { "kind": "text", "text": "hello v03" },
                    { "kind": "file", "file": { "name": "a.txt", "uri": "aether://artifact/p1/id1/a.txt" } }
                ]
            }
        });
        let msg = parse_message_from_params(&params).expect("parse");
        assert_eq!(msg.parts.len(), 3);
        assert!(msg.text_body().contains("hello v02"));
        assert!(msg.text_body().contains("hello v03"));
        assert_eq!(msg.file_parts().len(), 1);
    }
}
