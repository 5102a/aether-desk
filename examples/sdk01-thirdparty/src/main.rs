//! AetherDesk SDK-01 third-party sample program.
//!
//! This binary is a minimal third-party consumer of `aether-mobile-ffi`. It imports only the
//! exported SDK surface (never `aether-core`) and exercises five capabilities against a
//! loopback peer:
//!
//! 1. Discovery: parse an `aether://connect?...` pair invite and live-probe the peer.
//! 2. Pairing / connect: open the E2EE QUIC tunnel and read the peer's `info()`.
//! 3. Status query: live tunnel metrics plus the remote Agent Hub catalog.
//! 4. File round-trip: push, list the remote directory, pull, and verify SHA-256.
//! 5. Agent A2A call: T2 `message/send` -> HITL v2 approval challenge -> Host-local physical
//!    confirmation (the remote peer never receives the signed ticket) -> identical ticket-less
//!    retry that consumes the Host-held ticket once -> result and audit anchor.
//!
//! stdout is always a single structured JSON document; any failure exits non-zero.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use aether_mobile_ffi::{
    parse_pair_uri, protocol_version, sdk_version, AetherMobileCore, MobilePairInvite,
    MobileTunnelSession,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

const SAMPLE_NAME: &str = "aether-sdk01-thirdparty";
const DEVICE_NAME: &str = "SDK01 Third-Party Sample";
const CALLER_AGENT: &str = "sdk01-thirdparty-sample";
const RPC_REQUEST_ID: &str = "sdk01-req-1";
const RPC_TRACE_ID: &str = "sdk01-trace-1";
const DEFAULT_TEXT: &str = "hello from the sdk01 third-party sample";
const DEFAULT_APPROVAL_TIMEOUT_MS: u64 = 15_000;
const APPROVAL_POLL_INTERVAL: Duration = Duration::from_millis(50);

const USAGE: &str = "\
Usage: aether-sdk01-thirdparty --invite <aether://connect?...> --work-dir <dir> --remote-file <path> [options]

Options:
  --invite <uri>                 Pair/share URI advertised by the peer (required)
  --work-dir <dir>               Local working directory for identity and files (required)
  --remote-file <path>           Remote path used for the file round-trip (required)
  --agent-id <id>                Remote Agent Hub agent to invoke (default: first available)
  --text <text>                  Text sent to the A2A agent and embedded in the sample file
  --approval-timeout-ms <ms>     Max wait for the peer's physical approval (default: 15000)
  -h, --help                     Print this help
";

struct SampleArgs {
    invite: String,
    work_dir: PathBuf,
    remote_file: String,
    agent_id: Option<String>,
    text: String,
    approval_timeout: Duration,
}

enum ArgsOutcome {
    Run(SampleArgs),
    Help,
}

struct StepError {
    step: &'static str,
    message: String,
}

impl StepError {
    fn new(step: &'static str, message: impl Into<String>) -> Self {
        Self {
            step,
            message: message.into(),
        }
    }
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(ArgsOutcome::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(ArgsOutcome::Run(args)) => args,
        Err(message) => {
            let output = json!({
                "ok": false,
                "sample": SAMPLE_NAME,
                "failed_step": "args",
                "error": message,
                "steps": {},
            });
            print_json(&output);
            return ExitCode::from(2);
        }
    };

    let mut steps = Map::new();
    let result = run_sample(&args, &mut steps);
    let (output, code) = match result {
        Ok(meta) => {
            let mut root = meta;
            root["ok"] = Value::Bool(true);
            root["sample"] = Value::String(SAMPLE_NAME.to_string());
            root["steps"] = Value::Object(steps);
            (root, ExitCode::SUCCESS)
        }
        Err(err) => {
            let output = json!({
                "ok": false,
                "sample": SAMPLE_NAME,
                "failed_step": err.step,
                "error": err.message,
                "steps": Value::Object(steps),
            });
            (output, ExitCode::from(1))
        }
    };
    print_json(&output);
    code
}

