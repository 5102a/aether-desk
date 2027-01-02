//! Embedded local A2A HTTP/1.1 + JSON-RPC 2.0 + SSE Gateway (`127.0.0.1`).
//!
//! Zero external HTTP framework dependencies (pure `tokio::net::TcpListener` + `serde_json`),
//! secured with a per-session random bearer token written to `<config_dir>/agent-hub.json`
//! (`0600` on Unix) and browser `Origin` rejection to prevent localhost DNS-rebinding attacks.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aether_protocol::agent::AgentStreamFrame;
use aether_protocol::approval::{
    AgentRpcRequestV2, ApprovalDecisionPayload, ApprovalTicket, CallerKind, HitlErrorCode,
    AGENT_RPC_V2_VERSION,
};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::agent_hub::a2a::{
    AgentCapabilities, AgentCard, AgentProvider, AgentSkill, JsonRpcRequest, JsonRpcResponse,
    A2A_PROTOCOL_VERSION,
};
use crate::agent_hub::dispatch::DispatchRequest;
use crate::agent_hub::{AgentHubDescriptor, AgentHubService};
use crate::app_config::{short_id, LocalAgentConfig};
use crate::audit::constant_time_eq_hex;
use crate::version::APP_VERSION;
use crate::CoreError;

const MAX_HTTP_HEADER_BYTES: usize = 32 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 32 * 1024 * 1024;

/// RAII handle keeping the local A2A HTTP/SSE gateway alive and cleaning up `agent-hub.json`
/// safely on drop (only when it still owns the descriptor PID/token).
pub struct AgentHubGatewayHandle {
    pub descriptor: AgentHubDescriptor,
    descriptor_path: PathBuf,
    service: Arc<AgentHubService>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl AgentHubGatewayHandle {
    pub async fn start(
        service: Arc<AgentHubService>,
        preferred_port: u16,
        descriptor_path: PathBuf,
    ) -> Result<Self, CoreError> {
        let listener = match TcpListener::bind(("127.0.0.1", preferred_port)).await {
            Ok(l) => l,
            Err(_) if preferred_port != 0 => {
                warn!(
                    preferred_port,
                    "preferred A2A Hub port busy; binding ephemeral loopback port"
                );
                TcpListener::bind(("127.0.0.1", 0)).await?
            }
            Err(e) => return Err(CoreError::Io(e)),
        };
        let addr = listener.local_addr()?;
        let auth_token = generate_gateway_token();
        let desc = AgentHubDescriptor {
            pid: std::process::id(),
            bind_addr: addr.to_string(),
            base_url: format!("http://{addr}"),
            auth_token: auth_token.clone(),
            endpoint_id: service.endpoint_id().to_string(),
            device_name: service.device_name(),
            app_version: APP_VERSION.to_string(),
        };

        if let Some(parent) = descriptor_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let body = serde_json::to_string_pretty(&desc)
            .map_err(|e| CoreError::Tunnel(format!("serialize agent-hub.json: {e}")))?;
        let tmp = descriptor_path.with_extension("json.tmp");
        std::fs::write(&tmp, &body)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        let _ = std::fs::rename(&tmp, &descriptor_path)
            .or_else(|_| std::fs::write(&descriptor_path, &body));

        service.set_gateway_descriptor(Some(desc.clone()));

        let svc_loop = Arc::clone(&service);
        let desc_loop = desc.clone();
        let accept_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _peer)) = listener.accept().await else {
                    break;
                };
                let _ = stream.set_nodelay(true);
                let svc = Arc::clone(&svc_loop);
                let d = desc_loop.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_http_conn(stream, svc, d).await {
                        debug!(error = %e, "A2A HTTP gateway connection ended");
                    }
                });
            }
        });

        Ok(Self {
            descriptor: desc,
            descriptor_path,
            service,
            accept_task,
        })
    }
}

impl Drop for AgentHubGatewayHandle {
    fn drop(&mut self) {
        self.accept_task.abort();
        self.service.set_gateway_descriptor(None);
        if let Some(existing) = AgentHubDescriptor::load(&self.descriptor_path) {
            if existing.pid == self.descriptor.pid
                && existing.auth_token == self.descriptor.auth_token
            {
                let _ = std::fs::remove_file(&self.descriptor_path);
            }
        }
    }
}

