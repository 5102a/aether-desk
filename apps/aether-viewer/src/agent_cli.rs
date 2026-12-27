//! CLI (`aether-viewer agent ...`) and MCP stdio server (`aether-viewer mcp-hub`) for
//! AetherDesk's built-in P2P A2A Agent Hub.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aether_core::agent_hub::a2a::{build_message_rpc_request, A2aFileContent};
use aether_core::agent_hub::gateway::{
    gateway_get_json, gateway_post_raw, gateway_post_sse, gateway_stage_file,
    load_live_gateway_descriptor,
};
use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::{DeskAppConfig, LocalAgentAdapter, LocalAgentConfig};
use aether_core::daemon_ipc::{send_daemon_request, DaemonRequest, DaemonResponse};
use anyhow::{bail, Context};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub fn is_agent_subcommand(arg: &str) -> bool {
    matches!(arg, "agent" | "agents" | "mcp-hub")
}

pub async fn run_agent_subcommand(args: &[String]) -> anyhow::Result<i32> {
    let first = args.first().map(String::as_str).unwrap_or("");
    if first == "mcp-hub" {
        run_mcp_hub_stdio().await?;
        return Ok(0);
    }

    let sub = args.get(1).map(String::as_str).unwrap_or("help");
    let rest = if args.len() > 2 { &args[2..] } else { &[] };
    match sub {
        "status" => cmd_status(rest).await,
        "list" | "ls" => cmd_list(rest).await,
        "discover" | "refresh" => cmd_discover(rest).await,
        "register" | "add" => cmd_register(rest).await,
        "unregister" | "rm" | "remove" => cmd_unregister(rest).await,
        "peer-discovery" => cmd_peer_discovery(rest).await,
        "send" | "call" => cmd_send(rest).await,
        "tasks" => cmd_tasks(rest).await,
        "get" | "task" => cmd_get(rest).await,
        "authorize" | "authorise" => cmd_authorize(rest).await,
        "cancel" => cmd_cancel(rest).await,
        "-h" | "--help" | "help" => {
            print_agent_help();
            Ok(0)
        }
        other => bail!("unknown agent subcommand '{other}'. Run `aether-viewer agent --help`."),
    }
}

