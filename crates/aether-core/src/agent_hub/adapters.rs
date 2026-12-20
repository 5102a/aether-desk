//! Cross-platform local AI Agent adapters (`codex`, `claude`, `agy`, `a2a-http`, `custom-cli`).
//!
//! Responsibilities:
//! - Auto-detect installed CLI agents across Windows, macOS, and Linux (including standard
//!   Homebrew / npm / `~/.local/bin` locations when desktop GUI inherits a minimal `PATH`).
//! - Spawn CLI agents with **zero popup windows** (`CREATE_NO_WINDOW` on Windows).
//! - Stream incremental assistant text updates into A2A task events and support clean cancellation
//!   & per-task timeout termination.
//! - Proxy upstream HTTP A2A JSON-RPC 2.0 / SSE servers transparently.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

use crate::app_config::{LocalAgentAdapter, LocalAgentConfig};
use crate::CoreError;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Probe result describing whether a registered local agent is ready to run on this machine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalAgentProbe {
    pub id: String,
    pub adapter: LocalAgentAdapter,
    pub available: bool,
    pub resolved_path: Option<String>,
    pub detail: String,
}

/// Output produced by one local agent execution turn.
#[derive(Debug, Clone)]
pub struct AdapterExecResult {
    pub final_text: String,
    pub exit_code: i32,
    pub stderr_summary: String,
}

/// Optional per-request model and reasoning-effort overrides extracted from A2A `message.metadata`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentExecOverrides {
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

/// Forwarded caller/trace context for `LocalAgentAdapter::A2aHttp` upstream requests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct A2aHttpProxyContext {
    pub caller_peer: String,
    pub caller_agent: String,
    pub caller_kind: String,
    pub trace_id: String,
    pub hop_count: u8,
    pub request_id: String,
    pub risk_tier: String,
    pub canonical_args_sha256: String,
    pub audit_anchor_hash: String,
}

impl AgentExecOverrides {
    /// Safely extract validated `model` and `reasoningEffort` overrides from A2A metadata.
    pub fn from_metadata(meta: Option<&Value>) -> Self {
        let Some(obj) = meta.and_then(Value::as_object) else {
            return Self::default();
        };
        let exec_cfg = obj.get("executionConfig").and_then(Value::as_object);

        let raw_model = obj.get("model").and_then(Value::as_str).or_else(|| {
            exec_cfg
                .and_then(|c| c.get("model"))
                .and_then(Value::as_str)
        });
        let model = raw_model.and_then(sanitize_model_id);

        let raw_effort = obj
            .get("reasoningEffort")
            .or_else(|| obj.get("reasoning_effort"))
            .or_else(|| obj.get("effort"))
            .and_then(Value::as_str)
            .or_else(|| {
                exec_cfg
                    .and_then(|c| {
                        c.get("reasoningEffort")
                            .or_else(|| c.get("reasoning_effort"))
                            .or_else(|| c.get("effort"))
                    })
                    .and_then(Value::as_str)
            });
        let reasoning_effort = raw_effort.and_then(sanitize_reasoning_effort);

        Self {
            model,
            reasoning_effort,
        }
    }
}

fn sanitize_model_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 || trimmed.starts_with('-') {
        return None;
    }
    if trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'/'))
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn sanitize_reasoning_effort(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" | "low" | "medium" | "high" | "xhigh" | "max" => {
            Some(raw.trim().to_ascii_lowercase())
        }
        _ => None,
    }
}

/// Probe a single registered local agent configuration.
pub fn probe_local_agent(cfg: &LocalAgentConfig) -> LocalAgentProbe {
    match cfg.adapter {
        LocalAgentAdapter::A2aHttp => {
            let trimmed = cfg.endpoint_url.trim();
            let ok = trimmed.starts_with("http://") || trimmed.starts_with("https://");
            LocalAgentProbe {
                id: cfg.id.clone(),
                adapter: cfg.adapter,
                available: ok,
                resolved_path: if ok { Some(trimmed.to_string()) } else { None },
                detail: if ok {
                    "HTTP A2A upstream configured".to_string()
                } else {
                    "missing valid http(s):// endpoint_url".to_string()
                },
            }
        }
        _ => match resolve_agent_binary(cfg.adapter, &cfg.executable) {
            Some(path) => LocalAgentProbe {
                id: cfg.id.clone(),
                adapter: cfg.adapter,
                available: true,
                resolved_path: Some(path.display().to_string()),
                detail: "CLI detected".to_string(),
            },
            None => LocalAgentProbe {
                id: cfg.id.clone(),
                adapter: cfg.adapter,
                available: false,
                resolved_path: None,
                detail: format!(
                    "{} executable not found on PATH",
                    default_binary_name(cfg.adapter)
                ),
            },
        },
    }
}

/// Probe all registered local agents.
pub fn probe_local_agents(agents: &[LocalAgentConfig]) -> Vec<LocalAgentProbe> {
    agents.iter().map(probe_local_agent).collect()
}

