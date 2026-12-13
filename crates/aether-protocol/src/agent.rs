//! Cross-device A2A (Agent2Agent) Hub wire protocol payloads over `ALPN_AETHER_TUNNEL_V1`.
//!
//! Reuses AetherDesk's Ed25519 + TLS 1.3 QUIC tunnel (`DirectP2p` preferred, `iroh-relay`
//! ciphertext fallback) so authorized devices can discover each other's local AI Agents,
//! exchange A2A JSON-RPC 2.0 requests and streaming task events, and transfer task artifacts
//! with BLAKE3 verification without modifying the relay server.

use serde::{Deserialize, Serialize};

use crate::control::OsKind;

/// Wire summary of a single exposed A2A Agent on a peer Host.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentCardWire {
    /// Stable local agent slug (e.g. `"codex"`, `"claude"`, `"agy"`, `"xcode-builder"`).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Concise description of what this agent does.
    pub description: String,
    /// Adapter kind string (`"codex-cli"`, `"claude-cli"`, `"agy-cli"`, `"a2a-http"`, `"custom-cli"`).
    pub adapter: String,
    /// Advertised semantic skills / tags (e.g. `"coding"`, `"review"`, `"macos"`, `"xcode"`).
    pub skills: Vec<String>,
    /// Whether this agent supports `message/stream` incremental SSE/stream updates.
    pub streaming: bool,
    /// Whether the remote Host will automatically wake/spawn this agent on incoming tasks.
    pub auto_wake: bool,
    /// Whether the underlying CLI/service is currently available on the Host.
    pub available: bool,
    /// Optional model hint configured on the Host.
    pub model: String,
    /// Full A2A AgentCard JSON payload (`application/json`) for spec-compliant clients.
    pub card_json: String,
}

/// Request sent on `TunnelStreamKind::AgentCatalog` (`0x17`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentCatalogRequest {
    /// Optional skill or keyword filter (empty = return all exposed agents).
    pub skill_filter: Option<String>,
}

/// Response returned on `TunnelStreamKind::AgentCatalog` (`0x17`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentCatalogResponse {
    pub ok: bool,
    pub hub_enabled: bool,
    pub device_name: String,
    pub endpoint_id: String,
    pub os: OsKind,
    pub arch: String,
    pub agents: Vec<AgentCardWire>,
    pub error: Option<String>,
}

/// Request sent on `TunnelStreamKind::AgentRpc` (`0x18`) and `AgentRpcStream` (`0x19`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentRpcRequest {
    /// Target agent slug on the remote Host (e.g. `"codex"`, `"claude"`, `"agy"`).
    pub agent_id: String,
    /// Raw A2A JSON-RPC 2.0 request body (`message/send`, `message/stream`, `tasks/get`, `tasks/cancel`, etc.).
    pub jsonrpc_body: String,
    /// Optional caller agent identifier (for audit & multi-agent provenance).
    pub caller_agent: Option<String>,
    /// Optional distributed trace ID propagated across hops.
    pub trace_id: Option<String>,
    /// Hop counter incremented at every cross-device forward to prevent infinite agent loops.
    pub hop_count: u8,
}

/// Unary response returned on `TunnelStreamKind::AgentRpc` (`0x18`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentRpcResponse {
    pub ok: bool,
    /// Raw A2A JSON-RPC 2.0 response payload (`result` or `error` object).
    pub jsonrpc_body: String,
    pub error: Option<String>,
}

/// Streaming frame emitted by Host on `TunnelStreamKind::AgentRpcStream` (`0x19`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum AgentStreamFrame {
    /// One JSON-RPC 2.0 SSE event payload (task status update, artifact update, or final result).
    Event { data_json: String },
    /// Normal completion of the stream.
    End,
    /// Transport/protocol failure terminating the stream.
    Error { message: String },
}

/// Request sent on `TunnelStreamKind::AgentArtifactFetch` (`0x1A`) to retrieve a task-scoped file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentArtifactFetchRequest {
    pub artifact_id: String,
}

/// Header returned on `TunnelStreamKind::AgentArtifactFetch` (`0x1A`) before chunked payload frames.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentArtifactHeader {
    pub ok: bool,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub blake3_hex: String,
    pub error: Option<String>,
}

/// Chunked payload frames streamed after `AgentArtifactHeader`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum AgentArtifactFrame {
    Chunk(Vec<u8>),
    Finish { blake3_hex: String },
    Abort { error: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{decode_payload, encode_payload};

    #[test]
    fn agent_wire_messages_roundtrip() {
        let catalog = AgentCatalogResponse {
            ok: true,
            hub_enabled: true,
            device_name: "MacBook-Pro".into(),
            endpoint_id: "abcd".into(),
            os: OsKind::MacOs,
            arch: "aarch64".into(),
            agents: vec![AgentCardWire {
                id: "claude".into(),
                name: "Claude Code".into(),
                description: "macOS coding agent".into(),
                adapter: "claude-cli".into(),
                skills: vec!["coding".into(), "xcode".into()],
                streaming: true,
                auto_wake: true,
                available: true,
                model: String::new(),
                card_json: r#"{"name":"Claude Code"}"#.into(),
            }],
            error: None,
        };
        let bytes = encode_payload(&catalog).expect("encode catalog");
        let decoded: AgentCatalogResponse = decode_payload(&bytes).expect("decode catalog");
        assert_eq!(decoded, catalog);

        let rpc = AgentRpcRequest {
            agent_id: "codex".into(),
            jsonrpc_body: r#"{"jsonrpc":"2.0","id":"1","method":"message/send","params":{}}"#
                .into(),
            caller_agent: Some("agy".into()),
            trace_id: Some("trace-1".into()),
            hop_count: 1,
        };
        let bytes = encode_payload(&rpc).expect("encode rpc");
        let decoded: AgentRpcRequest = decode_payload(&bytes).expect("decode rpc");
        assert_eq!(decoded, rpc);
    }
}
