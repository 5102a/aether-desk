use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aether_core::agent_hub::gateway::AgentHubGatewayHandle;
use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::{now_unix_secs, short_id, DeskAppConfig};
use aether_core::audit::AuditLogger;
use aether_core::config::HostConfig;
use aether_core::daemon_ipc::{
    acquire_single_instance, DaemonMode, DaemonRequest, DaemonResponse, DaemonStatusInfo,
    SingleInstanceAcquire,
};
use aether_core::desktop_registry::DesktopSessionRegistry;
use aether_core::desktop_session::{
    enumerate_host_displays, spawn_host_input_tasks_with_guard_and_injection,
    start_host_desktop_stream_with_policy, HostSessionPolicy, HostStreamEvent,
};
use aether_core::negotiation::HostMediaCapabilities;
use aether_core::peer_acl::PeerAcl;
use aether_core::platform::current_os;
use aether_core::platform::privacy::PrivacyCurtainController;
use aether_core::protocol::control::{ControlMessage, TelemetrySnapshot};
use aether_core::protocol::media::{StillPatchCodec, StillRefinementFrame, StillRefinementTile};
use aether_core::protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_core::protocol::{ALPN_AETHER_TUNNEL_V1, ALPN_AETHER_V1, PROTOCOL_VERSION};
use aether_core::session::host_perform_handshake_with_access;
use aether_core::transport::fec::FecFrameDescriptor;
use aether_core::transport::identity::{load_or_generate_secret_key, parse_endpoint_id};
use aether_core::transport::iroh_backend::{AetherConnection, AetherEndpoint};
use aether_core::transport::session::TransportConfig;
use aether_core::tunnel::{audit_peer_tag, serve_tunnel_connection, TunnelHostContext};
use aether_core::version::{APP_VERSION, GIT_SHA};
use anyhow::{bail, Context};
use tokio::sync::{mpsc, Notify};
use tracing::{info, warn};

#[derive(Default)]
struct CliArgs {
    daemon_mode: bool,
    system_service_worker: bool,
    win_service_broker: bool,
    install_service: bool,
    uninstall_service: bool,
    restart_service: bool,
    service_status: bool,
    allow_user_sid: Option<String>,
    config_dir: Option<PathBuf>,
    key_file: Option<PathBuf>,
    allow_peers: Vec<String>,
    relay_urls: Vec<String>,
    relay_token: Option<String>,
    device_name: Option<String>,
    print_addr_file: Option<PathBuf>,
    loopback: bool,
    no_relay: bool,
    nearby: bool,
    demo_frames: u32,
    once: bool,
    virtual_display: Option<(u32, u32)>,
    disable_port_forward: bool,
    allow_lan_forward: bool,
    disable_terminal: bool,
    disable_file_transfer: bool,
    disable_os_input: bool,
}