fn parse_args<I: IntoIterator<Item = String>>(iter: I) -> Result<ArgsOutcome, String> {
    let mut invite: Option<String> = None;
    let mut work_dir: Option<PathBuf> = None;
    let mut remote_file: Option<String> = None;
    let mut agent_id: Option<String> = None;
    let mut text: Option<String> = None;
    let mut approval_timeout_ms: Option<u64> = None;

    let mut it = iter.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(ArgsOutcome::Help),
            "--invite" => invite = Some(next_value(&mut it, "--invite")?),
            "--work-dir" => work_dir = Some(PathBuf::from(next_value(&mut it, "--work-dir")?)),
            "--remote-file" => remote_file = Some(next_value(&mut it, "--remote-file")?),
            "--agent-id" => agent_id = Some(next_value(&mut it, "--agent-id")?),
            "--text" => text = Some(next_value(&mut it, "--text")?),
            "--approval-timeout-ms" => {
                let raw = next_value(&mut it, "--approval-timeout-ms")?;
                let ms: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --approval-timeout-ms value: {raw}"))?;
                if ms == 0 {
                    return Err("--approval-timeout-ms must be greater than zero".to_string());
                }
                approval_timeout_ms = Some(ms);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let invite = invite.ok_or_else(|| "missing required --invite".to_string())?;
    if invite.trim().is_empty() {
        return Err("--invite must not be empty".to_string());
    }
    let work_dir = work_dir.ok_or_else(|| "missing required --work-dir".to_string())?;
    if work_dir.as_os_str().is_empty() {
        return Err("--work-dir must not be empty".to_string());
    }
    let remote_file = remote_file.ok_or_else(|| "missing required --remote-file".to_string())?;
    if remote_file.trim().is_empty() {
        return Err("--remote-file must not be empty".to_string());
    }
    let text = text.unwrap_or_else(|| DEFAULT_TEXT.to_string());
    if text.is_empty() {
        return Err("--text must not be empty".to_string());
    }
    let approval_timeout =
        Duration::from_millis(approval_timeout_ms.unwrap_or(DEFAULT_APPROVAL_TIMEOUT_MS));

    Ok(ArgsOutcome::Run(SampleArgs {
        invite,
        work_dir,
        remote_file,
        agent_id,
        text,
        approval_timeout,
    }))
}

fn next_value<I: Iterator<Item = String>>(it: &mut I, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("missing value for {flag}"))
}

fn run_sample(args: &SampleArgs, steps: &mut Map<String, Value>) -> Result<Value, StepError> {
    // Step 1: discovery from the invite URI + live probe over the E2EE tunnel.
    let invite = parse_pair_uri(args.invite.clone())
        .ok_or_else(|| StepError::new("discovery", "pair invite URI could not be parsed"))?;
    if invite.endpoint_id.trim().is_empty() || invite.direct_addr.trim().is_empty() {
        return Err(StepError::new(
            "discovery",
            "pair invite URI is missing endpoint_id or direct_addr",
        ));
    }
    if !invite.relay_url.is_empty() {
        return Err(StepError::new(
            "discovery",
            "loopback sample requires an invite without relay_url",
        ));
    }

    let client_data_dir = args.work_dir.join("client-data");
    std::fs::create_dir_all(&client_data_dir)
        .map_err(|e| StepError::new("discovery", format!("create client data dir failed: {e}")))?;
    let core = AetherMobileCore::new_loopback(
        client_data_dir.to_string_lossy().into_owned(),
        DEVICE_NAME.to_string(),
    )
    .map_err(|e| StepError::new("discovery", format!("init loopback SDK core failed: {e}")))?;
    let client_endpoint_id = core.local_endpoint_id();

    let probe = core.probe_host(
        invite.endpoint_id.clone(),
        invite.direct_addr.clone(),
        invite.relay_url.clone(),
        invite.relay_token.clone(),
    );
    if !probe.online {
        return Err(StepError::new(
            "discovery",
            format!(
                "peer probe failed: {}",
                probe.error.unwrap_or_else(|| "online=false".to_string())
            ),
        ));
    }
    steps.insert(
        "discovery".to_string(),
        json!({
            "ok": true,
            "source": "pair_invite_uri",
            "transport_mode": "loopback",
            "endpoint_id": invite.endpoint_id,
            "device_name": invite.device_name,
            "direct_addr": invite.direct_addr,
            "relay_url": invite.relay_url,
            "auto_connect": invite.auto_connect,
            "probe": {
                "online": probe.online,
                "device_name": probe.device_name,
                "os": probe.os,
                "rtt_ms": probe.rtt_ms,
                "path_mode": probe.path_mode,
                "privacy_active": probe.privacy_active,
            },
        }),
    );

    // Step 2: pairing / E2EE tunnel connect.
    let tunnel = core
        .connect_tunnel(
            invite.endpoint_id.clone(),
            invite.direct_addr.clone(),
            invite.relay_url.clone(),
            invite.relay_token.clone(),
        )
        .map_err(|e| StepError::new("pairing_connect", format!("connect tunnel failed: {e}")))?;

    let outcome = run_connected_steps(&tunnel, &invite, args, steps);
    tunnel.disconnect();
    outcome?;

    Ok(json!({
        "sdk_version": sdk_version(),
        "protocol_version": protocol_version(),
        "client_endpoint_id": client_endpoint_id,
        "device_name": DEVICE_NAME,
    }))
}

