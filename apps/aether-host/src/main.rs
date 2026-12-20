use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aether_core::agent_hub::gateway::AgentHubGatewayHandle;
use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::{now_unix_secs, short_id, DeskAppConfig};
use aether_core::audit::{AssistCodeManager, AuditLogger};
use aether_core::config::HostConfig;
use aether_core::daemon_ipc::{
    acquire_single_instance, DaemonMode, DaemonRequest, DaemonResponse, DaemonStatusInfo,
    SingleInstanceAcquire,
};
use aether_core::desktop_session::{
    enumerate_host_displays, spawn_host_input_tasks_with_guard_and_injection,
    start_host_desktop_stream_with_policy, HostSessionPolicy, HostStreamEvent,
};
use aether_core::negotiation::HostMediaCapabilities;
use aether_core::platform::current_os;
use aether_core::platform::privacy::PrivacyCurtainController;
use aether_core::protocol::control::{ControlMessage, TelemetrySnapshot};
use aether_core::protocol::media::{StillPatchCodec, StillRefinementFrame, StillRefinementTile};
use aether_core::protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_core::protocol::{ALPN_AETHER_TUNNEL_V1, ALPN_AETHER_V1, PROTOCOL_VERSION};
use aether_core::session::host_perform_handshake;
use aether_core::transport::fec::FecFrameDescriptor;
use aether_core::transport::identity::load_or_generate_secret_key;
use aether_core::transport::iroh_backend::{AetherConnection, AetherEndpoint};
use aether_core::transport::session::TransportConfig;
use aether_core::tunnel::{resolve_peer_authorization, serve_tunnel_connection, TunnelHostContext};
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
            "--allow-peer" => args.allow_peers.push(next_val(&mut it, &flag)?),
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
                     [--virtual-display WxH] [--loopback] [--demo-frames N] [--once] \
                     [--print-addr-file PATH] [--disable-port-forward] [--allow-lan-forward] \
                     [--disable-terminal] [--disable-file-transfer] [--disable-os-input]"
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
    if !cli.loopback {
        let online = endpoint.wait_online(Duration::from_secs(5)).await;
        info!(online, "relay registration status");
    }

    let addr = endpoint.endpoint_addr();
    let direct_addrs: Vec<String> = addr.ip_addrs().map(|a| a.to_string()).collect();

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
    let mut standalone_peer_perms = HashMap::new();
    let mut standalone_peer_expiries = HashMap::new();
    for entry in &standalone_cfg.allowed_peers {
        let key = entry.id.trim().to_ascii_lowercase();
        standalone_peer_perms.insert(key.clone(), entry.permissions);
        standalone_peer_expiries.insert(key, entry.expires_at_unix);
    }
    for id in &host_cfg.transport.allowed_peer_ids {
        let key = id.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        standalone_peer_perms
            .entry(key.clone())
            .or_insert_with(PeerPermissions::default);
        standalone_peer_expiries.entry(key).or_insert(None);
    }
    let standalone_peer_perms = Arc::new(RwLock::new(standalone_peer_perms));
    let standalone_peer_expiries = Arc::new(RwLock::new(standalone_peer_expiries));
    let standalone_audit_logger = audit_logger.clone();
    let tunnel_ctx = TunnelHostContext::new(
        host_cfg.device_name.clone(),
        Arc::new(RwLock::new(tunnel_caps)),
        None,
    )
    .with_privacy(privacy)
    .with_audit_logger(audit_logger)
    .with_peer_permissions(Arc::clone(&standalone_peer_perms))
    .with_peer_expiries(Arc::clone(&standalone_peer_expiries))
    .with_agent_hub(Arc::clone(&agent_hub));

    loop {
        let conn = endpoint.accept_authorized().await?;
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
                serve_tunnel_connection(conn, tunnel_ctx.clone()).await;
                break;
            }
            let ctx = tunnel_ctx.clone();
            tokio::spawn(async move {
                serve_tunnel_connection(conn, ctx).await;
            });
            continue;
        }

        let peer_str = conn.remote_id().to_string();
        let desktop_acl = {
            let permissions = standalone_peer_perms
                .read()
                .map(|g| g.clone())
                .unwrap_or_default();
            let expiries = standalone_peer_expiries
                .read()
                .map(|g| g.clone())
                .unwrap_or_default();
            resolve_peer_authorization(&permissions, &expiries, &peer_str, now_unix_secs())
        };
        match desktop_acl {
            Ok(perm) if perm.desktop_view => {}
            Ok(_) => {
                standalone_audit_logger.record(
                    &peer_str,
                    "desktop_view_denied",
                    "peer lacks desktop_view permission",
                    false,
                );
                warn!(peer = %peer_str, "rejected desktop session without desktop_view permission");
                conn.close(403, b"desktop_view_denied");
                continue;
            }
            Err(reason) => {
                standalone_audit_logger.record(&peer_str, "peer_auth_denied", reason, false);
                warn!(peer = %peer_str, reason, "rejected unauthorized desktop session");
                conn.close(403, b"peer_auth_denied");
                continue;
            }
        }

        if cli.once {
            if let Err(e) = handle_desktop_session(
                conn,
                host_cfg.clone(),
                host_caps.clone(),
                cli.demo_frames,
                disable_os_input,
            )
            .await
            {
                warn!(error = %e, "desktop session error");
            }
            break;
        }

        let cfg_clone = host_cfg.clone();
        let caps_clone = host_caps.clone();
        let demo_frames = cli.demo_frames;
        let session_disable_os_input = disable_os_input;
        tokio::spawn(async move {
            if let Err(e) = handle_desktop_session(
                conn,
                cfg_clone,
                caps_clone,
                demo_frames,
                session_disable_os_input,
            )
            .await
            {
                warn!(error = %e, "desktop session error");
            }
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
    relay_online: Arc<AtomicBool>,
    direct_addrs: Vec<String>,
    active_peer: Arc<Mutex<Option<String>>>,
    active_desktop: Arc<Mutex<Option<(String, AetherConnection)>>>,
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
    peer_perms: Arc<RwLock<HashMap<String, PeerPermissions>>>,
    peer_expiries: Arc<RwLock<HashMap<String, Option<u64>>>>,
    privacy: PrivacyCurtainController,
    audit_logger: AuditLogger,
    assist_codes: AssistCodeManager,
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
        if let Ok(mut g) = self.peer_perms.write() {
            g.clear();
            for p in &cfg.allowed_peers {
                g.insert(p.id.trim().to_ascii_lowercase(), p.permissions);
            }
        }
        if let Ok(mut g) = self.peer_expiries.write() {
            g.clear();
            for p in &cfg.allowed_peers {
                g.insert(p.id.trim().to_ascii_lowercase(), p.expires_at_unix);
            }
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
        if let Some(active) = slot.take() {
            self.agent_hub.set_shared_endpoint(None);
            active.task.abort();
            active.endpoint.close().await;
            self.privacy.disable();
            self.push_log("Headless Host 服务已停止");
        }
    }

    async fn start_host(self: &Arc<Self>) -> Result<(), String> {
        self.stop_host().await;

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

        let relay_online_flag = Arc::new(AtomicBool::new(false));
        let online = endpoint.wait_online(Duration::from_secs(5)).await;
        relay_online_flag.store(online, Ordering::Relaxed);
        let addr = endpoint.endpoint_addr();
        let direct_addrs: Vec<String> = addr.ip_addrs().map(|a| a.to_string()).collect();
        let active_peer = Arc::new(Mutex::new(None::<String>));
        let active_desktop: Arc<Mutex<Option<(String, AetherConnection)>>> =
            Arc::new(Mutex::new(None));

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
        .with_peer_permissions(Arc::clone(&self.peer_perms))
        .with_peer_expiries(Arc::clone(&self.peer_expiries))
        .with_assist_codes(self.assist_codes.clone())
        .with_agent_hub(Arc::clone(&self.agent_hub));
        self.agent_hub.set_shared_endpoint(Some(endpoint.clone()));
        self.sync_agent_gateway(cfg.agent_hub.enabled).await;

        let ep_loop = endpoint.clone();
        let host_caps = HostMediaCapabilities::for_current_os();
        let active_peer_loop = Arc::clone(&active_peer);
        let active_desktop_loop = Arc::clone(&active_desktop);
        let state_bg = Arc::clone(self);
        let task = tokio::spawn(async move {
            let mut authorization_tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                let conn = match tokio::select! {
                    res = ep_loop.accept_authorized() => res,
                    _ = authorization_tick.tick() => {
                        if let Some((peer, active_conn)) =
                            active_desktop_loop.lock().ok().and_then(|g| g.clone())
                        {
                            let expired = state_bg
                                .peer_expiries
                                .read()
                                .ok()
                                .and_then(|g| g.get(&peer).copied().flatten())
                                .is_some_and(|exp| now_unix_secs() >= exp);
                            if expired {
                                state_bg.audit_logger.record(
                                    &peer,
                                    "desktop_access_expired",
                                    "peer authorization expired",
                                    false,
                                );
                                state_bg.push_log(format!(
                                    "授权已过期，断开桌面会话: {}",
                                    short_id(&peer)
                                ));
                                active_conn.close(403, b"peer_authorization_expired");
                            }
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
                let peer_perm = {
                    let permissions = state_bg
                        .peer_perms
                        .read()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    let expiries = state_bg
                        .peer_expiries
                        .read()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    resolve_peer_authorization(&permissions, &expiries, &peer_str, now_unix_secs())
                };
                let peer_perm = match peer_perm {
                    Ok(perm) => perm,
                    Err(reason) => {
                        let action = if reason.contains("expired") {
                            "peer_auth_expired"
                        } else {
                            "peer_auth_denied"
                        };
                        state_bg
                            .audit_logger
                            .record(&peer_str, action, reason, false);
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
                };
                if conn.is_tunnel() {
                    let ctx = tunnel_ctx.clone();
                    tokio::spawn(async move {
                        serve_tunnel_connection(conn, ctx).await;
                    });
                    continue;
                }
                if !peer_perm.desktop_view {
                    state_bg.audit_logger.record(
                        &peer_str,
                        "desktop_view_denied",
                        "peer lacks desktop_view permission",
                        false,
                    );
                    state_bg.push_log(format!(
                        "已拒绝无画面权限设备的桌面会话: {}",
                        short_id(&peer_str)
                    ));
                    conn.close(403, b"desktop_view_denied");
                    continue;
                }
                if let Ok(mut g) = active_peer_loop.lock() {
                    *g = Some(peer_str.clone());
                }
                if let Ok(mut g) = active_desktop_loop.lock() {
                    *g = Some((peer_str.to_ascii_lowercase(), conn.clone()));
                }
                let hcfg = host_cfg.clone();
                let hcaps = host_caps.clone();
                let ap_clear = Arc::clone(&active_peer_loop);
                let ad_clear = Arc::clone(&active_desktop_loop);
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
                    audit_logger: Some(state_bg.audit_logger.clone()),
                    view_only_flag: Arc::new(AtomicBool::new(!peer_perm.input_control)),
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
                    if let Ok(mut g) = ap_clear.lock() {
                        if g.as_deref() == Some(&peer_str) {
                            *g = None;
                        }
                    }
                    if let Ok(mut g) = ad_clear.lock() {
                        if g.as_ref()
                            .is_some_and(|(p, _)| p.eq_ignore_ascii_case(&peer_str))
                        {
                            *g = None;
                        }
                    }
                });
            }
        });

        self.push_log(format!(
            "Headless Core Daemon 已启动 (EndpointId={}, relay_online={}, peers={})",
            self.endpoint_id,
            online,
            cfg.allowed_peers.len()
        ));

        let mut slot = self.host_slot.lock().await;
        *slot = Some(DaemonHostSlot {
            endpoint,
            task,
            relay_online: relay_online_flag,
            direct_addrs,
            active_peer,
            active_desktop,
        });
        Ok(())
    }

    async fn build_status(&self) -> DaemonStatusInfo {
        let cfg = self.config.lock().map(|g| g.clone()).unwrap_or_default();
        let slot = self.host_slot.lock().await;
        let (host_running, relay_online, direct_addrs, active_peer) = match slot.as_ref() {
            Some(s) => (
                true,
                s.relay_online.load(Ordering::Relaxed),
                s.direct_addrs.clone(),
                s.active_peer.lock().ok().and_then(|g| g.clone()),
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
        peer_perms: Arc::new(RwLock::new(HashMap::new())),
        peer_expiries: Arc::new(RwLock::new(HashMap::new())),
        privacy: PrivacyCurtainController::new(),
        audit_logger,
        assist_codes: AssistCodeManager::default(),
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
    let Some((peer, conn)) = slot.active_desktop.lock().ok().and_then(|g| g.clone()) else {
        return;
    };
    let permissions = state
        .peer_perms
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let expiries = state
        .peer_expiries
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let reason = match resolve_peer_authorization(&permissions, &expiries, &peer, now_unix_secs()) {
        Err(reason) => Some(reason),
        Ok(perm) if !perm.desktop_view => Some("desktop_view permission revoked"),
        Ok(_) => None,
    };
    if let Some(reason) = reason {
        state
            .audit_logger
            .record(&peer, "desktop_access_revoked", reason, false);
        state.push_log(format!(
            "已断开被撤销授权或过期的桌面会话: {}",
            short_id(&peer)
        ));
        conn.close(403, b"peer_authorization_revoked");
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
            state.sync_agent_gateway(new_cfg.agent_hub.enabled).await;
            let slot = state.host_slot.lock().await;
            if let Some(active) = slot.as_ref() {
                active
                    .endpoint
                    .set_allowed_peer_ids(new_cfg.active_allowed_peer_ids());
            }
            disconnect_revoked_active_desktop(&state, slot.as_ref());
            DaemonResponse::Ok("Config updated".into())
        }
        DaemonRequest::AddPeer { id, label } => {
            let updated = {
                let Ok(mut g) = state.config.lock() else {
                    return DaemonResponse::Error("config lock poisoned".into());
                };
                if !g.add_allowed_peer(&id, &label) {
                    return DaemonResponse::Error("invalid peer id".into());
                }
                if let Err(e) = g.save_to(&state.config_path) {
                    return DaemonResponse::Error(format!("save config failed: {e}"));
                }
                g.clone()
            };
            state.sync_shared_policies(&updated);
            let slot = state.host_slot.lock().await;
            if let Some(active) = slot.as_ref() {
                active
                    .endpoint
                    .set_allowed_peer_ids(updated.active_allowed_peer_ids());
            }
            DaemonResponse::Ok(format!("Peer added ({id})"))
        }
        DaemonRequest::RemovePeer { id_or_label } => {
            let updated = {
                let Ok(mut g) = state.config.lock() else {
                    return DaemonResponse::Error("config lock poisoned".into());
                };
                if !g.remove_allowed_peer(&id_or_label) {
                    return DaemonResponse::Error(format!("peer not found: {id_or_label}"));
                }
                if let Err(e) = g.save_to(&state.config_path) {
                    return DaemonResponse::Error(format!("save config failed: {e}"));
                }
                g.clone()
            };
            state.sync_shared_policies(&updated);
            let slot = state.host_slot.lock().await;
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

async fn handle_desktop_session(
    conn: AetherConnection,
    host_cfg: HostConfig,
    host_caps: HostMediaCapabilities,
    demo_frames: u32,
    disable_os_input: bool,
) -> anyhow::Result<()> {
    let policy = HostSessionPolicy {
        allow_os_input_injection: allow_os_input_injection(disable_os_input),
        ..Default::default()
    };
    handle_desktop_session_with_policy(conn, host_cfg, host_caps, demo_frames, policy).await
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
    let session =
        host_perform_handshake(&conn, &host_cfg, &host_caps, displays.clone(), None).await?;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disable_os_input_switch_is_respected_for_session_policies() {
        assert!(!allow_os_input_injection(true));
        assert!(allow_os_input_injection(false));
        assert!(effective_disable_os_input(false, true));
        assert!(effective_disable_os_input(true, false));
        assert!(effective_disable_os_input(true, true));
        assert!(!effective_disable_os_input(false, false));
    }
}