fn generate_gateway_token() -> String {
    let mut bytes = [0u8; 24];
    let rng = SystemRandom::new();
    let _ = rng.fill(&mut bytes);
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

/// HITL v2 headers accepted by the loopback HTTP gateway.
#[derive(Debug, Clone, Default)]
pub struct GatewayRequestHeaders {
    pub caller_agent: Option<String>,
    pub trace_id: Option<String>,
    pub request_id: Option<String>,
    pub hop_count: Option<u8>,
    pub approval_ticket: Option<ApprovalTicket>,
}

/// Encode an approval ticket for `X-Aether-Approval-Ticket`: lowercase hex of UTF-8 JSON.
pub fn encode_approval_ticket_header(ticket: &ApprovalTicket) -> Result<String, String> {
    let json = serde_json::to_vec(ticket).map_err(|e| format!("serialize approval ticket: {e}"))?;
    let mut out = String::with_capacity(json.len() * 2);
    for b in json {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn decode_approval_ticket_header(raw: &str) -> Result<ApprovalTicket, String> {
    let compact: Vec<u8> = raw.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if compact.is_empty() || !compact.len().is_multiple_of(2) {
        return Err("invalid approval ticket header length".to_string());
    }
    let mut bytes = Vec::with_capacity(compact.len() / 2);
    for pair in compact.as_chunks::<2>().0 {
        let hi = (pair[0] as char)
            .to_digit(16)
            .ok_or_else(|| "approval ticket header is not valid hex".to_string())?;
        let lo = (pair[1] as char)
            .to_digit(16)
            .ok_or_else(|| "approval ticket header is not valid hex".to_string())?;
        bytes.push((hi * 16 + lo) as u8);
    }
    let json = String::from_utf8(bytes)
        .map_err(|_| "approval ticket header is not valid UTF-8".to_string())?;
    serde_json::from_str(&json)
        .map_err(|e| format!("approval ticket header is not valid JSON: {e}"))
}

fn parse_gateway_hitl_headers(
    headers: &HashMap<String, String>,
) -> Result<GatewayRequestHeaders, String> {
    let get = |name: &str| {
        headers
            .get(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let approval_ticket = match get("x-aether-approval-ticket") {
        Some(raw) => Some(decode_approval_ticket_header(&raw)?),
        None => None,
    };
    let hop_count = match get("x-aether-hop-count") {
        Some(raw) => raw
            .parse::<u8>()
            .map_err(|_| format!("invalid x-aether-hop-count header: '{raw}'"))?,
        None => 0,
    };
    Ok(GatewayRequestHeaders {
        caller_agent: get("x-aether-caller-agent"),
        trace_id: get("x-aether-trace-id"),
        request_id: get("x-aether-request-id"),
        hop_count: Some(hop_count),
        approval_ticket,
    })
}

fn stable_request_id(agent_id: &str, trace_id: &str, body: &str) -> String {
    format!("req_{}", short_id(&format!("{agent_id}:{trace_id}:{body}")))
}

fn stable_trace_id(agent_id: &str, body: &str) -> String {
    format!("trace_{}", short_id(&format!("{agent_id}:{body}")))
}

fn is_canonical_hitl_code(code: i64) -> bool {
    (-32011..=-32005).contains(&code)
}

fn jsonrpc_error_body(code: i64, message: impl Into<String>) -> String {
    serde_json::to_string(&JsonRpcResponse::err(Value::Null, code, message.into()))
        .unwrap_or_default()
}

fn canonical_body_or_error(
    body: &str,
    fallback_code: i64,
    fallback_message: &str,
) -> (String, bool) {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let code = parsed
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(|e| e.get("code"))
        .and_then(Value::as_i64);
    if parsed.as_ref().is_some_and(|v| v.get("error").is_some())
        && body.trim_start().starts_with('{')
    {
        if code.is_some_and(is_canonical_hitl_code) {
            return (body.to_string(), true);
        }
        return (jsonrpc_error_body(fallback_code, fallback_message), false);
    }
    (jsonrpc_error_body(fallback_code, fallback_message), false)
}

async fn read_http_request(stream: &mut TcpStream) -> Result<Option<HttpRequest>, CoreError> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        if buf.len() > MAX_HTTP_HEADER_BYTES {
            return Err(CoreError::Tunnel("HTTP headers too large".into()));
        }
        let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut tmp))
            .await
            .map_err(|_| CoreError::Tunnel("HTTP header read timeout".into()))??;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };

    let head_str = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head_str.lines();
    let req_line = lines
        .next()
        .ok_or_else(|| CoreError::Tunnel("empty HTTP request line".into()))?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_uppercase();
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/").to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY_BYTES {
        return Err(CoreError::Tunnel("HTTP request body too large".into()));
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let remaining = content_len - body.len();
        let to_read = remaining.min(tmp.len());
        let n = tokio::time::timeout(Duration::from_secs(30), stream.read(&mut tmp[..to_read]))
            .await
            .map_err(|_| CoreError::Tunnel("HTTP body read timeout".into()))??;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    Ok(Some(HttpRequest {
        method,
        path,
        headers,
        body,
    }))
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), CoreError> {
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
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

async fn write_json(stream: &mut TcpStream, status: &str, val: &Value) -> Result<(), CoreError> {
    let bytes = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    write_http_response(stream, status, "application/json; charset=utf-8", &bytes).await
}

async fn handle_http_conn(
    mut stream: TcpStream,
    svc: Arc<AgentHubService>,
    desc: AgentHubDescriptor,
) -> Result<(), CoreError> {
    let Some(req) = read_http_request(&mut stream).await? else {
        return Ok(());
    };

    // Reject every browser-origin request (loopback CSRF/DNS-rebinding defense). Local agents,
    // CLI and SDK clients authenticate with the bearer token and never send an `Origin` header.
    if req.headers.contains_key("origin") {
        return write_json(
            &mut stream,
            "403 Forbidden",
            &json!({ "error": "browser Origin requests are forbidden on the loopback gateway" }),
        )
        .await;
    }

    // Unauthenticated health probe & hub well-known discovery card.
    if req.method == "GET" && req.path == "/health" {
        return write_json(
            &mut stream,
            "200 OK",
            &json!({
                "ok": true,
                "device_name": svc.device_name(),
                "endpoint_id": svc.endpoint_id(),
                "app_version": APP_VERSION,
            }),
        )
        .await;
    }

    if req.method == "GET" && req.path == "/.well-known/agent-card.json" {
        let card = build_hub_root_card(&svc, &desc.base_url);
        let val = serde_json::to_value(card).unwrap_or(Value::Null);
        return write_json(&mut stream, "200 OK", &val).await;
    }

    // Require bearer token for all Hub management and A2A invocation routes.
    let auth_ok = req
        .headers
        .get("authorization")
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .is_some_and(|tok| constant_time_eq_hex(tok.trim(), &desc.auth_token));
    if !auth_ok {
        return write_json(
            &mut stream,
            "401 Unauthorized",
            &json!({ "error": "missing or invalid Bearer token (see agent-hub.json)" }),
        )
        .await;
    }

    // Route dispatch
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/hub/v1/status") => {
            let snap = svc.snapshot();
            let val = serde_json::to_value(snap).unwrap_or(Value::Null);
            write_json(&mut stream, "200 OK", &val).await
        }
        ("GET", "/hub/v1/agents") => {
            let snap = svc.snapshot();
            let local_catalog = svc.build_exposed_catalog(None);
            let val = json!({
                "device_name": snap.device_name,
                "endpoint_id": snap.endpoint_id,
                "gateway_url": desc.base_url,
                "local_agents": local_catalog.agents,
                "remote_peers": snap.remote_peers,
            });
            write_json(&mut stream, "200 OK", &val).await
        }
        ("POST", "/hub/v1/discover") => {
            let peers = svc.discover_all_peers().await;
            let val = serde_json::to_value(peers).unwrap_or(Value::Null);
            write_json(&mut stream, "200 OK", &val).await
        }
        ("GET", "/hub/v1/tasks") => {
            let tasks = svc.list_task_summaries();
            let val = serde_json::to_value(tasks).unwrap_or(Value::Null);
            write_json(&mut stream, "200 OK", &val).await
        }
        ("POST", "/hub/v1/dispatch") => {
            let Ok(mut request) = serde_json::from_slice::<DispatchRequest>(&req.body) else {
                return write_json(
                    &mut stream,
                    "400 Bad Request",
                    &json!({ "error": "invalid DispatchRequest JSON" }),
                )
                .await;
            };
            // The bearer-authenticated loopback gateway is the local-owner trust boundary. Never
            // honor a caller-supplied peer identity for the idempotency key or access checks.
            request.caller_peer = "local".to_string();
            let receipt = svc.dispatch_targets(request).await;
            let val = serde_json::to_value(receipt).unwrap_or(Value::Null);
            write_json(&mut stream, "200 OK", &val).await
        }
        ("GET", "/hub/v1/approvals/pending") => {
            let pending = svc.approval_gate().pending_fifo();
            let val = serde_json::to_value(pending).unwrap_or(Value::Null);
            write_json(&mut stream, "200 OK", &val).await
        }
        ("POST", "/hub/v1/approvals/decision") => {
            let Ok(decision) = serde_json::from_slice::<ApprovalDecisionPayload>(&req.body) else {
                return write_json(
                    &mut stream,
                    "400 Bad Request",
                    &json!({ "error": "invalid ApprovalDecisionPayload JSON" }),
                )
                .await;
            };
            // Local-owner physical confirmation: the bearer-authenticated loopback gateway is
            // the host-local trust boundary, never a remote peer identity.
            let status = svc.on_approval_decision(decision);
            let val = serde_json::to_value(status).unwrap_or(Value::Null);
            write_json(&mut stream, "200 OK", &val).await
        }
        ("POST", "/hub/v1/agents/register") => {
            let Ok(agent_cfg) = serde_json::from_slice::<LocalAgentConfig>(&req.body) else {
                return write_json(
                    &mut stream,
                    "400 Bad Request",
                    &json!({ "error": "invalid LocalAgentConfig JSON" }),
                )
                .await;
            };
            let id = agent_cfg.id.clone();
            if svc.register_local_agent(agent_cfg) {
                write_json(&mut stream, "200 OK", &json!({ "ok": true, "id": id })).await
            } else {
                write_json(
                    &mut stream,
                    "400 Bad Request",
                    &json!({ "error": "invalid agent id" }),
                )
                .await
            }
        }
        ("POST", "/hub/v1/artifacts") => {
            let name = req
                .headers
                .get("x-aether-filename")
                .map(String::as_str)
                .unwrap_or("artifact.bin");
            let mime = req
                .headers
                .get("content-type")
                .map(String::as_str)
                .unwrap_or("application/octet-stream");
            match svc.artifacts().stage_bytes(name, mime, &req.body) {
                Ok(staged) => {
                    let uri = staged.uri_for(svc.endpoint_id());
                    write_json(
                        &mut stream,
                        "200 OK",
                        &json!({
                            "artifact_id": staged.artifact_id,
                            "name": staged.name,
                            "mime_type": staged.mime_type,
                            "size_bytes": staged.size_bytes,
                            "blake3_hex": staged.blake3_hex,
                            "uri": uri,
                        }),
                    )
                    .await
                }
                Err(e) => {
                    write_json(
                        &mut stream,
                        "400 Bad Request",
                        &json!({ "error": e.to_string() }),
                    )
                    .await
                }
            }
        }
        _ => route_dynamic_path(&mut stream, &req, svc, &desc).await,
    }
}

