use std::io::{self, Write as _};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use aether_core::mux::{
    mux_endpoint_path, read_persisted_mux_tasks, send_mux_request, serve_mux_daemon_with_lock,
    MuxDaemonLock, MuxEvent, MuxRequest, MuxTaskRecord,
};
use aether_core::protocol::tunnel::{ExecEvent, ExecRequest, PtyOpenRequest, PtyServerMessage};
use aether_core::transport::identity::{load_or_generate_secret_key, parse_endpoint_id};
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::session::TransportConfig;
use aether_core::transport::{EndpointAddr, RelayUrl, SecretKey};
use aether_core::tunnel::{contains_dsr_cursor_query, TunnelClient};
use anyhow::{bail, Context};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{self, disable_raw_mode, enable_raw_mode};
use serde::Deserialize;

/// Subset of `AetherDesk`'s `app-config.json` used for zero-boilerplate CLI auto-discovery.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct DeskConfigPreview {
    relay_url: String,
    backup_relay_urls: Vec<String>,
    relay_from_invite: bool,
    relay_token: String,
    allow_relay_fallback: Option<bool>,
    saved_hosts: Vec<DeskHostEntry>,
    allowed_peers: Vec<DeskPeerEntry>,
}

#[derive(Debug, Deserialize)]
struct DeskHostEntry {
    id: String,
    label: String,
    #[serde(default)]
    direct_addr: String,
}

#[derive(Debug, Deserialize)]
struct DeskPeerEntry {
    id: String,
    label: String,
}

#[derive(Debug, Clone)]
pub struct TunnelCommonOpts {
    pub target: String,
    pub key_file: Option<PathBuf>,
    pub use_device_key: bool,
    pub direct_addrs: Vec<SocketAddr>,
    pub relay_urls: Vec<String>,
    pub relay_token: Option<String>,
    pub loopback: bool,
    pub no_auto_config: bool,
    pub no_mux: bool,
    pub timeout_secs: u64,
}

impl Default for TunnelCommonOpts {
    fn default() -> Self {
        Self {
            target: String::new(),
            key_file: None,
            use_device_key: false,
            direct_addrs: Vec::new(),
            relay_urls: Vec::new(),
            relay_token: None,
            loopback: false,
            no_auto_config: false,
            no_mux: false,
            timeout_secs: 20,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LocalForwardSpec {
    pub listen_addr: SocketAddr,
    pub target_host: String,
    pub target_port: u16,
}

#[derive(Debug, Clone)]
pub struct ReverseForwardSpec {
    pub remote_port: u16,
    pub local_target: SocketAddr,
}

#[derive(Debug)]
pub enum TunnelSubcommand {
    Version {
        target: Option<TunnelCommonOpts>,
        json: bool,
    },
    Update {
        check_only: bool,
        relaunch_override: Option<aether_core::updater::UpdateRelaunchMode>,
        manifest_url: Option<String>,
        json: bool,
    },
    RemoteUpdate {
        common: TunnelCommonOpts,
        from_source: bool,
        repo_path: Option<String>,
        manifest_url: Option<String>,
    },
    InitCliKey {
        json: bool,
    },
    Probe(crate::probe::ProbeOpts),
    Info {
        common: TunnelCommonOpts,
        json: bool,
    },
    Exec {
        common: TunnelCommonOpts,
        command: String,
        args: Vec<String>,
        cwd: Option<String>,
        json: bool,
    },
    Shell {
        common: TunnelCommonOpts,
        shell: Option<String>,
        cwd: Option<String>,
    },
    Forward {
        common: TunnelCommonOpts,
        local_forwards: Vec<LocalForwardSpec>,
        reverse_forwards: Vec<ReverseForwardSpec>,
    },
    Push {
        common: TunnelCommonOpts,
        local_path: PathBuf,
        remote_path: String,
        overwrite: bool,
        background: bool,
        request_key: Option<String>,
        json: bool,
    },
    Pull {
        common: TunnelCommonOpts,
        remote_path: String,
        local_path: PathBuf,
        background: bool,
        request_key: Option<String>,
        json: bool,
    },
    MuxDaemon {
        common: TunnelCommonOpts,
        socket_path: PathBuf,
        idle_secs: u64,
    },
    MuxStop {
        common: TunnelCommonOpts,
        json: bool,
    },
    MuxTasks {
        common: TunnelCommonOpts,
        json: bool,
    },
    MuxTask {
        common: TunnelCommonOpts,
        task_id: String,
        json: bool,
    },
    MuxCancel {
        common: TunnelCommonOpts,
        task_id: String,
        json: bool,
    },
}

pub fn is_tunnel_subcommand(arg: &str) -> bool {
    matches!(
        arg,
        "version"
            | "--version"
            | "-V"
            | "update"
            | "remote-update"
            | "init-cli-key"
            | "info"
            | "probe"
            | "exec"
            | "shell"
            | "forward"
            | "push"
            | "pull"
            | "mux-daemon"
            | "mux-stop"
            | "mux-tasks"
            | "transfers"
            | "mux-task"
            | "transfer"
            | "mux-cancel"
            | "transfer-cancel"
    )
}

pub fn parse_tunnel_subcommand(args: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let sub = args
        .first()
        .map(String::as_str)
        .context("missing subcommand")?;
    let rest = &args[1..];

    match sub {
        "version" | "--version" | "-V" => parse_version(rest),
        "update" => parse_update(rest),
        "remote-update" => parse_remote_update(rest),
        "init-cli-key" => {
            let json = rest.iter().any(|a| a == "--json");
            Ok(TunnelSubcommand::InitCliKey { json })
        }
        "info" => parse_info(rest),
        "probe" => parse_probe(rest),
        "exec" => parse_exec(rest),
        "shell" => parse_shell(rest),
        "forward" => parse_forward(rest),
        "push" => parse_push(rest),
        "pull" => parse_pull(rest),
        "mux-daemon" => parse_mux_daemon(rest),
        "mux-stop" => parse_mux_stop(rest),
        "mux-tasks" | "transfers" => parse_mux_tasks(rest),
        "mux-task" | "transfer" => parse_mux_task(rest),
        "mux-cancel" | "transfer-cancel" => parse_mux_cancel(rest),
        other => bail!("unknown tunnel subcommand: {other}"),
    }
}

fn parse_version(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut json = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `version`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    let target = if common.target.is_empty() {
        None
    } else {
        Some(common)
    };
    Ok(TunnelSubcommand::Version { target, json })
}

fn parse_update(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut check_only = false;
    let mut relaunch_override: Option<aether_core::updater::UpdateRelaunchMode> = None;
    let mut manifest_url = None;
    let mut json = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--check" => check_only = true,
            "--restart-gui" => {
                relaunch_override = Some(aether_core::updater::UpdateRelaunchMode::Gui)
            }
            "--restart-daemon" => {
                relaunch_override = Some(aether_core::updater::UpdateRelaunchMode::HeadlessDaemon)
            }
            "--no-restart" => {
                relaunch_override = Some(aether_core::updater::UpdateRelaunchMode::None)
            }
            "--json" => json = true,
            "--manifest-url" => manifest_url = Some(next_slice(&mut it, "--manifest-url")?),
            "-h" | "--help" => {
                println!(
                    "Usage: aether-viewer update [--check] [--restart-gui | --restart-daemon | --no-restart] [--manifest-url URL] [--json]"
                );
                std::process::exit(0);
            }
            other => bail!("unknown option for `update`: {other}"),
        }
    }
    Ok(TunnelSubcommand::Update {
        check_only,
        relaunch_override,
        manifest_url,
        json,
    })
}

fn parse_remote_update(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut from_source = false;
    let mut repo_path = None;
    let mut manifest_url = None;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--from-source" => from_source = true,
            "--repo" => repo_path = Some(next_slice(&mut it, "--repo")?),
            "--manifest-url" => manifest_url = Some(next_slice(&mut it, "--manifest-url")?),
            "-h" | "--help" => {
                println!(
                    "Usage: aether-viewer remote-update <TARGET> [--from-source] [--repo PATH] [--manifest-url URL]"
                );
                std::process::exit(0);
            }
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `remote-update`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    ensure_target(&common)?;
    Ok(TunnelSubcommand::RemoteUpdate {
        common,
        from_source,
        repo_path,
        manifest_url,
    })
}

fn parse_probe(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut duration_secs = 4u64;
    let mut json = false;
    let mut expect_direct = false;
    let mut expect_cursor = false;
    let mut test_pointer = false;
    let mut test_clipboard: Option<String> = None;
    let mut test_display_switch = false;
    let mut display_target_id: Option<u32> = None;
    let mut test_audio = false;
    let mut test_reconnect = false;

    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--duration" => {
                let raw = next_slice(&mut it, "--duration")?;
                duration_secs = raw.parse().context("invalid --duration seconds")?;
            }
            "--expect-direct" => expect_direct = true,
            "--expect-cursor" => expect_cursor = true,
            "--test-pointer" => test_pointer = true,
            "--test-clipboard" => {
                test_clipboard = Some(next_slice(&mut it, "--test-clipboard")?);
            }
            "--test-display-switch" => test_display_switch = true,
            "--display" => {
                let raw = next_slice(&mut it, "--display")?;
                display_target_id = Some(raw.parse().context("invalid --display display id")?);
                test_display_switch = true;
            }
            "--test-audio" => test_audio = true,
            "--test-reconnect" => test_reconnect = true,
            "-h" | "--help" => {
                println!(
                    "Usage: aether-viewer probe <TARGET> [--duration SECS] [--expect-direct] \
                     [--expect-cursor] [--test-pointer] [--test-clipboard TEXT] \
                     [--test-display-switch] [--display DISPLAY_ID] [--test-audio] \
                     [--test-reconnect] [--json]"
                );
                std::process::exit(0);
            }
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `probe`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    ensure_target(&common)?;
    Ok(TunnelSubcommand::Probe(crate::probe::ProbeOpts {
        common,
        duration_secs,
        json,
        expect_direct,
        expect_cursor,
        test_pointer,
        test_clipboard,
        test_display_switch,
        display_target_id,
        test_audio,
        test_reconnect,
    }))
}

