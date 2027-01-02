mod agent_cli;
mod cli_mgmt;
#[cfg(feature = "gui")]
mod gui;
mod probe;
mod tunnel_cli;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_core::config::ViewerConfig;
use aether_core::platform::current_os;
use aether_core::protocol::control::{ClientCapabilities, ControlMessage};
use aether_core::protocol::input::{
    KeyState, MouseButton, NormalizedPoint, PointerMoveDatagram, ReliableInputEvent,
};
use aether_core::protocol::media::{BitDepth, ChromaSubsampling, VideoCodec};
use aether_core::protocol::wire::{
    decode_datagram_payload, DatagramHeader, DatagramKind, PingProbePayload,
};
use aether_core::protocol::{ALPN_AETHER_V1, PROTOCOL_VERSION};
use aether_core::session::viewer_perform_handshake;
use aether_core::transport::fec::{FecReassembler, ReassembleOutcome};
use aether_core::transport::identity::{load_or_generate_secret_key, parse_endpoint_id};
use aether_core::transport::iroh_backend::{AetherEndpoint, IncomingUniChannel};
use aether_core::transport::session::TransportConfig;
use aether_core::transport::{EndpointAddr, RelayUrl};
use anyhow::{bail, Context};
use tracing::info;

#[derive(Default)]
struct CliArgs {
    key_file: Option<PathBuf>,
    print_id: bool,
    connect_id: Option<String>,
    direct_addrs: Vec<SocketAddr>,
    relay_urls: Vec<String>,
    relay_token: Option<String>,
    device_name: Option<String>,
    loopback: bool,
    gui: bool,
    expect_frames: u32,
}