pub fn default_binary_name(adapter: LocalAgentAdapter) -> &'static str {
    match adapter {
        LocalAgentAdapter::CodexCli => "codex",
        LocalAgentAdapter::ClaudeCli => "claude",
        LocalAgentAdapter::AgyCli => "agy",
        LocalAgentAdapter::A2aHttp => "http",
        LocalAgentAdapter::CustomCli => "custom",
    }
}

/// Resolve an agent CLI binary across PATH and common user/package-manager bin directories.
pub fn resolve_agent_binary(adapter: LocalAgentAdapter, explicit: &str) -> Option<PathBuf> {
    let explicit_trimmed = explicit.trim();
    if !explicit_trimmed.is_empty() {
        let p = expand_tilde(explicit_trimmed);
        if p.is_file() {
            return Some(p);
        }
        if let Some(found) = find_in_search_dirs(explicit_trimmed) {
            return Some(found);
        }
        return None;
    }
    let name = match adapter {
        LocalAgentAdapter::CodexCli => "codex",
        LocalAgentAdapter::ClaudeCli => "claude",
        LocalAgentAdapter::AgyCli => "agy",
        LocalAgentAdapter::A2aHttp | LocalAgentAdapter::CustomCli => return None,
    };
    find_in_search_dirs(name)
}

fn find_in_search_dirs(cmd_name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(&appdata).join("npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(&local).join("Programs"));
            dirs.push(
                PathBuf::from(&local)
                    .join("Microsoft")
                    .join("WinGet")
                    .join("Links"),
            );
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let p = PathBuf::from(profile);
            dirs.push(p.join(".local").join("bin"));
            dirs.push(p.join(".cargo").join("bin"));
            dirs.push(p.join("scoop").join("shims"));
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let h = PathBuf::from(home);
            dirs.push(h.join(".local").join("bin"));
            dirs.push(h.join(".npm-global").join("bin"));
            dirs.push(h.join(".cargo").join("bin"));
            dirs.push(h.join(".volta").join("bin"));
            dirs.push(h.join(".bun").join("bin"));
        }
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/usr/bin"));
    }

    #[cfg(target_os = "windows")]
    let candidate_names: Vec<String> = {
        let lower = cmd_name.to_ascii_lowercase();
        if lower.ends_with(".exe")
            || lower.ends_with(".cmd")
            || lower.ends_with(".bat")
            || lower.ends_with(".ps1")
        {
            vec![cmd_name.to_string()]
        } else {
            vec![
                format!("{cmd_name}.exe"),
                format!("{cmd_name}.cmd"),
                format!("{cmd_name}.bat"),
                format!("{cmd_name}.ps1"),
                cmd_name.to_string(),
            ]
        }
    };

    #[cfg(not(target_os = "windows"))]
    let candidate_names: Vec<String> = vec![cmd_name.to_string()];

    for dir in dirs {
        for cand in &candidate_names {
            let full = dir.join(cand);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);
        if let Some(h) = home {
            let rest = trimmed
                .strip_prefix("~/")
                .or_else(|| trimmed.strip_prefix("~\\"))
                .unwrap_or("");
            return if rest.is_empty() { h } else { h.join(rest) };
        }
    }
    PathBuf::from(trimmed)
}