pub(crate) fn parse_common_flag(
    flag: &str,
    it: &mut std::slice::Iter<'_, String>,
    common: &mut TunnelCommonOpts,
) -> anyhow::Result<bool> {
    match flag {
        "--key-file" => {
            common.key_file = Some(PathBuf::from(next_slice(it, flag)?));
            Ok(true)
        }
        "--use-device-key" => {
            common.use_device_key = true;
            Ok(true)
        }
        "--connect" | "--target" => {
            common.target = next_slice(it, flag)?;
            Ok(true)
        }
        "--direct-addr" => {
            let raw = next_slice(it, flag)?;
            common.direct_addrs.push(
                raw.parse()
                    .with_context(|| format!("invalid socket addr: {raw}"))?,
            );
            Ok(true)
        }
        "--relay-url" => {
            common.relay_urls.push(next_slice(it, flag)?);
            Ok(true)
        }
        "--relay-token" => {
            common.relay_token = Some(next_slice(it, flag)?);
            Ok(true)
        }
        "--loopback" => {
            common.loopback = true;
            Ok(true)
        }
        "--no-auto-config" => {
            common.no_auto_config = true;
            Ok(true)
        }
        "--no-mux" => {
            common.no_mux = true;
            Ok(true)
        }
        "--timeout" => {
            let raw = next_slice(it, flag)?;
            common.timeout_secs = raw.parse().context("invalid --timeout seconds")?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn next_slice(it: &mut std::slice::Iter<'_, String>, flag: &str) -> anyhow::Result<String> {
    it.next()
        .cloned()
        .with_context(|| format!("missing value for {flag}"))
}

fn parse_info(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut json = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "-h" | "--help" => {
                println!(
                    "Usage: aether-viewer info <TARGET_ID_OR_LABEL> [--json] \
                     [--key-file PATH] [--direct-addr IP:PORT] [--relay-url URL] \
                     [--relay-token TOKEN] [--loopback]"
                );
                std::process::exit(0);
            }
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `info`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    ensure_target(&common)?;
    Ok(TunnelSubcommand::Info { common, json })
}

fn parse_exec(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut cwd: Option<String> = None;
    let mut json = false;
    let mut cmd_tokens: Vec<String> = Vec::new();
    let mut after_double_dash = false;

    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        if after_double_dash {
            cmd_tokens.push(arg.clone());
            continue;
        }
        match arg.as_str() {
            "--" => after_double_dash = true,
            "--cwd" => cwd = Some(next_slice(&mut it, "--cwd")?),
            "--json" => json = true,
            "-h" | "--help" => {
                println!(
                    "Usage: aether-viewer exec <TARGET_ID_OR_LABEL> [--cwd DIR] [--json] \
                     [--key-file PATH] [--direct-addr IP:PORT] [--relay-url URL] \
                     [--relay-token TOKEN] [--loopback] -- <COMMAND...>\n\
                     Example: aether-viewer exec MacBook-Pro -- \"uname -a && git status -s\""
                );
                std::process::exit(0);
            }
            flag if flag.starts_with('-') && cmd_tokens.is_empty() => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `exec`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    cmd_tokens.push(pos.to_string());
                }
            }
        }
    }
    ensure_target(&common)?;
    if cmd_tokens.is_empty() {
        bail!("missing command to execute (example: aether-viewer exec <TARGET> -- uname -a)");
    }

    let (command, args) = if cmd_tokens.len() == 1 {
        // Single string executed through remote OS shell (supports pipes, &&, redirects)
        (cmd_tokens.remove(0), Vec::new())
    } else {
        // Multi-token invocation joined into a shell command when `--` wasn't explicit, or direct argv
        let prog = cmd_tokens.remove(0);
        (prog, cmd_tokens)
    };

    Ok(TunnelSubcommand::Exec {
        common,
        command,
        args,
        cwd,
        json,
    })
}

fn parse_shell(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut shell: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--shell" => shell = Some(next_slice(&mut it, "--shell")?),
            "--cwd" => cwd = Some(next_slice(&mut it, "--cwd")?),
            "-h" | "--help" => {
                println!(
                    "Usage: aether-viewer shell <TARGET_ID_OR_LABEL> [--cwd DIR] [--shell PATH] \
                     [--key-file PATH] [--direct-addr IP:PORT] [--relay-url URL] \
                     [--relay-token TOKEN] [--loopback]"
                );
                std::process::exit(0);
            }
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `shell`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    ensure_target(&common)?;
    Ok(TunnelSubcommand::Shell { common, shell, cwd })
}

fn parse_forward(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut local_forwards = Vec::new();
    let mut reverse_forwards = Vec::new();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-L" | "--local" => {
                let raw = next_slice(&mut it, arg)?;
                local_forwards.push(parse_local_forward_spec(&raw)?);
            }
            "-R" | "--reverse" => {
                let raw = next_slice(&mut it, arg)?;
                reverse_forwards.push(parse_reverse_forward_spec(&raw)?);
            }
            "-h" | "--help" => {
                println!(
                    "Usage: aether-viewer forward <TARGET_ID_OR_LABEL> \
                     [-L [BIND:]LOCAL_PORT:TARGET_HOST:TARGET_PORT]... \
                     [-R REMOTE_PORT[:LOCAL_HOST]:LOCAL_PORT]... \
                     [--key-file PATH] [--direct-addr IP:PORT] [--relay-url URL] \
                     [--relay-token TOKEN] [--loopback]\n\
                     Examples:\n\
                       aether-viewer forward MacBook-Pro -L 3000:127.0.0.1:3000\n\
                       aether-viewer forward MacBook-Pro -R 18080:127.0.0.1:18080"
                );
                std::process::exit(0);
            }
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `forward`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    ensure_target(&common)?;
    if local_forwards.is_empty() && reverse_forwards.is_empty() {
        bail!("specify at least one -L (local forward) or -R (reverse forward) rule");
    }
    Ok(TunnelSubcommand::Forward {
        common,
        local_forwards,
        reverse_forwards,
    })
}

fn parse_push(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut overwrite = true;
    let mut background = false;
    let mut request_key: Option<String> = None;
    let mut json = false;
    let mut positionals: Vec<String> = Vec::new();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--no-overwrite" => overwrite = false,
            "--background" | "--detach" | "-b" => background = true,
            "--request-key" => request_key = Some(next_slice(&mut it, "--request-key")?),
            "--json" => json = true,
            "-h" | "--help" => {
                println!(
                    "Usage: aether-viewer push <TARGET_ID_OR_LABEL> <LOCAL_FILE> <REMOTE_PATH> \
                     [--no-overwrite] [--background] [--request-key KEY] [--json] \
                     [--key-file PATH] [--direct-addr IP:PORT] \
                     [--relay-url URL] [--relay-token TOKEN] [--loopback]"
                );
                std::process::exit(0);
            }
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `push`: {flag}");
                }
            }
            pos => positionals.push(pos.to_string()),
        }
    }
    if common.target.is_empty() {
        if positionals.len() < 3 {
            bail!("usage: aether-viewer push <TARGET> <LOCAL_FILE> <REMOTE_PATH>");
        }
        common.target = positionals.remove(0);
    }
    if positionals.len() != 2 {
        bail!("usage: aether-viewer push <TARGET> <LOCAL_FILE> <REMOTE_PATH>");
    }
    Ok(TunnelSubcommand::Push {
        common,
        local_path: PathBuf::from(&positionals[0]),
        remote_path: positionals[1].clone(),
        overwrite,
        background,
        request_key,
        json,
    })
}

fn parse_pull(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut background = false;
    let mut request_key: Option<String> = None;
    let mut json = false;
    let mut positionals: Vec<String> = Vec::new();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--background" | "--detach" | "-b" => background = true,
            "--request-key" => request_key = Some(next_slice(&mut it, "--request-key")?),
            "--json" => json = true,
            "-h" | "--help" => {
                println!(
                    "Usage: aether-viewer pull <TARGET_ID_OR_LABEL> <REMOTE_PATH> <LOCAL_FILE> \
                     [--background] [--request-key KEY] [--json] \
                     [--key-file PATH] [--direct-addr IP:PORT] \
                     [--relay-url URL] [--relay-token TOKEN] [--loopback]"
                );
                std::process::exit(0);
            }
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `pull`: {flag}");
                }
            }
            pos => positionals.push(pos.to_string()),
        }
    }
    if common.target.is_empty() {
        if positionals.len() < 3 {
            bail!("usage: aether-viewer pull <TARGET> <REMOTE_PATH> <LOCAL_FILE>");
        }
        common.target = positionals.remove(0);
    }
    if positionals.len() != 2 {
        bail!("usage: aether-viewer pull <TARGET> <REMOTE_PATH> <LOCAL_FILE>");
    }
    Ok(TunnelSubcommand::Pull {
        common,
        remote_path: positionals[0].clone(),
        local_path: PathBuf::from(&positionals[1]),
        background,
        request_key,
        json,
    })
}