fn parse_args() -> anyhow::Result<CliArgs> {
    let mut args = CliArgs::default();
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "daemon" | "--daemon" => args.daemon_mode = true,
            "--system-service" => {
                args.daemon_mode = true;
                args.system_service_worker = true;
            }
            "--win-service" => args.win_service_broker = true,
            "install-service" | "--install-service" => args.install_service = true,
            "uninstall-service" | "--uninstall-service" => args.uninstall_service = true,
            "restart-service" | "--restart-service" => args.restart_service = true,
            "service-status" | "--service-status" => args.service_status = true,
            "--allow-user-sid" => args.allow_user_sid = Some(next_val(&mut it, &flag)?),
            "--config-dir" => args.config_dir = Some(PathBuf::from(next_val(&mut it, &flag)?)),
            "--key-file" => args.key_file = Some(PathBuf::from(next_val(&mut it, &flag)?)),
            "--allow-peer" => {
                let value = next_val(&mut it, &flag)?;
                args.allow_peers.push(
                    parse_endpoint_id(&value)
                        .map_err(|_| anyhow::anyhow!("--allow-peer requires a valid device ID"))?
                        .to_string(),
                );
            }
            "--relay-url" => args.relay_urls.push(next_val(&mut it, &flag)?),
            "--relay-token" => args.relay_token = Some(next_val(&mut it, &flag)?),
            "--device-name" => args.device_name = Some(next_val(&mut it, &flag)?),
            "--print-addr-file" => {
                args.print_addr_file = Some(PathBuf::from(next_val(&mut it, &flag)?));
            }
            "--virtual-display" => {
                let raw = next_val(&mut it, &flag)?;
                let (w, h) = raw
                    .split_once('x')
                    .context("expected --virtual-display WIDTHxHEIGHT (e.g. 2560x1440)")?;
                args.virtual_display = Some((w.parse()?, h.parse()?));
            }
            "--loopback" => args.loopback = true,
            "--no-relay" => args.no_relay = true,
            "--nearby" => args.nearby = true,
            "--once" => args.once = true,
            "--demo-frames" => {
                let raw = next_val(&mut it, &flag)?;
                args.demo_frames = raw.parse().context("invalid --demo-frames u32")?;
            }
            "--disable-port-forward" => args.disable_port_forward = true,
            "--allow-lan-forward" => args.allow_lan_forward = true,
            "--disable-terminal" => args.disable_terminal = true,
            "--disable-file-transfer" => args.disable_file_transfer = true,
            "--disable-os-input" => args.disable_os_input = true,
            "--help" | "-h" => {
                println!(
                    "Usage:\n  \
                     aether-host daemon [--system-service] [--disable-os-input] [--config-dir PATH]\n  \
                     aether-host install-service [--config-dir PATH] [--allow-user-sid SID]\n  \
                     aether-host restart-service\n  \
                     aether-host uninstall-service\n  \
                     aether-host service-status\n  \
                     aether-host --win-service [--config-dir PATH]   # Windows SCM Session-0 broker\n  \
                     aether-host [--key-file PATH] [--allow-peer ENDPOINT_ID]... \
                     [--relay-url HTTPS_URL]... [--relay-token TOKEN] [--device-name NAME] \
                     [--virtual-display WxH] [--loopback] [--no-relay] [--nearby] [--demo-frames N] [--once] \
                     [--print-addr-file PATH] [--disable-port-forward] [--allow-lan-forward] \
                     [--disable-terminal] [--disable-file-transfer] [--disable-os-input]"
                );
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    anyhow::ensure!(
        !args.nearby || !(args.daemon_mode || args.loopback),
        "--nearby requires a standalone LAN host"
    );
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

fn init_host_logging(file_log_name: Option<&str>) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    if let Some(name) = file_log_name {
        let log_path = DeskAppConfig::config_dir().join(name);
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(file) = std::fs::File::create(&log_path) {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .try_init();
            return;
        }
    }
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

fn main() -> anyhow::Result<()> {
    let cli = parse_args()?;
    if let Some(dir) = &cli.config_dir {
        std::env::set_var("AETHER_CONFIG_DIR", dir);
    }
    if let Some(sid) = &cli.allow_user_sid {
        std::env::set_var("AETHER_ALLOW_USER_SID", sid);
    }

    if cli.win_service_broker {
        init_host_logging(Some("aether-service.log"));
        #[cfg(target_os = "windows")]
        {
            let host_exe =
                std::env::current_exe().context("failed resolving aether-host.exe path")?;
            let config_dir = DeskAppConfig::config_dir();
            aether_core::platform::windows::run_windows_service_broker(host_exe, config_dir)
                .map_err(|e| anyhow::anyhow!(e))?;
            return Ok(());
        }
        #[cfg(not(target_os = "windows"))]
        bail!("--win-service is only supported on Windows");
    }

    if cli.install_service {
        init_host_logging(None);
        let host_exe = std::env::current_exe().context("failed resolving aether-host path")?;
        let msg = aether_core::service_install::install_host_service(&host_exe)?;
        println!("{msg}");
        return Ok(());
    }
    if cli.uninstall_service {
        init_host_logging(None);
        let msg = aether_core::service_install::uninstall_host_service()?;
        println!("{msg}");
        return Ok(());
    }
    if cli.restart_service {
        init_host_logging(None);
        #[cfg(target_os = "windows")]
        {
            let msg = aether_core::platform::windows::restart_system_service()
                .map_err(|e| anyhow::anyhow!(e))?;
            println!("{msg}");
            return Ok(());
        }
        #[cfg(not(target_os = "windows"))]
        bail!("restart-service is currently implemented for Windows AetherDeskService");
    }
    if cli.service_status {
        let st = aether_core::service_install::query_host_service_status();
        println!(
            "platform={} installed={} service={} detail={}",
            st.platform, st.installed, st.unit_or_task, st.detail
        );
        return Ok(());
    }

    init_host_logging(if cli.system_service_worker {
        Some("aether-desk.log")
    } else {
        None
    });

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async_main(cli))
}

async fn async_main(cli: CliArgs) -> anyhow::Result<()> {
    if cli.daemon_mode {
        return run_single_instance_daemon(cli.system_service_worker, cli.disable_os_input).await;
    }

    let secret_key = match &cli.key_file {
        Some(path) => Some(load_or_generate_secret_key(path)?),
        None => None,
    };

    #[cfg(target_os = "macos")]
    let _keep_awake = aether_core::platform::macos::MacKeepAwakeGuard::acquire();
    #[cfg(target_os = "windows")]
    let _keep_awake = aether_core::platform::windows::WinKeepAwakeGuard::acquire();
    #[cfg(target_os = "linux")]
    let _keep_awake = aether_core::platform::linux::LinuxKeepAwakeGuard::acquire();

    #[cfg(target_os = "macos")]
    let _virtual_display = match cli.virtual_display {
        Some((w, h)) => {
            match aether_core::platform::macos::MacVirtualDisplay::create(w, h, 60, false) {
                Ok(vd) => Some(vd),
                Err(e) => {
                    warn!(error = %e, "could not create CGVirtualDisplay; falling back to physical display");
                    None
                }
            }
        }
        None => None,
    };
    #[cfg(not(target_os = "macos"))]
    let _ = cli.virtual_display;

    #[cfg(target_os = "macos")]
    {
        let perms = aether_core::platform::macos::check_permissions();
        if !perms.all_granted() {
            warn!(
                screen_recording = perms.screen_capture_granted,
                accessibility = perms.accessibility_granted,
                "missing macOS TCC permissions; grant access in System Settings -> Privacy & Security"
            );
        }
    }

    let mut transport = if cli.loopback {
        TransportConfig::loopback()
    } else {
        TransportConfig::default()
    };
    if cli.no_relay {
        anyhow::ensure!(
            cli.relay_urls.is_empty(),
            "--no-relay conflicts with --relay-url"
        );
        transport.allow_relay_fallback = false;
        transport.use_default_public_relays = false;
    }
    transport.allowed_peer_ids = cli.allow_peers;
    if !cli.relay_urls.is_empty() {
        transport.relay_urls = cli.relay_urls;
        transport.use_default_public_relays = false;
    }
    transport.relay_auth_token = cli.relay_token;

    let tunnel_caps = TunnelCapabilities {
        allow_port_forward: !cli.disable_port_forward,
        allow_lan_forward_targets: cli.allow_lan_forward,
        allow_remote_terminal: !cli.disable_terminal,
        allow_file_transfer: !cli.disable_file_transfer,
    };

    let mut host_cfg = HostConfig {
        transport: transport.clone(),
        tunnel_capabilities: tunnel_caps,
        ..Default::default()
    };
    if let Some(name) = cli.device_name {
        host_cfg.device_name = name;
    }

    let endpoint = AetherEndpoint::bind(transport, secret_key).await?;

    let direct_addrs = endpoint.direct_hints();

    info!(
        device = %host_cfg.device_name,
        endpoint_id = %endpoint.endpoint_id(),
        direct_addrs = ?direct_addrs,
        os = ?current_os(),
        alpn_desktop = %String::from_utf8_lossy(ALPN_AETHER_V1),
        alpn_tunnel = %String::from_utf8_lossy(ALPN_AETHER_TUNNEL_V1),
        protocol_version = PROTOCOL_VERSION,
        allowlist_len = host_cfg.transport.allowed_peer_ids.len(),
        tunnel_caps = ?tunnel_caps,
        "aether-host ready (Route A2 + Headless Tunnel)"
    );

    if let Some(path) = &cli.print_addr_file {
        let mut lines = vec![format!("endpoint_id={}", endpoint.endpoint_id())];
        for ip in &direct_addrs {
            lines.push(format!("direct_addr={ip}"));
        }
        std::fs::write(path, lines.join("\n") + "\n")
            .with_context(|| format!("failed writing addr file {}", path.display()))?;
    }

    if host_cfg.transport.allowed_peer_ids.is_empty() {
        warn!("no --allow-peer configured: all incoming connections will be rejected by Zero-Trust ACL");
    }

    let host_caps = HostMediaCapabilities::for_current_os();
    let privacy = PrivacyCurtainController::new();
    let audit_logger = AuditLogger::new(DeskAppConfig::audit_log_file_path());
    let standalone_cfg = DeskAppConfig::load_or_default(&DeskAppConfig::config_file_path());
    // CLI `--disable-os-input` and persisted config are fail-safe ORed: either one disables
    // OS input injection for every standalone session path.
    let disable_os_input =
        effective_disable_os_input(cli.disable_os_input, standalone_cfg.disable_os_input);
    let agent_hub = AgentHubService::new(
        endpoint.endpoint_id().to_string(),
        &standalone_cfg,
        None,
        DeskAppConfig::agent_artifacts_dir(),
        Some(audit_logger.clone()),
    );
    agent_hub.set_shared_endpoint(Some(endpoint.clone()));
    let _standalone_gateway = if standalone_cfg.agent_hub.enabled {
        agent_hub
            .start_local_gateway(DeskAppConfig::agent_hub_descriptor_file_path())
            .await
            .ok()
    } else {
        None
    };
    // Standalone mode authorizes peers through the CLI `--allow-peer` allowlist; merge any
    // persisted per-peer permissions/expiry from `allowed_peers` so revocation/TTL still apply.
    // A single `PeerAcl` lock keeps permissions and legacy expiry atomic.
    let mut standalone_acl = PeerAcl::from_entries(&standalone_cfg.allowed_peers);
    for id in &host_cfg.transport.allowed_peer_ids {
        let key = id.trim();
        if key.is_empty() || standalone_acl.contains(key) {
            continue;
        }
        standalone_acl.insert(key, PeerPermissions::paired(), None);
    }
    let standalone_acl = Arc::new(RwLock::new(standalone_acl));
    let desktop_sessions: Arc<DesktopSessionRegistry> = Arc::new(DesktopSessionRegistry::new());
    let standalone_audit_logger = audit_logger.clone();
    let tunnel_ctx = TunnelHostContext::new(
        host_cfg.device_name.clone(),
        Arc::new(RwLock::new(tunnel_caps)),
        None,
    )
    .with_privacy(privacy)
    .with_audit_logger(audit_logger)
    .with_peer_acl(Arc::clone(&standalone_acl))
    .with_agent_hub(Arc::clone(&agent_hub));

    let mut responder = tokio::task::JoinSet::new();
    if cli.nearby {
        let ep = endpoint.clone();
        let name = host_cfg.device_name.clone();
        let acl = Arc::clone(&standalone_acl);
        ep.enable_allowlist_pairing_with_check(move |peer| {
            acl.read()
                .is_ok_and(|guard| guard.resolve(peer, now_unix_secs()).is_ok())
        });
        ep.set_nearby_visible(true);
        responder.spawn(async move { ep.serve_nearby(&name).await });
    }
    let mut authorization_tick = tokio::time::interval(Duration::from_secs(1));
    authorization_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let conn = tokio::select! {
            _ = authorization_tick.tick() => {
                let snapshot = standalone_acl
                    .write()
                    .map(|mut guard| { guard.close_revoked_tunnels(now_unix_secs()); guard.clone() })
                    .unwrap_or_default();
                if let Some(rev) = desktop_sessions.enforce_authorization(
                    &snapshot,
                    now_unix_secs(),
                    Some(&standalone_audit_logger),
                ) {
                    warn!(
                        peer = %short_id(&rev.peer_id),
                        reason = %rev.reason,
                        "terminated standalone desktop session"
                    );
                }
                continue;
            }
            res = endpoint.accept_authorized() => res?,
        };
        let metrics = conn.link_metrics(0.0);
        info!(
            peer = %conn.remote_id(),
            alpn = %String::from_utf8_lossy(conn.alpn()),
            path_mode = ?metrics.path_mode,
            delivery_mode = ?metrics.delivery_mode,
            rtt_ms = metrics.rtt_ms,
            "authorized peer connected"
        );

        if conn.is_tunnel() {
            if cli.once {
                run_once_authorized(
                    async {
                        serve_tunnel_connection(conn, tunnel_ctx).await;
                        Ok(())
                    },
                    authorization_tick,
                    &standalone_acl,
                    &desktop_sessions,
                    &standalone_audit_logger,
                    now_unix_secs,
                )
                .await;
                break;
            }
            let ctx = tunnel_ctx.clone();
            tokio::spawn(async move {
                serve_tunnel_connection(conn, ctx).await;
            });
            continue;
        }

        let peer_str = conn.remote_id().to_string();
        let authorized = match desktop_sessions.install_session_authorized(
            &standalone_acl,
            now_unix_secs(),
            &peer_str,
            conn.clone(),
        ) {
            Ok(authorized) => authorized,
            Err(reason) => {
                let action = if reason.contains("desktop_view") {
                    "desktop_view_denied"
                } else if reason.contains("expired") {
                    "peer_auth_expired"
                } else {
                    "peer_auth_denied"
                };
                standalone_audit_logger.record(&audit_peer_tag(&peer_str), action, reason, false);
                warn!(peer = %short_id(&peer_str), reason, "rejected unauthorized desktop session");
                conn.close(403, b"peer_auth_denied");
                continue;
            }
        };
        let peer_perm = authorized.permissions;
        let view_only_flag = authorized.view_only_flag;
        let live_permissions = authorized.live_permissions;
        let session_id = authorized.session_id;

        if cli.once {
            let policy = HostSessionPolicy {
                allow_os_input_injection: allow_os_input_injection(disable_os_input),
                peer_permissions: peer_perm,
                live_permissions: Some(live_permissions),
                view_only_flag,
                ..Default::default()
            };
            let session = handle_desktop_session_with_policy(
                conn,
                host_cfg.clone(),
                host_caps.clone(),
                cli.demo_frames,
                policy,
            );
            if let Some(rev) = run_once_authorized(
                session,
                authorization_tick,
                &standalone_acl,
                &desktop_sessions,
                &standalone_audit_logger,
                now_unix_secs,
            )
            .await
            {
                warn!(
                    peer = %short_id(&rev.peer_id),
                    reason = %rev.reason,
                    "terminated --once standalone desktop session"
                );
            }
            desktop_sessions.finish_session(session_id);
            break;
        }

        let cfg_clone = host_cfg.clone();
        let caps_clone = host_caps.clone();
        let demo_frames = cli.demo_frames;
        let session_disable_os_input = disable_os_input;
        let desktop_sessions_c = Arc::clone(&desktop_sessions);
        tokio::spawn(async move {
            let policy = HostSessionPolicy {
                allow_os_input_injection: allow_os_input_injection(session_disable_os_input),
                peer_permissions: peer_perm,
                live_permissions: Some(live_permissions),
                view_only_flag,
                ..Default::default()
            };
            if let Err(e) =
                handle_desktop_session_with_policy(conn, cfg_clone, caps_clone, demo_frames, policy)
                    .await
            {
                warn!(error = %e, "desktop session error");
            }
            desktop_sessions_c.finish_session(session_id);
        });
    }

    endpoint.close().await;
    Ok(())
}