async fn route_dynamic_path(
    stream: &mut TcpStream,
    req: &HttpRequest,
    svc: Arc<AgentHubService>,
    desc: &AgentHubDescriptor,
) -> Result<(), CoreError> {
    let segs: Vec<&str> = req
        .path
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

    // DELETE /hub/v1/agents/{id}
    if req.method == "DELETE"
        && segs.len() == 4
        && segs[0] == "hub"
        && segs[1] == "v1"
        && segs[2] == "agents"
    {
        let removed = svc.unregister_local_agent(segs[3]);
        return write_json(stream, "200 OK", &json!({ "ok": removed })).await;
    }

    // GET /hub/v1/artifacts/{artifact_id}
    if req.method == "GET"
        && segs.len() == 4
        && segs[0] == "hub"
        && segs[1] == "v1"
        && segs[2] == "artifacts"
    {
        let Some(item) = svc.artifacts().lookup(segs[3]) else {
            return write_json(
                stream,
                "404 Not Found",
                &json!({ "error": "artifact not found" }),
            )
            .await;
        };
        let bytes = std::fs::read(&item.local_path)?;
        return write_http_response(stream, "200 OK", &item.mime_type, &bytes).await;
    }

    // Local A2A agent routes:
    // GET  /a2a/local/{agent_id}/.well-known/agent-card.json
    // POST /a2a/local/{agent_id}/rpc
    if segs.len() >= 4 && segs[0] == "a2a" && segs[1] == "local" {
        let agent_id = segs[2];
        if req.method == "GET"
            && segs.len() == 5
            && segs[3] == ".well-known"
            && segs[4] == "agent-card.json"
        {
            return match svc.build_local_agent_card(agent_id, &desc.base_url) {
                Some(card) => {
                    let val = serde_json::to_value(card).unwrap_or(Value::Null);
                    write_json(stream, "200 OK", &val).await
                }
                None => {
                    write_json(
                        stream,
                        "404 Not Found",
                        &json!({ "error": "agent not found" }),
                    )
                    .await
                }
            };
        }
        if req.method == "POST" && segs.len() == 4 && segs[3] == "rpc" {
            return handle_local_rpc_http(stream, req, svc, agent_id).await;
        }
    }

    // Remote peer A2A bridge routes:
    // GET  /a2a/peers/{peer}/{agent_id}/.well-known/agent-card.json
    // POST /a2a/peers/{peer}/{agent_id}/rpc
    if segs.len() >= 5 && segs[0] == "a2a" && segs[1] == "peers" {
        let peer_ref = percent_decode(segs[2]);
        let agent_id = percent_decode(segs[3]);
        if req.method == "GET"
            && segs.len() == 6
            && segs[4] == ".well-known"
            && segs[5] == "agent-card.json"
        {
            let snap = svc.snapshot();
            let card_opt = snap
                .remote_peers
                .iter()
                .find(|p| {
                    p.peer_id.eq_ignore_ascii_case(&peer_ref)
                        || p.peer_label.eq_ignore_ascii_case(&peer_ref)
                })
                .and_then(|p| {
                    p.agents
                        .iter()
                        .find(|a| a.id.eq_ignore_ascii_case(&agent_id))
                })
                .and_then(|a| serde_json::from_str::<Value>(&a.card_json).ok());
            return match card_opt {
                Some(mut val) => {
                    val["url"] = Value::String(format!(
                        "{}/a2a/peers/{}/{}/rpc",
                        desc.base_url, segs[2], segs[3]
                    ));
                    write_json(stream, "200 OK", &val).await
                }
                None => {
                    write_json(
                        stream,
                        "404 Not Found",
                        &json!({ "error": "remote agent card not found (run POST /hub/v1/discover first)" }),
                    )
                    .await
                }
            };
        }
        if req.method == "POST" && segs.len() == 5 && segs[4] == "rpc" {
            return handle_remote_rpc_http(stream, req, svc, &peer_ref, &agent_id).await;
        }
    }

    write_json(
        stream,
        "404 Not Found",
        &json!({ "error": format!("unknown route: {} {}", req.method, req.path) }),
    )
    .await
}