fn print_agent_help() {
    println!(
        "AetherDesk P2P A2A Agent Hub CLI:\n\
         \n\
         Commands:\n\
           aether-viewer agent status [--json]\n\
           aether-viewer agent list [--json]\n\
           aether-viewer agent discover [--json]\n\
           aether-viewer agent register <ID> --adapter <codex|claude|agy|a2a-http|custom>\n\
                                        [--name NAME] [--exe PATH] [--url URL] [--cwd DIR]\n\
                                        [--model MODEL] [--skill TAG]... [--private]\n\
           aether-viewer agent unregister <ID>\n\
           aether-viewer agent peer-discovery <PEER_ID_OR_LABEL> <on|off>\n\
           aether-viewer agent send <PEER:AGENT | AGENT> <PROMPT> [--file PATH]... [--stream]\n\
                                    [--task-id TASK_ID] [--json]\n\
           aether-viewer agent tasks [--json]\n\
           aether-viewer agent get <TASK_ID> [--peer PEER] [--agent AGENT] [--json]\n\
           aether-viewer agent authorize <TASK_ID> <VIEWER_PEER_ID> [--peer PEER] [--agent AGENT]\n\
                                    [--can-cancel] [--revoke] [--json]\n\
           aether-viewer agent cancel <TASK_ID> [--target PEER:AGENT | --peer PEER] [--agent AGENT] [--json]\n\
           aether-viewer mcp-hub                          # Start standard MCP stdio server for Codex/Claude/Agy"
    );
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

async fn load_or_build_fallback_hub() -> anyhow::Result<Arc<AgentHubService>> {
    let cfg_path = DeskAppConfig::config_file_path();
    let cfg = DeskAppConfig::load_or_default(&cfg_path);
    let key_path = DeskAppConfig::cli_key_file_path();
    let key = if key_path.is_file() {
        DeskAppConfig::load_or_create_device_key(&key_path)?
    } else {
        DeskAppConfig::load_or_create_device_key(&DeskAppConfig::key_file_path())?
    };
    let ep_id = key.public().to_string();
    Ok(AgentHubService::new(
        ep_id,
        &cfg,
        Some(key),
        DeskAppConfig::agent_artifacts_dir(),
        None,
    ))
}

async fn save_and_sync_config(cfg: &DeskAppConfig) -> anyhow::Result<()> {
    let cfg_path = DeskAppConfig::config_file_path();
    cfg.save_without_pairing_changes(&cfg_path)?;
    let ipc_path = DeskAppConfig::daemon_ipc_file_path();
    if let Ok(Some(DaemonResponse::Error(err))) = send_daemon_request(
        &ipc_path,
        DaemonRequest::UpdateConfig(Box::new(cfg.clone())),
    )
    .await
    {
        eprintln!("warning: config saved locally, but live daemon sync returned: {err}");
    }
    Ok(())
}

async fn cmd_status(args: &[String]) -> anyhow::Result<i32> {
    let as_json = has_flag(args, "--json");
    let desc_path = DeskAppConfig::agent_hub_descriptor_file_path();
    if let Some(desc) = load_live_gateway_descriptor(&desc_path).await {
        let val = gateway_get_json(&desc, "/hub/v1/status", Duration::from_secs(5)).await?;
        if as_json {
            println!("{}", serde_json::to_string_pretty(&val)?);
        } else {
            println!("AetherDesk A2A Agent Hub: ONLINE");
            println!("  Gateway URL : {}", desc.base_url);
            println!(
                "  Device      : {} ({})",
                desc.device_name, desc.endpoint_id
            );
            println!("  Descriptor  : {}", desc_path.display());
            if let Some(probes) = val.get("local_probes").and_then(Value::as_array) {
                println!("  Local Agents ({}):", probes.len());
                for p in probes {
                    println!(
                        "    - {:<12} [{}] {}",
                        p["id"].as_str().unwrap_or(""),
                        if p["available"].as_bool().unwrap_or(false) {
                            "ready"
                        } else {
                            "missing"
                        },
                        p["resolved_path"]
                            .as_str()
                            .unwrap_or_else(|| p["detail"].as_str().unwrap_or(""))
                    );
                }
            }
            if let Some(peers) = val.get("remote_peers").and_then(Value::as_array) {
                println!("  Saved Peers ({}):", peers.len());
                for p in peers {
                    let count = p["agents"].as_array().map(|a| a.len()).unwrap_or(0);
                    println!(
                        "    - {:<16} discovery={} online={} agents={}",
                        p["peer_label"].as_str().unwrap_or(""),
                        p["discovery_enabled"].as_bool().unwrap_or(false),
                        p["online"].as_bool().unwrap_or(false),
                        count
                    );
                }
            }
        }
        return Ok(0);
    }

    let hub = load_or_build_fallback_hub().await?;
    let snap = hub.snapshot();
    if as_json {
        println!("{}", serde_json::to_string_pretty(&snap)?);
    } else {
        println!("AetherDesk A2A Agent Hub: DAEMON OFFLINE (config preview)");
        println!(
            "  Device      : {} ({})",
            snap.device_name, snap.endpoint_id
        );
        for p in &snap.local_probes {
            println!(
                "    - {:<12} [{}] {}",
                p.id,
                if p.available { "ready" } else { "missing" },
                p.resolved_path.as_deref().unwrap_or(&p.detail)
            );
        }
        println!(
            "  Tip: Start `aether-host daemon` or AetherDesk GUI to run the local A2A Gateway."
        );
    }
    Ok(0)
}

async fn cmd_list(args: &[String]) -> anyhow::Result<i32> {
    let as_json = has_flag(args, "--json");
    let desc_path = DeskAppConfig::agent_hub_descriptor_file_path();
    let val = if let Some(desc) = load_live_gateway_descriptor(&desc_path).await {
        gateway_get_json(&desc, "/hub/v1/agents", Duration::from_secs(5)).await?
    } else {
        let hub = load_or_build_fallback_hub().await?;
        let local = hub.build_exposed_catalog(None);
        let snap = hub.snapshot();
        json!({
            "device_name": snap.device_name,
            "endpoint_id": snap.endpoint_id,
            "local_agents": local.agents,
            "remote_peers": snap.remote_peers,
        })
    };

    if as_json {
        println!("{}", serde_json::to_string_pretty(&val)?);
        return Ok(0);
    }

    println!(
        "Local Agents ({}):",
        val["device_name"].as_str().unwrap_or("local")
    );
    if let Some(arr) = val["local_agents"].as_array() {
        for a in arr {
            println!(
                "  local:{:<12}  {:<18}  adapter={:<10}  available={}",
                a["id"].as_str().unwrap_or(""),
                a["name"].as_str().unwrap_or(""),
                a["adapter"].as_str().unwrap_or(""),
                a["available"].as_bool().unwrap_or(false),
            );
        }
    }
    if let Some(peers) = val["remote_peers"].as_array() {
        println!("\nRemote Peer Agents:");
        for p in peers {
            let label = p["peer_label"].as_str().unwrap_or("");
            let disc = p["discovery_enabled"].as_bool().unwrap_or(false);
            let online = p["online"].as_bool().unwrap_or(false);
            if let Some(agents) = p["agents"].as_array() {
                if agents.is_empty() {
                    println!("  {label} (discovery={disc}, online={online}, 0 agents)");
                } else {
                    for a in agents {
                        println!(
                            "  {}:{:<12}  {:<18}  adapter={:<10}  available={}",
                            label,
                            a["id"].as_str().unwrap_or(""),
                            a["name"].as_str().unwrap_or(""),
                            a["adapter"].as_str().unwrap_or(""),
                            a["available"].as_bool().unwrap_or(false),
                        );
                    }
                }
            }
        }
    }
    Ok(0)
}

async fn cmd_discover(args: &[String]) -> anyhow::Result<i32> {
    let as_json = has_flag(args, "--json");
    let desc_path = DeskAppConfig::agent_hub_descriptor_file_path();
    let val: Value = if let Some(desc) = load_live_gateway_descriptor(&desc_path).await {
        let raw = gateway_post_raw(
            &desc,
            "/hub/v1/discover",
            "{}".to_string(),
            Some("aether-cli"),
            Duration::from_secs(20),
        )
        .await?;
        serde_json::from_str(&raw)?
    } else {
        let hub = load_or_build_fallback_hub().await?;
        let peers = hub.discover_all_peers().await;
        serde_json::to_value(peers)?
    };

    if as_json {
        println!("{}", serde_json::to_string_pretty(&val)?);
        return Ok(0);
    }

    if let Some(peers) = val.as_array() {
        for p in peers {
            let label = p["peer_label"].as_str().unwrap_or("");
            let online = p["online"].as_bool().unwrap_or(false);
            let agents = p["agents"].as_array().map(|a| a.len()).unwrap_or(0);
            println!("Peer {label}: online={online}, agents={agents}");
            if let Some(err) = p["error"].as_str() {
                println!("  note: {err}");
            }
            if let Some(arr) = p["agents"].as_array() {
                for a in arr {
                    println!(
                        "  -> {}:{} ({}) [{}]",
                        label,
                        a["id"].as_str().unwrap_or(""),
                        a["name"].as_str().unwrap_or(""),
                        a["adapter"].as_str().unwrap_or("")
                    );
                }
            }
        }
    }
    Ok(0)
}

async fn cmd_register(args: &[String]) -> anyhow::Result<i32> {
    let id = args.first().cloned().context(
        "usage: aether-viewer agent register <ID> --adapter <codex|claude|agy|a2a-http|custom> ...",
    )?;
    let mut cfg = DeskAppConfig::load_or_default(&DeskAppConfig::config_file_path());
    let mut agent = LocalAgentConfig {
        id: id.clone(),
        name: id.clone(),
        ..Default::default()
    };

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--adapter" => {
                i += 1;
                let raw = args.get(i).context("missing value for --adapter")?;
                agent.adapter = LocalAgentAdapter::parse_loose(raw)
                    .with_context(|| format!("unknown adapter '{raw}'"))?;
            }
            "--name" => {
                i += 1;
                agent.name = args.get(i).context("missing value for --name")?.clone();
            }
            "--desc" | "--description" => {
                i += 1;
                agent.description = args.get(i).context("missing value for --desc")?.clone();
            }
            "--exe" | "--executable" => {
                i += 1;
                agent.executable = args.get(i).context("missing value for --exe")?.clone();
            }
            "--url" => {
                i += 1;
                agent.endpoint_url = args.get(i).context("missing value for --url")?.clone();
            }
            "--cwd" => {
                i += 1;
                agent.default_cwd = args.get(i).context("missing value for --cwd")?.clone();
            }
            "--model" => {
                i += 1;
                agent.model = args.get(i).context("missing value for --model")?.clone();
            }
            "--skill" => {
                i += 1;
                let s = args.get(i).context("missing value for --skill")?.clone();
                if !agent.skills.contains(&s) {
                    agent.skills.push(s);
                }
            }
            "--private" => {
                agent.expose_to_peers = false;
            }
            other => bail!("unknown register option: {other}"),
        }
        i += 1;
    }

    if !cfg.upsert_local_agent(agent.clone()) {
        bail!("invalid agent id: {id}");
    }
    save_and_sync_config(&cfg).await?;
    println!(
        "Registered local agent '{}' ({}, expose_to_peers={})",
        agent.id,
        agent.adapter.as_str(),
        agent.expose_to_peers
    );
    Ok(0)
}