fn parse_mux_daemon(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut socket_path: Option<PathBuf> = None;
    let mut idle_secs = 120u64;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--mux-socket" => {
                socket_path = Some(PathBuf::from(next_slice(&mut it, "--mux-socket")?));
            }
            "--idle-secs" => {
                idle_secs = next_slice(&mut it, "--idle-secs")?
                    .parse()
                    .context("invalid --idle-secs")?;
            }
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `mux-daemon`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    ensure_target(&common)?;
    let socket_path = socket_path.unwrap_or_else(|| mux_socket_for_opts(&common));
    Ok(TunnelSubcommand::MuxDaemon {
        common,
        socket_path,
        idle_secs,
    })
}

fn parse_mux_stop(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut json = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `mux-stop`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    ensure_target(&common)?;
    Ok(TunnelSubcommand::MuxStop { common, json })
}

fn parse_mux_tasks(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut json = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `mux-tasks`: {flag}");
                }
            }
            pos => {
                if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    ensure_target(&common)?;
    Ok(TunnelSubcommand::MuxTasks { common, json })
}

fn parse_mux_task(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut json = false;
    let mut task_id: Option<String> = None;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--task-id" => task_id = Some(next_slice(&mut it, "--task-id")?),
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `mux-task`: {flag}");
                }
            }
            pos => {
                if task_id.is_none() {
                    task_id = Some(pos.to_string());
                } else if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    let task_id =
        task_id.context("usage: aether-viewer mux-task <TASK_ID> [--target TARGET] [--json]")?;
    ensure_target(&common)?;
    Ok(TunnelSubcommand::MuxTask {
        common,
        task_id,
        json,
    })
}

fn parse_mux_cancel(rest: &[String]) -> anyhow::Result<TunnelSubcommand> {
    let mut common = TunnelCommonOpts::default();
    let mut json = false;
    let mut task_id: Option<String> = None;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--task-id" => task_id = Some(next_slice(&mut it, "--task-id")?),
            flag if flag.starts_with('-') => {
                if !parse_common_flag(flag, &mut it, &mut common)? {
                    bail!("unknown option for `mux-cancel`: {flag}");
                }
            }
            pos => {
                if task_id.is_none() {
                    task_id = Some(pos.to_string());
                } else if common.target.is_empty() {
                    common.target = pos.to_string();
                } else {
                    bail!("unexpected positional argument: {pos}");
                }
            }
        }
    }
    let task_id = task_id.context("usage: aether-viewer mux-cancel <TASK_ID> [--target TARGET]")?;
    ensure_target(&common)?;
    Ok(TunnelSubcommand::MuxCancel {
        common,
        task_id,
        json,
    })
}

fn print_mux_task(task: &MuxTaskRecord, json: bool) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(task)?);
        return Ok(());
    }
    println!(
        "{}  [{}]  {}  {} -> {}  {}/{}  attempts={}  service={} pid={}",
        task.task_id,
        task.state.as_str(),
        task.kind.as_str(),
        task.local_path,
        task.remote_path,
        task.done_bytes,
        task.total_bytes,
        task.attempts,
        task.service_id,
        task.service_pid
    );
    if let Some(error) = &task.error {
        println!("  error: {error}");
    }
    if let Some(digest) = &task.digest_hex {
        println!("  digest: {digest}");
    }
    Ok(())
}

fn mux_socket_for_opts(common: &TunnelCommonOpts) -> PathBuf {
    let key = format!(
        "{}|{}|{:?}|{:?}|{:?}|{}|{}",
        common.target.trim(),
        common.use_device_key,
        common.key_file,
        common.direct_addrs,
        common.relay_urls,
        common.loopback,
        common.no_auto_config
    );
    mux_endpoint_path(&key)
}

fn resolve_abs_path(p: &PathBuf) -> PathBuf {
    if p.is_absolute() {
        p.clone()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(p)
    } else {
        p.clone()
    }
}

fn spawn_mux_daemon(
    common: &TunnelCommonOpts,
    socket_path: &PathBuf,
) -> Option<std::process::Child> {
    let exe = std::env::current_exe().ok()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("mux-daemon")
        .arg(&common.target)
        .arg("--mux-socket")
        .arg(socket_path)
        .arg("--idle-secs")
        .arg("120")
        .arg("--timeout")
        .arg(common.timeout_secs.to_string());
    if let Some(kf) = &common.key_file {
        cmd.arg("--key-file").arg(kf);
    }
    if common.use_device_key {
        cmd.arg("--use-device-key");
    }
    for addr in &common.direct_addrs {
        cmd.arg("--direct-addr").arg(addr.to_string());
    }
    for url in &common.relay_urls {
        cmd.arg("--relay-url").arg(url);
    }
    if let Some(tok) = &common.relay_token {
        cmd.arg("--relay-token").arg(tok);
    }
    if common.loopback {
        cmd.arg("--loopback");
    }
    if common.no_auto_config {
        cmd.arg("--no-auto-config");
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    cmd.spawn().ok()
}

/// Try executing `req` over a persistent local mux daemon (auto-spawning one on first call).
/// Returns `Ok(true)` if handled by the mux daemon, or `Ok(false)` to fall back to a direct call.
async fn try_mux_request(
    common: &TunnelCommonOpts,
    req: &MuxRequest,
    mut on_event: impl FnMut(MuxEvent),
) -> anyhow::Result<bool> {
    if common.no_mux {
        return Ok(false);
    }
    let sock = mux_socket_for_opts(common);
    if send_mux_request(&sock, req, &mut on_event).await? {
        return Ok(true);
    }

    // No live mux daemon yet: spawn a detached background daemon for this target and wait until
    // its local socket accepts our request (or the daemon exits on error).
    let Some(mut child) = spawn_mux_daemon(common, &sock) else {
        return Ok(false);
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(common.timeout_secs.max(5));
    let mut poll_ms = 5u64;
    while tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(poll_ms)).await;
        if send_mux_request(&sock, req, &mut on_event).await? {
            return Ok(true);
        }
        if let Ok(Some(_status)) = child.try_wait() {
            // Daemon exited before binding (e.g. target unreachable): let direct path report exact error.
            return Ok(false);
        }
        poll_ms = (poll_ms + 5).min(25);
    }
    Ok(false)
}

fn ensure_target(common: &TunnelCommonOpts) -> anyhow::Result<()> {
    if common.target.trim().is_empty() {
        bail!("missing target EndpointId or saved host label");
    }
    Ok(())
}

/// Parse `-L` specifications:
/// - `3000` -> `127.0.0.1:3000 -> 127.0.0.1:3000`
/// - `3000:8080` -> `127.0.0.1:3000 -> 127.0.0.1:8080`
/// - `3000:host:8080` -> `127.0.0.1:3000 -> host:8080`
/// - `0.0.0.0:3000:host:8080` -> `0.0.0.0:3000 -> host:8080`
pub fn parse_local_forward_spec(raw: &str) -> anyhow::Result<LocalForwardSpec> {
    let parts: Vec<&str> = raw.split(':').collect();
    match parts.as_slice() {
        [p] => {
            let port: u16 = p
                .parse()
                .with_context(|| format!("invalid port in -L {raw}"))?;
            Ok(LocalForwardSpec {
                listen_addr: SocketAddr::from(([127, 0, 0, 1], port)),
                target_host: "127.0.0.1".into(),
                target_port: port,
            })
        }
        [lp, tp] => {
            let local_port: u16 = lp
                .parse()
                .with_context(|| format!("invalid local port in -L {raw}"))?;
            let target_port: u16 = tp
                .parse()
                .with_context(|| format!("invalid target port in -L {raw}"))?;
            Ok(LocalForwardSpec {
                listen_addr: SocketAddr::from(([127, 0, 0, 1], local_port)),
                target_host: "127.0.0.1".into(),
                target_port,
            })
        }
        [lp, th, tp] => {
            let local_port: u16 = lp
                .parse()
                .with_context(|| format!("invalid local port in -L {raw}"))?;
            let target_port: u16 = tp
                .parse()
                .with_context(|| format!("invalid target port in -L {raw}"))?;
            Ok(LocalForwardSpec {
                listen_addr: SocketAddr::from(([127, 0, 0, 1], local_port)),
                target_host: (*th).to_string(),
                target_port,
            })
        }
        [bind_ip, lp, th, tp] => {
            let listen_addr: SocketAddr = format!("{bind_ip}:{lp}")
                .parse()
                .with_context(|| format!("invalid bind address in -L {raw}"))?;
            let target_port: u16 = tp
                .parse()
                .with_context(|| format!("invalid target port in -L {raw}"))?;
            Ok(LocalForwardSpec {
                listen_addr,
                target_host: (*th).to_string(),
                target_port,
            })
        }
        _ => bail!("invalid -L spec '{raw}' (expected [BIND:]LOCAL_PORT:TARGET_HOST:TARGET_PORT)"),
    }
}

/// Parse `-R` specifications:
/// - `18080` -> remote `127.0.0.1:18080` -> local `127.0.0.1:18080`
/// - `18080:8080` -> remote `127.0.0.1:18080` -> local `127.0.0.1:8080`
/// - `18080:127.0.0.1:8080` -> remote `127.0.0.1:18080` -> local `127.0.0.1:8080`
pub fn parse_reverse_forward_spec(raw: &str) -> anyhow::Result<ReverseForwardSpec> {
    let parts: Vec<&str> = raw.split(':').collect();
    match parts.as_slice() {
        [p] => {
            let port: u16 = p
                .parse()
                .with_context(|| format!("invalid port in -R {raw}"))?;
            Ok(ReverseForwardSpec {
                remote_port: port,
                local_target: SocketAddr::from(([127, 0, 0, 1], port)),
            })
        }
        [rp, lp] => {
            let remote_port: u16 = rp
                .parse()
                .with_context(|| format!("invalid remote port in -R {raw}"))?;
            let local_port: u16 = lp
                .parse()
                .with_context(|| format!("invalid local port in -R {raw}"))?;
            Ok(ReverseForwardSpec {
                remote_port,
                local_target: SocketAddr::from(([127, 0, 0, 1], local_port)),
            })
        }
        [rp, lh, lp] => {
            let remote_port: u16 = rp
                .parse()
                .with_context(|| format!("invalid remote port in -R {raw}"))?;
            let local_target: SocketAddr = format!("{lh}:{lp}")
                .parse()
                .with_context(|| format!("invalid local target in -R {raw}"))?;
            Ok(ReverseForwardSpec {
                remote_port,
                local_target,
            })
        }
        _ => bail!("invalid -R spec '{raw}' (expected REMOTE_PORT[:LOCAL_HOST]:LOCAL_PORT)"),
    }
}