async fn handle_local_rpc_http(
    stream: &mut TcpStream,
    req: &HttpRequest,
    svc: Arc<AgentHubService>,
    agent_id: &str,
) -> Result<(), CoreError> {
    let body_str = String::from_utf8_lossy(&req.body).to_string();
    let wants_stream = is_streaming_rpc(&body_str);
    let parsed_headers = match parse_gateway_hitl_headers(&req.headers) {
        Ok(h) => h,
        Err(e) => {
            let err_body = jsonrpc_error_body(
                HitlErrorCode::ApprovalBypassRejected.code(),
                format!("invalid HITL approval header: {e}"),
            );
            return write_http_response(
                stream,
                "200 OK",
                "application/json; charset=utf-8",
                err_body.as_bytes(),
            )
            .await;
        }
    };
    let trace_id = parsed_headers
        .trace_id
        .clone()
        .unwrap_or_else(|| stable_trace_id(agent_id, &body_str));
    let request_id = parsed_headers
        .request_id
        .clone()
        .unwrap_or_else(|| stable_request_id(agent_id, &trace_id, &body_str));
    let hop_count = parsed_headers.hop_count.unwrap_or(0);
    let caller_agent = parsed_headers.caller_agent.clone();
    let approval_ticket = parsed_headers.approval_ticket.clone();

    if wants_stream {
        let head = "HTTP/1.1 200 OK\r\n\
                    Content-Type: text/event-stream; charset=utf-8\r\n\
                    Cache-Control: no-cache\r\n\
                    Connection: close\r\n\r\n";
        stream.write_all(head.as_bytes()).await?;
        stream.flush().await?;

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let svc_c = Arc::clone(&svc);
        let aid = agent_id.to_string();
        let req_v2 = AgentRpcRequestV2 {
            protocol_version: AGENT_RPC_V2_VERSION,
            request_id,
            agent_id: aid.clone(),
            jsonrpc_body: body_str,
            caller_peer: "local".to_string(),
            caller_agent,
            caller_kind: CallerKind::LocalUser,
            trace_id,
            hop_count,
            approval_ticket,
            peer_supports_v2: true,
        };
        let exec_task =
            tokio::spawn(async move { svc_c.authorize_and_execute_v2(req_v2, Some(tx)).await });

        while let Some(ev) = rx.recv().await {
            let frame = format!("data: {ev}\n\n");
            if stream.write_all(frame.as_bytes()).await.is_err() {
                break;
            }
            let _ = stream.flush().await;
        }
        let _ = exec_task.await;
        return Ok(());
    }

    let req_v2 = AgentRpcRequestV2 {
        protocol_version: AGENT_RPC_V2_VERSION,
        request_id,
        agent_id: agent_id.to_string(),
        jsonrpc_body: body_str,
        caller_peer: "local".to_string(),
        caller_agent,
        caller_kind: CallerKind::LocalUser,
        trace_id,
        hop_count,
        approval_ticket,
        peer_supports_v2: true,
    };
    let resp = svc.authorize_and_execute_v2(req_v2, None).await;
    write_http_response(
        stream,
        "200 OK",
        "application/json; charset=utf-8",
        resp.jsonrpc_body.as_bytes(),
    )
    .await
}