// ============================================================================
// Single-Instance Headless Core Daemon (`aether-host daemon`)
// ============================================================================

struct DaemonHostSlot {
    endpoint: AetherEndpoint,
    task: tokio::task::JoinHandle<()>,
    desktop_sessions: Arc<DesktopSessionRegistry>,
}

struct DaemonRuntimeState {
    daemon_mode: DaemonMode,
    disable_os_input: bool,
    config_path: PathBuf,
    key_path: PathBuf,
    endpoint_id: String,
    config: Mutex<DeskAppConfig>,
    caps_lock: Arc<RwLock<TunnelCapabilities>>,
    allow_power: Arc<AtomicBool>,
    peer_acl: Arc<RwLock<PeerAcl>>,
    privacy: PrivacyCurtainController,
    audit_logger: AuditLogger,
    agent_hub: Arc<AgentHubService>,
    agent_gateway: tokio::sync::Mutex<Option<AgentHubGatewayHandle>>,
    logs: Mutex<Vec<String>>,
    host_slot: tokio::sync::Mutex<Option<DaemonHostSlot>>,
    shutdown_notify: Arc<Notify>,
}

impl DaemonRuntimeState {
    fn push_log(&self, line: impl Into<String>) {
        let msg = line.into();
        info!(daemon_log = %msg);
        if let Ok(mut g) = self.logs.lock() {
            g.push(msg);
            if g.len() > 300 {
                let drain = g.len() - 300;
                g.drain(..drain);
            }
        }
    }

    fn sync_shared_policies(&self, cfg: &DeskAppConfig) {
        if let Ok(mut g) = self.caps_lock.write() {
            *g = cfg.tunnel_capabilities;
        }
        self.allow_power
            .store(cfg.allow_power_control, Ordering::Relaxed);
        if let Ok(mut g) = self.peer_acl.write() {
            g.replace_entries(&cfg.allowed_peers);
        }
        self.agent_hub.sync_app_config(cfg);
    }

    async fn sync_agent_gateway(&self, enabled: bool) {
        let mut slot = self.agent_gateway.lock().await;
        if enabled && slot.is_none() {
            match self
                .agent_hub
                .start_local_gateway(DeskAppConfig::agent_hub_descriptor_file_path())
                .await
            {
                Ok(handle) => {
                    self.push_log(format!(
                        "A2A Agent Hub 本地网关已启动 ({})",
                        handle.descriptor.base_url
                    ));
                    *slot = Some(handle);
                }
                Err(e) => {
                    self.push_log(format!("A2A Agent Hub 本地网关启动失败: {e}"));
                }
            }
        } else if !enabled && slot.is_some() {
            *slot = None;
            self.push_log("A2A Agent Hub 本地网关已停止");
        }
    }

    async fn stop_host(&self) {
        let mut slot = self.host_slot.lock().await;
        self.stop_locked(&mut slot).await;
    }

