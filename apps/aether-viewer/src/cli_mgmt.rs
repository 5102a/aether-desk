//! Complete CLI parity & P1–P3 headless power commands for `aether-viewer`:
//! `daemon`, `peer`, `host`, `config`, `service`, `ls`, `mkdir`, `rm`, `mv`,
//! `ping`, `online`, `wol`, `socks5`, `ssh-proxy`, `privacy`, `power`, `audit`,
//! `pair-uri`, and `pair-import`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use aether_core::app_config::{normalize_nic_mac, now_unix_secs, short_id, DeskAppConfig};
use aether_core::audit::{read_recent_audit_entries, send_wol_magic_packet, PairInvite};
use aether_core::daemon_ipc::{send_daemon_request, DaemonRequest, DaemonResponse};
use aether_core::platform::privacy::encode_image_file_to_privacy_qoi;
use aether_core::protocol::control::{
    PrivacyScreenConfig, PrivacyScreenFit, PrivacyScreenMode, RemotePowerAction,
};
use aether_core::protocol::media::QualityPreset;
use aether_core::service_install::{
    install_host_service, query_host_service_status, uninstall_host_service,
};
use aether_core::socks5::{run_ssh_proxy_stdio, start_socks5_proxy};
use anyhow::{bail, Context};

use crate::tunnel_cli::{connect_tunnel_client, parse_common_flag, TunnelCommonOpts};

pub fn is_mgmt_subcommand(arg: &str) -> bool {
    matches!(
        arg,
        "daemon"
            | "peer"
            | "host"
            | "config"
            | "service"
            | "ls"
            | "mkdir"
            | "rm"
            | "mv"
            | "ping"
            | "online"
            | "wol"
            | "socks5"
            | "ssh-proxy"
            | "privacy"
            | "power"
            | "audit"
            | "nearby"
            | "pair-uri"
            | "pair-import"
    )
}

pub async fn run_mgmt_subcommand(args: &[String]) -> anyhow::Result<i32> {
    let sub = args
        .first()
        .map(String::as_str)
        .context("missing subcommand")?;
    let rest = &args[1..];
    match sub {
        "daemon" => run_daemon_cmd(rest).await,
        "peer" => run_peer_cmd(rest).await,
        "host" => run_host_cmd(rest).await,
        "config" => run_config_cmd(rest).await,
        "service" => run_service_cmd(rest),
        "ls" => run_fs_ls(rest).await,
        "mkdir" => run_fs_mkdir(rest).await,
        "rm" => run_fs_rm(rest).await,
        "mv" => run_fs_mv(rest).await,
        "ping" => run_ping(rest).await,
        "online" => run_online_probe(rest).await,
        "wol" => run_wol(rest),
        "socks5" => run_socks5(rest).await,
        "ssh-proxy" => run_ssh_proxy(rest).await,
        "privacy" => run_privacy(rest).await,
        "power" => run_power(rest).await,
        "audit" => run_audit(rest).await,
        "nearby" => {
            anyhow::ensure!(rest.iter().all(|flag| flag == "--json"), "nearby [--json]");
            let local = DeskAppConfig::load_or_create_device_key(&DeskAppConfig::key_file_path())?;
            let devices =
                aether_core::transport::iroh_backend::nearby::discover(local.public()).await;
            if rest.is_empty() {
                for device in devices {
                    println!("{}\t{}\t{}", device.label, device.id, device.direct_addr);
                }
            } else {
                println!("{}", serde_json::to_string_pretty(&devices)?);
            }
            Ok(0)
        }
        "pair-uri" => run_pair_uri(rest),
        "pair-import" => run_pair_import(rest).await,
        other => bail!("unknown management subcommand: {other}"),
    }
}

fn next_val<'a>(it: &mut std::slice::Iter<'a, String>, flag: &str) -> anyhow::Result<String> {
    it.next()
        .cloned()
        .with_context(|| format!("missing value for {flag}"))
}

fn locate_sibling_host_exe() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe().context("cannot determine current executable")?;
    let dir = exe.parent().context("current exe has no parent dir")?;
    let name = if cfg!(target_os = "windows") {
        "aether-host.exe"
    } else {
        "aether-host"
    };
    let candidate = dir.join(name);
    if candidate.exists() {
        return Ok(candidate);
    }
    Ok(PathBuf::from(name))
}