async fn handle_remote_rpc_http(
    stream: &mut TcpStream,
    req: &HttpRequest,
    svc: Arc<AgentHubService>,
    peer_ref: &str,
    agent_id: &str,
) -> Result<(), CoreError> {
    let body_str = String::from_utf8_lossy(&req.body).to_string();
    let wants_stream = is_streaming_rpc(&body_str);
    let parsed_headers = match parse_gateway_hitl_headers(&req.headers) {
        Ok(h) => h,
        Err(e) => {
            let err_body = jsonrpc_error_body(
                HitlErrorCode::ApprovalBypassRejected.code(),
                format!("invalid HITL approval header: {e}"),
            );
            return write_http_response(
                stream,
                "200 OK",
                "application/json; charset=utf-8",
                err_body.as_bytes(),
            )
            .await;
        }
    };
    let trace_id = parsed_headers
        .trace_id
        .clone()
        .unwrap_or_else(|| stable_trace_id(agent_id, &body_str));
    let request_id = parsed_headers
        .request_id
        .clone()
        .unwrap_or_else(|| stable_request_id(agent_id, &trace_id, &body_str));
    let hop_count = parsed_headers.hop_count.unwrap_or(0);
    let caller_agent = parsed_headers.caller_agent.clone();
    let approval_ticket = parsed_headers.approval_ticket.clone();

    if wants_stream {
        let head = "HTTP/1.1 200 OK\r\n\
                    Content-Type: text/event-stream; charset=utf-8\r\n\
                    Cache-Control: no-cache\r\n\
                    Connection: close\r\n\r\n";
        stream.write_all(head.as_bytes()).await?;
        stream.flush().await?;

        let (tx, mut rx) = mpsc::unbounded_channel::<AgentStreamFrame>();
        let svc_c = Arc::clone(&svc);
        let peer_s = peer_ref.to_string();
        let agent_s = agent_id.to_string();
        let body_c = body_str.clone();
        let trace_c = trace_id.clone();
        let request_c = request_id.clone();
        let caller_c = caller_agent.clone();
        let ticket_c = approval_ticket.clone();
        let worker = tokio::spawn(async move {
            if let Err(e) = svc_c
                .call_remote_agent_stream_v2_with_request_id(
                    &peer_s,
                    &agent_s,
                    body_c,
                    caller_c,
                    Some(trace_c),
                    hop_count,
                    ticket_c,
                    true,
                    Some(request_c),
                    tx.clone(),
                )
                .await
            {
                let _ = tx.send(AgentStreamFrame::Error {
                    message: jsonrpc_error_body(-32020, e.to_string()),
                });
            }
        });

        while let Some(frame) = rx.recv().await {
            match frame {
                AgentStreamFrame::Event { data_json } => {
                    let line = format!("data: {data_json}\n\n");
                    if stream.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = stream.flush().await;
                }
                AgentStreamFrame::End => break,
                AgentStreamFrame::Error { message } => {
                    let (err_json, _) =
                        canonical_body_or_error(&message, -32020, "remote agent RPC error");
                    let _ = stream
                        .write_all(format!("data: {err_json}\n\n").as_bytes())
                        .await;
                    let _ = stream.flush().await;
                    break;
                }
            }
        }
        let _ = worker.await;
        return Ok(());
    }

    match svc
        .call_remote_agent_rpc_v2_with_request_id(
            peer_ref,
            agent_id,
            body_str,
            caller_agent,
            Some(trace_id),
            hop_count,
            approval_ticket,
            true,
            Some(request_id),
        )
        .await
    {
        Ok(resp) if resp.ok => {
            write_http_response(
                stream,
                "200 OK",
                "application/json; charset=utf-8",
                resp.jsonrpc_body.as_bytes(),
            )
            .await
        }
        Ok(resp) => {
            let (err_body, is_canonical) = canonical_body_or_error(
                &resp.jsonrpc_body,
                resp.error_code.unwrap_or(-32020),
                resp.error.as_deref().unwrap_or("remote agent RPC error"),
            );
            write_http_response(
                stream,
                if is_canonical {
                    "200 OK"
                } else {
                    "502 Bad Gateway"
                },
                "application/json; charset=utf-8",
                err_body.as_bytes(),
            )
            .await
        }
        Err(e) => {
            let err_body = jsonrpc_error_body(-32020, e.to_string());
            write_http_response(
                stream,
                "502 Bad Gateway",
                "application/json; charset=utf-8",
                err_body.as_bytes(),
            )
            .await
        }
    }
}