async fn cmd_unregister(args: &[String]) -> anyhow::Result<i32> {
    let id = args
        .first()
        .context("usage: aether-viewer agent unregister <ID>")?;
    let mut cfg = DeskAppConfig::load_or_default(&DeskAppConfig::config_file_path());
    if !cfg.remove_local_agent(id) {
        bail!("local agent '{id}' not found");
    }
    save_and_sync_config(&cfg).await?;
    println!("Unregistered local agent '{id}'");
    Ok(0)
}

async fn cmd_peer_discovery(args: &[String]) -> anyhow::Result<i32> {
    let target = args
        .first()
        .context("usage: aether-viewer agent peer-discovery <PEER_ID_OR_LABEL> <on|off>")?;
    let flag = args
        .get(1)
        .context("usage: aether-viewer agent peer-discovery <PEER_ID_OR_LABEL> <on|off>")?;
    let enabled = match flag.to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "enable" => true,
        "off" | "false" | "0" | "disable" => false,
        other => bail!("expected on|off, got '{other}'"),
    };
    let mut cfg = DeskAppConfig::load_or_default(&DeskAppConfig::config_file_path());
    if !cfg.set_saved_host_agent_discovery(target, enabled) {
        bail!("saved host '{target}' not found");
    }
    save_and_sync_config(&cfg).await?;
    println!("Updated saved host '{target}' agent_discovery_enabled={enabled}");
    Ok(0)
}

fn build_cli_message_rpc_request(
    method: &str,
    prompt: &str,
    file_parts: Vec<A2aFileContent>,
    task_id: Option<&str>,
) -> String {
    build_message_rpc_request("cli-1", method, prompt, file_parts, task_id, None)
}

fn split_target(raw: &str) -> (Option<String>, String) {
    if let Some((peer, agent)) = raw.split_once(':') {
        let p = peer.trim();
        let a = agent.trim();
        if p.eq_ignore_ascii_case("local") || p.is_empty() {
            (None, a.to_string())
        } else {
            (Some(p.to_string()), a.to_string())
        }
    } else {
        (None, raw.trim().to_string())
    }
}