/// Build a zero-popup `tokio::process::Command` handling Windows `.cmd`/`.bat`/`.ps1` wrappers.
fn build_spawn_command(
    binary: &Path,
    args: &[String],
    cwd: Option<&Path>,
) -> tokio::process::Command {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let ext = binary
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut c = match ext.as_str() {
            "cmd" | "bat" => {
                let mut cmd_wrap = tokio::process::Command::new("cmd.exe");
                cmd_wrap.arg("/D").arg("/C").arg(binary);
                cmd_wrap.args(args);
                cmd_wrap
            }
            "ps1" => {
                let mut ps = tokio::process::Command::new("powershell.exe");
                ps.args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ]);
                ps.arg(binary);
                ps.args(args);
                ps
            }
            _ => {
                let mut direct = tokio::process::Command::new(binary);
                direct.args(args);
                direct
            }
        };
        c.creation_flags(CREATE_NO_WINDOW);
        c
    };

    #[cfg(not(target_os = "windows"))]
    let mut cmd = {
        let mut direct = tokio::process::Command::new(binary);
        direct.args(args);
        direct
    };

    if let Some(dir) = cwd {
        if dir.is_dir() {
            cmd.current_dir(dir);
        }
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

/// Execute a local CLI agent (`CodexCli`, `ClaudeCli`, `AgyCli`, or `CustomCli`) non-interactively,
/// streaming incremental assistant chunks through `chunk_tx` and honoring `cancel_rx` & `timeout`.
pub async fn execute_cli_agent(
    cfg: &LocalAgentConfig,
    prompt: &str,
    overrides: &AgentExecOverrides,
    timeout: Duration,
    cancel_rx: watch::Receiver<bool>,
    chunk_tx: mpsc::UnboundedSender<String>,
) -> Result<AdapterExecResult, CoreError> {
    execute_cli_agent_approved(cfg, prompt, overrides, timeout, cancel_rx, chunk_tx, false).await
}

/// Execute a local CLI agent with an explicit HITL approval decision.
/// Dangerous CLI auto-approval flags are injected only when `approval_granted` is true, and
/// `extra_args` are always screened for forbidden bypass flags before spawning any child process.
pub async fn execute_cli_agent_approved(
    cfg: &LocalAgentConfig,
    prompt: &str,
    overrides: &AgentExecOverrides,
    timeout: Duration,
    mut cancel_rx: watch::Receiver<bool>,
    chunk_tx: mpsc::UnboundedSender<String>,
    approval_granted: bool,
) -> Result<AdapterExecResult, CoreError> {
    if let Some(flag) = crate::agent_hub::approval::detect_forbidden_bypass_flag(&cfg.extra_args) {
        return Err(CoreError::PermissionDenied(format!(
            "forbidden CLI approval bypass flag rejected: {flag}"
        )));
    }
    let binary = resolve_agent_binary(cfg.adapter, &cfg.executable).ok_or_else(|| {
        CoreError::Tunnel(format!(
            "local agent '{}' ({}) executable not found",
            cfg.id,
            cfg.adapter.as_str()
        ))
    })?;

    let cwd_path = if cfg.default_cwd.trim().is_empty() {
        None
    } else {
        Some(expand_tilde(&cfg.default_cwd))
    };

    let (args, pipe_prompt_stdin) = build_adapter_args_with_approval(
        cfg,
        prompt,
        cwd_path.as_deref(),
        overrides,
        approval_granted,
    );
    let mut cmd = build_spawn_command(&binary, &args, cwd_path.as_deref());
    let mut child = cmd.spawn().map_err(|e| {
        CoreError::Tunnel(format!(
            "failed spawning agent '{}' ({}): {e}",
            cfg.id,
            binary.display()
        ))
    })?;

    if let Some(mut stdin) = child.stdin.take() {
        if pipe_prompt_stdin {
            let _ = stdin.write_all(prompt.as_bytes()).await;
            let _ = stdin.write_all(b"\n").await;
        }
        let _ = stdin.shutdown().await;
    }

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CoreError::Tunnel("agent child stdout unavailable".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| CoreError::Tunnel("agent child stderr unavailable".into()))?;

    let stderr_task = tokio::spawn(async move {
        const MAX_STDERR_LINES: usize = 256;
        let mut reader = BufReader::new(stderr).lines();
        let mut lines = std::collections::VecDeque::with_capacity(64);
        while let Ok(Some(line)) = reader.next_line().await {
            if lines.len() >= MAX_STDERR_LINES {
                lines.pop_front();
            }
            lines.push_back(line);
        }
        lines.into_iter().collect::<Vec<String>>()
    });

    let adapter = cfg.adapter;
    let mut stdout_lines = BufReader::new(stdout).lines();
    let mut accumulated = String::new();
    let mut final_override: Option<String> = None;
    let mut json_errors: Vec<String> = Vec::new();

    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);

    let mut canceled = false;
    let mut timed_out = false;

    loop {
        tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    canceled = true;
                    let _ = child.kill().await;
                    break;
                }
            }
            _ = &mut deadline => {
                timed_out = true;
                let _ = child.kill().await;
                break;
            }
            next = stdout_lines.next_line() => {
                match next {
                    Ok(Some(line)) => {
                        let parsed = parse_cli_output_line(adapter, &line);
                        if let Some(delta) = parsed.delta {
                            if !delta.is_empty() {
                                accumulated.push_str(&delta);
                                let _ = chunk_tx.send(delta);
                            }
                        }
                        if let Some(final_msg) = parsed.final_text {
                            if !final_msg.is_empty() {
                                final_override = Some(final_msg);
                            }
                        }
                        if let Some(err_msg) = parsed.error_text {
                            let trimmed = err_msg.trim();
                            if !trimmed.is_empty() && !json_errors.iter().any(|e| e == trimmed) {
                                json_errors.push(trimmed.to_string());
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
        }
    }

    let status = child.wait().await.ok();
    let stderr_lines = stderr_task.await.unwrap_or_default();

    if canceled {
        return Err(CoreError::Tunnel("task canceled".into()));
    }
    if timed_out {
        return Err(CoreError::Tunnel(format!(
            "agent '{}' timed out after {}s",
            cfg.id,
            timeout.as_secs()
        )));
    }

    let exit_code = status.and_then(|s| s.code()).unwrap_or(-1);
    let final_text = match final_override {
        Some(f) if !f.trim().is_empty() => f,
        _ => accumulated,
    };
    let final_trimmed = final_text.trim().to_string();
    let stderr_summary = if exit_code != 0 {
        summarize_cli_failure(&stderr_lines, &json_errors, &final_trimmed)
    } else {
        stderr_lines.join("\n")
    };

    Ok(AdapterExecResult {
        final_text: final_trimmed,
        exit_code,
        stderr_summary,
    })
}

/// Forward a raw A2A JSON-RPC 2.0 request to an upstream HTTP A2A server (`LocalAgentAdapter::A2aHttp`).
pub async fn proxy_http_a2a(
    cfg: &LocalAgentConfig,
    rpc_body: &str,
    timeout: Duration,
    stream_tx: Option<mpsc::UnboundedSender<String>>,
) -> Result<String, CoreError> {
    proxy_http_a2a_with_context(
        cfg,
        rpc_body,
        timeout,
        stream_tx,
        &A2aHttpProxyContext::default(),
    )
    .await
}

/// Forward a raw A2A JSON-RPC 2.0 request to an upstream HTTP A2A server with caller/trace
/// propagation headers so upstream agents can enforce their own HITL and ownership checks.
pub async fn proxy_http_a2a_with_context(
    cfg: &LocalAgentConfig,
    rpc_body: &str,
    timeout: Duration,
    stream_tx: Option<mpsc::UnboundedSender<String>>,
    ctx: &A2aHttpProxyContext,
) -> Result<String, CoreError> {
    let url = cfg.endpoint_url.trim();
    if url.is_empty() {
        return Err(CoreError::Tunnel(format!(
            "a2a-http agent '{}' has empty endpoint_url",
            cfg.id
        )));
    }
    // reason: rustls 0.23 default_provider helper is needed because reqwest uses rustls-no-provider
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| CoreError::Tunnel(format!("build http client: {e}")))?;

    let mut req = client
        .post(url)
        .header("Content-Type", "application/json")
        .header(
            "Accept",
            if stream_tx.is_some() {
                "text/event-stream, application/json"
            } else {
                "application/json"
            },
        )
        .body(rpc_body.to_string());
    if !cfg.auth_token.trim().is_empty() {
        req = req.header("Authorization", format!("Bearer {}", cfg.auth_token.trim()));
    }
    if !ctx.caller_peer.trim().is_empty() {
        req = req.header("X-Aether-Caller-Peer", ctx.caller_peer.trim());
    }
    if !ctx.caller_agent.trim().is_empty() {
        req = req.header("X-Aether-Caller-Agent", ctx.caller_agent.trim());
    }
    if !ctx.caller_kind.trim().is_empty() {
        req = req.header("X-Aether-Caller-Kind", ctx.caller_kind.trim());
    }
    if !ctx.trace_id.trim().is_empty() {
        req = req.header("X-Aether-Trace-Id", ctx.trace_id.trim());
    }
    req = req.header("X-Aether-Hop-Count", ctx.hop_count.to_string());
    if !ctx.request_id.trim().is_empty() {
        req = req.header("X-Aether-Request-Id", ctx.request_id.trim());
    }
    if !ctx.risk_tier.trim().is_empty() {
        req = req.header("X-Aether-Risk-Tier", ctx.risk_tier.trim());
    }
    if !ctx.canonical_args_sha256.trim().is_empty() {
        req = req.header(
            "X-Aether-Canonical-Args-Sha256",
            ctx.canonical_args_sha256.trim(),
        );
    }
    if !ctx.audit_anchor_hash.trim().is_empty() {
        req = req.header("X-Aether-Audit-Anchor", ctx.audit_anchor_hash.trim());
    }

    let mut resp = req
        .send()
        .await
        .map_err(|e| CoreError::Tunnel(format!("upstream A2A HTTP request failed: {e}")))?;

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if content_type.contains("text/event-stream") {
        let mut last_event = String::new();
        let mut buf = String::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| CoreError::Tunnel(format!("read upstream SSE chunk: {e}")))?
        {
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(idx) = buf.find('\n') {
                let line = buf[..idx].trim_end_matches('\r').to_string();
                buf.drain(..=idx);
                if let Some(data) = line.strip_prefix("data:") {
                    let payload = data.trim();
                    if !payload.is_empty() && payload != "[DONE]" {
                        last_event = payload.to_string();
                        if let Some(tx) = &stream_tx {
                            let _ = tx.send(payload.to_string());
                        }
                    }
                }
            }
        }
        return Ok(last_event);
    }

    let body = resp
        .text()
        .await
        .map_err(|e| CoreError::Tunnel(format!("read upstream A2A response: {e}")))?;
    if let Some(tx) = &stream_tx {
        let _ = tx.send(body.clone());
    }
    Ok(body)
}