fn parse_args() -> anyhow::Result<CliArgs> {
    let mut args = CliArgs::default();
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--key-file" => args.key_file = Some(PathBuf::from(next_val(&mut it, &flag)?)),
            "--print-id" => args.print_id = true,
            "--connect" => args.connect_id = Some(next_val(&mut it, &flag)?),
            "--direct-addr" => {
                let raw = next_val(&mut it, &flag)?;
                args.direct_addrs.push(
                    raw.parse()
                        .with_context(|| format!("invalid socket addr: {raw}"))?,
                );
            }
            "--relay-url" => args.relay_urls.push(next_val(&mut it, &flag)?),
            "--relay-token" => args.relay_token = Some(next_val(&mut it, &flag)?),
            "--device-name" => args.device_name = Some(next_val(&mut it, &flag)?),
            "--loopback" => args.loopback = true,
            "--gui" => args.gui = true,
            "--expect-frames" => {
                let raw = next_val(&mut it, &flag)?;
                args.expect_frames = raw.parse().context("invalid --expect-frames u32")?;
            }
            "--help" | "-h" => {
                println!(
                     "Usage:\n\
                      Desktop Viewer:\n\
                        aether-viewer [--key-file PATH] [--print-id] \
                        [--connect HOST_ENDPOINT_ID] [--direct-addr IP:PORT]... \
                        [--relay-url HTTPS_URL]... [--relay-token TOKEN] [--loopback] \
                        [--gui | --expect-frames N]\n\n\
                      Headless Tunnel Subcommands (auto-loads cli.key or device.key + AetherDesk relay/saved_hosts):\n\
                        aether-viewer version [TARGET] [--json]\n\
                        aether-viewer update  [--check] [--manifest-url URL] [--json]\n\
                        aether-viewer remote-update <TARGET> [--from-source] [--repo PATH] [--manifest-url URL]\n\
                        aether-viewer init-cli-key [--json]\n\
                        aether-viewer info    <TARGET> [--json]\n\
                        aether-viewer probe   <TARGET> [--duration SECS] [--expect-direct] [--expect-cursor] [--test-clipboard TEXT] [--test-display-switch] [--display DISPLAY_ID] [--test-audio] [--test-reconnect] [--json]\n\
                        aether-viewer exec    <TARGET> [--cwd DIR] [--json] -- <COMMAND...>\n\
                        aether-viewer shell   <TARGET> [--cwd DIR] [--shell PATH]\n\
                        aether-viewer forward <TARGET> [-L [BIND:]LPORT:RHOST:RPORT]... [-R RPORT[:LHOST]:LPORT]...\n\
                        aether-viewer push    <TARGET> <LOCAL_FILE> <REMOTE_PATH> [--no-overwrite] [--background] [--request-key KEY] [--json]\n\
                        aether-viewer pull    <TARGET> <REMOTE_PATH> <LOCAL_FILE> [--background] [--request-key KEY] [--json]\n\
                        aether-viewer mux-daemon | mux-stop [--json] | mux-tasks|transfers [--json]\n\
                        aether-viewer mux-task <TASK_ID> [--json] | mux-cancel <TASK_ID> [--json]\n\n\
                      Management (local config / service / power / pairing):\n\
                        aether-viewer daemon  status|start|stop|restart|shutdown [--json]\n\
                        aether-viewer service status|install|uninstall [--json]\n\
                        aether-viewer peer    add <ID> [LABEL] --confirm-pairing [--nic MAC]\n\
                        aether-viewer peer    remove <ID_OR_LABEL> | list [--json]\n\
                        aether-viewer host    add|remove|list ...\n\
                        aether-viewer config  show|set ...\n\
                        aether-viewer ls      <TARGET> [REMOTE_PATH] [--json]\n\
                        aether-viewer mkdir   <TARGET> <REMOTE_PATH>\n\
                        aether-viewer rm      <TARGET> <REMOTE_PATH> [-r]\n\
                        aether-viewer mv      <TARGET> <FROM_PATH> <TO_PATH>\n\
                        aether-viewer ping    <TARGET> [-c COUNT] [--json]\n\
                        aether-viewer online  <TARGET> [--json]\n\
                        aether-viewer socks5  <TARGET> [--bind 127.0.0.1:1080]\n\
                        aether-viewer ssh-proxy <TARGET> [--host 127.0.0.1] [--port 22]\n\
                        aether-viewer privacy <TARGET> on|off ...\n\
                        aether-viewer power   <TARGET> lock|sleep|restart|shutdown\n\
                        aether-viewer wol     <SAVED_HOST_LABEL_OR_MAC>\n\
                        aether-viewer audit   [TARGET] [--limit N] [--json]\n\
                        aether-viewer nearby [--json]\n\
                        aether-viewer pair-uri [--json] | pair-import <aether://pair?...>\n\n\
                      P2P A2A Agent Hub & MCP Bridge:\n\
                        aether-viewer agent   status|list|discover|register|unregister|peer-discovery|send|tasks|get|authorize|cancel\n\
                        aether-viewer mcp-hub"
                );
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    Ok(args)
}

fn next_val(it: &mut impl Iterator<Item = String>, flag: &str) -> anyhow::Result<String> {
    it.next()
        .with_context(|| format!("missing value for {flag}"))
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

fn main() -> anyhow::Result<()> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(first) = raw_args.first() {
        if agent_cli::is_agent_subcommand(first) {
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env()
                        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
                )
                .init();
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let code = rt.block_on(agent_cli::run_agent_subcommand(&raw_args))?;
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        if cli_mgmt::is_mgmt_subcommand(first) {
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env()
                        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
                )
                .init();
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let code = rt.block_on(cli_mgmt::run_mgmt_subcommand(&raw_args))?;
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        if tunnel_cli::is_tunnel_subcommand(first) {
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env()
                        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
                )
                .init();

            let cmd = tunnel_cli::parse_tunnel_subcommand(&raw_args)?;
            let needs_multithread = matches!(
                cmd,
                tunnel_cli::TunnelSubcommand::MuxDaemon { .. }
                    | tunnel_cli::TunnelSubcommand::Forward { .. }
                    | tunnel_cli::TunnelSubcommand::Shell { .. }
                    | tunnel_cli::TunnelSubcommand::Probe(_)
                    | tunnel_cli::TunnelSubcommand::Update { .. }
                    | tunnel_cli::TunnelSubcommand::RemoteUpdate { .. }
            );
            let rt = if needs_multithread {
                tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()?
            } else {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
            };
            let code = rt.block_on(tunnel_cli::run_tunnel_subcommand(cmd))?;
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = parse_args()?;
    let secret_key = match &cli.key_file {
        Some(path) => Some(load_or_generate_secret_key(path)?),
        None => None,
    };

    if cli.print_id {
        let key = secret_key.unwrap_or_else(aether_core::transport::SecretKey::generate);
        println!("{}", key.public());
        return Ok(());
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let mut transport = if cli.loopback {
        TransportConfig::loopback()
    } else {
        TransportConfig::default()
    };
    transport.configure_relays(
        cli.relay_urls,
        cli.relay_token.as_deref().unwrap_or_default(),
    );

    let mut viewer_cfg = ViewerConfig {
        transport: transport.clone(),
        ..Default::default()
    };
    if let Some(name) = cli.device_name {
        viewer_cfg.device_name = name;
    }

    let endpoint = rt.block_on(AetherEndpoint::bind(transport, secret_key))?;
    info!(
        device = %viewer_cfg.device_name,
        endpoint_id = %endpoint.endpoint_id(),
        os = ?current_os(),
        alpn = %String::from_utf8_lossy(ALPN_AETHER_V1),
        protocol_version = PROTOCOL_VERSION,
        preset = ?viewer_cfg.default_preference.quality_preset,
        "aether-viewer initialized (Route A2)"
    );

    let Some(target_id_str) = cli.connect_id else {
        info!("no --connect target provided; pass --connect <HOST_ENDPOINT_ID> [--gui] to start a session");
        rt.block_on(endpoint.close());
        return Ok(());
    };

    let target_id = parse_endpoint_id(&target_id_str)?;
    let mut target_addr = EndpointAddr::new(target_id);
    for ip in cli.direct_addrs {
        target_addr = target_addr.with_ip_addr(ip);
    }
    for url_str in &viewer_cfg.transport.relay_urls {
        let relay_url: RelayUrl = url_str
            .parse()
            .with_context(|| format!("invalid relay url: {url_str}"))?;
        target_addr = target_addr.with_relay_url(relay_url);
    }

    if cli.gui {
        #[cfg(feature = "gui")]
        {
            return gui::run_gui_session(rt.handle().clone(), endpoint, viewer_cfg, target_addr);
        }
        #[cfg(not(feature = "gui"))]
        {
            rt.block_on(endpoint.close());
            bail!("--gui requires building aether-viewer with `--features gui` (use AetherDesk for desktop GUI)");
        }
    }

    rt.block_on(run_headless_cli(
        endpoint,
        viewer_cfg,
        target_addr,
        cli.expect_frames,
    ))
}

async fn run_headless_cli(
    endpoint: AetherEndpoint,
    viewer_cfg: ViewerConfig,
    target_addr: EndpointAddr,
    expect_frames: u32,
) -> anyhow::Result<()> {
    let conn = endpoint.connect(target_addr).await?;
    let metrics = conn.link_metrics(0.0);
    info!(
        host = %conn.remote_id(),
        path_mode = ?metrics.path_mode,
        delivery_mode = ?metrics.delivery_mode,
        rtt_ms = metrics.rtt_ms,
        max_datagram = metrics.max_datagram_bytes,
        "connected to host"
    );

    let client_caps = ClientCapabilities {
        protocol_version: PROTOCOL_VERSION,
        os: current_os(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        supported_codecs: vec![VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::H264],
        supported_chroma: vec![ChromaSubsampling::Yuv444, ChromaSubsampling::Yuv420],
        supported_bit_depths: vec![BitDepth::Bit10, BitDepth::Bit8],
        supports_still_rgb_refinement: true,
        max_width: 3840,
        max_height: 2400,
        max_fps: 120,
    };

    let session = viewer_perform_handshake(&conn, &viewer_cfg, client_caps, None).await?;
    info!(
        host_name = %session.host_name,
        host_os = ?session.host_os,
        negotiated = ?session.negotiated,
        displays = session.displays.len(),
        "Route A2 handshake succeeded"
    );

    let mut input_tx = conn.open_reliable_input_stream().await?;
    input_tx
        .send(&ReliableInputEvent::MouseButton {
            point: NormalizedPoint {
                display_id: 0,
                x: 0.5,
                y: 0.5,
            },
            button: MouseButton::Left,
            state: KeyState::Pressed,
        })
        .await?;
    input_tx.send(&ReliableInputEvent::ReleaseAllKeys).await?;

    conn.send_pointer_move(
        1,
        now_us(),
        &PointerMoveDatagram {
            point: NormalizedPoint {
                display_id: 0,
                x: 0.51,
                y: 0.52,
            },
            relative_dx: 4,
            relative_dy: 2,
        },
    )?;

    conn.send_ping_probe(
        1,
        now_us(),
        &PingProbePayload {
            probe_id: 1,
            is_reply: false,
            sender_timestamp_us: now_us(),
            echoed_timestamp_us: 0,
        },
    )?;

    if expect_frames > 0 {
        let (uni_tx, mut uni_rx) = tokio::sync::mpsc::channel::<IncomingUniChannel>(16);
        let conn_uni = conn.clone();
        let uni_task = tokio::spawn(async move {
            while let Ok(ch) = conn_uni.accept_uni_channel().await {
                if uni_tx.send(ch).await.is_err() {
                    break;
                }
            }
        });
        let (ctrl_tx, mut ctrl_rx) = tokio::sync::mpsc::channel::<Option<ControlMessage>>(16);
        let mut ctrl_stream = session.control;
        let ctrl_task = tokio::spawn(async move {
            loop {
                match ctrl_stream.recv().await {
                    Ok(Some(msg)) => {
                        if ctrl_tx.send(Some(msg)).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) | Err(_) => {
                        let _ = ctrl_tx.send(None).await;
                        break;
                    }
                }
            }
        });

        let mut reassembler = FecReassembler::default();
        let mut frames_received = 0u32;
        let mut fec_recoveries = 0u32;
        let mut still_received = !session.negotiated.still_rgb_refinement_enabled;
        let mut ping_rtt_us: Option<u64> = None;

        let deadline = Instant::now() + Duration::from_secs(10);
        while (frames_received < expect_frames || !still_received) && Instant::now() < deadline {
            tokio::select! {
                res = conn.read_datagram() => {
                    let raw = res?;
                    let (hdr, _) = DatagramHeader::decode(raw.clone())?;
                    match hdr.kind {
                        DatagramKind::VideoShard => {
                            if let ReassembleOutcome::Completed { frame, .. } =
                                reassembler.push_datagram(raw, Instant::now())?
                            {
                                frames_received += 1;
                                if frame.recovered_with_fec {
                                    fec_recoveries += 1;
                                }
                                info!(
                                    frame_id = frame.frame_id,
                                    bytes = frame.payload.len(),
                                    recovered_with_fec = frame.recovered_with_fec,
                                    "received P2P FEC video frame"
                                );
                            }
                        }
                        DatagramKind::PingProbe => {
                            if let Ok((_, probe)) = decode_datagram_payload::<PingProbePayload>(raw) {
                                if probe.is_reply {
                                    let rtt = now_us().saturating_sub(probe.echoed_timestamp_us);
                                    ping_rtt_us = Some(rtt);
                                    info!(rtt_us = rtt, "received OWD ping probe reply");
                                }
                            }
                        }
                        _ => {}
                    }
                }
                maybe_uni = uni_rx.recv() => {
                    let Some(uni) = maybe_uni else { break };
                    match uni {
                        IncomingUniChannel::VideoFrame { header, payload } => {
                            frames_received += 1;
                            info!(
                                frame_id = header.frame_id,
                                bytes = payload.len(),
                                "received MoQ relay video frame"
                            );
                        }
                        IncomingUniChannel::StillRefinement(still) => {
                            still_received = true;
                            info!(
                                base_frame_id = still.base_frame_id,
                                tiles = still.tiles.len(),
                                "received lossless RGB StillRefinementFrame"
                            );
                        }
                        IncomingUniChannel::CancelledVideoFrame => {}
                        IncomingUniChannel::ReliableInput(_) => {}
                    }
                }
                maybe_ctrl = ctrl_rx.recv() => {
                    if let Some(Some(ControlMessage::Telemetry(snap))) = maybe_ctrl {
                        info!(telemetry = ?snap, "received host telemetry snapshot");
                    }
                }
            }
        }
        uni_task.abort();
        ctrl_task.abort();

        if frames_received < expect_frames {
            bail!(
                "timed out waiting for video frames: expected {}, got {}",
                expect_frames,
                frames_received
            );
        }
        if !still_received {
            bail!("timed out waiting for StillRefinementFrame");
        }

        info!(
            frames_received,
            fec_recoveries,
            still_received,
            ping_rtt_us = ?ping_rtt_us,
            "E2E Route A2 verification completed successfully"
        );
    }

    conn.close(0, b"viewer done");
    endpoint.close().await;
    Ok(())
}