fn is_streaming_rpc(body: &str) -> bool {
    serde_json::from_str::<JsonRpcRequest>(body)
        .map(|r| matches!(r.method.as_str(), "message/stream" | "tasks/resubscribe"))
        .unwrap_or(false)
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex_str, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn build_hub_root_card(svc: &AgentHubService, base_url: &str) -> AgentCard {
    let snap = svc.snapshot();
    let mut skills = Vec::new();
    for probe in &snap.local_probes {
        skills.push(AgentSkill {
            id: format!("local/{}", probe.id),
            name: format!("{} (local)", probe.id),
            description: format!(
                "Local {} agent on {}",
                probe.adapter.display_label(),
                snap.device_name
            ),
            tags: vec!["local".to_string(), probe.adapter.as_str().to_string()],
            examples: vec![],
        });
    }
    for peer in &snap.remote_peers {
        for agent in &peer.agents {
            skills.push(AgentSkill {
                id: format!("peer/{}/{}", peer.peer_label, agent.id),
                name: format!("{} @ {}", agent.name, peer.peer_label),
                description: agent.description.clone(),
                tags: agent.skills.clone(),
                examples: vec![],
            });
        }
    }

    AgentCard {
        protocol_version: A2A_PROTOCOL_VERSION.to_string(),
        name: format!("AetherDesk Agent Hub ({})", snap.device_name),
        description: "End-to-end encrypted P2P A2A Agent Hub & Cross-Device Bridge".to_string(),
        url: format!("{}/hub/v1/agents", base_url.trim_end_matches('/')),
        version: APP_VERSION.to_string(),
        provider: Some(AgentProvider {
            organization: "AetherDesk".to_string(),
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
        metadata: None,
    }
}

// ============================================================================
// Lightweight HTTP Client helpers for calling the running local A2A Hub Gateway
// ============================================================================

// reason: rustls 0.23 default_provider helper is needed because reqwest uses rustls-no-provider
#[allow(deprecated)]
fn build_loopback_http_client(timeout: Duration) -> Result<reqwest::Client, CoreError> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .no_proxy()
        .timeout(timeout)
        .build()
        .map_err(|e| CoreError::Tunnel(format!("build http client: {e}")))
}

/// Check if the running local A2A Hub Gateway described by `agent-hub.json` is reachable.
pub async fn load_live_gateway_descriptor(path: &std::path::Path) -> Option<AgentHubDescriptor> {
    let desc = AgentHubDescriptor::load(path)?;
    let client = build_loopback_http_client(Duration::from_secs(2)).ok()?;
    let url = format!("{}/health", desc.base_url.trim_end_matches('/'));
    let resp = client.get(&url).send().await.ok()?;
    if resp.status().is_success() {
        Some(desc)
    } else {
        None
    }
}

/// Send an authenticated GET request to the local A2A Hub Gateway and parse JSON.
pub async fn gateway_get_json(
    desc: &AgentHubDescriptor,
    route: &str,
    timeout: Duration,
) -> Result<Value, CoreError> {
    let client = build_loopback_http_client(timeout)?;
    let url = format!(
        "{}/{}",
        desc.base_url.trim_end_matches('/'),
        route.trim_start_matches('/')
    );
    let resp = client
        .get(&url)
        .header("Authorization", format!("Bearer {}", desc.auth_token))
        .send()
        .await
        .map_err(|e| CoreError::Tunnel(format!("gateway GET {route} failed: {e}")))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| CoreError::Tunnel(format!("read gateway response: {e}")))?;
    if !status.is_success() {
        return Err(CoreError::Tunnel(format!(
            "gateway GET {route} returned {status}: {text}"
        )));
    }
    serde_json::from_str(&text).map_err(|e| CoreError::Tunnel(format!("parse gateway JSON: {e}")))
}

fn apply_gateway_hitl_headers(
    mut req: reqwest::RequestBuilder,
    headers: &GatewayRequestHeaders,
) -> Result<reqwest::RequestBuilder, CoreError> {
    if let Some(ca) = &headers.caller_agent {
        req = req.header("X-Aether-Caller-Agent", ca);
    }
    if let Some(trace) = &headers.trace_id {
        req = req.header("X-Aether-Trace-Id", trace);
    }
    if let Some(request_id) = &headers.request_id {
        req = req.header("X-Aether-Request-Id", request_id);
    }
    if let Some(hop) = headers.hop_count {
        req = req.header("X-Aether-Hop-Count", hop.to_string());
    }
    if let Some(ticket) = &headers.approval_ticket {
        let encoded = encode_approval_ticket_header(ticket)
            .map_err(|e| CoreError::Tunnel(format!("encode approval ticket header: {e}")))?;
        req = req.header("X-Aether-Approval-Ticket", encoded);
    }
    Ok(req)
}

/// Send an authenticated POST request with raw JSON body and HITL v2 headers to the local
/// A2A Hub Gateway.
pub async fn gateway_post_raw_with_headers(
    desc: &AgentHubDescriptor,
    route: &str,
    json_body: String,
    headers: &GatewayRequestHeaders,
    timeout: Duration,
) -> Result<String, CoreError> {
    let client = build_loopback_http_client(timeout)?;
    let url = format!(
        "{}/{}",
        desc.base_url.trim_end_matches('/'),
        route.trim_start_matches('/')
    );
    let req = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", desc.auth_token))
        .header("Content-Type", "application/json")
        .body(json_body);
    let req = apply_gateway_hitl_headers(req, headers)?;
    let resp = req
        .send()
        .await
        .map_err(|e| CoreError::Tunnel(format!("gateway POST {route} failed: {e}")))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| CoreError::Tunnel(format!("read gateway response: {e}")))?;
    if !status.is_success() {
        return Err(CoreError::Tunnel(format!(
            "gateway POST {route} returned {status}: {text}"
        )));
    }
    Ok(text)
}