    async fn stop_locked(&self, slot: &mut Option<DaemonHostSlot>) {
        if let Some(active) = slot.take() {
            self.agent_hub.set_shared_endpoint(None);
            let _ = active.desktop_sessions.disconnect_active("host_stopped");
            active.task.abort();
            active.endpoint.close().await;
            self.privacy.disable();
            self.push_log("Headless Host 服务已停止");
        }
    }

    async fn start_host(self: &Arc<Self>) -> Result<(), String> {
        // Keep binding and publication in one transaction with peer updates.
        // Otherwise a grant made while binding can miss the new listener.
        let mut slot = self.host_slot.lock().await;
        self.stop_locked(&mut slot).await;

        let cfg = self
            .config
            .lock()
            .map_err(|_| "config lock poisoned".to_string())?
            .clone();
        self.sync_shared_policies(&cfg);

        let key = DeskAppConfig::load_or_create_device_key(&self.key_path)
            .map_err(|e| format!("failed loading device.key: {e}"))?;
        let host_cfg = cfg.build_host_config();
        let endpoint = AetherEndpoint::bind(host_cfg.transport.clone(), Some(key))
            .await
            .map_err(|e| format!("bind host endpoint failed: {e}"))?;

        let online = endpoint.is_relay_online();
        let desktop_sessions: Arc<DesktopSessionRegistry> = Arc::new(DesktopSessionRegistry::new());

        let (audit_tx, mut audit_rx) = mpsc::unbounded_channel::<String>();
        let state_log = Arc::clone(self);
        tokio::spawn(async move {
            while let Some(line) = audit_rx.recv().await {
                state_log.push_log(line);
            }
        });

        let tunnel_ctx = TunnelHostContext::new(
            host_cfg.device_name.clone(),
            Arc::clone(&self.caps_lock),
            Some(audit_tx),
        )
        .with_privacy(self.privacy.clone())
        .with_audit_logger(self.audit_logger.clone())
        .with_allow_power_control(Arc::clone(&self.allow_power))
        .with_peer_acl(Arc::clone(&self.peer_acl))
        .with_agent_hub(Arc::clone(&self.agent_hub));
        self.agent_hub.set_shared_endpoint(Some(endpoint.clone()));
        self.sync_agent_gateway(cfg.agent_hub.enabled).await;

        let ep_loop = endpoint.clone();
        let host_caps = HostMediaCapabilities::for_current_os();
        let desktop_sessions_loop = Arc::clone(&desktop_sessions);
        let state_bg = Arc::clone(self);
        let task = tokio::spawn(async move {
            let mut authorization_tick = tokio::time::interval(Duration::from_secs(1));
            authorization_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let conn = match tokio::select! {
                    res = ep_loop.accept_authorized() => res,
                    _ = authorization_tick.tick() => {
                        let snapshot = state_bg
                            .peer_acl
                            .write()
                            .map(|mut guard| { guard.close_revoked_tunnels(now_unix_secs()); guard.clone() })
                            .unwrap_or_default();
                        if let Some(rev) = desktop_sessions_loop.enforce_authorization(
                            &snapshot,
                            now_unix_secs(),
                            Some(&state_bg.audit_logger),
                        ) {
                            state_bg.push_log(format!(
                                "已终止桌面会话 {}：{}",
                                short_id(&rev.peer_id),
                                rev.reason
                            ));
                            state_bg.privacy.disable();
                        }
                        continue;
                    }
                } {
                    Ok(c) => c,
                    Err(e) => {
                        state_bg.push_log(format!("Host accept loop ended: {e}"));
                        break;
                    }
                };
                let peer_str = conn.remote_id().to_string();
                if conn.is_tunnel() {
                    let peer_perm = {
                        let snapshot = state_bg
                            .peer_acl
                            .read()
                            .map(|guard| guard.clone())
                            .unwrap_or_default();
                        snapshot.resolve(&peer_str, now_unix_secs())
                    };
                    if let Err(reason) = peer_perm {
                        let action = if reason.contains("expired") {
                            "peer_auth_expired"
                        } else {
                            "peer_auth_denied"
                        };
                        state_bg.audit_logger.record(
                            &audit_peer_tag(&peer_str),
                            action,
                            reason,
                            false,
                        );
                        state_bg.push_log(format!(
                            "已拒绝未授权或过期授权设备接入: {} ({reason})",
                            short_id(&peer_str)
                        ));
                        if let Ok(cfg_guard) = state_bg.config.lock() {
                            ep_loop.set_allowed_peer_ids(cfg_guard.active_allowed_peer_ids());
                        }
                        drop(conn);
                        continue;
                    }
                    let ctx = tunnel_ctx.clone();
                    tokio::spawn(async move {
                        serve_tunnel_connection(conn, ctx).await;
                    });
                    continue;
                }
                let authorized = match desktop_sessions_loop.install_session_authorized(
                    &state_bg.peer_acl,
                    now_unix_secs(),
                    &peer_str,
                    conn.clone(),
                ) {
                    Ok(authorized) => authorized,
                    Err(reason) => {
                        let action = if reason.contains("desktop_view") {
                            "desktop_view_denied"
                        } else if reason.contains("expired") {
                            "peer_auth_expired"
                        } else {
                            "peer_auth_denied"
                        };
                        state_bg.audit_logger.record(
                            &audit_peer_tag(&peer_str),
                            action,
                            reason,
                            false,
                        );
                        state_bg.push_log(format!(
                            "已拒绝未授权或过期授权设备接入: {} ({reason})",
                            short_id(&peer_str)
                        ));
                        conn.close(403, b"desktop_auth_denied");
                        continue;
                    }
                };
                let peer_perm = authorized.permissions;
                let view_only_flag = authorized.view_only_flag;
                let live_permissions = authorized.live_permissions;
                let session_id = authorized.session_id;
                let hcfg = host_cfg.clone();
                let hcaps = host_caps.clone();
                let desktop_sessions_c = Arc::clone(&desktop_sessions_loop);
                let sess_cfg = state_bg
                    .config
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                let default_priv_cfg = sess_cfg.privacy_screensaver.to_privacy_config(true);
                let auto_priv = if sess_cfg.privacy_screensaver.auto_enable_on_connect {
                    Some(default_priv_cfg.clone())
                } else {
                    None
                };
                let policy = HostSessionPolicy {
                    privacy: state_bg.privacy.clone(),
                    auto_privacy_config: auto_priv,
                    host_default_privacy: Some(Arc::new(RwLock::new(default_priv_cfg))),
                    allow_power_control: Arc::clone(&state_bg.allow_power),
                    lock_on_disconnect: sess_cfg.lock_on_disconnect,
                    peer_permissions: peer_perm,
                    live_permissions: Some(live_permissions),
                    audit_logger: Some(state_bg.audit_logger.clone()),
                    view_only_flag,
                    shortcut_dispatcher: None,
                    allow_virtual_display_match: sess_cfg.enable_virtual_display
                        || sess_cfg.match_viewer_resolution,
                    allow_relay_media: sess_cfg.allow_relay_media,
                    allow_os_input_injection: allow_os_input_injection(effective_disable_os_input(
                        state_bg.disable_os_input,
                        sess_cfg.disable_os_input,
                    )),
                };
                tokio::spawn(async move {
                    if let Err(e) =
                        handle_desktop_session_with_policy(conn, hcfg, hcaps, 0, policy).await
                    {
                        warn!(error = %e, "daemon desktop session ended with error");
                    }
                    desktop_sessions_c.finish_session(session_id);
                });
            }
        });

