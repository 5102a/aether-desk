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
    timeout: Duration,
    mut cancel_rx: watch::Receiver<bool>,
    chunk_tx: mpsc::UnboundedSender<String>,
) -> Result<AdapterExecResult, CoreError> {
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

    let (args, pipe_prompt_stdin) = build_adapter_args(cfg, prompt, cwd_path.as_deref());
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
        let mut reader = BufReader::new(stderr).lines();
        let mut buf = String::new();
        while let Ok(Some(line)) = reader.next_line().await {
            if buf.len() < 16 * 1024 {
                if !buf.is_empty() {
                    buf.push('\n');
                }
                buf.push_str(&line);
            }
        }
        buf
    });

    let adapter = cfg.adapter;
    let mut stdout_lines = BufReader::new(stdout).lines();
    let mut accumulated = String::new();
    let mut final_override: Option<String> = None;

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
                    }
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
        }
    }

    let status = child.wait().await.ok();
    let stderr_summary = stderr_task.await.unwrap_or_default();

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

    Ok(AdapterExecResult {
        final_text: final_text.trim().to_string(),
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
    let url = cfg.endpoint_url.trim();
    if url.is_empty() {
        return Err(CoreError::Tunnel(format!(
            "a2a-http agent '{}' has empty endpoint_url",
            cfg.id
        )));
    }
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

fn build_adapter_args(
    cfg: &LocalAgentConfig,
    prompt: &str,
    cwd: Option<&Path>,
) -> (Vec<String>, bool) {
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
            if !cfg.model.trim().is_empty() {
                args.push("--model".to_string());
                args.push(cfg.model.trim().to_string());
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
            if !cfg.model.trim().is_empty() {
                args.push("--model".to_string());
                args.push(cfg.model.trim().to_string());
            }
            if cfg.auto_approve && !cfg.extra_args.iter().any(|a| a.contains("permission")) {
                args.push("--permission-mode".to_string());
                args.push("acceptEdits".to_string());
            }
            args.extend(cfg.extra_args.iter().cloned());
            (args, true)
        }
        LocalAgentAdapter::AgyCli => {
            args.push("--print".to_string());
            args.push("--output-format".to_string());
            args.push("stream-json".to_string());
            if !cfg.model.trim().is_empty() {
                args.push("--model".to_string());
                args.push(cfg.model.trim().to_string());
            }
            if cfg.auto_approve && !cfg.extra_args.iter().any(|a| a == "--mode") {
                args.push("--mode".to_string());
                args.push("auto".to_string());
            }
            args.extend(cfg.extra_args.iter().cloned());
            // Pass prompt directly as argument (works uniformly on agy.exe / Unix agy).
            args.push(prompt.to_string());
            (args, false)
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
}

fn parse_cli_output_line(adapter: LocalAgentAdapter, raw_line: &str) -> ParsedLine {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return ParsedLine {
            delta: None,
            final_text: None,
        };
    }

    if matches!(adapter, LocalAgentAdapter::CustomCli) {
        return ParsedLine {
            delta: Some(format!("{raw_line}\n")),
            final_text: None,
        };
    }

    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        // Fallback: if a CLI prints plain text (e.g. non-JSON mode or warning), surface it.
        return ParsedLine {
            delta: Some(format!("{raw_line}\n")),
            final_text: None,
        };
    };

    let ev_type = val.get("type").and_then(Value::as_str).unwrap_or("");
    match adapter {
        LocalAgentAdapter::CodexCli => {
            // Codex `--json` emits events like:
            // {"type":"item.completed","item":{"type":"agent_message","text":"..."}}
            // or delta events {"type":"item.delta","delta":"..."} / {"type":"agent_message","text":"..."}
            if let Some(item) = val.get("item") {
                let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                if matches!(item_type, "agent_message" | "message" | "assistant_message") {
                    if let Some(t) = extract_text_from_value(item) {
                        return ParsedLine {
                            delta: Some(format!("{t}\n")),
                            final_text: Some(t),
                        };
                    }
                }
            }
            if let Some(delta) = val.get("delta").and_then(Value::as_str) {
                return ParsedLine {
                    delta: Some(delta.to_string()),
                    final_text: None,
                };
            }
            if matches!(ev_type, "agent_message" | "message" | "result") {
                if let Some(t) = extract_text_from_value(&val) {
                    return ParsedLine {
                        delta: Some(format!("{t}\n")),
                        final_text: Some(t),
                    };
                }
            }
            ParsedLine {
                delta: None,
                final_text: None,
            }
        }
        LocalAgentAdapter::ClaudeCli | LocalAgentAdapter::AgyCli => {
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
                    };
                }
                if let Some(t) = extract_text_from_value(&val) {
                    return ParsedLine {
                        delta: None,
                        final_text: Some(t),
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
                    };
                }
            }
            if matches!(ev_type, "assistant" | "message" | "text" | "output") {
                if let Some(t) = extract_text_from_value(&val) {
                    return ParsedLine {
                        delta: Some(format!("{t}\n")),
                        final_text: None,
                    };
                }
            }
            ParsedLine {
                delta: None,
                final_text: None,
            }
        }
        _ => ParsedLine {
            delta: Some(format!("{raw_line}\n")),
            final_text: None,
        },
    }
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
    }

    #[test]
    fn builds_expected_cli_args() {
        let mut codex = LocalAgentConfig::preset_codex();
        codex.model = "o3".into();
        let (args, stdin) = build_adapter_args(&codex, "fix bug", None);
        assert!(stdin);
        assert!(args.contains(&"exec".to_string()));
        assert!(args.contains(&"--json".to_string()));
        assert!(args.contains(&"o3".to_string()));

        let claude = LocalAgentConfig::preset_claude();
        let (cargs, cstdin) = build_adapter_args(&claude, "review pr", None);
        assert!(cstdin);
        assert!(cargs.contains(&"--print".to_string()));
        assert!(cargs.contains(&"stream-json".to_string()));

        let agy = LocalAgentConfig::preset_agy();
        let (aargs, astdin) = build_adapter_args(&agy, "summarize", None);
        assert!(!astdin);
        assert!(aargs.contains(&"--print".to_string()));
        assert_eq!(aargs.last().map(String::as_str), Some("summarize"));
    }
}