async fn run_daemon_cmd(rest: &[String]) -> anyhow::Result<i32> {
    let json = rest.iter().any(|a| a == "--json");
    let action = rest
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("status");
    let ipc_path = DeskAppConfig::daemon_ipc_file_path();

    match action {
        "status" => {
            match send_daemon_request(&ipc_path, DaemonRequest::Status).await? {
                Some(DaemonResponse::Status(st)) => {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&st)?);
                    } else {
                        println!(
                            "AetherDesk Core: RUNNING ({:?}, pid={}, v{} / {})",
                            st.mode, st.pid, st.app_version, st.git_sha
                        );
                        println!("  Device:       {}", st.device_name);
                        println!("  EndpointId:   {}", st.endpoint_id);
                        println!(
                            "  Host Service: {} (relay_online={}, peers={}, saved_hosts={})",
                            if st.host_running { "ONLINE" } else { "STOPPED" },
                            st.relay_online,
                            st.allowed_peers_count,
                            st.saved_hosts_count
                        );
                        if let Some(peer) = st.active_peer {
                            println!("  Active Peer:  {peer}");
                        }
                    }
                    Ok(0)
                }
                Some(other) => bail!("unexpected daemon reply: {other:?}"),
                None => {
                    if json {
                        println!("{}", serde_json::json!({ "running": false }));
                    } else {
                        println!("AetherDesk Core: NOT RUNNING (run `aether-viewer daemon start` to launch)");
                    }
                    Ok(1)
                }
            }
        }
        "start" => {
            if let Some(DaemonResponse::Status(st)) =
                send_daemon_request(&ipc_path, DaemonRequest::Status).await?
            {
                if !st.host_running {
                    let _ = send_daemon_request(&ipc_path, DaemonRequest::StartHost).await?;
                }
                if json {
                    println!("{}", serde_json::to_string_pretty(&st)?);
                } else {
                    println!(
                        "AetherDesk Core already running (pid={}, {:?}, EndpointId={})",
                        st.pid, st.mode, st.endpoint_id
                    );
                }
                return Ok(0);
            }
            let host_exe = locate_sibling_host_exe()?;
            let mut cmd = std::process::Command::new(&host_exe);
            cmd.arg("daemon")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                const DETACHED_PROCESS: u32 = 0x0000_0008;
                cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
            }
            cmd.spawn()
                .with_context(|| format!("failed spawning {} daemon", host_exe.display()))?;
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(120)).await;
                if let Ok(Some(DaemonResponse::Status(st))) =
                    send_daemon_request(&ipc_path, DaemonRequest::Status).await
                {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&st)?);
                    } else {
                        println!(
                            "Started AetherDesk Headless Core Daemon (pid={}, EndpointId={})",
                            st.pid, st.endpoint_id
                        );
                    }
                    return Ok(0);
                }
            }
            bail!("spawned aether-host daemon but IPC did not answer within 5s");
        }
        "stop" | "restart" | "shutdown" => {
            let req = match action {
                "stop" => DaemonRequest::StopHost,
                "restart" => DaemonRequest::RestartHost,
                _ => DaemonRequest::Shutdown {
                    reason: "CLI shutdown".into(),
                },
            };
            let resp = send_daemon_request(&ipc_path, req).await?;
            match resp {
                Some(DaemonResponse::Ok(msg)) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "action": action,
                                "ok": true,
                                "result": msg,
                            }))?
                        );
                    } else {
                        println!("daemon {action}: {msg}");
                    }
                    Ok(0)
                }
                Some(DaemonResponse::Error(err)) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "action": action,
                                "ok": false,
                                "error": err,
                            }))?
                        );
                    } else {
                        eprintln!("daemon {action} failed: {err}");
                    }
                    Ok(1)
                }
                Some(other) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "action": action,
                                "ok": false,
                                "error": format!("unexpected daemon reply: {other:?}"),
                            }))?
                        );
                    } else {
                        eprintln!("daemon {action} failed: unexpected reply: {other:?}");
                    }
                    Ok(1)
                }
                None => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "action": action,
                                "ok": false,
                                "running": false,
                                "error": "no running AetherDesk core daemon",
                            }))?
                        );
                    } else {
                        eprintln!("daemon {action} failed: no running AetherDesk core daemon");
                    }
                    Ok(1)
                }
            }
        }
        "logs" => match send_daemon_request(&ipc_path, DaemonRequest::GetLogs).await? {
            Some(DaemonResponse::Logs(lines)) => {
                if json {
                    println!("{}", serde_json::to_string_pretty(&lines)?);
                } else {
                    for line in lines {
                        println!("{line}");
                    }
                }
                Ok(0)
            }
            None => bail!("no running AetherDesk core daemon"),
            Some(other) => bail!("unexpected reply: {other:?}"),
        },
        other => bail!(
            "unknown daemon action '{other}' (expected status|start|stop|restart|logs|shutdown)"
        ),
    }
}

async fn save_config_and_sync_daemon(cfg: &DeskAppConfig) -> anyhow::Result<()> {
    let cfg_path = DeskAppConfig::config_file_path();
    cfg.save_without_pairing_changes(&cfg_path)?;
    let ipc_path = DeskAppConfig::daemon_ipc_file_path();
    let _ = send_daemon_request(
        &ipc_path,
        DaemonRequest::UpdateConfig(Box::new(cfg.clone())),
    )
    .await;
    Ok(())
}

const PAIRED_SCREEN_VIEW_ONLY: &str =
    "Paired (screen view only; grant more capabilities explicitly)";