async fn cmd_send(args: &[String]) -> anyhow::Result<i32> {
    let mut positional: Vec<String> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    let mut stream_mode = false;
    let mut as_json = false;
    let mut task_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--file" | "-f" => {
                i += 1;
                let p = args.get(i).context("missing value for --file")?;
                files.push(PathBuf::from(p));
            }
            "--stream" | "-s" => stream_mode = true,
            "--json" => as_json = true,
            "--task-id" => {
                i += 1;
                let tid = args.get(i).context("missing value for --task-id")?;
                if tid.trim().is_empty() {
                    bail!("--task-id must not be empty");
                }
                task_id = Some(tid.clone());
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }

    if positional.len() < 2 {
        bail!("usage: aether-viewer agent send <PEER:AGENT | AGENT> <PROMPT> [--file PATH]... [--stream] [--task-id TASK_ID] [--json]");
    }
    let (peer_opt, agent_id) = split_target(&positional[0]);
    let prompt = positional[1..].join(" ");
    let method = if stream_mode {
        "message/stream"
    } else {
        "message/send"
    };

    let desc_path = DeskAppConfig::agent_hub_descriptor_file_path();
    if let Some(desc) = load_live_gateway_descriptor(&desc_path).await {
        let mut file_parts = Vec::new();
        for f in &files {
            let (_id, uri, _size, _hash) = gateway_stage_file(&desc, f).await?;
            let fname = f
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file.bin")
                .to_string();
            file_parts.push(A2aFileContent {
                name: Some(fname),
                mime_type: None,
                bytes: None,
                uri: Some(uri),
            });
        }
        let rpc_body =
            build_cli_message_rpc_request(method, &prompt, file_parts, task_id.as_deref());
        let route = match &peer_opt {
            Some(peer) => format!("/a2a/peers/{peer}/{agent_id}/rpc"),
            None => format!("/a2a/local/{agent_id}/rpc"),
        };

        if stream_mode {
            use std::io::Write as _;
            let mut streamed_body = String::new();
            let mut ended_with_newline = true;
            let last = gateway_post_sse(
                &desc,
                &route,
                rpc_body,
                Some("aether-cli"),
                Duration::from_secs(620),
                |ev| {
                    if as_json {
                        println!("{ev}");
                        return;
                    }
                    let parsed = classify_stream_event(ev);
                    if parsed.is_live_delta {
                        if let Some(text) = parsed.text {
                            if !text.starts_with("Waking ") {
                                streamed_body.push_str(&text);
                            }
                            ended_with_newline = text.ends_with('\n');
                            print!("{text}");
                            let _ = std::io::stdout().flush();
                        }
                    }
                },
            )
            .await?;
            if !as_json {
                let final_ev = classify_stream_event(&last);
                if !ended_with_newline {
                    println!();
                }
                if let Some(final_text) = final_ev.text.as_deref() {
                    if should_print_final_summary(&streamed_body, final_text) {
                        if let Some(state) = final_ev.state.as_deref() {
                            if state != "completed" {
                                println!("--- {state} ---\n{final_text}");
                            } else {
                                println!("--- final ---\n{final_text}");
                            }
                        } else {
                            println!("--- final ---\n{final_text}");
                        }
                    }
                }
            }
            return Ok(0);
        }

        let resp_str = gateway_post_raw(
            &desc,
            &route,
            rpc_body,
            Some("aether-cli"),
            Duration::from_secs(620),
        )
        .await?;
        if as_json {
            println!("{resp_str}");
        } else {
            print_rpc_summary(&resp_str);
        }
        return Ok(0);
    }

    // Fallback: direct P2P or local execution when daemon isn't running.
    let hub = load_or_build_fallback_hub().await?;
    let mut file_parts = Vec::new();
    for f in &files {
        let (staged, uri) = hub.stage_local_file(f, None)?;
        file_parts.push(A2aFileContent {
            name: Some(staged.name),
            mime_type: Some(staged.mime_type),
            bytes: None,
            uri: Some(uri),
        });
    }
    let rpc_body =
        build_cli_message_rpc_request("message/send", &prompt, file_parts, task_id.as_deref());
    let resp_str = match peer_opt {
        Some(peer) => {
            let r = hub
                .call_remote_agent_rpc(
                    &peer,
                    &agent_id,
                    rpc_body,
                    Some("aether-cli".into()),
                    None,
                    0,
                )
                .await?;
            if !r.ok {
                bail!(
                    "{}",
                    r.error.unwrap_or_else(|| "remote agent call failed".into())
                );
            }
            r.jsonrpc_body
        }
        None => {
            hub.handle_local_a2a_rpc_v2(
                &agent_id,
                &rpc_body,
                Some("aether-cli"),
                None,
                0,
                None,
                None,
            )
            .await
            .jsonrpc_body
        }
    };
    if as_json {
        println!("{resp_str}");
    } else {
        print_rpc_summary(&resp_str);
    }
    Ok(0)
}

async fn cmd_tasks(args: &[String]) -> anyhow::Result<i32> {
    let as_json = has_flag(args, "--json");
    let desc_path = DeskAppConfig::agent_hub_descriptor_file_path();
    let Some(desc) = load_live_gateway_descriptor(&desc_path).await else {
        bail!("AetherDesk Agent Hub daemon is not running");
    };
    let val = gateway_get_json(&desc, "/hub/v1/tasks", Duration::from_secs(5)).await?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&val)?);
        return Ok(0);
    }
    if let Some(arr) = val.as_array() {
        if arr.is_empty() {
            println!("No A2A tasks recorded yet.");
        }
        for t in arr {
            println!(
                "{}  [{}]  {}:{}  prompt={}",
                t["task_id"].as_str().unwrap_or(""),
                t["state"].as_str().unwrap_or(""),
                t["target_peer"].as_str().unwrap_or(""),
                t["target_agent"].as_str().unwrap_or(""),
                t["prompt_preview"].as_str().unwrap_or(""),
            );
        }
    }
    Ok(0)
}

fn rpc_error_message(resp: &str) -> Option<String> {
    let val: Value = serde_json::from_str(resp).ok()?;
    let err = val.get("error")?;
    let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
    let msg = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown A2A error");
    Some(format!("A2A error ({code}): {msg}"))
}

struct TaskRpcTarget {
    task_id: String,
    peer_opt: Option<String>,
    agent_id: String,
    as_json: bool,
}