fn run_connected_steps(
    tunnel: &MobileTunnelSession,
    invite: &MobilePairInvite,
    args: &SampleArgs,
    steps: &mut Map<String, Value>,
) -> Result<(), StepError> {
    let info = tunnel.info();
    steps.insert(
        "pairing_connect".to_string(),
        json!({
            "ok": true,
            "connected": true,
            "endpoint_id": invite.endpoint_id,
            "device_name": info.device_name,
            "os": info.os,
            "arch": info.arch,
            "path_mode": info.path_mode,
            "rtt_ms": info.rtt_ms,
            "home_dir_present": !info.home_dir.is_empty(),
            "allow_port_forward": info.allow_port_forward,
            "allow_remote_terminal": info.allow_remote_terminal,
            "allow_file_transfer": info.allow_file_transfer,
        }),
    );

    // Step 3: status query (live tunnel metrics + remote Agent Hub catalog).
    let live_info = tunnel.info();
    let catalog = tunnel
        .query_agent_catalog(None)
        .map_err(|e| StepError::new("status", format!("query remote agent catalog failed: {e}")))?;
    if !catalog.ok {
        return Err(StepError::new(
            "status",
            format!(
                "remote agent catalog returned ok=false: {}",
                catalog
                    .error
                    .clone()
                    .unwrap_or_else(|| "no detail".to_string())
            ),
        ));
    }
    let agents: Vec<Value> = catalog
        .agents
        .iter()
        .map(|agent| {
            json!({
                "id": agent.id,
                "name": agent.name,
                "adapter": agent.adapter,
                "skills": agent.skills,
                "streaming": agent.streaming,
                "auto_wake": agent.auto_wake,
                "available": agent.available,
                "model": agent.model,
            })
        })
        .collect();
    steps.insert(
        "status".to_string(),
        json!({
            "ok": true,
            "path_mode": live_info.path_mode,
            "rtt_ms": live_info.rtt_ms,
            "hub_enabled": catalog.hub_enabled,
            "device_name": catalog.device_name,
            "endpoint_id": catalog.endpoint_id,
            "os": catalog.os,
            "arch": catalog.arch,
            "agents": agents,
        }),
    );

    // Step 4: file round-trip with SHA-256 verification.
    let outbox = args.work_dir.join("outbox");
    let inbox = args.work_dir.join("inbox");
    for dir in [&outbox, &inbox] {
        std::fs::create_dir_all(dir).map_err(|e| {
            StepError::new(
                "file_roundtrip",
                format!("create {} failed: {e}", dir.display()),
            )
        })?;
    }
    let file_bytes = format!(
        "AetherDesk SDK-01 third-party sample file round-trip\ntext={}\n",
        args.text
    );
    let local_out = outbox.join("sdk01-roundtrip.txt");
    std::fs::write(&local_out, file_bytes.as_bytes())
        .map_err(|e| StepError::new("file_roundtrip", format!("write outbox file failed: {e}")))?;
    let local_sha256 = sha256_hex(file_bytes.as_bytes());

    let pushed_digest = tunnel
        .push_file(
            local_out.to_string_lossy().into_owned(),
            args.remote_file.clone(),
            true,
            None,
        )
        .map_err(|e| StepError::new("file_roundtrip", format!("push_file failed: {e}")))?;

    let remote_parent = Path::new(&args.remote_file)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_string());
    let listing = tunnel
        .fs_list(remote_parent)
        .map_err(|e| StepError::new("file_roundtrip", format!("fs_list remote dir failed: {e}")))?;
    let remote_name = Path::new(&args.remote_file)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Some(remote_entry) = listing
        .entries
        .iter()
        .find(|entry| entry.name == remote_name && !entry.is_dir)
    else {
        return Err(StepError::new(
            "file_roundtrip",
            format!("pushed file '{remote_name}' not found in remote listing"),
        ));
    };
    let remote_listed_size = remote_entry.size_bytes;

    let local_pulled = inbox.join("sdk01-roundtrip.pulled.txt");
    let pulled_digest = tunnel
        .pull_file(
            args.remote_file.clone(),
            local_pulled.to_string_lossy().into_owned(),
            None,
        )
        .map_err(|e| StepError::new("file_roundtrip", format!("pull_file failed: {e}")))?;
    let pulled_bytes = std::fs::read(&local_pulled)
        .map_err(|e| StepError::new("file_roundtrip", format!("read pulled file failed: {e}")))?;
    let pulled_sha256 = sha256_hex(&pulled_bytes);

    if remote_listed_size != file_bytes.len() as u64 {
        return Err(StepError::new(
            "file_roundtrip",
            format!(
                "remote file size mismatch: expected {}, listed {remote_listed_size}",
                file_bytes.len()
            ),
        ));
    }
    if pulled_sha256 != local_sha256 {
        return Err(StepError::new(
            "file_roundtrip",
            format!("pulled file sha256 mismatch: expected {local_sha256}, got {pulled_sha256}"),
        ));
    }
    if pushed_digest != pulled_digest {
        return Err(StepError::new(
            "file_roundtrip",
            format!("SDK transfer digest mismatch: push={pushed_digest} pull={pulled_digest}"),
        ));
    }
    steps.insert(
        "file_roundtrip".to_string(),
        json!({
            "ok": true,
            "remote_path": args.remote_file,
            "bytes": file_bytes.len(),
            "local_sha256": local_sha256,
            "pulled_sha256": pulled_sha256,
            "sha256_match": true,
            "sdk_digest_push": pushed_digest,
            "sdk_digest_pull": pulled_digest,
            "sdk_digest_match": true,
            "remote_listed": true,
            "remote_listed_size_bytes": remote_listed_size,
        }),
    );

    // Step 5: Agent A2A call with HITL v2 approval challenge -> Host-held ticket -> result.
    let agent_id = resolve_agent_id(args.agent_id.as_deref(), &catalog.agents)?;
    let rpc_body = json!({
        "jsonrpc": "2.0",
        "id": "sdk01-msg-1",
        "method": "message/send",
        "params": {
            "message": {
                "role": "user",
                "parts": [{"kind": "text", "text": args.text}]
            }
        }
    })
    .to_string();

    let first = tunnel
        .call_agent_rpc_v2(
            agent_id.clone(),
            rpc_body.clone(),
            Some(CALLER_AGENT.to_string()),
            Some(RPC_TRACE_ID.to_string()),
            Some(RPC_REQUEST_ID.to_string()),
            1,
            None,
        )
        .map_err(|e| {
            StepError::new(
                "agent_a2a",
                format!("initial call_agent_rpc_v2 failed: {e}"),
            )
        })?;
    if first.ok {
        return Err(StepError::new(
            "agent_a2a",
            "expected a HITL approval challenge for T2 message/send, but the call succeeded without approval",
        ));
    }
    if first.error_code != Some(-32005) {
        return Err(StepError::new(
            "agent_a2a",
            format!(
                "expected approval-required error code -32005, got {:?} ({})",
                first.error_code,
                first.error.clone().unwrap_or_default()
            ),
        ));
    }
    let challenge = first.challenge.ok_or_else(|| {
        StepError::new(
            "agent_a2a",
            "approval-required response carried no challenge",
        )
    })?;

    let deadline = Instant::now() + args.approval_timeout;
    let approved = loop {
        let status = tunnel
            .query_approval_status(challenge.challenge_id.clone(), challenge.request_id.clone())
            .map_err(|e| {
                StepError::new("agent_a2a", format!("query_approval_status failed: {e}"))
            })?;
        match status.state.as_str() {
            "approved" => break status,
            "pending" => {
                if Instant::now() >= deadline {
                    return Err(StepError::new(
                        "agent_a2a",
                        format!(
                            "timed out after {} ms waiting for host approval of challenge {}",
                            args.approval_timeout.as_millis(),
                            challenge.challenge_id
                        ),
                    ));
                }
                std::thread::sleep(APPROVAL_POLL_INTERVAL);
            }
            other => {
                return Err(StepError::new(
                    "agent_a2a",
                    format!(
                        "approval challenge entered state '{other}': {}",
                        status.message.clone().unwrap_or_default()
                    ),
                ));
            }
        }
    };
    // OKR6: a remote peer never receives the signed ticket over 0x1D; the Host keeps it and
    // releases it only to its local user. Seeing a ticket here would mean the security boundary
    // was breached, so fail loudly rather than using it.
    if approved.ticket.is_some() {
        return Err(StepError::new(
            "agent_a2a",
            "approved status unexpectedly carried a signed ticket for a remote peer",
        ));
    }

    // Retry the exact original request without a ticket: the Host consumes its own held ticket,
    // bound to this peer, method, canonical args, tier, request id, and task id.
    let second = tunnel
        .call_agent_rpc_v2(
            agent_id.clone(),
            rpc_body,
            Some(CALLER_AGENT.to_string()),
            Some(RPC_TRACE_ID.to_string()),
            Some(RPC_REQUEST_ID.to_string()),
            1,
            None,
        )
        .map_err(|e| {
            StepError::new(
                "agent_a2a",
                format!("approved call_agent_rpc_v2 failed: {e}"),
            )
        })?;
    if !second.ok {
        return Err(StepError::new(
            "agent_a2a",
            format!(
                "approved call_agent_rpc_v2 returned ok=false: code={:?} error={}",
                second.error_code,
                second.error.clone().unwrap_or_default()
            ),
        ));
    }
    let rpc_response: Value = serde_json::from_str(&second.jsonrpc_body).map_err(|e| {
        StepError::new(
            "agent_a2a",
            format!("approved response jsonrpc_body is not valid JSON: {e}"),
        )
    })?;
    if let Some(error) = rpc_response.get("error") {
        return Err(StepError::new(
            "agent_a2a",
            format!("agent returned JSON-RPC error: {error}"),
        ));
    }
    let task_state = rpc_response
        .pointer("/result/status/state")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let result_text = rpc_response
        .pointer("/result/status/message/parts/0/text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if task_state != "completed" {
        return Err(StepError::new(
            "agent_a2a",
            format!("agent task state is '{task_state}', expected 'completed'"),
        ));
    }
    if result_text.is_empty() {
        return Err(StepError::new(
            "agent_a2a",
            "agent completed without returning a text part",
        ));
    }
    if second
        .audit_anchor_hash
        .as_deref()
        .is_none_or(str::is_empty)
    {
        return Err(StepError::new(
            "agent_a2a",
            "approved response is missing audit_anchor_hash",
        ));
    }

    steps.insert(
        "agent_a2a".to_string(),
        json!({
            "ok": true,
            "agent_id": agent_id,
            "request_id": RPC_REQUEST_ID,
            "trace_id": RPC_TRACE_ID,
            "challenge_required": true,
            "challenge_id": challenge.challenge_id,
            "risk_tier": challenge.risk_tier,
            "requires_physical_confirm": challenge.requires_physical_confirm,
            "challenge_state": challenge.state,
            "approval_state": approved.state,
            "remote_ticket_withheld": true,
            "retry_without_ticket": true,
            "response_ok": second.ok,
            "task_state": task_state,
            "result_text": result_text,
            "audit_anchor_hash": second.audit_anchor_hash,
        }),
    );
    Ok(())
}

fn resolve_agent_id(
    requested: Option<&str>,
    agents: &[aether_mobile_ffi::MobileAgentCard],
) -> Result<String, StepError> {
    if let Some(id) = requested {
        return agents
            .iter()
            .find(|agent| agent.id.eq_ignore_ascii_case(id))
            .map(|agent| agent.id.clone())
            .ok_or_else(|| {
                StepError::new(
                    "agent_a2a",
                    format!("requested agent '{id}' is not present in the remote catalog"),
                )
            });
    }
    agents
        .iter()
        .find(|agent| agent.available)
        .or_else(|| agents.first())
        .map(|agent| agent.id.clone())
        .ok_or_else(|| StepError::new("agent_a2a", "remote catalog exposes no agents"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn print_json(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(_) => println!("{{\"ok\":false,\"error\":\"serialize output failed\"}}"),
    }
}