fn aether_desk_config_dir() -> Option<PathBuf> {
    if std::env::var("AETHER_CONFIG_DIR").is_ok_and(|dir| !dir.trim().is_empty()) {
        return Some(aether_core::app_config::DeskAppConfig::config_dir());
    }
    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return Some(PathBuf::from(appdata).join("AetherDesk"));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("AetherDesk"),
        );
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            return Some(PathBuf::from(xdg).join("aether-desk"));
        }
        if let Some(home) = std::env::var_os("HOME") {
            return Some(PathBuf::from(home).join(".config").join("aether-desk"));
        }
    }
    None
}

/// Shut down any existing local mux daemon matching `opts` before opening a direct
/// `AetherEndpoint` (e.g. `shell`, `forward`, or `--no-mux`) so two local processes do not
/// register the same Ed25519 `EndpointId` simultaneously on the relay server.
async fn stop_conflicting_mux_daemon(opts: &TunnelCommonOpts) {
    let sock = mux_socket_for_opts(opts);
    if !sock.exists() {
        return;
    }
    if matches!(
        send_mux_request(&sock, &MuxRequest::Shutdown, |_| {}).await,
        Ok(true)
    ) {
        for _ in 0..16 {
            if !sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn tunnel_transport(opts: &TunnelCommonOpts, desk: Option<&DeskConfigPreview>) -> TransportConfig {
    // An explicit local-only dial must not upgrade a working localhost
    // stream onto a physical adapter. The loopback transport binds IPv4,
    // so leave mixed candidates, IPv6 and configured relays alone.
    let local_only = opts.no_auto_config
        && opts.relay_urls.is_empty()
        && !opts.direct_addrs.is_empty()
        && opts
            .direct_addrs
            .iter()
            .all(|a| a.ip() == std::net::Ipv4Addr::LOCALHOST);
    if opts.loopback || local_only {
        return TransportConfig::loopback();
    }
    let mut transport = TransportConfig::default();
    if let Some(cfg) = desk.filter(|_| !opts.no_auto_config) {
        transport.allow_relay_fallback = cfg.allow_relay_fallback.unwrap_or(true);
        if opts.relay_urls.is_empty() {
            let urls = std::iter::once(cfg.relay_url.clone())
                .chain(cfg.backup_relay_urls.iter().cloned())
                .collect();
            // An override for a locally configured group must not be sent to an imported group.
            let token = if cfg.relay_from_invite {
                cfg.relay_token.as_str()
            } else {
                opts.relay_token.as_deref().unwrap_or(&cfg.relay_token)
            };
            transport.configure_relays(urls, token);
            return transport;
        }
    }
    transport.configure_relays(
        opts.relay_urls.clone(),
        opts.relay_token.as_deref().unwrap_or_default(),
    );
    transport
}

pub(crate) async fn resolve_and_bind_client(
    opts: &TunnelCommonOpts,
) -> anyhow::Result<(AetherEndpoint, EndpointAddr)> {
    stop_conflicting_mux_daemon(opts).await;
    let desk_dir = if !opts.loopback && !opts.no_auto_config {
        aether_desk_config_dir()
    } else {
        None
    };

    let desk_cfg: Option<DeskConfigPreview> = desk_dir.as_ref().and_then(|dir| {
        let cfg_path = dir.join("app-config.json");
        if !cfg_path.is_file() && !dir.join("app-config.json.bak").is_file() {
            return None;
        }
        let full = aether_core::app_config::DeskAppConfig::load_or_default(&cfg_path);
        Some(DeskConfigPreview {
            relay_url: full.relay_url,
            backup_relay_urls: full.backup_relay_urls,
            relay_from_invite: full.relay_from_invite,
            relay_token: full.relay_token,
            allow_relay_fallback: Some(full.allow_relay_fallback),
            saved_hosts: full
                .saved_hosts
                .into_iter()
                .map(|h| DeskHostEntry {
                    id: h.id,
                    label: h.label,
                    direct_addr: h.direct_addr,
                })
                .collect(),
            allowed_peers: full
                .allowed_peers
                .into_iter()
                .map(|p| DeskPeerEntry {
                    id: p.id,
                    label: p.label,
                })
                .collect(),
        })
    });

    // Resolve identity key:
    //   1. explicit --key-file
    //   2. dedicated AetherDesk `cli.key` (avoids relay EndpointId eviction with running GUI!)
    //   3. fallback AetherDesk `device.key` (zero-config when `cli.key` isn't created yet)
    //   4. ephemeral key
    let secret_key: Option<SecretKey> = if let Some(path) = &opts.key_file {
        Some(load_or_generate_secret_key(path)?)
    } else if let Some(dir) = &desk_dir {
        let cli_key_path = dir.join("cli.key");
        let dev_key_path = dir.join("device.key");
        if !opts.use_device_key && cli_key_path.exists() {
            Some(load_or_generate_secret_key(&cli_key_path)?)
        } else if dev_key_path.exists() {
            Some(load_or_generate_secret_key(&dev_key_path)?)
        } else {
            None
        }
    } else {
        None
    };

    let transport = tunnel_transport(opts, desk_cfg.as_ref());

    // Resolve target EndpointId (raw ID or AetherDesk saved_hosts / allowed_peers label)
    let mut target_id_str = opts.target.trim().to_string();
    let mut direct_addrs = opts.direct_addrs.clone();

    if parse_endpoint_id(&target_id_str).is_err() {
        if let Some(cfg) = &desk_cfg {
            if let Some(found) = cfg
                .saved_hosts
                .iter()
                .find(|h| h.label.eq_ignore_ascii_case(&target_id_str))
            {
                target_id_str = found.id.trim().to_string();
                if direct_addrs.is_empty() && !found.direct_addr.trim().is_empty() {
                    if let Ok(sock) = found.direct_addr.trim().parse() {
                        direct_addrs.push(sock);
                    }
                }
            } else if let Some(found) = cfg
                .allowed_peers
                .iter()
                .find(|p| p.label.eq_ignore_ascii_case(&target_id_str))
            {
                target_id_str = found.id.trim().to_string();
            }
        }
    }

    let target_id = parse_endpoint_id(&target_id_str).with_context(|| {
        format!(
            "unable to resolve target '{}' as EndpointId or saved host label",
            opts.target
        )
    })?;

    let mut target_addr = EndpointAddr::new(target_id);
    for ip in direct_addrs {
        target_addr = target_addr.with_ip_addr(ip);
    }
    for url_str in &transport.relay_urls {
        let relay_url: RelayUrl = url_str
            .parse()
            .with_context(|| format!("invalid relay url: {url_str}"))?;
        target_addr = target_addr.with_relay_url(relay_url);
    }

    let endpoint = AetherEndpoint::bind(transport, secret_key).await?;
    Ok((endpoint, target_addr))
}

pub(crate) async fn connect_tunnel_client(
    opts: &TunnelCommonOpts,
) -> anyhow::Result<(AetherEndpoint, TunnelClient)> {
    let (endpoint, target_addr) = resolve_and_bind_client(opts).await?;
    let target_id = target_addr.id;
    let timeout = Duration::from_secs(opts.timeout_secs.max(3));
    let conn = match tokio::time::timeout(timeout, endpoint.connect_tunnel(target_addr)).await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            endpoint.close().await;
            let msg = e.to_string();
            if msg.contains("error 120") || msg.contains("doesn't support any known protocol") {
                bail!(
                    "remote host {target_id} rejected ALPN aether-tunnel/1 (likely still running v0.2.0; update remote host to v0.3.0+): {msg}"
                );
            }
            return Err(e.into());
        }
        Err(_) => {
            let local_id = endpoint.endpoint_id();
            endpoint.close().await;
            bail!(
                "timed out after {}s connecting tunnel to {} (ensure remote host is running v0.3.0+ with ALPN aether-tunnel/1 and allows this EndpointId: {})",
                opts.timeout_secs,
                target_id,
                local_id
            );
        }
    };

    Ok((endpoint, TunnelClient::new(conn)))
}

pub async fn run_tunnel_subcommand(cmd: TunnelSubcommand) -> anyhow::Result<i32> {
    match cmd {
        TunnelSubcommand::Version { target, json } => {
            let local = serde_json::json!({
                "app_version": aether_core::version::APP_VERSION,
                "git_sha": aether_core::version::GIT_SHA,
                "build_target": aether_core::version::BUILD_TARGET,
                "release_target": aether_core::version::current_release_target(),
            });
            let remote = if let Some(common) = target {
                let (ep, client) = connect_tunnel_client(&common).await?;
                let ver = client.version().await.ok();
                client.close();
                ep.close().await;
                ver
            } else {
                None
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "local": local,
                        "remote": remote,
                    }))?
                );
            } else {
                println!(
                    "Local:  AetherDesk v{} ({}) [{}]",
                    aether_core::version::APP_VERSION,
                    aether_core::version::GIT_SHA,
                    aether_core::version::current_release_target()
                );
                if let Some(r) = remote {
                    println!(
                        "Remote: AetherDesk v{} ({}) [{}]",
                        r.app_version, r.git_sha, r.release_target
                    );
                }
            }
            Ok(0)
        }
        TunnelSubcommand::Update {
            check_only,
            relaunch_override,
            manifest_url,
            json,
        } => {
            let check = aether_core::updater::check_for_update(manifest_url.as_deref()).await?;
            if json && check_only {
                println!("{}", serde_json::to_string_pretty(&check)?);
                return Ok(0);
            }
            if !check.update_available {
                if json {
                    println!("{}", serde_json::to_string_pretty(&check)?);
                } else {
                    println!(
                        "Already up to date: v{} ({}) [latest: v{}]",
                        check.current_version, check.current_git_sha, check.latest_version
                    );
                }
                return Ok(0);
            }
            if check_only {
                println!(
                    "Update available: v{} -> v{} ({})",
                    check.current_version, check.latest_version, check.notes_url
                );
                return Ok(0);
            }
            let asset = check.asset.as_ref().with_context(|| {
                format!(
                    "release {} has no portable archive for target '{}'",
                    check.latest_tag, check.release_target
                )
            })?;
            let relaunch_mode = match relaunch_override {
                Some(explicit) => explicit,
                None => {
                    let ipc_path = aether_core::app_config::DeskAppConfig::daemon_ipc_file_path();
                    match aether_core::daemon_ipc::send_daemon_request(
                        &ipc_path,
                        aether_core::daemon_ipc::DaemonRequest::Status,
                    )
                    .await
                    {
                        Ok(Some(aether_core::daemon_ipc::DaemonResponse::Status(st))) => {
                            match st.mode {
                                aether_core::daemon_ipc::DaemonMode::Gui => {
                                    aether_core::updater::UpdateRelaunchMode::Gui
                                }
                                aether_core::daemon_ipc::DaemonMode::Headless => {
                                    aether_core::updater::UpdateRelaunchMode::HeadlessDaemon
                                }
                                aether_core::daemon_ipc::DaemonMode::SystemService => {
                                    aether_core::updater::UpdateRelaunchMode::None
                                }
                            }
                        }
                        _ => aether_core::updater::UpdateRelaunchMode::None,
                    }
                }
            };
            let restart_gui = relaunch_mode == aether_core::updater::UpdateRelaunchMode::Gui;
            let relaunch_label = match relaunch_mode {
                aether_core::updater::UpdateRelaunchMode::Gui => "gui",
                aether_core::updater::UpdateRelaunchMode::HeadlessDaemon => "headless_daemon",
                aether_core::updater::UpdateRelaunchMode::None => "none",
            };
            let stage_dir = std::env::temp_dir().join(format!(
                "aether-update-{}-{}",
                check.latest_tag,
                std::process::id()
            ));
            if !json {
                println!(
                    "Downloading {} and verifying SHA-256...",
                    asset.archive_name
                );
            }
            aether_core::updater::download_and_stage_release(asset, &stage_dir).await?;
            aether_core::updater::spawn_self_update_helper_with_mode(&stage_dir, relaunch_mode)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "updated": true,
                        "from_version": check.current_version,
                        "to_version": check.latest_version,
                        "restart_gui": restart_gui,
                        "relaunch_mode": relaunch_label,
                    }))?
                );
            } else {
                println!(
                    "Verified and staged v{}; swap helper launched (relaunch_mode={relaunch_label}).",
                    check.latest_version
                );
            }
            Ok(0)
        }
        TunnelSubcommand::RemoteUpdate {
            common,
            from_source,
            repo_path,
            manifest_url,
        } => {
            let (ep, client) = connect_tunnel_client(&common).await?;
            let info = client.info().await?;
            let before_ver = client.version().await.ok();
            println!(
                "Remote Host: {} ({:?}/{}) before={}",
                info.device_name,
                info.os,
                info.arch,
                before_ver
                    .as_ref()
                    .map(|v| format!("v{} ({})", v.app_version, v.git_sha))
                    .unwrap_or_else(|| "legacy".to_string())
            );

            let cmd_str = if from_source {
                let repo = repo_path.unwrap_or_else(|| match info.os {
                    aether_core::protocol::control::OsKind::Windows => {
                        format!("{}\\aether-desk", info.home_dir)
                    }
                    _ => format!("{}/aether-desk", info.home_dir),
                });
                match info.os {
                    aether_core::protocol::control::OsKind::MacOs => format!(
                        "set -euo pipefail; export TMPDIR=/tmp TEMP=/tmp TMP=/tmp PATH=\"$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH\"; \
                         cd \"{repo}\"; git pull --ff-only origin main; \
                         python3 scripts/build_desktop.py --release; \
                         mkdir -p /tmp/aether-update-stage; \
                         cp target/release/AetherDesk target/release/aether-host target/release/aether-viewer /tmp/aether-update-stage/; \
                         chmod +x /tmp/aether-update-stage/*; \
                         cat > /tmp/aether-swap.sh <<'SWAP'\n\
                         #!/usr/bin/env bash\nset -euo pipefail\nunset TMPDIR TEMP TMP\nsleep 1\npkill -x AetherDesk || true\nsleep 1\n\
                         cp /tmp/aether-update-stage/* /Applications/AetherDesk.app/Contents/MacOS/\n\
                         chmod +x /Applications/AetherDesk.app/Contents/MacOS/*\n\
                         if security find-identity -v -p codesigning 2>/dev/null | grep -q \"AetherDesk Local Signing\"; then codesign --force --deep --sign \"AetherDesk Local Signing\" /Applications/AetherDesk.app; else codesign --force --deep --sign - /Applications/AetherDesk.app; fi\n\
                         xattr -dr com.apple.quarantine /Applications/AetherDesk.app 2>/dev/null || true\n\
                         open -a /Applications/AetherDesk.app\nrm -rf /tmp/aether-update-stage /tmp/aether-swap.sh\nSWAP\n\
                         chmod +x /tmp/aether-swap.sh; nohup /tmp/aether-swap.sh </dev/null >/tmp/aether-self-update.log 2>&1 & echo REMOTE_SWAP_DISPATCHED"
                    ),
                    _ => format!(
                        "powershell -ExecutionPolicy Bypass -File \"{repo}\\scripts\\windows-update-app.ps1\""
                    ),
                }
            } else {
                let extra = manifest_url
                    .map(|u| format!(" --manifest-url \"{u}\""))
                    .unwrap_or_default();
                match info.os {
                    aether_core::protocol::control::OsKind::MacOs => format!(
                        "\"/Applications/AetherDesk.app/Contents/MacOS/aether-viewer\" update --restart-gui{extra}"
                    ),
                    _ => format!(
                        "& \"$env:LOCALAPPDATA\\Programs\\AetherDesk\\aether-viewer.exe\" update --restart-gui{extra}"
                    ),
                }
            };

            let code = client
                .exec_streaming(
                    ExecRequest {
                        command: cmd_str,
                        args: Vec::new(),
                        cwd: None,
                    },
                    |ev| match ev {
                        ExecEvent::Stdout(b) => {
                            let _ = io::stdout().write_all(&b);
                            let _ = io::stdout().flush();
                        }
                        ExecEvent::Stderr(b) => {
                            let _ = io::stderr().write_all(&b);
                            let _ = io::stderr().flush();
                        }
                        ExecEvent::Exit { .. } => {}
                    },
                )
                .await?;
            client.close();
            ep.close().await;
            if code != 0 {
                bail!("remote update command exited with status {code}");
            }

            println!("Waiting for remote Host to restart and reconnect...");
            for _ in 0..15 {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if let Ok((ep2, c2)) = connect_tunnel_client(&common).await {
                    let after_ver = c2.version().await.ok();
                    c2.close();
                    ep2.close().await;
                    println!(
                        "Remote Host back online! after={}",
                        after_ver
                            .as_ref()
                            .map(|v| format!("v{} ({})", v.app_version, v.git_sha))
                            .unwrap_or_else(|| "online".to_string())
                    );
                    return Ok(0);
                }
            }
            bail!("timed out waiting for remote Host to come back online after update");
        }
        TunnelSubcommand::Probe(opts) => crate::probe::run_probe(opts).await,
        TunnelSubcommand::InitCliKey { json } => {
            let dir = aether_desk_config_dir()
                .context("could not determine AetherDesk config directory")?;
            let path = dir.join("cli.key");
            let key = load_or_generate_secret_key(&path)?;
            let id = key.public().to_string();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "key_path": path.display().to_string(),
                        "endpoint_id": id,
                    }))?
                );
            } else {
                println!("CLI Key Path: {}", path.display());
                println!("CLI EndpointId: {id}");
                println!("Add this EndpointId to remote Host allowlists so CLI & GUI run concurrently without relay eviction.");
            }
            Ok(0)
        }
        TunnelSubcommand::MuxDaemon {
            common,
            socket_path,
            idle_secs,
        } => {
            // Acquire single-instance ownership before dialing the remote host so a duplicate
            // launch can never evict the live daemon's identity or start a second service.
            let Some(lock) = MuxDaemonLock::try_acquire(&socket_path)? else {
                println!("Local mux daemon already running for {}", common.target);
                return Ok(0);
            };
            let (ep, client) = connect_tunnel_client(&common).await?;
            let res = serve_mux_daemon_with_lock(
                &socket_path,
                client.clone(),
                Duration::from_secs(idle_secs),
                lock,
            )
            .await;
            client.close();
            ep.close().await;
            res?;
            Ok(0)
        }
        TunnelSubcommand::MuxStop { common, json } => {
            let sock = mux_socket_for_opts(&common);
            let mut service_id: Option<String> = None;
            let mut affected: Vec<MuxTaskRecord> = Vec::new();
            let stopped = send_mux_request(&sock, &MuxRequest::Shutdown, |ev| {
                if let MuxEvent::Stopped {
                    service_id: sid,
                    affected_tasks,
                } = ev
                {
                    service_id = Some(sid);
                    affected = affected_tasks;
                }
            })
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "target": common.target,
                        "stopped": stopped,
                        "service_id": service_id,
                        "affected_tasks": affected,
                    }))?
                );
                return Ok(0);
            }
            if stopped {
                println!(
                    "Stopped local mux daemon for {} (service={})",
                    common.target,
                    service_id.as_deref().unwrap_or("unknown")
                );
                if affected.is_empty() {
                    println!("Affected tasks: none");
                } else {
                    println!("Affected tasks ({}):", affected.len());
                    for task in &affected {
                        print_mux_task(task, false)?;
                    }
                }
            } else {
                println!("No active local mux daemon for {}", common.target);
            }
            Ok(0)
        }
        TunnelSubcommand::MuxTasks { common, json } => {
            let sock = mux_socket_for_opts(&common);
            let mut live_service: Option<String> = None;
            let mut live_tasks: Option<Vec<MuxTaskRecord>> = None;
            let handled = send_mux_request(&sock, &MuxRequest::Tasks, |ev| {
                if let MuxEvent::Tasks { service_id, tasks } = ev {
                    live_service = Some(service_id);
                    live_tasks = Some(tasks);
                }
            })
            .await?;
            let (service_id, tasks, service_running) = if handled {
                (
                    live_service.unwrap_or_default(),
                    live_tasks.unwrap_or_default(),
                    true,
                )
            } else {
                match read_persisted_mux_tasks(&sock) {
                    Some((sid, tasks)) => (sid, tasks, false),
                    None => (String::new(), Vec::new(), false),
                }
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "target": common.target,
                        "socket": sock.to_string_lossy(),
                        "service_running": service_running,
                        "service_id": service_id,
                        "tasks": tasks,
                    }))?
                );
                return Ok(0);
            }
            println!(
                "Mux service for {}: {} (service_id={})",
                common.target,
                if service_running {
                    "RUNNING"
                } else {
                    "STOPPED (journal)"
                },
                if service_id.is_empty() {
                    "none"
                } else {
                    service_id.as_str()
                }
            );
            if tasks.is_empty() {
                println!("No transfer tasks recorded.");
            }
            for task in &tasks {
                print_mux_task(task, false)?;
            }
            Ok(0)
        }
        TunnelSubcommand::MuxTask {
            common,
            task_id,
            json,
        } => {
            let sock = mux_socket_for_opts(&common);
            let mut live_task: Option<Option<MuxTaskRecord>> = None;
            let handled = send_mux_request(
                &sock,
                &MuxRequest::Task {
                    task_id: task_id.clone(),
                },
                |ev| {
                    if let MuxEvent::Task { task } = ev {
                        live_task = Some(task);
                    }
                },
            )
            .await?;
            let task = if handled {
                live_task.flatten()
            } else {
                read_persisted_mux_tasks(&sock)
                    .and_then(|(_, tasks)| tasks.into_iter().find(|t| t.task_id == task_id))
            };
            let Some(task) = task else {
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "task_id": task_id,
                            "found": false,
                        }))?
                    );
                } else {
                    eprintln!("Task '{task_id}' not found");
                }
                return Ok(1);
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "service_running": handled,
                        "task": task,
                    }))?
                );
            } else {
                print_mux_task(&task, false)?;
            }
            Ok(0)
        }
        TunnelSubcommand::MuxCancel {
            common,
            task_id,
            json,
        } => {
            let sock = mux_socket_for_opts(&common);
            let mut outcome = None;
            let handled = send_mux_request(
                &sock,
                &MuxRequest::CancelTask {
                    task_id: task_id.clone(),
                },
                |ev| {
                    if let MuxEvent::TaskCanceled {
                        task_id: tid,
                        canceled,
                        message,
                        task,
                    } = ev
                    {
                        outcome = Some((tid, canceled, message, task));
                    }
                },
            )
            .await?;
            if !handled {
                bail!(
                    "local mux service is not running for {}; nothing to cancel",
                    common.target
                );
            }
            let Some((tid, canceled, message, task)) = outcome else {
                bail!("local mux service returned no cancellation result");
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "task_id": tid,
                        "canceled": canceled,
                        "message": message,
                        "task": task,
                    }))?
                );
            } else {
                println!(
                    "Task {tid}: {} ({message})",
                    if canceled { "canceled" } else { "not canceled" }
                );
                if let Some(task) = &task {
                    print_mux_task(task, false)?;
                }
            }
            Ok(if canceled { 0 } else { 1 })
        }
        TunnelSubcommand::Info { common, json } => {
            let mut mux_result: Option<anyhow::Result<()>> = None;
            let handled = try_mux_request(&common, &MuxRequest::Info, |ev| match ev {
                MuxEvent::Info {
                    remote_id,
                    info,
                    path_mode,
                    rtt_ms,
                } => {
                    if json {
                        let payload = serde_json::json!({
                            "remote_id": remote_id,
                            "device_name": info.device_name,
                            "os": format!("{:?}", info.os),
                            "arch": info.arch,
                            "home_dir": info.home_dir,
                            "path_mode": format!("{:?}", path_mode),
                            "rtt_ms": rtt_ms,
                            "capabilities": info.capabilities,
                        });
                        if let Ok(s) = serde_json::to_string_pretty(&payload) {
                            println!("{s}");
                        }
                    } else {
                        println!("Device:       {}", info.device_name);
                        println!("EndpointId:   {}", remote_id);
                        println!("OS / Arch:    {:?} ({})", info.os, info.arch);
                        println!("Home Dir:     {}", info.home_dir);
                        println!("Link:         {:?} (RTT {:.1} ms)", path_mode, rtt_ms);
                        println!(
                            "Capabilities: port_forward={} lan_targets={} terminal={} file_transfer={}",
                            info.capabilities.allow_port_forward,
                            info.capabilities.allow_lan_forward_targets,
                            info.capabilities.allow_remote_terminal,
                            info.capabilities.allow_file_transfer
                        );
                    }
                    mux_result = Some(Ok(()));
                }
                MuxEvent::Error { message, .. } => {
                    mux_result = Some(Err(anyhow::anyhow!(message)));
                }
                _ => {}
            })
            .await?;
            if handled {
                if let Some(res) = mux_result {
                    res?;
                    return Ok(0);
                }
            }

            let (ep, client) = connect_tunnel_client(&common).await?;
            let metrics = client.link_metrics();
            let info_res = client.info().await;
            client.close();
            ep.close().await;
            let info = info_res?;
            if json {
                let payload = serde_json::json!({
                    "remote_id": client.remote_id().to_string(),
                    "device_name": info.device_name,
                    "os": format!("{:?}", info.os),
                    "arch": info.arch,
                    "home_dir": info.home_dir,
                    "path_mode": format!("{:?}", metrics.path_mode),
                    "rtt_ms": metrics.rtt_ms,
                    "capabilities": info.capabilities,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                println!("Device:       {}", info.device_name);
                println!("EndpointId:   {}", client.remote_id());
                println!("OS / Arch:    {:?} ({})", info.os, info.arch);
                println!("Home Dir:     {}", info.home_dir);
                println!(
                    "Link:         {:?} (RTT {:.1} ms)",
                    metrics.path_mode, metrics.rtt_ms
                );
                println!(
                    "Capabilities: port_forward={} lan_targets={} terminal={} file_transfer={}",
                    info.capabilities.allow_port_forward,
                    info.capabilities.allow_lan_forward_targets,
                    info.capabilities.allow_remote_terminal,
                    info.capabilities.allow_file_transfer
                );
            }
            Ok(0)
        }
        TunnelSubcommand::Exec {
            common,
            command,
            args,
            cwd,
            json,
        } => {
            let req = ExecRequest { command, args, cwd };
            let mut mux_stdout = Vec::new();
            let mut mux_stderr = Vec::new();
            let mut mux_exit: Option<anyhow::Result<i32>> = None;
            let mut stdout = io::stdout();
            let mut stderr = io::stderr();
            let handled =
                try_mux_request(
                    &common,
                    &MuxRequest::Exec { req: req.clone() },
                    |ev| match ev {
                        MuxEvent::Exec(ExecEvent::Stdout(chunk)) => {
                            if json {
                                mux_stdout.extend_from_slice(&chunk);
                            } else {
                                let _ = stdout.write_all(&chunk);
                                let _ = stdout.flush();
                            }
                        }
                        MuxEvent::Exec(ExecEvent::Stderr(chunk)) => {
                            if json {
                                mux_stderr.extend_from_slice(&chunk);
                            } else {
                                let _ = stderr.write_all(&chunk);
                                let _ = stderr.flush();
                            }
                        }
                        MuxEvent::Exec(ExecEvent::Exit { code, error }) => {
                            if let Some(msg) = error {
                                mux_exit = Some(Err(anyhow::anyhow!(msg)));
                            } else {
                                mux_exit = Some(Ok(code));
                            }
                        }
                        MuxEvent::Error { message, .. } => {
                            mux_exit = Some(Err(anyhow::anyhow!(message)));
                        }
                        _ => {}
                    },
                )
                .await?;
            if handled {
                if let Some(res) = mux_exit {
                    let code = res?;
                    if json {
                        let payload = serde_json::json!({
                            "exit_code": code,
                            "stdout": String::from_utf8_lossy(&mux_stdout),
                            "stderr": String::from_utf8_lossy(&mux_stderr),
                        });
                        println!("{}", serde_json::to_string_pretty(&payload)?);
                    }
                    return Ok(code);
                }
            }

            let (ep, client) = connect_tunnel_client(&common).await?;
            let exit_res = if json {
                match client.exec_capture(req).await {
                    Ok(out) => {
                        let payload = serde_json::json!({
                            "exit_code": out.exit_code,
                            "stdout": String::from_utf8_lossy(&out.stdout),
                            "stderr": String::from_utf8_lossy(&out.stderr),
                        });
                        println!("{}", serde_json::to_string_pretty(&payload)?);
                        Ok(out.exit_code)
                    }
                    Err(e) => Err(e),
                }
            } else {
                let mut stdout = io::stdout();
                let mut stderr = io::stderr();
                client
                    .exec_streaming(req, |ev| match ev {
                        ExecEvent::Stdout(chunk) => {
                            let _ = stdout.write_all(&chunk);
                            let _ = stdout.flush();
                        }
                        ExecEvent::Stderr(chunk) => {
                            let _ = stderr.write_all(&chunk);
                            let _ = stderr.flush();
                        }
                        ExecEvent::Exit { .. } => {}
                    })
                    .await
            };
            client.close();
            ep.close().await;
            Ok(exit_res?)
        }
        TunnelSubcommand::Shell { common, shell, cwd } => {
            let (ep, client) = connect_tunnel_client(&common).await?;
            let exit_code = run_interactive_pty(&client, shell, cwd).await?;
            client.close();
            ep.close().await;
            Ok(exit_code)
        }
        TunnelSubcommand::Forward {
            common,
            local_forwards,
            reverse_forwards,
        } => {
            let (ep, client) = connect_tunnel_client(&common).await?;
            let metrics = client.link_metrics();
            eprintln!(
                "Tunnel connected to {} ({:?}, RTT {:.1} ms)",
                client.remote_id(),
                metrics.path_mode,
                metrics.rtt_ms
            );

            let mut active_local = Vec::new();
            for spec in local_forwards {
                let handle = client
                    .start_local_forward(
                        spec.listen_addr,
                        spec.target_host.clone(),
                        spec.target_port,
                    )
                    .await?;
                eprintln!(
                    "  [LOCAL]   {}  --->  remote {}:{}",
                    handle.bound_addr, handle.target_host, handle.target_port
                );
                active_local.push(handle);
            }

            let mut active_reverse = Vec::new();
            for spec in reverse_forwards {
                let handle = client
                    .start_reverse_forward(spec.remote_port, spec.local_target)
                    .await?;
                eprintln!(
                    "  [REVERSE] remote 127.0.0.1:{}  --->  local {}",
                    handle.bound_remote_port, handle.local_target
                );
                active_reverse.push(handle);
            }

            eprintln!("Press Ctrl+C to stop port forwarding.");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("\nStopping port forwards...");
                }
                _ = client.closed() => {
                    eprintln!("\nRemote tunnel closed.");
                }
            }

            for h in active_local {
                h.stop();
            }
            for h in active_reverse {
                h.stop();
            }
            client.close();
            ep.close().await;
            Ok(0)
        }
        TunnelSubcommand::Push {
            common,
            local_path,
            remote_path,
            overwrite,
            background,
            request_key,
            json,
        } => {
            let abs_local = resolve_abs_path(&local_path);
            if background {
                if common.no_mux {
                    bail!("--background requires the local mux service (remove --no-mux)");
                }
                let mut accepted: Option<MuxTaskRecord> = None;
                let handled = try_mux_request(
                    &common,
                    &MuxRequest::PushDetached {
                        local_path: abs_local.to_string_lossy().to_string(),
                        remote_path: remote_path.clone(),
                        overwrite,
                        request_key: request_key.clone(),
                    },
                    |ev| {
                        if let MuxEvent::TaskAccepted { task } = ev {
                            accepted = Some(task);
                        }
                    },
                )
                .await?;
                if !handled {
                    bail!("local mux service could not accept the background push");
                }
                let task = accepted.context("mux service returned no task acceptance record")?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "service_id": task.service_id,
                            "task": task,
                        }))?
                    );
                } else {
                    println!(
                        "Task {} [{}] service={} attempts={} -> {}\nQuery with: aether-viewer mux-task {} --target {}",
                        task.task_id,
                        task.state.as_str(),
                        task.service_id,
                        task.attempts,
                        task.remote_path,
                        task.task_id,
                        common.target
                    );
                }
                return Ok(0);
            }
            let mut mux_done: Option<anyhow::Result<String>> = None;
            let handled = try_mux_request(
                &common,
                &MuxRequest::Push {
                    local_path: abs_local.to_string_lossy().to_string(),
                    remote_path: remote_path.clone(),
                    overwrite,
                },
                |ev| match ev {
                    MuxEvent::FileProgress { done, total } => {
                        let pct = (done * 100).checked_div(total).unwrap_or(100);
                        eprint!(
                            "\rUploading {} -> {} ({pct}%, {done}/{total} bytes)",
                            local_path.display(),
                            remote_path
                        );
                        let _ = io::stderr().flush();
                    }
                    MuxEvent::FileDone { digest_hex } => {
                        mux_done = Some(Ok(digest_hex));
                    }
                    MuxEvent::Error { message, .. } => {
                        mux_done = Some(Err(anyhow::anyhow!(message)));
                    }
                    _ => {}
                },
            )
            .await?;
            if handled {
                if let Some(res) = mux_done {
                    let digest = res?;
                    eprintln!("\nUploaded & verified: {digest}");
                    return Ok(0);
                }
            }

            let (ep, client) = connect_tunnel_client(&common).await?;
            let mut last_pct = 101u64;
            let sha = client
                .push_file(
                    &local_path,
                    remote_path.clone(),
                    overwrite,
                    |done, total| {
                        let pct = (done * 100).checked_div(total).unwrap_or(100);
                        if pct != last_pct && (pct == 100 || pct % 10 == 0) {
                            last_pct = pct;
                            eprint!(
                                "\rUploading {} -> {} ({pct}%, {done}/{total} bytes)",
                                local_path.display(),
                                remote_path
                            );
                            let _ = io::stderr().flush();
                        }
                    },
                )
                .await?;
            eprintln!("\nUploaded & verified: {sha}");
            client.close();
            ep.close().await;
            Ok(0)
        }
        TunnelSubcommand::Pull {
            common,
            remote_path,
            local_path,
            background,
            request_key,
            json,
        } => {
            let abs_local = resolve_abs_path(&local_path);
            if background {
                if common.no_mux {
                    bail!("--background requires the local mux service (remove --no-mux)");
                }
                let mut accepted: Option<MuxTaskRecord> = None;
                let handled = try_mux_request(
                    &common,
                    &MuxRequest::PullDetached {
                        remote_path: remote_path.clone(),
                        local_path: abs_local.to_string_lossy().to_string(),
                        request_key: request_key.clone(),
                    },
                    |ev| {
                        if let MuxEvent::TaskAccepted { task } = ev {
                            accepted = Some(task);
                        }
                    },
                )
                .await?;
                if !handled {
                    bail!("local mux service could not accept the background pull");
                }
                let task = accepted.context("mux service returned no task acceptance record")?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "service_id": task.service_id,
                            "task": task,
                        }))?
                    );
                } else {
                    println!(
                        "Task {} [{}] service={} attempts={} -> {}\nQuery with: aether-viewer mux-task {} --target {}",
                        task.task_id,
                        task.state.as_str(),
                        task.service_id,
                        task.attempts,
                        task.local_path,
                        task.task_id,
                        common.target
                    );
                }
                return Ok(0);
            }
            let mut mux_done: Option<anyhow::Result<String>> = None;
            let handled = try_mux_request(
                &common,
                &MuxRequest::Pull {
                    remote_path: remote_path.clone(),
                    local_path: abs_local.to_string_lossy().to_string(),
                },
                |ev| match ev {
                    MuxEvent::FileProgress { done, total } => {
                        let pct = (done * 100).checked_div(total).unwrap_or(100);
                        eprint!(
                            "\rDownloading {} -> {} ({pct}%, {done}/{total} bytes)",
                            remote_path,
                            local_path.display()
                        );
                        let _ = io::stderr().flush();
                    }
                    MuxEvent::FileDone { digest_hex } => {
                        mux_done = Some(Ok(digest_hex));
                    }
                    MuxEvent::Error { message, .. } => {
                        mux_done = Some(Err(anyhow::anyhow!(message)));
                    }
                    _ => {}
                },
            )
            .await?;
            if handled {
                if let Some(res) = mux_done {
                    let digest = res?;
                    eprintln!("\nDownloaded & verified: {digest}");
                    return Ok(0);
                }
            }

            let (ep, client) = connect_tunnel_client(&common).await?;
            let mut last_pct = 101u64;
            let sha = client
                .pull_file(remote_path.clone(), &local_path, |done, total| {
                    let pct = (done * 100).checked_div(total).unwrap_or(100);
                    if pct != last_pct && (pct == 100 || pct % 10 == 0) {
                        last_pct = pct;
                        eprint!(
                            "\rDownloading {} -> {} ({pct}%, {done}/{total} bytes)",
                            remote_path,
                            local_path.display()
                        );
                        let _ = io::stderr().flush();
                    }
                })
                .await?;
            eprintln!("\nDownloaded & verified: {sha}");
            client.close();
            ep.close().await;
            Ok(0)
        }
    }
}