fn parse_task_rpc_target(
    args: &[String],
    usage: &str,
    allow_can_cancel: bool,
) -> anyhow::Result<(TaskRpcTarget, Option<String>, bool, bool)> {
    let mut viewer_peer: Option<String> = None;
    let mut peer_opt: Option<String> = None;
    let mut agent_id: Option<String> = None;
    let mut as_json = false;
    let mut can_cancel = false;
    let mut revoked = false;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--peer" => {
                i += 1;
                peer_opt = Some(args.get(i).cloned().context("missing value for --peer")?);
            }
            "--agent" => {
                i += 1;
                agent_id = Some(args.get(i).cloned().context("missing value for --agent")?);
            }
            "--target" => {
                i += 1;
                let raw = args.get(i).cloned().context("missing value for --target")?;
                let (peer, agent) = split_target(&raw);
                if peer.is_some() {
                    peer_opt = peer;
                }
                if !agent.is_empty() {
                    agent_id = Some(agent);
                }
            }
            "--json" => as_json = true,
            "--can-cancel" if allow_can_cancel => can_cancel = true,
            "--revoke" if allow_can_cancel => revoked = true,
            other if other.starts_with('-') => bail!("unknown option: {other}"),
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    if positional.len() > if allow_can_cancel { 2 } else { 1 } {
        bail!("{usage}");
    }
    if positional.len() >= 2 && allow_can_cancel {
        viewer_peer = Some(positional[1].clone());
    }
    let task_id = positional
        .first()
        .cloned()
        .with_context(|| usage.to_string())?;
    if allow_can_cancel && viewer_peer.as_deref().unwrap_or("").trim().is_empty() {
        bail!("{usage}");
    }
    Ok((
        TaskRpcTarget {
            task_id,
            peer_opt,
            agent_id: agent_id.unwrap_or_else(|| "codex".to_string()),
            as_json,
        },
        viewer_peer,
        can_cancel,
        revoked,
    ))
}

async fn post_task_rpc(
    target: &TaskRpcTarget,
    method: &str,
    params: Value,
) -> anyhow::Result<String> {
    let desc_path = DeskAppConfig::agent_hub_descriptor_file_path();
    let Some(desc) = load_live_gateway_descriptor(&desc_path).await else {
        bail!("AetherDesk Agent Hub daemon is not running");
    };
    let rpc = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": format!("{method}-1"),
        "method": method,
        "params": params,
    }))?;
    let route = match &target.peer_opt {
        Some(p) => format!("/a2a/peers/{p}/{}/rpc", target.agent_id),
        None => format!("/a2a/local/{}/rpc", target.agent_id),
    };
    gateway_post_raw(
        &desc,
        &route,
        rpc,
        Some("aether-cli"),
        Duration::from_secs(10),
    )
    .await
    .map_err(anyhow::Error::from)
}

fn print_task_detail(resp: &str, as_json: bool) -> anyhow::Result<()> {
    let val: Value = serde_json::from_str(resp)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&val)?);
        return Ok(());
    }
    let Some(task) = val.get("result") else {
        println!("{resp}");
        return Ok(());
    };
    println!(
        "Task {} [{}] context={}",
        task.get("id").and_then(Value::as_str).unwrap_or(""),
        task.get("status")
            .and_then(|s| s.get("state"))
            .and_then(Value::as_str)
            .unwrap_or("unknown"),
        task.get("contextId").and_then(Value::as_str).unwrap_or("")
    );
    if let Some(auths) = task.get("authorizations").and_then(Value::as_array) {
        for a in auths {
            println!(
                "  viewer: {} can_cancel={} revoked={}",
                a.get("peerId").and_then(Value::as_str).unwrap_or(""),
                a.get("canCancel").and_then(Value::as_bool).unwrap_or(false),
                a.get("revoked").and_then(Value::as_bool).unwrap_or(false)
            );
        }
    }
    if let Some(arts) = task.get("artifacts").and_then(Value::as_array) {
        println!("Artifacts ({}):", arts.len());
        for a in arts {
            println!(
                "  - {} name={}",
                a.get("artifactId").and_then(Value::as_str).unwrap_or(""),
                a.get("name").and_then(Value::as_str).unwrap_or("")
            );
        }
    }
    if let Some(text) = task
        .get("status")
        .and_then(|s| s.get("message"))
        .and_then(|m| m.get("parts"))
        .and_then(Value::as_array)
        .and_then(|parts| parts.first())
        .and_then(|p| p.get("text"))
        .and_then(Value::as_str)
    {
        println!("Message: {text}");
    }
    Ok(())
}

async fn cmd_get(args: &[String]) -> anyhow::Result<i32> {
    let usage = "usage: aether-viewer agent get <TASK_ID> [--peer PEER] [--agent AGENT] [--json]";
    let (target, _, _, _) = parse_task_rpc_target(args, usage, false)?;
    let resp = post_task_rpc(&target, "tasks/get", json!({ "id": target.task_id })).await?;
    if let Some(err) = rpc_error_message(&resp) {
        if target.as_json {
            println!("{}", serde_json::to_string_pretty(&json!({"error": err}))?);
        } else {
            eprintln!("{err}");
        }
        return Ok(1);
    }
    print_task_detail(&resp, target.as_json)?;
    Ok(0)
}

async fn cmd_authorize(args: &[String]) -> anyhow::Result<i32> {
    let usage = "usage: aether-viewer agent authorize <TASK_ID> <VIEWER_PEER_ID> [--peer PEER] [--agent AGENT] [--can-cancel] [--revoke] [--json]";
    let (target, viewer_peer, can_cancel, revoked) = parse_task_rpc_target(args, usage, true)?;
    let viewer_peer = viewer_peer.context("missing VIEWER_PEER_ID")?;
    let resp = post_task_rpc(
        &target,
        "tasks/authorize",
        json!({
            "id": target.task_id,
            "viewerPeerId": viewer_peer,
            "canCancel": if revoked { false } else { can_cancel },
            "revoked": revoked,
        }),
    )
    .await?;
    if let Some(err) = rpc_error_message(&resp) {
        if target.as_json {
            println!("{}", serde_json::to_string_pretty(&json!({"error": err}))?);
        } else {
            eprintln!("{err}");
        }
        return Ok(1);
    }
    print_task_detail(&resp, target.as_json)?;
    Ok(0)
}