        self.push_log(format!(
            "Headless Core Daemon 已启动 (EndpointId={}, relay_online={}, peers={})",
            self.endpoint_id,
            online,
            cfg.allowed_peers.len()
        ));

        *slot = Some(DaemonHostSlot {
            endpoint,
            task,
            desktop_sessions,
        });
        Ok(())
    }

    async fn build_status(&self) -> DaemonStatusInfo {
        let cfg = self.config.lock().map(|g| g.clone()).unwrap_or_default();
        let slot = self.host_slot.lock().await;
        let (host_running, relay_online, direct_addrs, active_peer) = match slot.as_ref() {
            Some(s) => (
                true,
                s.endpoint.is_relay_online(),
                s.endpoint.direct_hints(),
                s.desktop_sessions.active_peer_id(),
            ),
            None => (false, false, Vec::new(), None),
        };
        DaemonStatusInfo {
            pid: std::process::id(),
            mode: self.daemon_mode,
            app_version: APP_VERSION.to_string(),
            git_sha: GIT_SHA.to_string(),
            device_name: cfg.effective_device_name(),
            endpoint_id: self.endpoint_id.clone(),
            host_running,
            relay_online,
            direct_addrs,
            active_peer,
            allowed_peers_count: cfg.allowed_peers.len(),
            saved_hosts_count: cfg.saved_hosts.len(),
        }
    }
}

async fn run_single_instance_daemon(
    system_service_worker: bool,
    disable_os_input: bool,
) -> anyhow::Result<()> {
    let desired_mode = if system_service_worker {
        DaemonMode::SystemService
    } else {
        DaemonMode::Headless
    };
    let ipc_path = DeskAppConfig::daemon_ipc_file_path();
    let guard = match acquire_single_instance(ipc_path.clone(), desired_mode).await? {
        SingleInstanceAcquire::Acquired(g) => g,
        SingleInstanceAcquire::AlreadyRunning(status)
        | SingleInstanceAcquire::CoexistWithSystemService(status) => {
            info!(
                pid = status.pid,
                mode = ?status.mode,
                version = %status.app_version,
                endpoint_id = %status.endpoint_id,
                "AetherDesk single-instance core is already running; exiting cleanly"
            );
            return Ok(());
        }
    };

    #[cfg(target_os = "macos")]
    let _keep_awake = aether_core::platform::macos::MacKeepAwakeGuard::acquire();
    #[cfg(target_os = "windows")]
    let _keep_awake = aether_core::platform::windows::WinKeepAwakeGuard::acquire();
    #[cfg(target_os = "linux")]
    let _keep_awake = aether_core::platform::linux::LinuxKeepAwakeGuard::acquire();

    let config_path = DeskAppConfig::config_file_path();
    let _pairing_owner = DeskAppConfig::pairing_guard(&config_path)?;
    let key_path = DeskAppConfig::key_file_path();
    let cfg = DeskAppConfig::load_or_default(&config_path);
    let key = DeskAppConfig::load_or_create_device_key(&key_path)?;
    let endpoint_id = key.public().to_string();

    let audit_logger = AuditLogger::new(DeskAppConfig::audit_log_file_path());
    let agent_hub = AgentHubService::new(
        endpoint_id.clone(),
        &cfg,
        Some(key.clone()),
        DeskAppConfig::agent_artifacts_dir(),
        Some(audit_logger.clone()),
    );
    let state = Arc::new(DaemonRuntimeState {
        daemon_mode: desired_mode,
        disable_os_input,
        config_path,
        key_path,
        endpoint_id,
        caps_lock: Arc::new(RwLock::new(cfg.tunnel_capabilities)),
        allow_power: Arc::new(AtomicBool::new(cfg.allow_power_control)),
        peer_acl: Arc::new(RwLock::new(PeerAcl::from_entries(&cfg.allowed_peers))),
        privacy: PrivacyCurtainController::new(),
        audit_logger,
        agent_hub,
        agent_gateway: tokio::sync::Mutex::new(None),
        logs: Mutex::new(Vec::new()),
        host_slot: tokio::sync::Mutex::new(None),
        shutdown_notify: Arc::new(Notify::new()),
        config: Mutex::new(cfg),
    });

    if let Err(e) = state.start_host().await {
        warn!(error = %e, "initial daemon host start failed; IPC remains active for configuration");
        state.push_log(format!("初始启动失败: {e}"));
    }

    let state_ipc = Arc::clone(&state);
    let ipc_task = tokio::spawn(async move {
        guard
            .serve(move |req| {
                let st = Arc::clone(&state_ipc);
                async move { handle_daemon_ipc_request(st, req).await }
            })
            .await;
    });

    tokio::select! {
        _ = state.shutdown_notify.notified() => {
            info!("aether-host daemon received graceful shutdown over IPC");
        }
        _ = tokio::signal::ctrl_c() => {
            info!("aether-host daemon received Ctrl+C");
        }
    }

    state.stop_host().await;
    state.sync_agent_gateway(false).await;
    ipc_task.abort();
    Ok(())
}

fn disconnect_revoked_active_desktop(state: &DaemonRuntimeState, slot: Option<&DaemonHostSlot>) {
    let Some(slot) = slot else {
        return;
    };
    let snapshot = state
        .peer_acl
        .read()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    if let Some(rev) = slot.desktop_sessions.enforce_authorization(
        &snapshot,
        now_unix_secs(),
        Some(&state.audit_logger),
    ) {
        state.privacy.disable();
        state.push_log(format!(
            "已断开被撤销授权或过期的桌面会话: {} ({})",
            short_id(&rev.peer_id),
            rev.reason
        ));
    }
}