async fn persist_pairing(
    cfg: &DeskAppConfig,
    request: DaemonRequest,
    offline: bool,
) -> anyhow::Result<String> {
    let ipc = DeskAppConfig::daemon_ipc_file_path();
    if offline {
        cfg.save_settings_only(&DeskAppConfig::config_file_path())?;
        return Ok(PAIRED_SCREEN_VIEW_ONLY.to_string());
    }
    match send_daemon_request(&ipc, request).await? {
        Some(DaemonResponse::Ok(msg)) if !msg.trim().is_empty() => Ok(msg),
        Some(DaemonResponse::Ok(_)) => Ok(PAIRED_SCREEN_VIEW_ONLY.to_string()),
        Some(DaemonResponse::Error(err)) => bail!("{err}"),
        _ => bail!("Pairing not confirmed by the running host. Check its version and status."),
    }
}

async fn run_peer_cmd(rest: &[String]) -> anyhow::Result<i32> {
    let mut json = false;
    let mut confirm = false;
    let mut nic_raw: Option<String> = None;
    let mut pos: Vec<String> = Vec::new();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--confirm-pairing" => confirm = true,
            "--view-only" | "--ttl" => bail!("retired peer option {arg}: no access was granted"),
            "--nic" => nic_raw = Some(next_val(&mut it, "--nic")?),
            _ if arg.starts_with('-') => bail!("unknown option for `peer`: {arg}"),
            _ => pos.push(arg.clone()),
        }
    }
    let action = pos.first().map(String::as_str).unwrap_or("list");
    let cfg_path = DeskAppConfig::config_file_path();
    let offline = !DeskAppConfig::daemon_ipc_file_path().exists();
    let _guard = (offline && action != "list")
        .then(|| DeskAppConfig::pairing_guard(&cfg_path))
        .transpose()?;
    let mut cfg = DeskAppConfig::load_or_default(&cfg_path);

    match action {
        "list" => {
            if json {
                println!("{}", serde_json::to_string_pretty(&cfg.allowed_peers)?);
            } else if cfg.allowed_peers.is_empty() {
                println!("No authorized peers configured.");
            } else {
                let now = now_unix_secs();
                for p in &cfg.allowed_peers {
                    let mode = if aether_core::app_config::PeerCapability::ALL
                        .iter()
                        .any(|cap| aether_core::app_config::has_capability(&p.permissions, *cap))
                    {
                        "paired"
                    } else {
                        "restricted"
                    };
                    let validity = p.cli_validity_tag_at(now);
                    let nic_note = p
                        .bound_nic_mac
                        .as_deref()
                        .map(|m| format!(" nic={m}"))
                        .unwrap_or_default();
                    println!("  {:<20} {} [{mode} | {validity}]{nic_note}", p.label, p.id);
                }
            }
            Ok(0)
        }
        "add" => {
            let id = pos
                .get(1)
                .context("Usage: peer add <ENDPOINT_ID> [LABEL] --confirm-pairing [--nic MAC]")?;
            let id = aether_core::transport::identity::parse_endpoint_id(id)?.to_string();
            anyhow::ensure!(pos.len() <= 3 && confirm,
                "Verify {id} on this host. Re-run with --confirm-pairing to pair it with screen viewing only; every other capability stays off until granted explicitly. Reverse access is separate.");
            let label = pos.get(2).map(String::as_str).unwrap_or("");
            let key = DeskAppConfig::key_file_path();
            if offline && key.is_file() {
                anyhow::ensure!(
                    DeskAppConfig::load_or_create_device_key(&key)?
                        .public()
                        .to_string()
                        != id,
                    "cannot pair with self"
                );
            }
            // `--confirm-pairing` is explicit local consent with the minimal Host default
            // (screen view only); every other capability must be granted explicitly.
            cfg.confirm_pairing(&id, label)
                .map_err(anyhow::Error::msg)?;
            let bound_nic_mac = nic_raw.as_deref().map(normalize_nic_mac).transpose()?;
            if bound_nic_mac.is_some() {
                cfg.set_peer_bound_nic(&id, bound_nic_mac.clone());
            }
            let message = persist_pairing(
                &cfg,
                DaemonRequest::ConfirmPairing {
                    id: id.clone(),
                    label: label.to_owned(),
                    bound_nic_mac,
                },
                offline,
            )
            .await?;
            println!("{message}");
            Ok(0)
        }
        "remove" | "rm" => {
            let needle = pos
                .get(1)
                .map(String::as_str)
                .context("Usage: peer remove <ID_OR_LABEL>")?;
            if !cfg.remove_allowed_peer(needle) {
                bail!("peer '{needle}' missing or ambiguous, specify its device ID");
            }
            persist_pairing(
                &cfg,
                DaemonRequest::RemovePeer {
                    id_or_label: needle.to_owned(),
                },
                offline,
            )
            .await?;
            println!("Removed peer '{needle}'");
            Ok(0)
        }
        other => bail!("unknown peer action '{other}' (expected list|add|remove)"),
    }
}