async fn cmd_cancel(args: &[String]) -> anyhow::Result<i32> {
    let usage = "usage: aether-viewer agent cancel <TASK_ID> [--target PEER:AGENT | --peer PEER] [--agent AGENT] [--json]";
    let (target, _, _, _) = parse_task_rpc_target(args, usage, false)?;
    let resp = post_task_rpc(&target, "tasks/cancel", json!({ "id": target.task_id })).await?;
    if let Some(err) = rpc_error_message(&resp) {
        if target.as_json {
            println!("{}", serde_json::to_string_pretty(&json!({"error": err}))?);
        } else {
            eprintln!("{err}");
        }
        return Ok(1);
    }
    print_task_detail(&resp, target.as_json)?;
    Ok(0)
}

struct StreamEventView {
    is_live_delta: bool,
    state: Option<String>,
    text: Option<String>,
}

fn classify_stream_event(raw: &str) -> StreamEventView {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return StreamEventView {
            is_live_delta: false,
            state: None,
            text: None,
        };
    };
    if let Some(err) = val.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown A2A error");
        return StreamEventView {
            is_live_delta: false,
            state: Some("error".to_string()),
            text: Some(format!("A2A Error ({}): {msg}", err["code"])),
        };
    }
    let Some(res) = val.get("result") else {
        return StreamEventView {
            is_live_delta: false,
            state: None,
            text: None,
        };
    };
    let kind = res.get("kind").and_then(Value::as_str);
    let is_final = res.get("final").and_then(Value::as_bool).unwrap_or(false);
    let state = res
        .get("status")
        .and_then(|s| s.get("state"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let text = extract_display_text_from_rpc(raw);
    let is_live_delta = kind == Some("status-update") && !is_final;
    StreamEventView {
        is_live_delta,
        state,
        text,
    }
}

fn should_print_final_summary(streamed_body: &str, final_text: &str) -> bool {
    let ft = final_text.trim();
    if ft.is_empty() {
        return false;
    }
    let sb = streamed_body.trim();
    if sb.is_empty() {
        return true;
    }
    // Suppress redundant `--- final ---` echo when the exact final answer was already streamed.
    !(sb == ft || sb.ends_with(ft))
}

fn extract_display_text_from_rpc(raw: &str) -> Option<String> {
    let val: Value = serde_json::from_str(raw).ok()?;
    let res = val.get("result")?;
    let parts = res
        .get("status")
        .and_then(|s| s.get("message"))
        .and_then(|m| m.get("parts"))
        .and_then(Value::as_array)?;
    let mut out = String::new();
    for p in parts {
        if let Some(t) = p.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }
    Some(out)
}

fn print_rpc_summary(raw: &str) {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        println!("{raw}");
        return;
    };
    if let Some(err) = val.get("error") {
        eprintln!(
            "A2A Error ({}): {}",
            err["code"],
            err["message"].as_str().unwrap_or("")
        );
        return;
    }
    if let Some(res) = val.get("result") {
        let tid = res["id"].as_str().unwrap_or("");
        let state = res["status"]["state"].as_str().unwrap_or("");
        if !tid.is_empty() {
            println!("Task {tid} [{state}]");
        }
        if let Some(text) = extract_display_text_from_rpc(raw) {
            println!("{text}");
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(res).unwrap_or_else(|_| raw.to_string())
            );
        }
    } else {
        println!("{raw}");
    }
}

// ============================================================================
// Standard MCP Server over stdio (`aether-viewer mcp-hub`)
// Allows Codex, Claude Code, Antigravity, Cursor, etc. to call remote A2A Agents natively!
// ============================================================================

async fn run_mcp_hub_stdio() -> anyhow::Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        // Notifications without `id` expect no reply.
        let Some(req_id) = id else {
            continue;
        };

        let resp = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "aetherdesk-agent-hub",
                        "version": aether_core::version::APP_VERSION
                    }
                }
            }),
            "ping" => json!({ "jsonrpc": "2.0", "id": req_id, "result": {} }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "tools": mcp_tool_definitions() }
            }),
            "tools/call" => {
                let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let tool_args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match execute_mcp_tool(tool_name, tool_args).await {
                    Ok(text) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "isError": false
                        }
                    }),
                    Err(e) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{ "type": "text", "text": format!("Error: {e}") }],
                            "isError": true
                        }
                    }),
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }),
        };

        let mut encoded = serde_json::to_string(&resp)?;
        encoded.push('\n');
        stdout.write_all(encoded.as_bytes()).await?;
        stdout.flush().await?;
    }
    Ok(())
}

fn mcp_tool_definitions() -> Value {
    json!([
        {
            "name": "hub_list_agents",
            "description": "List local and remote A2A AI Agents discovered across connected AetherDesk devices. Set refresh=true to run live P2P discovery over QUIC.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "refresh": { "type": "boolean", "description": "Query all enabled remote peers live before listing." }
                }
            }
        },
        {
            "name": "hub_send_task",
            "description": "Send an A2A task to a remote or local AI Agent (e.g. target='MacBook-Pro:claude' or 'MacBook-Pro:codex' or 'agy'). Optional local file paths are automatically staged as zero-copy aether://artifact URIs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Target agent in '<peer>:<agent_id>' format (or '<agent_id>' for local)." },
                    "prompt": { "type": "string", "description": "Task instructions for the target agent." },
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional local file paths to attach via aether://artifact/... transfer."
                    }
                },
                "required": ["target", "prompt"]
            }
        },
        {
            "name": "hub_get_task",
            "description": "Retrieve the current status and artifacts of an A2A task by task_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Target agent in '<peer>:<agent_id>' or '<agent_id>' format." },
                    "task_id": { "type": "string" }
                },
                "required": ["target", "task_id"]
            }
        },
        {
            "name": "hub_cancel_task",
            "description": "Cancel a running A2A task on a local or remote agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string" },
                    "task_id": { "type": "string" }
                },
                "required": ["target", "task_id"]
            }
        },
        {
            "name": "hub_stage_file",
            "description": "Stage a local file in the AetherDesk Artifact Store and return its verifiable aether://artifact/... URI.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute local file path." }
                },
                "required": ["path"]
            }
        }
    ])
}