/// Send an authenticated POST request with raw JSON body to the local A2A Hub Gateway.
pub async fn gateway_post_raw(
    desc: &AgentHubDescriptor,
    route: &str,
    json_body: String,
    caller_agent: Option<&str>,
    timeout: Duration,
) -> Result<String, CoreError> {
    let headers = GatewayRequestHeaders {
        caller_agent: caller_agent.map(ToString::to_string),
        ..Default::default()
    };
    gateway_post_raw_with_headers(desc, route, json_body, &headers, timeout).await
}

/// Send an authenticated streaming A2A POST request (`text/event-stream`) with HITL v2 headers and
/// forward each `data:` payload.
pub async fn gateway_post_sse_with_headers(
    desc: &AgentHubDescriptor,
    route: &str,
    json_body: String,
    headers: &GatewayRequestHeaders,
    timeout: Duration,
    mut on_event: impl FnMut(&str),
) -> Result<String, CoreError> {
    let client = build_loopback_http_client(timeout)?;
    let url = format!(
        "{}/{}",
        desc.base_url.trim_end_matches('/'),
        route.trim_start_matches('/')
    );
    let req = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", desc.auth_token))
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream")
        .body(json_body);
    let req = apply_gateway_hitl_headers(req, headers)?;
    let mut resp = req
        .send()
        .await
        .map_err(|e| CoreError::Tunnel(format!("gateway SSE {route} failed: {e}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(CoreError::Tunnel(format!(
            "gateway SSE {route} returned {status}: {text}"
        )));
    }
    let mut last = String::new();
    let mut buf = String::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| CoreError::Tunnel(format!("read SSE chunk: {e}")))?
    {
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(idx) = buf.find('\n') {
            let line = buf[..idx].trim_end_matches('\r').to_string();
            buf.drain(..=idx);
            if let Some(data) = line.strip_prefix("data:") {
                let payload = data.trim();
                if !payload.is_empty() && payload != "[DONE]" {
                    last = payload.to_string();
                    on_event(payload);
                }
            }
        }
    }
    Ok(last)
}