async fn run_host_cmd(rest: &[String]) -> anyhow::Result<i32> {
    let mut json = false;
    let mut direct_addr = String::new();
    let mut mac_addr = String::new();
    let mut pos: Vec<String> = Vec::new();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--direct" => direct_addr = next_val(&mut it, "--direct")?,
            "--mac" => mac_addr = next_val(&mut it, "--mac")?,
            _ if arg.starts_with('-') => bail!("unknown option for `host`: {arg}"),
            _ => pos.push(arg.clone()),
        }
    }
    let action = pos.first().map(String::as_str).unwrap_or("list");
    let cfg_path = DeskAppConfig::config_file_path();
    let mut cfg = DeskAppConfig::load_or_default(&cfg_path);

    match action {
        "list" => {
            if json {
                println!("{}", serde_json::to_string_pretty(&cfg.saved_hosts)?);
            } else if cfg.saved_hosts.is_empty() {
                println!("No saved hosts configured.");
            } else {
                for h in &cfg.saved_hosts {
                    println!(
                        "  {:<20} {} direct='{}' mac='{}'",
                        h.label, h.id, h.direct_addr, h.mac_address
                    );
                }
            }
            Ok(0)
        }
        "add" => {
            let id = pos
                .get(1)
                .context("Usage: host add <ENDPOINT_ID> [LABEL] [--direct IP:PORT] [--mac MAC]")?;
            let label = pos.get(2).map(String::as_str).unwrap_or("");
            cfg.upsert_saved_host(id, label, &direct_addr);
            if !mac_addr.is_empty() {
                if let Some(h) = cfg
                    .saved_hosts
                    .iter_mut()
                    .find(|h| h.id.eq_ignore_ascii_case(id))
                {
                    h.mac_address = mac_addr;
                }
            }
            save_config_and_sync_daemon(&cfg).await?;
            println!(
                "Saved host '{}' ({id})",
                if label.is_empty() {
                    short_id(id)
                } else {
                    label.to_string()
                }
            );
            Ok(0)
        }
        "remove" | "rm" => {
            let needle = pos.get(1).context("Usage: host remove <ID_OR_LABEL>")?;
            if !cfg.remove_saved_host(needle) {
                bail!("saved host '{needle}' not found");
            }
            save_config_and_sync_daemon(&cfg).await?;
            println!("Removed saved host '{needle}'");
            Ok(0)
        }
        other => bail!("unknown host action '{other}' (expected list|add|remove)"),
    }
}

async fn run_config_cmd(rest: &[String]) -> anyhow::Result<i32> {
    let pos: Vec<&str> = rest
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str)
        .collect();
    let action = pos.first().copied().unwrap_or("get");
    let cfg_path = DeskAppConfig::config_file_path();
    let mut cfg = DeskAppConfig::load_or_default(&cfg_path);

    match action {
        "get" | "show" => {
            println!("{}", serde_json::to_string_pretty(&cfg)?);
            Ok(0)
        }
        "set" => {
            let key = pos
                .get(1)
                .copied()
                .context("Usage: config set <KEY> <VALUE>")?;
            let val = pos
                .get(2)
                .copied()
                .context("Usage: config set <KEY> <VALUE>")?;
            let parse_bool = |v: &str| -> anyhow::Result<bool> {
                match v.to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" | "on" => Ok(true),
                    "false" | "0" | "no" | "off" => Ok(false),
                    _ => bail!("invalid boolean value '{v}'"),
                }
            };
            match key {
                "device_name" => cfg.device_name = val.to_string(),
                "relay_url" => cfg.relay_url = val.to_string(),
                "relay_token" => cfg.relay_token = val.to_string(),
                "allow_relay_fallback" => cfg.allow_relay_fallback = parse_bool(val)?,
                "allow_relay_media" => cfg.allow_relay_media = parse_bool(val)?,
                "auto_start_host" => cfg.auto_start_host = parse_bool(val)?,
                "enable_virtual_display" => cfg.enable_virtual_display = parse_bool(val)?,
                "match_viewer_resolution" => cfg.match_viewer_resolution = parse_bool(val)?,
                "allow_port_forward" => {
                    cfg.tunnel_capabilities.allow_port_forward = parse_bool(val)?
                }
                "allow_lan_forward_targets" => {
                    cfg.tunnel_capabilities.allow_lan_forward_targets = parse_bool(val)?
                }
                "allow_remote_terminal" => {
                    cfg.tunnel_capabilities.allow_remote_terminal = parse_bool(val)?
                }
                "allow_file_transfer" => {
                    cfg.tunnel_capabilities.allow_file_transfer = parse_bool(val)?
                }
                "allow_power_control" => cfg.allow_power_control = parse_bool(val)?,
                "lock_on_disconnect" => cfg.lock_on_disconnect = parse_bool(val)?,
                "idle_timeout_mins" => cfg.idle_timeout_mins = val.parse()?,
                "socks5_bind_port" => cfg.socks5_bind_port = val.parse()?,
                "target_fps" => cfg.target_fps = val.parse()?,
                "quality_preset" => {
                    cfg.quality_preset = match val.to_ascii_lowercase().as_str() {
                        "sharp" | "coding" | "codingsharp" => QualityPreset::CodingSharp,
                        "smooth" => QualityPreset::Smooth,
                        "saver" | "bandwidth" | "bandwidthsaver" => QualityPreset::BandwidthSaver,
                        _ => bail!("expected sharp|smooth|saver"),
                    };
                }
                "privacy_auto_enable" => {
                    cfg.privacy_screensaver.auto_enable_on_connect = parse_bool(val)?
                }
                "privacy_block_input" => {
                    cfg.privacy_screensaver.block_local_input = parse_bool(val)?
                }
                "privacy_mode" => cfg.privacy_screensaver.mode = val.to_string(),
                "privacy_title" => cfg.privacy_screensaver.title = val.to_string(),
                "privacy_subtitle" => cfg.privacy_screensaver.subtitle = val.to_string(),
                "privacy_image_path" => cfg.privacy_screensaver.image_path = val.to_string(),
                other => bail!("unknown config key '{other}'"),
            }
            save_config_and_sync_daemon(&cfg).await?;
            println!("Updated {key} = {val}");
            Ok(0)
        }
        other => bail!("unknown config action '{other}' (expected get|set)"),
    }
}