struct RawModeGuard;

impl RawModeGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
    }
}

enum LocalTermEvent {
    Input(Vec<u8>),
    Resize(u16, u16),
    Closed,
}

async fn run_interactive_pty(
    client: &TunnelClient,
    shell: Option<String>,
    cwd: Option<String>,
) -> anyhow::Result<i32> {
    let (cols, rows) = terminal::size().unwrap_or((120, 36));
    let session = client
        .open_pty(PtyOpenRequest {
            cols,
            rows,
            shell,
            cwd,
        })
        .await?;

    let _raw_guard = RawModeGuard::enter().ok();
    let (mut pty_writer, mut pty_reader) = session.split();

    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel::<LocalTermEvent>();
    let stop_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_reader = std::sync::Arc::clone(&stop_flag);

    std::thread::Builder::new()
        .name("aether-cli-tty-input".into())
        .spawn(move || {
            while !stop_reader.load(std::sync::atomic::Ordering::Relaxed) {
                if event::poll(Duration::from_millis(50)).unwrap_or(false) {
                    match event::read() {
                        Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                            if let Some(bytes) = encode_key_event(key) {
                                if ev_tx.send(LocalTermEvent::Input(bytes)).is_err() {
                                    break;
                                }
                            }
                        }
                        Ok(Event::Paste(text)) => {
                            if ev_tx
                                .send(LocalTermEvent::Input(text.into_bytes()))
                                .is_err()
                            {
                                break;
                            }
                        }
                        Ok(Event::Resize(c, r)) => {
                            if ev_tx.send(LocalTermEvent::Resize(c, r)).is_err() {
                                break;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => {
                            let _ = ev_tx.send(LocalTermEvent::Closed);
                            break;
                        }
                    }
                }
            }
        })?;

    let mut stdout = io::stdout();
    let mut exit_code = 0i32;

    loop {
        tokio::select! {
            server_msg = pty_reader.recv() => {
                match server_msg {
                    Ok(Some(PtyServerMessage::Output(bytes))) => {
                        if contains_dsr_cursor_query(&bytes) {
                            let (col, row) = crossterm::cursor::position().unwrap_or((0, 0));
                            let reply = format!("\x1b[{};{}R", row + 1, col + 1);
                            let _ = pty_writer.send_input(reply.into_bytes()).await;
                        }
                        let _ = stdout.write_all(&bytes);
                        let _ = stdout.flush();
                    }
                    Ok(Some(PtyServerMessage::Exit { code, error })) => {
                        exit_code = code;
                        if let Some(err) = error {
                            eprintln!("\r\n[PTY error] {err}");
                        }
                        break;
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            local_ev = ev_rx.recv() => {
                match local_ev {
                    Some(LocalTermEvent::Input(bytes)) => {
                        if pty_writer.send_input(bytes).await.is_err() {
                            break;
                        }
                    }
                    Some(LocalTermEvent::Resize(c, r)) => {
                        let _ = pty_writer.resize(c, r).await;
                    }
                    Some(LocalTermEvent::Closed) | None => {
                        pty_writer.close().await;
                        break;
                    }
                }
            }
        }
    }

    stop_flag.store(true, std::sync::atomic::Ordering::Relaxed);
    pty_writer.close().await;
    Ok(exit_code)
}

fn encode_key_event(key: KeyEvent) -> Option<Vec<u8>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    let mut bytes = match key.code {
        KeyCode::Char(c) => {
            if ctrl {
                let lower = c.to_ascii_lowercase();
                if lower.is_ascii_lowercase() {
                    vec![(lower as u8) - b'a' + 1]
                } else {
                    match c {
                        '@' | ' ' => vec![0x00],
                        '[' => vec![0x1B],
                        '\\' => vec![0x1C],
                        ']' => vec![0x1D],
                        '^' => vec![0x1E],
                        '_' => vec![0x1F],
                        _ => {
                            let mut buf = [0u8; 4];
                            c.encode_utf8(&mut buf).as_bytes().to_vec()
                        }
                    }
                }
            } else {
                let mut buf = [0u8; 4];
                c.encode_utf8(&mut buf).as_bytes().to_vec()
            }
        }
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Backspace => vec![0x7F],
        KeyCode::Tab => vec![b'\t'],
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => vec![0x1B],
        KeyCode::Up => b"\x1b[A".to_vec(),
        KeyCode::Down => b"\x1b[B".to_vec(),
        KeyCode::Right => b"\x1b[C".to_vec(),
        KeyCode::Left => b"\x1b[D".to_vec(),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::F(n) => match n {
            1 => b"\x1bOP".to_vec(),
            2 => b"\x1bOQ".to_vec(),
            3 => b"\x1bOR".to_vec(),
            4 => b"\x1bOS".to_vec(),
            5 => b"\x1b[15~".to_vec(),
            6 => b"\x1b[17~".to_vec(),
            7 => b"\x1b[18~".to_vec(),
            8 => b"\x1b[19~".to_vec(),
            9 => b"\x1b[20~".to_vec(),
            10 => b"\x1b[21~".to_vec(),
            11 => b"\x1b[23~".to_vec(),
            12 => b"\x1b[24~".to_vec(),
            _ => return None,
        },
        _ => return None,
    };

    if alt {
        let mut prefixed = Vec::with_capacity(bytes.len() + 1);
        prefixed.push(0x1B);
        prefixed.append(&mut bytes);
        Some(prefixed)
    } else {
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_localhost_only_stays_local_without_changing_network_dials() {
        let mut opts = TunnelCommonOpts {
            direct_addrs: vec!["127.0.0.1:4433".parse().unwrap()],
            no_auto_config: true,
            ..Default::default()
        };
        let local = tunnel_transport(&opts, None);
        assert!(local.bind_loopback_only);
        assert!(!local.allow_relay_fallback && !local.use_default_public_relays);
        opts.relay_urls.push("https://relay.example".into());
        assert!(!tunnel_transport(&opts, None).bind_loopback_only);
        opts.relay_urls.clear();
        opts.no_auto_config = false;
        assert!(!tunnel_transport(&opts, None).bind_loopback_only);
        opts.no_auto_config = true;
        opts.direct_addrs.push("192.0.2.10:4433".parse().unwrap());
        assert!(!tunnel_transport(&opts, None).bind_loopback_only);
        opts.direct_addrs = vec!["[::1]:4433".parse().unwrap()];
        assert!(!tunnel_transport(&opts, None).bind_loopback_only);
        opts.direct_addrs.clear();
        assert!(!tunnel_transport(&opts, None).bind_loopback_only);
    }

    #[test]
    fn tunnel_resolves_the_saved_group_unless_urls_are_explicit() {
        let mut desk = DeskConfigPreview {
            relay_url: "https://primary.example".into(),
            backup_relay_urls: vec!["https://backup.example,,https://last.example".into()],
            relay_token: "one,two,,four".into(),
            ..Default::default()
        };
        let mut opts = TunnelCommonOpts::default();
        let transport = tunnel_transport(&opts, Some(&desk));
        assert_eq!(transport.relay_urls.len(), 3);
        assert_eq!(transport.relay_urls[2], "https://last.example");
        assert_eq!(
            transport.relay_servers[2].auth_token.as_deref(),
            Some("four")
        );
        opts.relay_urls.push("https://explicit.example".into());
        let override_cfg = tunnel_transport(&opts, Some(&desk));
        assert_eq!(override_cfg.relay_urls.len(), 1);
        assert!(override_cfg.relay_servers[0].auth_token.is_none());
        opts.relay_urls.clear();
        desk.relay_from_invite = true;
        desk.relay_token.clear();
        opts.relay_token = Some("local".into());
        assert!(tunnel_transport(&opts, Some(&desk))
            .relay_servers
            .iter()
            .all(|s| s.auth_token.is_none()));
        opts.no_auto_config = true;
        assert!(tunnel_transport(&opts, Some(&desk)).relay_urls.is_empty());
    }

    #[test]
    fn forward_spec_parsers_support_shorthand_and_full_forms() {
        let s1 = parse_local_forward_spec("3000").unwrap();
        assert_eq!(s1.listen_addr, "127.0.0.1:3000".parse().unwrap());
        assert_eq!(s1.target_host, "127.0.0.1");
        assert_eq!(s1.target_port, 3000);

        let s2 = parse_local_forward_spec("0.0.0.0:8080:192.168.1.5:3000").unwrap();
        assert_eq!(s2.listen_addr, "0.0.0.0:8080".parse().unwrap());
        assert_eq!(s2.target_host, "192.168.1.5");
        assert_eq!(s2.target_port, 3000);

        let r1 = parse_reverse_forward_spec("18080:8080").unwrap();
        assert_eq!(r1.remote_port, 18080);
        assert_eq!(r1.local_target, "127.0.0.1:8080".parse().unwrap());

        let r2 = parse_reverse_forward_spec("9000:127.0.0.1:9001").unwrap();
        assert_eq!(r2.remote_port, 9000);
        assert_eq!(r2.local_target, "127.0.0.1:9001".parse().unwrap());
    }

    #[test]
    fn probe_display_target_sets_switch_and_rejects_invalid_id() {
        let args = vec![
            "probe".to_string(),
            "loopback-host".to_string(),
            "--display".to_string(),
            "7".to_string(),
            "--json".to_string(),
        ];
        let parsed = parse_tunnel_subcommand(&args).unwrap();
        match parsed {
            TunnelSubcommand::Probe(opts) => {
                assert!(opts.test_display_switch);
                assert_eq!(opts.display_target_id, Some(7));
                assert!(opts.json);
            }
            other => panic!("expected probe subcommand, got {other:?}"),
        }
        let invalid = vec![
            "probe".to_string(),
            "loopback-host".to_string(),
            "--display".to_string(),
            "not-a-number".to_string(),
        ];
        assert!(parse_tunnel_subcommand(&invalid).is_err());
    }
}