/// Send an authenticated streaming A2A POST request (`text/event-stream`) and forward each `data:` payload.
pub async fn gateway_post_sse(
    desc: &AgentHubDescriptor,
    route: &str,
    json_body: String,
    caller_agent: Option<&str>,
    timeout: Duration,
    on_event: impl FnMut(&str),
) -> Result<String, CoreError> {
    let headers = GatewayRequestHeaders {
        caller_agent: caller_agent.map(ToString::to_string),
        ..Default::default()
    };
    gateway_post_sse_with_headers(desc, route, json_body, &headers, timeout, on_event).await
}

/// Stage a local file on the running A2A Hub Gateway and return `(artifact_id, uri, size_bytes, blake3_hex)`.
pub async fn gateway_stage_file(
    desc: &AgentHubDescriptor,
    file_path: &std::path::Path,
) -> Result<(String, String, u64, String), CoreError> {
    let bytes = tokio::fs::read(file_path).await?;
    let filename = file_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("artifact.bin");
    let mime = crate::agent_hub::artifacts::guess_mime_type(filename);
    let client = build_loopback_http_client(Duration::from_secs(60))?;
    let url = format!("{}/hub/v1/artifacts", desc.base_url.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", desc.auth_token))
        .header("Content-Type", mime)
        .header("X-Aether-Filename", filename)
        .body(bytes)
        .send()
        .await
        .map_err(|e| CoreError::Tunnel(format!("stage artifact upload failed: {e}")))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| CoreError::Tunnel(format!("read stage response: {e}")))?;
    if !status.is_success() {
        return Err(CoreError::Tunnel(format!(
            "stage artifact returned {status}: {text}"
        )));
    }
    let val: Value = serde_json::from_str(&text)
        .map_err(|e| CoreError::Tunnel(format!("parse stage response: {e}")))?;
    let id = val["artifact_id"].as_str().unwrap_or("").to_string();
    let uri = val["uri"].as_str().unwrap_or("").to_string();
    let size = val["size_bytes"].as_u64().unwrap_or(0);
    let hash = val["blake3_hex"].as_str().unwrap_or("").to_string();
    Ok((id, uri, size, hash))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_hop_count_header_is_rejected_instead_of_defaulting_to_zero() {
        let mut headers = HashMap::new();
        let ok_absent = parse_gateway_hitl_headers(&headers).expect("absent hop_count defaults 0");
        assert_eq!(ok_absent.hop_count, Some(0));

        headers.insert("x-aether-hop-count".to_string(), "3".to_string());
        let ok_valid = parse_gateway_hitl_headers(&headers).expect("valid hop_count");
        assert_eq!(ok_valid.hop_count, Some(3));

        for bad in ["abc", "-1", "256", "999"] {
            headers.insert("x-aether-hop-count".to_string(), bad.to_string());
            let err = parse_gateway_hitl_headers(&headers)
                .expect_err("invalid hop_count must be rejected");
            assert!(
                err.contains("x-aether-hop-count"),
                "unexpected error for '{bad}': {err}"
            );
        }
    }
}