fn run_service_cmd(rest: &[String]) -> anyhow::Result<i32> {
    let mut json = false;
    let mut host_exe: Option<PathBuf> = None;
    let mut pos: Vec<String> = Vec::new();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--host-exe" => host_exe = Some(PathBuf::from(next_val(&mut it, "--host-exe")?)),
            _ if arg.starts_with('-') => bail!("unknown option for `service`: {arg}"),
            _ => pos.push(arg.clone()),
        }
    }
    let action = pos.first().map(String::as_str).unwrap_or("status");
    match action {
        "status" => {
            let st = query_host_service_status();
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "platform": st.platform,
                        "installed": st.installed,
                        "unit_or_task": st.unit_or_task,
                        "detail": st.detail,
                    })
                );
            } else {
                println!(
                    "Background Service ({}): {} [{}] — {}",
                    st.platform,
                    if st.installed {
                        "INSTALLED"
                    } else {
                        "NOT INSTALLED"
                    },
                    st.unit_or_task,
                    st.detail
                );
            }
            Ok(0)
        }
        "install" => {
            let exe = match host_exe {
                Some(p) => p,
                None => locate_sibling_host_exe()?,
            };
            let msg = install_host_service(&exe)?;
            println!("{msg}");
            Ok(0)
        }
        "uninstall" => {
            let msg = uninstall_host_service()?;
            println!("{msg}");
            Ok(0)
        }
        other => bail!("unknown service action '{other}' (expected status|install|uninstall)"),
    }
}

fn parse_target_and_args(
    rest: &[String],
    cmd_name: &str,
) -> anyhow::Result<(TunnelCommonOpts, Vec<String>, bool, bool)> {
    let mut common = TunnelCommonOpts::default();
    let mut pos = Vec::new();
    let mut json = false;
    let mut recursive = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "-r" | "--recursive" => recursive = true,
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `{cmd_name}`: {flag}");
                }
            }
            val => {
                if common.target.is_empty() {
                    common.target = val.to_string();
                } else {
                    pos.push(val.to_string());
                }
            }
        }
    }
    if common.target.trim().is_empty() {
        bail!("missing <TARGET> for `{cmd_name}`");
    }
    Ok((common, pos, json, recursive))
}

async fn run_fs_ls(rest: &[String]) -> anyhow::Result<i32> {
    let (common, pos, json, _) = parse_target_and_args(rest, "ls")?;
    let path = pos.first().cloned().unwrap_or_else(|| "~".to_string());
    let (ep, client) = connect_tunnel_client(&common).await?;
    let listing = client.fs_list(path).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&listing)?);
    } else {
        println!("Directory: {}", listing.resolved_path);
        for e in &listing.entries {
            let kind = if e.is_dir { "DIR " } else { "FILE" };
            println!("  [{kind}] {:>12}  {}", e.size_bytes, e.name);
        }
    }
    client.close();
    ep.close().await;
    Ok(0)
}

async fn run_fs_mkdir(rest: &[String]) -> anyhow::Result<i32> {
    let (common, pos, _, _) = parse_target_and_args(rest, "mkdir")?;
    let path = pos
        .first()
        .cloned()
        .context("Usage: mkdir <TARGET> <REMOTE_PATH>")?;
    let (ep, client) = connect_tunnel_client(&common).await?;
    client.fs_mkdir(path.clone()).await?;
    println!("Created directory: {path}");
    client.close();
    ep.close().await;
    Ok(0)
}

async fn run_fs_rm(rest: &[String]) -> anyhow::Result<i32> {
    let (common, pos, _, recursive) = parse_target_and_args(rest, "rm")?;
    let path = pos
        .first()
        .cloned()
        .context("Usage: rm <TARGET> <REMOTE_PATH> [-r]")?;
    let (ep, client) = connect_tunnel_client(&common).await?;
    client.fs_remove(path.clone(), recursive).await?;
    println!("Removed: {path}");
    client.close();
    ep.close().await;
    Ok(0)
}