#[cfg(test)]
fn build_adapter_args(
    cfg: &LocalAgentConfig,
    prompt: &str,
    cwd: Option<&Path>,
    overrides: &AgentExecOverrides,
) -> (Vec<String>, bool) {
    build_adapter_args_with_approval(cfg, prompt, cwd, overrides, false)
}

fn build_adapter_args_with_approval(
    cfg: &LocalAgentConfig,
    prompt: &str,
    cwd: Option<&Path>,
    overrides: &AgentExecOverrides,
    approval_granted: bool,
) -> (Vec<String>, bool) {
    let effective_model = overrides
        .model
        .as_deref()
        .filter(|m| !m.trim().is_empty())
        .or_else(|| {
            let trimmed = cfg.model.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        });
    let effective_effort = overrides.reasoning_effort.as_deref();
    let mut args = Vec::new();
    match cfg.adapter {
        LocalAgentAdapter::CodexCli => {
            args.push("exec".to_string());
            args.push("--skip-git-repo-check".to_string());
            args.push("--json".to_string());
            if let Some(dir) = cwd {
                args.push("--cd".to_string());
                args.push(dir.display().to_string());
            }
            if let Some(model) = effective_model {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            if let Some(effort) = effective_effort {
                let codex_effort = match effort {
                    "none" => "low",
                    "max" => "xhigh",
                    other => other,
                };
                args.push("-c".to_string());
                args.push(format!("model_reasoning_effort={codex_effort}"));
            }
            args.extend(cfg.extra_args.iter().cloned());
            // `-` reads prompt cleanly from stdin (avoids OS argv length/quoting pitfalls).
            args.push("-".to_string());
            (args, true)
        }
        LocalAgentAdapter::ClaudeCli => {
            args.push("--print".to_string());
            args.push("--output-format".to_string());
            args.push("stream-json".to_string());
            args.push("--verbose".to_string());
            if let Some(model) = effective_model {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            if let Some(effort) = effective_effort {
                let claude_effort = if effort == "none" { "low" } else { effort };
                args.push("--effort".to_string());
                args.push(claude_effort.to_string());
            }
            if approval_granted && !cfg.extra_args.iter().any(|a| a.contains("permission")) {
                args.push("--permission-mode".to_string());
                args.push("acceptEdits".to_string());
            }
            args.extend(cfg.extra_args.iter().cloned());
            (args, true)
        }
        LocalAgentAdapter::AgyCli => {
            // agy treats `-p`/`--print` as taking the next token as prompt text, so read prompt
            // cleanly from stdin instead (also avoids Windows argv length/quoting limits).
            args.push("--output-format".to_string());
            args.push("stream-json".to_string());
            if let Some(model) = effective_model {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            if let Some(effort) = effective_effort {
                args.push("--effort".to_string());
                args.push(effort.to_string());
            }
            if approval_granted {
                if !cfg.extra_args.iter().any(|a| a == "--mode") {
                    args.push("--mode".to_string());
                    args.push("auto".to_string());
                }
                if !cfg
                    .extra_args
                    .iter()
                    .any(|a| a == "--dangerously-skip-permissions")
                {
                    args.push("--dangerously-skip-permissions".to_string());
                }
            }
            args.extend(cfg.extra_args.iter().cloned());
            (args, true)
        }
        LocalAgentAdapter::CustomCli => {
            let mut substituted = false;
            for arg in &cfg.extra_args {
                if arg.contains("{prompt}") {
                    args.push(arg.replace("{prompt}", prompt));
                    substituted = true;
                } else {
                    args.push(arg.clone());
                }
            }
            (args, !substituted)
        }
        LocalAgentAdapter::A2aHttp => (args, false),
    }
}

struct ParsedLine {
    delta: Option<String>,
    final_text: Option<String>,
    error_text: Option<String>,
}

fn parse_cli_output_line(adapter: LocalAgentAdapter, raw_line: &str) -> ParsedLine {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return ParsedLine {
            delta: None,
            final_text: None,
            error_text: None,
        };
    }

    if matches!(adapter, LocalAgentAdapter::CustomCli) {
        return ParsedLine {
            delta: Some(format!("{raw_line}\n")),
            final_text: None,
            error_text: None,
        };
    }

    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        // Fallback: if a CLI prints plain text (e.g. non-JSON mode or warning), surface it.
        return ParsedLine {
            delta: Some(format!("{raw_line}\n")),
            final_text: None,
            error_text: None,
        };
    };

    let ev_type = val.get("type").and_then(Value::as_str).unwrap_or("");
    match adapter {
        LocalAgentAdapter::CodexCli => {
            // Codex `--json` emits events like:
            // {"type":"item.completed","item":{"type":"agent_message","text":"..."}}
            // {"type":"error","message":"..."}
            // {"type":"turn.failed","error":{"message":"..."}}
            if matches!(ev_type, "error" | "turn.failed" | "response.failed") {
                if let Some(err) = extract_error_from_value(&val) {
                    return ParsedLine {
                        delta: None,
                        final_text: None,
                        error_text: Some(err),
                    };
                }
            }
            if let Some(item) = val.get("item") {
                let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                if matches!(item_type, "agent_message" | "message" | "assistant_message") {
                    if let Some(t) = extract_text_from_value(item) {
                        return ParsedLine {
                            delta: Some(format!("{t}\n")),
                            final_text: Some(t),
                            error_text: None,
                        };
                    }
                }
            }
            if let Some(delta) = val.get("delta").and_then(Value::as_str) {
                return ParsedLine {
                    delta: Some(delta.to_string()),
                    final_text: None,
                    error_text: None,
                };
            }
            if matches!(ev_type, "agent_message" | "message" | "result") {
                if let Some(t) = extract_text_from_value(&val) {
                    return ParsedLine {
                        delta: Some(format!("{t}\n")),
                        final_text: Some(t),
                        error_text: None,
                    };
                }
            }
            ParsedLine {
                delta: None,
                final_text: None,
                error_text: None,
            }
        }
        LocalAgentAdapter::ClaudeCli | LocalAgentAdapter::AgyCli => {
            // Native Agy `stream-json` emits:
            // - {"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"..."}}
            // - {"event":"result","result":{"status":"SUCCESS","response":"..."}}
            if let Some(ev_name) = val.get("event").and_then(Value::as_str) {
                if ev_name == "error" {
                    if let Some(err) = extract_error_from_value(&val) {
                        return ParsedLine {
                            delta: None,
                            final_text: None,
                            error_text: Some(err),
                        };
                    }
                }
                if ev_name == "result" {
                    if let Some(resp) = val
                        .get("result")
                        .and_then(|r| r.get("response"))
                        .and_then(Value::as_str)
                    {
                        if !resp.is_empty() {
                            return ParsedLine {
                                delta: None,
                                final_text: Some(resp.to_string()),
                                error_text: None,
                            };
                        }
                    }
                }
                if ev_name == "step_update" {
                    if let Some(td) = val
                        .get("step_update")
                        .and_then(|s| s.get("text_delta"))
                        .and_then(Value::as_str)
                    {
                        if !td.is_empty() {
                            return ParsedLine {
                                delta: Some(td.to_string()),
                                final_text: None,
                                error_text: None,
                            };
                        }
                    }
                }
            }
            // Claude / Agy `stream-json` error records:
            // - {"type":"error","error":{"message":"..."}}
            // - {"type":"result","is_error":true,"result":"..."}
            if ev_type == "error" || val.get("is_error").and_then(Value::as_bool) == Some(true) {
                if let Some(err) = extract_error_from_value(&val) {
                    return ParsedLine {
                        delta: None,
                        final_text: None,
                        error_text: Some(err),
                    };
                }
            }
            // Claude / Agy `stream-json` emits:
            // - {"type":"result","result":"..."}
            // - {"type":"assistant","message":{"content":[{"type":"text","text":"..."}]}}
            // - {"type":"content_block_delta","delta":{"type":"text_delta","text":"..."}}
            // - {"type":"text","text":"..."}
            if ev_type == "result" {
                if let Some(r) = val.get("result").and_then(Value::as_str) {
                    return ParsedLine {
                        delta: None,
                        final_text: Some(r.to_string()),
                        error_text: None,
                    };
                }
                if let Some(t) = extract_text_from_value(&val) {
                    return ParsedLine {
                        delta: None,
                        final_text: Some(t),
                        error_text: None,
                    };
                }
            }
            if ev_type == "content_block_delta" || ev_type == "delta" {
                if let Some(t) = val
                    .get("delta")
                    .and_then(|d| d.get("text").or(Some(d)))
                    .and_then(Value::as_str)
                {
                    return ParsedLine {
                        delta: Some(t.to_string()),
                        final_text: None,
                        error_text: None,
                    };
                }
            }
            if matches!(ev_type, "assistant" | "message" | "text" | "output") {
                if let Some(t) = extract_text_from_value(&val) {
                    return ParsedLine {
                        delta: Some(format!("{t}\n")),
                        final_text: None,
                        error_text: None,
                    };
                }
            }
            ParsedLine {
                delta: None,
                final_text: None,
                error_text: None,
            }
        }
        _ => ParsedLine {
            delta: Some(format!("{raw_line}\n")),
            final_text: None,
            error_text: None,
        },
    }
}

fn extract_error_from_value(val: &Value) -> Option<String> {
    if let Some(err) = val.get("error") {
        if let Some(s) = err.as_str() {
            if !s.trim().is_empty() {
                return Some(s.trim().to_string());
            }
        }
        if let Some(m) = err.get("message").and_then(Value::as_str) {
            if !m.trim().is_empty() {
                return Some(m.trim().to_string());
            }
        }
    }
    if let Some(m) = val.get("message").and_then(Value::as_str) {
        if !m.trim().is_empty() {
            return Some(m.trim().to_string());
        }
    }
    if let Some(r) = val.get("result").and_then(Value::as_str) {
        if !r.trim().is_empty() {
            return Some(r.trim().to_string());
        }
    }
    None
}

fn is_high_signal_error_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    // Skip pure startup warnings (e.g. `WARN codex_mcp_startup: ...`) unless they also report fatal error.
    if lower.contains(" warn ") || lower.starts_with("warn:") || lower.starts_with("warning:") {
        return false;
    }
    lower.starts_with("error")
        || lower.contains("error:")
        || lower.contains("fatal")
        || lower.contains("panic")
        || lower.contains("not supported")
        || lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("authentication")
        || lower.contains("failed")
}