async fn handle_daemon_ipc_request(
    state: Arc<DaemonRuntimeState>,
    req: DaemonRequest,
) -> DaemonResponse {
    match req {
        DaemonRequest::Status => DaemonResponse::Status(state.build_status().await),
        DaemonRequest::FocusWindow => {
            DaemonResponse::Ok("aether-host is running in headless daemon mode".into())
        }
        DaemonRequest::StartHost | DaemonRequest::RestartHost => match state.start_host().await {
            Ok(()) => DaemonResponse::Ok("Host started".into()),
            Err(e) => DaemonResponse::Error(e),
        },
        DaemonRequest::StopHost => {
            state.stop_host().await;
            DaemonResponse::Ok("Host stopped".into())
        }
        DaemonRequest::GetConfig => match state.config.lock() {
            Ok(g) => DaemonResponse::Config(Box::new(g.clone())),
            Err(_) => DaemonResponse::Error("config lock poisoned".into()),
        },
        DaemonRequest::UpdateConfig(mut new_cfg) => {
            // A stale autosave may remove peers but cannot create, widen or renew a grant.
            let slot = state.host_slot.lock().await;
            if !state.config.lock().is_ok_and(|cfg| {
                new_cfg
                    .allowed_peers
                    .iter()
                    .all(|p| cfg.allowed_peers.contains(p))
            }) {
                return DaemonResponse::Error("confirm pairing on the host instead".into());
            }
            if new_cfg.relay_token.trim().is_empty()
                && (!new_cfg.relay_url.trim().is_empty()
                    || new_cfg
                        .backup_relay_urls
                        .iter()
                        .any(|u| !u.trim().is_empty()))
            {
                if let Ok(existing) = state.config.lock() {
                    if !existing.relay_token.trim().is_empty() {
                        new_cfg.relay_token = existing.relay_token.clone();
                    }
                }
            }
            if let Err(e) = new_cfg.save_to(&state.config_path) {
                return DaemonResponse::Error(format!("save config failed: {e}"));
            }
            if let Ok(mut g) = state.config.lock() {
                *g = (*new_cfg).clone();
            }
            state.sync_shared_policies(&new_cfg);

            if let Some(active) = slot.as_ref() {
                active
                    .endpoint
                    .set_allowed_peer_ids(new_cfg.active_allowed_peer_ids());
            }
            disconnect_revoked_active_desktop(&state, slot.as_ref());
            drop(slot);
            state.sync_agent_gateway(new_cfg.agent_hub.enabled).await;
            DaemonResponse::Ok("Config updated".into())
        }
        DaemonRequest::AddPeer { .. } => DaemonResponse::Error(
            "explicit local confirmation required; use peer add --confirm-pairing".into(),
        ),
        DaemonRequest::ConfirmPairing {
            id,
            label,
            bound_nic_mac,
        } => {
            let slot = state.host_slot.lock().await;
            let Ok(mut config) = state.config.lock() else {
                return DaemonResponse::Error("config lock poisoned".into());
            };
            let Ok(mut acl) = state.peer_acl.write() else {
                return DaemonResponse::Error("peer lock poisoned".into());
            };
            if slot
                .as_ref()
                .is_some_and(|h| h.desktop_sessions.active_session_id().is_some())
            {
                return DaemonResponse::Error(
                    "end the remote desktop session before pairing".into(),
                );
            }
            let mut updated = config.clone();
            let peer = match updated.confirm_pairing(&id, &label) {
                Ok(peer) => peer.id.clone(),
                Err(e) => return DaemonResponse::Error(e.into()),
            };
            if peer == state.endpoint_id {
                return DaemonResponse::Error("cannot pair with self".into());
            }
            if let Some(mac) = bound_nic_mac {
                let Ok(mac) = aether_core::app_config::normalize_nic_mac(&mac) else {
                    return DaemonResponse::Error("invalid NIC".into());
                };
                updated.set_peer_bound_nic(&peer, Some(mac));
            }
            if let Err(e) = updated.save_settings_only(&state.config_path) {
                return DaemonResponse::Error(format!("save config failed: {e}"));
            }
            acl.replace_entries(&updated.allowed_peers);
            if let Some(active) = slot.as_ref() {
                active
                    .endpoint
                    .set_allowed_peer_ids(updated.active_allowed_peer_ids());
            }
            state.agent_hub.sync_app_config(&updated);
            *config = updated;
            DaemonResponse::Ok("Paired".into())
        }
        DaemonRequest::RemovePeer { id_or_label } => {
            let slot = state.host_slot.lock().await;
            let updated = {
                let Ok(mut g) = state.config.lock() else {
                    return DaemonResponse::Error("config lock poisoned".into());
                };
                let mut updated = g.clone();
                if !updated.remove_allowed_peer(&id_or_label) {
                    return DaemonResponse::Error("peer missing or ambiguous".into());
                }
                if let Err(e) = updated.save_settings_only(&state.config_path) {
                    return DaemonResponse::Error(format!("save config failed: {e}"));
                }
                *g = updated.clone();
                updated
            };
            state.sync_shared_policies(&updated);
            if let Some(active) = slot.as_ref() {
                active
                    .endpoint
                    .set_allowed_peer_ids(updated.active_allowed_peer_ids());
            }
            disconnect_revoked_active_desktop(&state, slot.as_ref());
            DaemonResponse::Ok(format!("Peer removed ({id_or_label})"))
        }
        DaemonRequest::AddSavedHost {
            id,
            label,
            direct_addr,
        } => {
            let Ok(mut g) = state.config.lock() else {
                return DaemonResponse::Error("config lock poisoned".into());
            };
            g.upsert_saved_host(&id, &label, &direct_addr);
            if let Err(e) = g.save_to(&state.config_path) {
                return DaemonResponse::Error(format!("save config failed: {e}"));
            }
            state.agent_hub.sync_app_config(&g);
            DaemonResponse::Ok(format!("Saved host added ({label})"))
        }
        DaemonRequest::RemoveSavedHost { id_or_label } => {
            let Ok(mut g) = state.config.lock() else {
                return DaemonResponse::Error("config lock poisoned".into());
            };
            if !g.remove_saved_host(&id_or_label) {
                return DaemonResponse::Error(format!("saved host not found: {id_or_label}"));
            }
            if let Err(e) = g.save_to(&state.config_path) {
                return DaemonResponse::Error(format!("save config failed: {e}"));
            }
            state.agent_hub.sync_app_config(&g);
            DaemonResponse::Ok(format!("Saved host removed ({id_or_label})"))
        }
        DaemonRequest::GetLogs => {
            let entries = state.logs.lock().map(|g| g.clone()).unwrap_or_default();
            DaemonResponse::Logs(entries)
        }
        DaemonRequest::Shutdown { reason } => {
            state.push_log(format!("收到关闭指令: {reason}"));
            let notify = Arc::clone(&state.shutdown_notify);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                notify.notify_waiters();
            });
            DaemonResponse::Ok("shutting down".into())
        }
    }
}

fn allow_os_input_injection(disable_os_input: bool) -> bool {
    !disable_os_input
}

fn effective_disable_os_input(cli_disable_os_input: bool, config_disable_os_input: bool) -> bool {
    cli_disable_os_input || config_disable_os_input
}

async fn handle_desktop_session_with_policy(
    conn: AetherConnection,
    host_cfg: HostConfig,
    host_caps: HostMediaCapabilities,
    demo_frames: u32,
    mut policy: HostSessionPolicy,
) -> anyhow::Result<()> {
    let displays = enumerate_host_displays();
    #[cfg(target_os = "macos")]
    {
        policy.allow_os_input_injection &=
            aether_core::platform::macos::preflight_permissions().accessibility_granted;
    }
    let session = host_perform_handshake_with_access(
        &conn,
        &host_cfg,
        &host_caps,
        displays.clone(),
        None,
        Some(policy.desktop_access()),
    )
    .await?;

    info!(
        client = %session.client_device_name,
        client_os = ?session.client_os,
        negotiated = ?session.negotiated,
        "Route A2 handshake completed"
    );

    let input_tasks = spawn_host_input_tasks_with_guard_and_injection(
        &conn,
        Arc::clone(&policy.view_only_flag),
        policy.allow_os_input_injection,
    );
    policy.shortcut_dispatcher = input_tasks.shortcut_dispatcher();

    if demo_frames > 0 {
        let mut sender = conn.video_sender();
        let live = conn.link_metrics(0.0);
        for frame_id in 1..=demo_frames {
            let payload_len = if frame_id == 1 { 18_000 } else { 6_500 };
            let payload: Vec<u8> = (0..payload_len)
                .map(|i| ((i + frame_id as usize * 13) % 251) as u8)
                .collect();
            let desc = FecFrameDescriptor {
                frame_id,
                display_id: 0,
                codec: session.negotiated.codec,
                chroma: session.negotiated.chroma,
                bit_depth: session.negotiated.bit_depth,
                is_keyframe: frame_id == 1,
                timestamp_us: now_us(),
            };
            let report = sender
                .send_frame(live.delivery_mode, desc, 1_800, &payload, 0.0)
                .await?;
            info!(
                frame_id,
                mode = ?report.delivery_mode,
                datagrams = report.datagrams_sent,
                "sent synthetic demo frame"
            );
            tokio::time::sleep(Duration::from_millis(16)).await;
        }

        if session.negotiated.still_rgb_refinement_enabled {
            let still = StillRefinementFrame {
                base_frame_id: demo_frames,
                display_id: 0,
                timestamp_us: now_us(),
                tiles: vec![StillRefinementTile {
                    x: 0,
                    y: 0,
                    width: 32,
                    height: 16,
                    codec: StillPatchCodec::RawRgb24,
                    data: vec![0xCCu8; 32 * 16 * 3],
                }],
            };
            conn.send_still_refinement(&still).await?;
            info!(
                base_frame_id = demo_frames,
                "sent lossless RGB StillRefinementFrame"
            );
        }

        let telemetry = TelemetrySnapshot {
            path_mode: live.path_mode,
            delivery_mode: live.delivery_mode,
            rtt_ms: live.rtt_ms,
            queuing_delay_ms: 0.4,
            packet_loss_pct: 0.0,
            encode_ms: 1.8,
            decode_ms: 1.2,
            fps: 60.0,
            bitrate_kbps: 14_000,
        };
        let (mut ctrl_tx, _ctrl_rx) = session.control.split();
        let _ = ctrl_tx.send(&ControlMessage::Telemetry(telemetry)).await;
        conn.closed().await;
    } else {
        let on_event = Arc::new(|ev: HostStreamEvent| match ev {
            HostStreamEvent::CaptureStarted {
                backend,
                width,
                height,
                fps,
            } => info!(
                backend,
                width, height, fps, "started live hardware capture stream"
            ),
            HostStreamEvent::CaptureFailed(err) => {
                warn!(error = %err, "could not start live capture pipeline; keeping control channel alive");
            }
            HostStreamEvent::FirstFrameSent {
                frame_id,
                bytes,
                delivery_mode,
            } => info!(frame_id, bytes, ?delivery_mode, "sent first video frame"),
            HostStreamEvent::SendError(err) => warn!(error = %err, "video frame send error"),
        });
        let stream_tasks =
            start_host_desktop_stream_with_policy(&conn, session, &displays, policy, on_event);
        conn.closed().await;
        stream_tasks.abort();
    }

    input_tasks.abort();
    info!("viewer session closed");
    Ok(())
}