async fn run_fs_mv(rest: &[String]) -> anyhow::Result<i32> {
    let (common, pos, _, _) = parse_target_and_args(rest, "mv")?;
    if pos.len() < 2 {
        bail!("Usage: mv <TARGET> <FROM_PATH> <TO_PATH>");
    }
    let (ep, client) = connect_tunnel_client(&common).await?;
    client.fs_rename(pos[0].clone(), pos[1].clone()).await?;
    println!("Moved: {} -> {}", pos[0], pos[1]);
    client.close();
    ep.close().await;
    Ok(0)
}

async fn run_ping(rest: &[String]) -> anyhow::Result<i32> {
    let mut common = TunnelCommonOpts::default();
    let mut count = 1u32;
    let mut json = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "-c" | "--count" => count = next_val(&mut it, arg)?.parse()?,
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `ping`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected arg: {pos}");
                }
            }
        }
    }
    if common.target.is_empty() {
        bail!("Usage: aether-viewer ping <TARGET> [-c COUNT] [--json]");
    }
    let (ep, client) = connect_tunnel_client(&common).await?;
    let mut results = Vec::new();
    for seq in 1..=count.max(1) {
        let (resp, rtt_ms) = client.ping().await?;
        let metrics = client.link_metrics();
        if !json {
            println!(
                "pong seq={seq} device={} os={:?} path={:?} rtt={:.1}ms privacy={}",
                resp.device_name, resp.os, metrics.path_mode, rtt_ms, resp.privacy_active
            );
        }
        results.push(serde_json::json!({
            "seq": seq,
            "device_name": resp.device_name,
            "os": format!("{:?}", resp.os),
            "path_mode": format!("{:?}", metrics.path_mode),
            "rtt_ms": rtt_ms,
            "privacy_active": resp.privacy_active,
        }));
        if seq < count {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&results)?);
    }
    client.close();
    ep.close().await;
    Ok(0)
}

async fn run_online_probe(rest: &[String]) -> anyhow::Result<i32> {
    let mut json = false;
    let mut timeout_secs = 6u64;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--timeout" => timeout_secs = next_val(&mut it, "--timeout")?.parse()?,
            other => bail!("unknown option for `online`: {other}"),
        }
    }
    let cfg = DeskAppConfig::load_or_default(&DeskAppConfig::config_file_path());
    if cfg.saved_hosts.is_empty() {
        println!("No saved hosts configured.");
        return Ok(0);
    }

    let mut handles = Vec::new();
    for host in cfg.saved_hosts {
        let h = host.clone();
        handles.push(tokio::spawn(async move {
            let mut opts = TunnelCommonOpts {
                target: h.id.clone(),
                no_mux: true,
                timeout_secs,
                ..Default::default()
            };
            if let Ok(sock) = h.direct_addr.trim().parse::<SocketAddr>() {
                opts.direct_addrs.push(sock);
            }
            let started = std::time::Instant::now();
            match connect_tunnel_client(&opts).await {
                Ok((ep, client)) => {
                    let ping_res =
                        tokio::time::timeout(Duration::from_secs(3), client.ping()).await;
                    let metrics = client.link_metrics();
                    client.close();
                    ep.close().await;
                    match ping_res {
                        Ok(Ok((resp, rtt_ms))) => serde_json::json!({
                            "label": h.label,
                            "id": h.id,
                            "online": true,
                            "rtt_ms": rtt_ms,
                            "connect_ms": started.elapsed().as_millis() as u64,
                            "os": format!("{:?}", resp.os),
                            "path_mode": format!("{:?}", metrics.path_mode),
                            "privacy_active": resp.privacy_active,
                        }),
                        _ => serde_json::json!({
                            "label": h.label,
                            "id": h.id,
                            "online": true,
                            "rtt_ms": metrics.rtt_ms,
                            "connect_ms": started.elapsed().as_millis() as u64,
                            "path_mode": format!("{:?}", metrics.path_mode),
                        }),
                    }
                }
                Err(e) => serde_json::json!({
                    "label": h.label,
                    "id": h.id,
                    "online": false,
                    "error": e.to_string(),
                }),
            }
        }));
    }

    let mut rows = Vec::new();
    for h in handles {
        if let Ok(v) = h.await {
            rows.push(v);
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else {
        for r in &rows {
            let label = r["label"].as_str().unwrap_or("-");
            let online = r["online"].as_bool().unwrap_or(false);
            if online {
                let rtt = r["rtt_ms"].as_f64().unwrap_or(0.0);
                let path = r["path_mode"].as_str().unwrap_or("?");
                println!("  [ONLINE ] {:<20} rtt={:.1}ms path={}", label, rtt, path);
            } else {
                println!(
                    "  [OFFLINE] {:<20} ({})",
                    label,
                    r["error"].as_str().unwrap_or("unreachable")
                );
            }
        }
    }
    Ok(0)
}

fn run_wol(rest: &[String]) -> anyhow::Result<i32> {
    let target = rest
        .first()
        .context("Usage: aether-viewer wol <SAVED_HOST_LABEL_OR_MAC>")?;
    let cfg = DeskAppConfig::load_or_default(&DeskAppConfig::config_file_path());
    let mac = cfg
        .saved_hosts
        .iter()
        .find(|h| h.label.eq_ignore_ascii_case(target) || h.id.eq_ignore_ascii_case(target))
        .map(|h| h.mac_address.clone())
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| target.clone());
    send_wol_magic_packet(&mac)?;
    println!("Sent Wake-on-LAN magic packet to MAC {mac}");
    Ok(0)
}