/// Build a concise root-cause failure summary prioritizing structured JSON errors and tail `ERROR:`
/// stderr lines over noisy startup `WARN` lines.
pub(crate) fn summarize_cli_failure(
    stderr_lines: &[String],
    json_errors: &[String],
    final_text: &str,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    for err in json_errors.iter().rev().take(3).rev() {
        let t = err.trim();
        if !t.is_empty() && !parts.iter().any(|p| p == t) {
            parts.push(t.to_string());
        }
    }

    let mut stderr_errors: Vec<String> = Vec::new();
    for line in stderr_lines.iter().rev() {
        let t = line.trim();
        if is_high_signal_error_line(t) && !stderr_errors.iter().any(|e| e == t) {
            stderr_errors.push(t.to_string());
            if stderr_errors.len() >= 3 {
                break;
            }
        }
    }
    stderr_errors.reverse();
    for err in stderr_errors {
        if !parts.iter().any(|p| p.contains(&err) || err.contains(p)) {
            parts.push(err);
        }
    }

    if !parts.is_empty() {
        return truncate_chars(&parts.join(" | "), 600);
    }

    let tail: Vec<&str> = stderr_lines
        .iter()
        .rev()
        .map(String::as_str)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if !tail.is_empty() {
        return truncate_chars(&tail.join("\n"), 600);
    }
    truncate_chars(final_text.trim(), 600)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn extract_text_from_value(val: &Value) -> Option<String> {
    if let Some(s) = val.get("text").and_then(Value::as_str) {
        if !s.is_empty() {
            return Some(s.to_string());
        }
    }
    if let Some(msg) = val.get("message") {
        if let Some(t) = extract_text_from_value(msg) {
            return Some(t);
        }
    }
    if let Some(content) = val.get("content") {
        if let Some(s) = content.as_str() {
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
        if let Some(arr) = content.as_array() {
            let mut out = String::new();
            for item in arr {
                if let Some(t) = item.get("text").and_then(Value::as_str) {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(t);
                }
            }
            if !out.is_empty() {
                return Some(out);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_claude_and_agy_json_lines() {
        let codex_line =
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"Codex done"}}"#;
        let parsed = parse_cli_output_line(LocalAgentAdapter::CodexCli, codex_line);
        assert_eq!(parsed.final_text.as_deref(), Some("Codex done"));

        let claude_assistant = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Claude step 1"}]}}"#;
        let p2 = parse_cli_output_line(LocalAgentAdapter::ClaudeCli, claude_assistant);
        assert_eq!(p2.delta.as_deref(), Some("Claude step 1\n"));

        let claude_result = r#"{"type":"result","result":"Final Claude answer"}"#;
        let p3 = parse_cli_output_line(LocalAgentAdapter::ClaudeCli, claude_result);
        assert_eq!(p3.final_text.as_deref(), Some("Final Claude answer"));

        let agy_delta =
            r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"Agy chunk"}}"#;
        let p4 = parse_cli_output_line(LocalAgentAdapter::AgyCli, agy_delta);
        assert_eq!(p4.delta.as_deref(), Some("Agy chunk"));

        let agy_native_delta = r#"{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"Hello "}}"#;
        let p5 = parse_cli_output_line(LocalAgentAdapter::AgyCli, agy_native_delta);
        assert_eq!(p5.delta.as_deref(), Some("Hello "));

        let agy_native_result =
            r#"{"event":"result","result":{"status":"SUCCESS","response":"Hello world"}}"#;
        let p6 = parse_cli_output_line(LocalAgentAdapter::AgyCli, agy_native_result);
        assert_eq!(p6.final_text.as_deref(), Some("Hello world"));
    }

    #[test]
    fn builds_expected_cli_args() {
        let none = AgentExecOverrides::default();
        let mut codex = LocalAgentConfig::preset_codex();
        codex.model = "o3".into();
        let (args, stdin) = build_adapter_args(&codex, "fix bug", None, &none);
        assert!(stdin);
        assert!(args.contains(&"exec".to_string()));
        assert!(args.contains(&"--json".to_string()));
        assert!(args.contains(&"o3".to_string()));

        let claude = LocalAgentConfig::preset_claude();
        let (cargs, cstdin) = build_adapter_args(&claude, "review pr", None, &none);
        assert!(cstdin);
        assert!(cargs.contains(&"--print".to_string()));
        assert!(cargs.contains(&"stream-json".to_string()));

        let agy = LocalAgentConfig::preset_agy();
        let (aargs, astdin) = build_adapter_args(&agy, "summarize", None, &none);
        assert!(astdin);
        assert!(!aargs.contains(&"--print".to_string()));
        assert!(aargs.contains(&"--output-format".to_string()));
        assert!(aargs.contains(&"stream-json".to_string()));
        assert!(!aargs.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(!aargs.contains(&"auto".to_string()));
        assert!(!cargs.contains(&"acceptEdits".to_string()));
    }

    #[test]
    fn approval_grant_gates_dangerous_cli_flags_and_auto_approve_cannot_bypass() {
        let none = AgentExecOverrides::default();
        let mut agy = LocalAgentConfig::preset_agy();
        agy.auto_approve = true;
        let (ungranted, _) = build_adapter_args_with_approval(&agy, "task", None, &none, false);
        assert!(!ungranted.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(!ungranted.contains(&"auto".to_string()));
        let (granted, _) = build_adapter_args_with_approval(&agy, "task", None, &none, true);
        assert!(granted.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(granted.contains(&"auto".to_string()));

        let mut claude = LocalAgentConfig::preset_claude();
        claude.auto_approve = true;
        let (ungranted, _) = build_adapter_args_with_approval(&claude, "task", None, &none, false);
        assert!(!ungranted.contains(&"acceptEdits".to_string()));
        let (granted, _) = build_adapter_args_with_approval(&claude, "task", None, &none, true);
        assert!(granted.contains(&"--permission-mode".to_string()));
        assert!(granted.contains(&"acceptEdits".to_string()));
    }

    #[tokio::test]
    async fn forbidden_bypass_flags_in_extra_args_are_rejected_before_spawn() {
        let bypass_args: &[&[&str]] = &[
            &["--dangerously-skip-permissions"],
            &["--mode", "auto"],
            &["--mode=bypassPermissions"],
            &["--permission-mode", "acceptEdits"],
            &["--permission-mode=bypassPermissions"],
        ];
        for args in bypass_args {
            let mut cfg = LocalAgentConfig::preset_agy();
            cfg.extra_args = args.iter().map(|s| s.to_string()).collect();
            let (tx, _rx) = mpsc::unbounded_channel();
            let (_cancel_tx, cancel_rx) = watch::channel(false);
            let res = execute_cli_agent_approved(
                &cfg,
                "hello",
                &AgentExecOverrides::default(),
                Duration::from_secs(1),
                cancel_rx,
                tx,
                true,
            )
            .await;
            assert!(
                matches!(res, Err(CoreError::PermissionDenied(_))),
                "bypass flags {args:?} must be rejected before spawning: {res:?}"
            );
        }
    }

    #[test]
    fn applies_validated_metadata_model_and_effort_overrides() {
        let meta = serde_json::json!({
            "model": "gpt-6.3-astra",
            "reasoningEffort": "max"
        });
        let ov = AgentExecOverrides::from_metadata(Some(&meta));
        assert_eq!(ov.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(ov.reasoning_effort.as_deref(), Some("max"));

        let codex = LocalAgentConfig::preset_codex();
        let (codex_args, _) = build_adapter_args(&codex, "task", None, &ov);
        assert!(codex_args.contains(&"--model".to_string()));
        assert!(codex_args.contains(&"gpt-6.3-astra".to_string()));
        assert!(codex_args.contains(&"model_reasoning_effort=xhigh".to_string()));

        let claude_meta = serde_json::json!({
            "executionConfig": { "model": "claude-opus-5.5", "reasoningEffort": "high" }
        });
        let claude_ov = AgentExecOverrides::from_metadata(Some(&claude_meta));
        let claude = LocalAgentConfig::preset_claude();
        let (claude_args, _) = build_adapter_args(&claude, "task", None, &claude_ov);
        assert!(claude_args.contains(&"claude-opus-5.5".to_string()));
        assert!(claude_args.contains(&"--effort".to_string()));
        assert!(claude_args.contains(&"high".to_string()));

        let agy_meta = serde_json::json!({ "model": "gemini-4-neon", "reasoningEffort": "xhigh" });
        let agy_ov = AgentExecOverrides::from_metadata(Some(&agy_meta));
        let agy = LocalAgentConfig::preset_agy();
        let (agy_args, _) = build_adapter_args(&agy, "task", None, &agy_ov);
        assert!(agy_args.contains(&"gemini-4-neon".to_string()));
        assert!(agy_args.contains(&"--effort".to_string()));
        assert!(agy_args.contains(&"xhigh".to_string()));

        // Reject flag injection and invalid effort values
        let bad_meta = serde_json::json!({
            "model": "--evil-flag;rm -rf /",
            "reasoningEffort": "ultra-hack"
        });
        let bad_ov = AgentExecOverrides::from_metadata(Some(&bad_meta));
        assert_eq!(bad_ov.model, None);
        assert_eq!(bad_ov.reasoning_effort, None);
    }

    #[test]
    fn parses_structured_cli_errors_and_summarizes_stderr_tail() {
        let codex_err =
            r#"{"type":"error","message":"The 'gpt-6.3-astra' model is not supported"}"#;
        let p1 = parse_cli_output_line(LocalAgentAdapter::CodexCli, codex_err);
        assert_eq!(
            p1.error_text.as_deref(),
            Some("The 'gpt-6.3-astra' model is not supported")
        );

        let codex_turn_failed = r#"{"type":"turn.failed","error":{"message":"Quota exceeded"}}"#;
        let p2 = parse_cli_output_line(LocalAgentAdapter::CodexCli, codex_turn_failed);
        assert_eq!(p2.error_text.as_deref(), Some("Quota exceeded"));

        let claude_err = r#"{"type":"result","is_error":true,"result":"API key invalid"}"#;
        let p3 = parse_cli_output_line(LocalAgentAdapter::ClaudeCli, claude_err);
        assert_eq!(p3.error_text.as_deref(), Some("API key invalid"));

        let stderr_lines = vec![
            "2026-12-13T14:44:49Z WARN codex_mcp_startup: startup still pending".to_string(),
            "hook: SessionStart".to_string(),
            "ERROR: The 'gpt-6.3-astra' model is not supported with this account.".to_string(),
        ];
        let summary = summarize_cli_failure(&stderr_lines, &[], "");
        assert!(summary.contains("not supported"));
        assert!(!summary.contains("codex_mcp_startup"));

        let json_summary = summarize_cli_failure(
            &[stderr_lines[0].clone()],
            &["The 'gpt-6.3-astra' model is not supported".to_string()],
            "",
        );
        assert_eq!(json_summary, "The 'gpt-6.3-astra' model is not supported");
    }
}