async fn execute_mcp_tool(name: &str, args: Value) -> anyhow::Result<String> {
    let desc_path = DeskAppConfig::agent_hub_descriptor_file_path();
    let live_desc = load_live_gateway_descriptor(&desc_path).await;

    match name {
        "hub_list_agents" => {
            let refresh = args
                .get("refresh")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(desc) = live_desc {
                if refresh {
                    let _ = gateway_post_raw(
                        &desc,
                        "/hub/v1/discover",
                        "{}".to_string(),
                        Some("mcp-hub"),
                        Duration::from_secs(20),
                    )
                    .await;
                }
                let val = gateway_get_json(&desc, "/hub/v1/agents", Duration::from_secs(5)).await?;
                Ok(serde_json::to_string_pretty(&val)?)
            } else {
                let hub = load_or_build_fallback_hub().await?;
                if refresh {
                    let _ = hub.discover_all_peers().await;
                }
                let snap = hub.snapshot();
                Ok(serde_json::to_string_pretty(&snap)?)
            }
        }
        "hub_send_task" => {
            let target = args
                .get("target")
                .and_then(Value::as_str)
                .context("missing 'target'")?;
            let prompt = args
                .get("prompt")
                .and_then(Value::as_str)
                .context("missing 'prompt'")?;
            let file_list: Vec<PathBuf> = args
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(PathBuf::from)
                        .collect()
                })
                .unwrap_or_default();
            let (peer_opt, agent_id) = split_target(target);

            if let Some(desc) = live_desc {
                let mut file_parts = Vec::new();
                for f in &file_list {
                    let (_id, uri, _size, _hash) = gateway_stage_file(&desc, f).await?;
                    let fname = f
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("file.bin")
                        .to_string();
                    file_parts.push(A2aFileContent {
                        name: Some(fname),
                        mime_type: None,
                        bytes: None,
                        uri: Some(uri),
                    });
                }
                let rpc = build_message_rpc_request(
                    "mcp-1",
                    "message/send",
                    prompt,
                    file_parts,
                    None,
                    None,
                );
                let route = match &peer_opt {
                    Some(p) => format!("/a2a/peers/{p}/{agent_id}/rpc"),
                    None => format!("/a2a/local/{agent_id}/rpc"),
                };
                let resp = gateway_post_raw(
                    &desc,
                    &route,
                    rpc,
                    Some("mcp-hub"),
                    Duration::from_secs(620),
                )
                .await?;
                Ok(resp)
            } else {
                let hub = load_or_build_fallback_hub().await?;
                let mut file_parts = Vec::new();
                for f in &file_list {
                    let (staged, uri) = hub.stage_local_file(f, None)?;
                    file_parts.push(A2aFileContent {
                        name: Some(staged.name),
                        mime_type: Some(staged.mime_type),
                        bytes: None,
                        uri: Some(uri),
                    });
                }
                let rpc = build_message_rpc_request(
                    "mcp-1",
                    "message/send",
                    prompt,
                    file_parts,
                    None,
                    None,
                );
                match peer_opt {
                    Some(peer) => {
                        let r = hub
                            .call_remote_agent_rpc(
                                &peer,
                                &agent_id,
                                rpc,
                                Some("mcp-hub".into()),
                                None,
                                0,
                            )
                            .await?;
                        Ok(r.jsonrpc_body)
                    }
                    None => Ok(hub
                        .handle_local_a2a_rpc_v2(
                            &agent_id,
                            &rpc,
                            Some("mcp-hub"),
                            None,
                            0,
                            None,
                            None,
                        )
                        .await
                        .jsonrpc_body),
                }
            }
        }
        "hub_get_task" | "hub_cancel_task" => {
            let target = args
                .get("target")
                .and_then(Value::as_str)
                .context("missing 'target'")?;
            let task_id = args
                .get("task_id")
                .and_then(Value::as_str)
                .context("missing 'task_id'")?;
            let method = if name == "hub_get_task" {
                "tasks/get"
            } else {
                "tasks/cancel"
            };
            let (peer_opt, agent_id) = split_target(target);
            let rpc = serde_json::to_string(&json!({
                "jsonrpc": "2.0",
                "id": "mcp-t",
                "method": method,
                "params": { "id": task_id }
            }))?;
            if let Some(desc) = live_desc {
                let route = match &peer_opt {
                    Some(p) => format!("/a2a/peers/{p}/{agent_id}/rpc"),
                    None => format!("/a2a/local/{agent_id}/rpc"),
                };
                Ok(
                    gateway_post_raw(&desc, &route, rpc, Some("mcp-hub"), Duration::from_secs(15))
                        .await?,
                )
            } else {
                let hub = load_or_build_fallback_hub().await?;
                match peer_opt {
                    Some(peer) => {
                        let r = hub
                            .call_remote_agent_rpc(
                                &peer,
                                &agent_id,
                                rpc,
                                Some("mcp-hub".into()),
                                None,
                                0,
                            )
                            .await?;
                        Ok(r.jsonrpc_body)
                    }
                    None => Ok(hub
                        .handle_local_a2a_rpc_v2(
                            &agent_id,
                            &rpc,
                            Some("mcp-hub"),
                            None,
                            0,
                            None,
                            None,
                        )
                        .await
                        .jsonrpc_body),
                }
            }
        }
        "hub_stage_file" => {
            let path = PathBuf::from(
                args.get("path")
                    .and_then(Value::as_str)
                    .context("missing 'path'")?,
            );
            if let Some(desc) = live_desc {
                let (id, uri, size, hash) = gateway_stage_file(&desc, &path).await?;
                Ok(serde_json::to_string_pretty(&json!({
                    "artifact_id": id,
                    "uri": uri,
                    "size_bytes": size,
                    "blake3_hex": hash
                }))?)
            } else {
                let hub = load_or_build_fallback_hub().await?;
                let (staged, uri) = hub.stage_local_file(&path, None)?;
                Ok(serde_json::to_string_pretty(&json!({
                    "artifact_id": staged.artifact_id,
                    "uri": uri,
                    "size_bytes": staged.size_bytes,
                    "blake3_hex": staged.blake3_hex
                }))?)
            }
        }
        other => bail!("unknown MCP tool '{other}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_events_deduplicate_final_status_and_task_payloads() {
        let delta_ev = r#"{"jsonrpc":"2.0","id":"1","result":{"kind":"status-update","final":false,"status":{"state":"working","message":{"parts":[{"kind":"text","text":"Hello world\n"}]}}}}"#;
        let v1 = classify_stream_event(delta_ev);
        assert!(v1.is_live_delta);
        assert_eq!(v1.text.as_deref(), Some("Hello world\n"));

        let final_status_ev = r#"{"jsonrpc":"2.0","id":"1","result":{"kind":"status-update","final":true,"status":{"state":"completed","message":{"parts":[{"kind":"text","text":"Hello world"}]}}}}"#;
        let v2 = classify_stream_event(final_status_ev);
        assert!(!v2.is_live_delta);
        assert_eq!(v2.state.as_deref(), Some("completed"));
        assert_eq!(v2.text.as_deref(), Some("Hello world"));

        let final_task_ev = r#"{"jsonrpc":"2.0","id":"1","result":{"id":"task_1","status":{"state":"completed","message":{"parts":[{"kind":"text","text":"Hello world"}]}}}}"#;
        let v3 = classify_stream_event(final_task_ev);
        assert!(!v3.is_live_delta);
        assert!(!should_print_final_summary("Hello world\n", "Hello world"));
        assert!(should_print_final_summary("", "Hello world"));
        assert!(should_print_final_summary(
            "Working step 1\n",
            "Final overridden summary"
        ));
    }

    #[test]
    fn task_rpc_target_parses_authorize_and_target_flags() {
        let args = vec![
            "task_1".to_string(),
            "peer_b".to_string(),
            "--peer".to_string(),
            "peer_a".to_string(),
            "--agent".to_string(),
            "echo".to_string(),
            "--can-cancel".to_string(),
            "--json".to_string(),
        ];
        let (target, viewer, can_cancel, revoked) =
            parse_task_rpc_target(&args, "usage", true).unwrap();
        assert_eq!(target.task_id, "task_1");
        assert_eq!(target.peer_opt.as_deref(), Some("peer_a"));
        assert_eq!(target.agent_id, "echo");
        assert!(target.as_json);
        assert!(can_cancel);
        assert!(!revoked);
        assert_eq!(viewer.as_deref(), Some("peer_b"));

        let args2 = vec![
            "task_2".to_string(),
            "--target".to_string(),
            "peer_c:claude".to_string(),
        ];
        let (target2, viewer2, can_cancel2, revoked2) =
            parse_task_rpc_target(&args2, "usage", false).unwrap();
        assert_eq!(target2.task_id, "task_2");
        assert_eq!(target2.peer_opt.as_deref(), Some("peer_c"));
        assert_eq!(target2.agent_id, "claude");
        assert!(!target2.as_json);
        assert!(!can_cancel2);
        assert!(!revoked2);
        assert!(viewer2.is_none());

        let args3 = vec![
            "task_3".to_string(),
            "peer_b".to_string(),
            "--revoke".to_string(),
        ];
        let (target3, viewer3, can_cancel3, revoked3) =
            parse_task_rpc_target(&args3, "usage", true).unwrap();
        assert_eq!(target3.task_id, "task_3");
        assert_eq!(viewer3.as_deref(), Some("peer_b"));
        assert!(!can_cancel3);
        assert!(revoked3);
    }

    #[test]
    fn cli_message_request_maps_task_id_not_context_id() {
        let rpc = build_cli_message_rpc_request(
            "message/send",
            "hello",
            Vec::new(),
            Some("task-existing"),
        );
        let val: Value = serde_json::from_str(&rpc).unwrap();
        assert_eq!(val["id"].as_str(), Some("cli-1"));
        assert_eq!(val["params"]["taskId"].as_str(), Some("task-existing"));
        assert!(val["params"].get("contextId").is_none());
        assert_eq!(
            val["params"]["message"]["taskId"].as_str(),
            Some("task-existing")
        );
        assert!(val["params"]["message"].get("contextId").is_none());

        let rpc_none = build_cli_message_rpc_request("message/send", "hello", Vec::new(), None);
        let val_none: Value = serde_json::from_str(&rpc_none).unwrap();
        assert!(val_none["params"].get("taskId").is_none());
        assert!(val_none["params"].get("contextId").is_none());
    }
}