async fn run_socks5(rest: &[String]) -> anyhow::Result<i32> {
    let mut common = TunnelCommonOpts::default();
    let mut bind: SocketAddr = "127.0.0.1:1080".parse().unwrap();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--bind" | "-b" => bind = next_val(&mut it, arg)?.parse()?,
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `socks5`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected arg: {pos}");
                }
            }
        }
    }
    if common.target.is_empty() {
        bail!("Usage: aether-viewer socks5 <TARGET> [--bind 127.0.0.1:1080]");
    }
    let (ep, client) = connect_tunnel_client(&common).await?;
    let handle = start_socks5_proxy(client.clone(), bind).await?;
    eprintln!(
        "SOCKS5 dynamic proxy listening on socks5://{} ---> remote {}",
        handle.bound_addr,
        client.remote_id()
    );
    eprintln!("Press Ctrl+C to stop.");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = client.closed() => {}
    }
    handle.stop();
    client.close();
    ep.close().await;
    Ok(0)
}

async fn run_ssh_proxy(rest: &[String]) -> anyhow::Result<i32> {
    let mut common = TunnelCommonOpts::default();
    let mut host = "127.0.0.1".to_string();
    let mut port = 22u16;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--host" => host = next_val(&mut it, "--host")?,
            "--port" | "-p" => port = next_val(&mut it, arg)?.parse()?,
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `ssh-proxy`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected arg: {pos}");
                }
            }
        }
    }
    if common.target.is_empty() {
        bail!("Usage: aether-viewer ssh-proxy <TARGET> [--host 127.0.0.1] [--port 22]");
    }
    let (ep, client) = connect_tunnel_client(&common).await?;
    run_ssh_proxy_stdio(&client, &host, port).await?;
    client.close();
    ep.close().await;
    Ok(0)
}

async fn run_privacy(rest: &[String]) -> anyhow::Result<i32> {
    let mut common = TunnelCommonOpts::default();
    let mut action = String::new();
    let mut mode_str = "black".to_string();
    let mut color_rgb = [10u8, 14u8, 24u8];
    let mut title = "AetherDesk 远程办公保护中".to_string();
    let mut subtitle =
        "已启用防窥屏 · 按 Ctrl+Alt+Shift+Esc (Mac: Ctrl+Opt+Cmd+Esc) 可紧急解除".to_string();
    let mut image_path: Option<PathBuf> = None;
    let mut fit = PrivacyScreenFit::Cover;
    let mut block_input = false;
    let mut json = false;

    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--mode" => mode_str = next_val(&mut it, "--mode")?,
            "--color" => {
                let raw = next_val(&mut it, "--color")?;
                let parts: Vec<u8> = raw
                    .split(',')
                    .filter_map(|p| p.trim().parse::<u8>().ok())
                    .collect();
                if parts.len() == 3 {
                    color_rgb = [parts[0], parts[1], parts[2]];
                }
            }
            "--title" => {
                title = next_val(&mut it, "--title")?;
                mode_str = "text".to_string();
            }
            "--subtitle" => subtitle = next_val(&mut it, "--subtitle")?,
            "--image" => {
                image_path = Some(PathBuf::from(next_val(&mut it, "--image")?));
                mode_str = "image".to_string();
            }
            "--fit" => {
                fit = match next_val(&mut it, "--fit")?.to_ascii_lowercase().as_str() {
                    "contain" => PrivacyScreenFit::Contain,
                    "stretch" => PrivacyScreenFit::Stretch,
                    "center" => PrivacyScreenFit::Center,
                    _ => PrivacyScreenFit::Cover,
                };
            }
            "--block-input" => block_input = true,
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `privacy`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else if action.is_empty() {
                    action = pos.to_string();
                } else {
                    bail!("unexpected arg: {pos}");
                }
            }
        }
    }
    if common.target.is_empty() || action.is_empty() {
        bail!("Usage: aether-viewer privacy <TARGET> on|off [--mode black|color|text|image] [--title TEXT] [--image PATH] [--block-input]");
    }
    let enabled = match action.to_ascii_lowercase().as_str() {
        "on" | "enable" | "true" => true,
        "off" | "disable" | "false" => false,
        other => bail!("expected `on` or `off`, got `{other}`"),
    };

    let mode = if !enabled {
        PrivacyScreenMode::SolidBlack
    } else {
        match mode_str.to_ascii_lowercase().as_str() {
            "color" => PrivacyScreenMode::CustomColor {
                r: color_rgb[0],
                g: color_rgb[1],
                b: color_rgb[2],
            },
            "text" => PrivacyScreenMode::CustomText {
                title,
                subtitle,
                bg_rgb: color_rgb,
                fg_rgb: [226, 232, 240],
            },
            "image" => {
                let p = image_path.context("--mode image requires --image <PATH>")?;
                let (w, h, qoi_rgba) = encode_image_file_to_privacy_qoi(&p)?;
                PrivacyScreenMode::CustomImage {
                    width: w,
                    height: h,
                    qoi_rgba,
                    fit,
                }
            }
            _ => PrivacyScreenMode::SolidBlack,
        }
    };

    let (ep, client) = connect_tunnel_client(&common).await?;
    let status = client
        .set_privacy_screen(PrivacyScreenConfig {
            enabled,
            mode,
            block_local_input: block_input,
        })
        .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&status)?);
    } else {
        println!(
            "Privacy Screen: active={} block_input={} mode='{}' err={:?}",
            status.active, status.blocking_local_input, status.mode_summary, status.error
        );
    }
    client.close();
    ep.close().await;
    Ok(if status.error.is_some() { 1 } else { 0 })
}