/// In single-shot mode the accept loop no longer runs. Keep the expiry
/// sweep alive for both desktop and tunnel sessions, including idle streams.
async fn run_once_authorized<F>(
    session: F,
    mut authorization_tick: tokio::time::Interval,
    acl: &Arc<RwLock<PeerAcl>>,
    desktop_sessions: &DesktopSessionRegistry,
    audit_logger: &AuditLogger,
    now_unix: impl Fn() -> u64,
) -> Option<aether_core::desktop_registry::DesktopRevocation>
where
    F: std::future::Future<Output = anyhow::Result<()>>,
{
    tokio::pin!(session);
    loop {
        tokio::select! {
            res = &mut session => {
                if let Err(e) = res {
                    warn!(error = %e, "single-shot session error");
                }
                return None;
            }
            _ = authorization_tick.tick() => {
                let now = now_unix();
                let snapshot = {
                    let mut guard = acl.write().unwrap_or_else(|p| p.into_inner());
                    guard.close_revoked_tunnels(now);
                    guard.clone()
                };
                if let Some(rev) = desktop_sessions.enforce_authorization(
                    &snapshot,
                    now,
                    Some(audit_logger),
                ) {
                    return Some(rev);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_core::app_config::PeerEntry;
    use aether_core::transport::iroh_backend::DesktopSessionState;
    use aether_core::transport::session::TransportConfig;
    use aether_core::transport::SecretKey;
    use tokio::sync::watch;

    #[test]
    fn disable_os_input_switch_is_respected_for_session_policies() {
        assert!(!allow_os_input_injection(true));
        assert!(allow_os_input_injection(false));
        assert!(effective_disable_os_input(false, true));
        assert!(effective_disable_os_input(true, false));
        assert!(effective_disable_os_input(true, true));
        assert!(!effective_disable_os_input(false, false));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn once_desktop_session_is_cancelled_when_authorization_tick_revokes() {
        let host_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let client_id = client_key.public().to_string();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.clone());
        let host_ep = AetherEndpoint::bind(host_cfg, Some(host_key))
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();
        let (host_res, client_res) = tokio::join!(
            host_ep.accept_once(),
            client_ep.connect(host_ep.endpoint_addr())
        );
        let host_conn = host_res.unwrap();
        let client_conn = client_res.unwrap();

        let audit_path = std::env::temp_dir().join(format!(
            "ad-host-once-auth-test-{}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&audit_path);
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        {
            let mut guard = acl.write().unwrap();
            guard.insert(&client_id, PeerPermissions::default(), Some(1_000));
        }
        let desktop_sessions = DesktopSessionRegistry::new();
        let audit_logger = AuditLogger::new(audit_path.clone());
        let authorized = desktop_sessions
            .install_session_authorized(&acl, 999, &client_id, host_conn)
            .expect("valid peer installs for --once test");
        let mut stop_rx = authorized.stop_rx;
        let mut ticker = tokio::time::interval(Duration::from_millis(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        // Simulate a --once desktop session that would otherwise wait forever on conn.closed().
        let pending_session = std::future::pending::<anyhow::Result<()>>();
        let rev = tokio::time::timeout(
            Duration::from_secs(2),
            run_once_authorized(
                pending_session,
                ticker,
                &acl,
                &desktop_sessions,
                &audit_logger,
                || 1_000,
            ),
        )
        .await
        .expect("authorization tick must cancel the once session")
        .expect("expired once session must report revocation");
        assert_eq!(rev.action, "desktop_access_expired");
        assert!(desktop_sessions.active_session_id().is_none());
        stop_rx.changed().await.unwrap();
        assert_eq!(*stop_rx.borrow(), DesktopSessionState::Stopped);
        tokio::time::timeout(Duration::from_secs(2), client_conn.closed())
            .await
            .expect("once desktop connection closed by authorization tick");
        client_ep.close().await;
        host_ep.close().await;
        let _ = std::fs::remove_file(&audit_path);
    }

    #[tokio::test]
    async fn once_tunnel_expires_while_a_forward_is_already_open() {
        use aether_core::tunnel::TunnelClient;
        use std::sync::atomic::AtomicU64;
        use tokio::io::AsyncReadExt;

        tokio::time::timeout(Duration::from_secs(10), async {
            let host = AetherEndpoint::bind(TransportConfig::loopback(), None)
                .await
                .unwrap();
            let viewer = AetherEndpoint::bind(TransportConfig::loopback(), None)
                .await
                .unwrap();
            let id = viewer.endpoint_id().to_string();
            host.set_allowed_peer_ids(vec![id.clone()]);
            let (incoming, outgoing) = tokio::join!(
                host.accept_once(),
                viewer.connect_tunnel(host.endpoint_addr())
            );
            let client = TunnelClient::new(outgoing.unwrap());
            let acl = Arc::new(RwLock::new(PeerAcl::default()));
            let expiry = now_unix_secs() + 3600;
            let clock = AtomicU64::new(expiry - 1);
            acl.write()
                .unwrap()
                .insert(&id, PeerPermissions::paired(), Some(expiry));
            let context = TunnelHostContext::new(
                "once",
                Arc::new(RwLock::new(TunnelCapabilities::default())),
                None,
            )
            .with_peer_acl(acl.clone());
            let registry = DesktopSessionRegistry::new();
            let audit = AuditLogger::new(
                std::env::temp_dir().join(format!("once-tunnel-{}.jsonl", std::process::id())),
            );
            let serve = run_once_authorized(
                async {
                    serve_tunnel_connection(incoming.unwrap(), context).await;
                    Ok(())
                },
                tokio::time::interval(Duration::from_millis(10)),
                &acl,
                &registry,
                &audit,
                || clock.load(Ordering::SeqCst),
            );
            let verify = async {
                let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let (mut tx, _rx) = client
                    .open_tcp_forward_stream("127.0.0.1", tcp.local_addr().unwrap().port())
                    .await
                    .unwrap();
                let (mut socket, _) = tcp.accept().await.unwrap();
                tx.write_all(b"live").await.unwrap();
                let mut buf = [0; 4];
                socket.read_exact(&mut buf).await.unwrap();
                assert_eq!(&buf, b"live");
                clock.store(expiry, Ordering::SeqCst);
                client.closed().await;
                assert!(matches!(socket.read(&mut buf).await, Ok(0) | Err(_)));
                assert!(client.info().await.is_err());
            };
            let (revocation, ()) = tokio::join!(serve, verify);
            assert!(revocation.is_none());
            viewer.close().await;
            host.close().await;
        })
        .await
        .expect("single-shot host did not close the expired tunnel");
    }

    struct DaemonTestFixture {
        state: Arc<DaemonRuntimeState>,
        desktop_sessions: Arc<DesktopSessionRegistry>,
        stop_rx: watch::Receiver<DesktopSessionState>,
        host_ep: AetherEndpoint,
        client_ep: AetherEndpoint,
        client_conn: AetherConnection,
        client_id: String,
        dir: PathBuf,
    }

    async fn daemon_test_fixture(label: &str) -> DaemonTestFixture {
        let dir = std::env::temp_dir().join(format!(
            "ad-host-daemon-test-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let host_key = SecretKey::generate();
        let host_id = host_key.public().to_string();
        let client_key = SecretKey::generate();
        let client_id = client_key.public().to_string();
        let audit_logger = AuditLogger::new(dir.join("audit.jsonl"));
        let hub = AgentHubService::new(
            host_id.clone(),
            &DeskAppConfig {
                device_name: label.to_string(),
                ..Default::default()
            },
            None,
            dir.join("artifacts"),
            Some(audit_logger.clone()),
        );
        let mut cfg = DeskAppConfig {
            device_name: label.to_string(),
            ..Default::default()
        };
        cfg.allowed_peers.push(PeerEntry {
            id: client_id.clone(),
            label: "client".into(),
            permissions: PeerPermissions::default(),
            expires_at_unix: None,
            bound_nic_mac: None,
            granted_at_unix: None,
            extra_fields: Default::default(),
            permissions_extra_fields: Default::default(),
        });
        let peer_acl = Arc::new(RwLock::new(PeerAcl::from_entries(&cfg.allowed_peers)));
        let desktop_sessions = Arc::new(DesktopSessionRegistry::new());
        let state = Arc::new(DaemonRuntimeState {
            daemon_mode: DaemonMode::Headless,
            disable_os_input: true,
            config_path: dir.join("app-config.json"),
            key_path: dir.join("device.key"),
            endpoint_id: host_id,
            config: Mutex::new(cfg),
            caps_lock: Arc::new(RwLock::new(TunnelCapabilities::default())),
            allow_power: Arc::new(AtomicBool::new(false)),
            peer_acl: Arc::clone(&peer_acl),
            privacy: PrivacyCurtainController::new(),
            audit_logger,
            agent_hub: hub,
            agent_gateway: tokio::sync::Mutex::new(None),
            logs: Mutex::new(Vec::new()),
            host_slot: tokio::sync::Mutex::new(None),
            shutdown_notify: Arc::new(Notify::new()),
        });

        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.clone());
        let host_ep = AetherEndpoint::bind(host_cfg, Some(host_key))
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();
        let (host_res, client_res) = tokio::join!(
            host_ep.accept_once(),
            client_ep.connect(host_ep.endpoint_addr())
        );
        let host_conn = host_res.unwrap();
        let client_conn = client_res.unwrap();
        let authorized = desktop_sessions
            .install_session_authorized(&peer_acl, now_unix_secs(), &client_id, host_conn)
            .expect("fixture peer authorized");
        let host_ep_slot = host_ep.clone();
        *state.host_slot.lock().await = Some(DaemonHostSlot {
            endpoint: host_ep_slot,
            task: tokio::spawn(async {}),
            desktop_sessions: Arc::clone(&desktop_sessions),
        });
        DaemonTestFixture {
            state,
            desktop_sessions,
            stop_rx: authorized.stop_rx,
            host_ep,
            client_ep,
            client_conn,
            client_id,
            dir,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn daemon_remove_peer_disconnects_active_desktop_session() {
        let mut fixture = daemon_test_fixture("remove-peer").await;
        let other = SecretKey::generate().public().to_string();
        let request = DaemonRequest::ConfirmPairing {
            id: other.clone(),
            label: "test".into(),
            bound_nic_mac: None,
        };
        let result = handle_daemon_ipc_request(fixture.state.clone(), request.clone()).await;
        assert!(matches!(result, DaemonResponse::Error(_)));
        assert!(!fixture.state.peer_acl.read().unwrap().contains(&other));
        let response = handle_daemon_ipc_request(
            Arc::clone(&fixture.state),
            DaemonRequest::RemovePeer {
                id_or_label: fixture.client_id.clone(),
            },
        )
        .await;
        assert!(matches!(response, DaemonResponse::Ok(_)), "{response:?}");
        assert!(fixture.desktop_sessions.active_session_id().is_none());
        fixture.stop_rx.changed().await.unwrap();
        assert_eq!(*fixture.stop_rx.borrow(), DesktopSessionState::Stopped);
        tokio::time::timeout(Duration::from_secs(2), fixture.client_conn.closed())
            .await
            .expect("revoked peer desktop connection must close");
        assert!(fixture
            .state
            .config
            .lock()
            .unwrap()
            .allowed_peers
            .is_empty());
        assert!(fixture
            .state
            .audit_logger
            .read_recent(20)
            .iter()
            .any(|e| e.action == "desktop_access_revoked" && !e.allowed));
        let result = handle_daemon_ipc_request(fixture.state.clone(), request).await;
        assert!(matches!(result, DaemonResponse::Ok(_)));
        assert_eq!(
            fixture.state.peer_acl.read().unwrap().get(&other),
            Some((PeerPermissions::paired(), None))
        );
        fixture.client_ep.close().await;
        fixture.host_ep.close().await;
        fixture.state.stop_host().await;
        let _ = std::fs::remove_dir_all(&fixture.dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn daemon_update_config_disconnects_active_desktop_session() {
        let mut fixture = daemon_test_fixture("update-config").await;
        let mut updated = fixture.state.config.lock().unwrap().clone();
        updated.allowed_peers.clear();
        let response = handle_daemon_ipc_request(
            Arc::clone(&fixture.state),
            DaemonRequest::UpdateConfig(Box::new(updated)),
        )
        .await;
        assert!(matches!(response, DaemonResponse::Ok(_)), "{response:?}");
        assert!(fixture.desktop_sessions.active_session_id().is_none());
        fixture.stop_rx.changed().await.unwrap();
        assert_eq!(*fixture.stop_rx.borrow(), DesktopSessionState::Stopped);
        tokio::time::timeout(Duration::from_secs(2), fixture.client_conn.closed())
            .await
            .expect("removed peer desktop connection must close after UpdateConfig");
        assert!(fixture
            .state
            .peer_acl
            .read()
            .unwrap()
            .resolve(&fixture.client_id, now_unix_secs())
            .is_err());
        fixture.client_ep.close().await;
        fixture.host_ep.close().await;
        fixture.state.stop_host().await;
        let _ = std::fs::remove_dir_all(&fixture.dir);
    }
}