async fn run_power(rest: &[String]) -> anyhow::Result<i32> {
    let (common, pos, _, _) = parse_target_and_args(rest, "power")?;
    let act_str = pos
        .first()
        .map(String::as_str)
        .context("Usage: aether-viewer power <TARGET> lock|sleep|restart|shutdown")?;
    let action = match act_str.to_ascii_lowercase().as_str() {
        "lock" => RemotePowerAction::LockScreen,
        "sleep" => RemotePowerAction::Sleep,
        "restart" | "reboot" => RemotePowerAction::Restart,
        "shutdown" | "poweroff" => RemotePowerAction::Shutdown,
        other => bail!("unknown power action '{other}' (expected lock|sleep|restart|shutdown)"),
    };
    let (ep, client) = connect_tunnel_client(&common).await?;
    let msg = client.power_action(action).await?;
    println!("Power action executed: {msg}");
    client.close();
    ep.close().await;
    Ok(0)
}

async fn run_audit(rest: &[String]) -> anyhow::Result<i32> {
    let mut common = TunnelCommonOpts::default();
    let mut limit = 50u32;
    let mut json = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--limit" | "-n" => limit = next_val(&mut it, arg)?.parse()?,
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `audit`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected arg: {pos}");
                }
            }
        }
    }

    let entries = if common.target.is_empty() {
        read_recent_audit_entries(&DeskAppConfig::audit_log_file_path(), limit as usize)
    } else {
        let (ep, client) = connect_tunnel_client(&common).await?;
        let res = client.query_audit(limit).await?;
        client.close();
        ep.close().await;
        res
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else if entries.is_empty() {
        println!("No audit entries found.");
    } else {
        for e in &entries {
            println!(
                "  [{}] ts={} peer={} action={} detail={}",
                if e.allowed { "OK  " } else { "DENY" },
                e.timestamp_unix_ms,
                e.peer_id,
                e.action,
                e.detail
            );
        }
    }
    Ok(0)
}

fn run_pair_uri(rest: &[String]) -> anyhow::Result<i32> {
    let json = rest.iter().any(|a| a == "--json");
    let cfg = DeskAppConfig::load_or_default(&DeskAppConfig::config_file_path());
    let key = DeskAppConfig::load_or_create_device_key(&DeskAppConfig::key_file_path())?;
    let invite = PairInvite {
        endpoint_id: key.public().to_string(),
        device_name: cfg.effective_device_name(),
        relay_url: cfg.relay_url.clone(),
        backup_relays: cfg.backup_relay_urls.clone(),
        ..Default::default()
    };
    let uri = invite.to_uri();
    if json {
        println!(
            "{}",
            serde_json::json!({
                "uri": uri,
                "endpoint_id": invite.endpoint_id,
                "device_name": invite.device_name,
                "relay_url": invite.relay_url,
            })
        );
    } else {
        println!("{uri}");
    }
    Ok(0)
}

async fn run_pair_import(rest: &[String]) -> anyhow::Result<i32> {
    let uri = rest
        .first()
        .context("Usage: aether-viewer pair-import <aether://pair?...>")?;
    let invite = PairInvite::parse_uri(uri)?;
    let cfg_path = DeskAppConfig::config_file_path();
    let mut cfg = DeskAppConfig::load_or_default(&cfg_path);
    cfg.upsert_saved_host(&invite.endpoint_id, &invite.device_name, "");
    cfg.adopt_invite_relays(&invite);
    save_config_and_sync_daemon(&cfg).await?;
    println!(
        "Imported host '{}' ({})",
        invite.device_name, invite.endpoint_id
    );
    Ok(0)
}
