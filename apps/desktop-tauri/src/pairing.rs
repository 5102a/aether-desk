//! Desktop-only consent. Saving a host is never authority to control this computer.
use super::{AppConfig, DesktopBridgeState, HostHandle, State};
use aether_core::{
    app_config::{
        has_capability, now_unix_secs, pairing_default_permissions, PeerCapability, PeerEntry,
    },
    transport::{
        identity::parse_endpoint_id,
        iroh_backend::{
            nearby::{self, NearbyDevice},
            pairing::{Request, Verdict},
            AetherEndpoint,
        },
        EndpointAddr,
    },
};

pub(super) fn preserve_native_settings(
    next: &mut AppConfig,
    current: AppConfig,
) -> Result<(), String> {
    if next.relay_url != current.relay_url || next.backup_relay_urls != current.backup_relay_urls {
        if !current.relay_token.is_empty()
            || !current.all_relay_urls().is_empty()
            || !next.backup_relay_urls.is_empty()
            || next
                .relay_url
                .parse::<aether_core::transport::RelayUrl>()
                .is_err()
        {
            return Err("无法通过分享链接替换已有中继配置".into());
        }
        next.relay_from_invite = true;
    } else {
        next.relay_from_invite = current.relay_from_invite;
    }
    next.relay_token = current.relay_token;
    next.allowed_peers = current.allowed_peers;
    next.disable_os_input = current.disable_os_input;
    Ok(())
}

#[tauri::command]
pub(super) async fn discover_nearby(
    state: State<'_, DesktopBridgeState>,
) -> Result<Vec<NearbyDevice>, String> {
    static SEARCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = SEARCH.try_lock().map_err(|_| "正在查找附近设备")?;
    Ok(nearby::discover(state.secret_key.public()).await)
}

fn active_endpoint(state: &DesktopBridgeState) -> Option<AetherEndpoint> {
    state.host_handle.lock().ok()?.as_ref()?.shared_endpoint()
}

#[tauri::command]
pub(super) fn nearby_seconds_left(state: State<'_, DesktopBridgeState>) -> u64 {
    active_endpoint(&state).map_or(0, |ep| ep.nearby_seconds_left())
}

#[tauri::command]
pub(super) async fn set_nearby_visible(
    visible: bool,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    if !visible {
        if let Some(ep) = active_endpoint(&state) {
            ep.set_nearby_visible(false);
        }
        return Ok(());
    }
    // The user may click immediately after QUIC binds, while Windows is
    // still enumerating interfaces. Never hold a host lock during the wait.
    for _ in 0..20 {
        let ep = active_endpoint(&state).ok_or("请先开启本机被控服务")?;
        if !matches!(
            *state.host_status.lock().map_err(|_| "无法读取被控状态")?,
            super::HostStatus::Listening { .. }
        ) {
            return Err("请在本机被控服务就绪后重试".into());
        }
        if ep.nearby_ready() {
            ep.set_nearby_visible(true);
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Err("局域网发现不可用，请检查本地网络权限，或复制配对链接。".into())
}

#[derive(serde::Serialize)]
pub(super) struct MacAccess {
    screen: bool,
    keyboard: bool,
}

#[tauri::command]
pub(super) fn mac_host_access() -> Option<MacAccess> {
    #[cfg(target_os = "macos")]
    {
        let status = aether_core::platform::macos::preflight_permissions();
        Some(MacAccess {
            screen: status.screen_capture_granted,
            keyboard: status.accessibility_granted,
        })
    }
    #[cfg(not(target_os = "macos"))]
    None
}

// An explicit local action is the only path to system prompts. Never request
// permissions from the network event, a background check, or an active session.
#[tauri::command]
pub(super) fn request_mac_access(
    kind: String,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    if matches!(
        *state.host_status.lock().map_err(|_| "被控状态不可用")?,
        super::HostStatus::Connected { .. }
    ) {
        return Err("请先结束远控，再由本机确认系统权限".into());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        Err("当前系统不支持该权限请求".into())
    }
    #[cfg(target_os = "macos")]
    match kind.as_str() {
        "screen" => {
            aether_core::platform::macos::request_screen_capture_permission();
            Ok(())
        }
        "keyboard" => {
            aether_core::platform::macos::request_accessibility_permission();
            Ok(())
        }
        _ => Err("当前系统不支持该权限请求".into()),
    }
}

#[tauri::command]
pub(super) fn pairing_requests(
    state: State<'_, DesktopBridgeState>,
) -> Result<Vec<Request>, String> {
    let handle = state.host_handle.lock().map_err(|_| "被控服务不可用")?;
    Ok(handle
        .as_ref()
        .and_then(|h| h.shared_endpoint())
        .and_then(|ep| ep.pairing_inbox().map(|i| i.requests()))
        .unwrap_or_default())
}

fn confirm(
    state: &DesktopBridgeState,
    handle: Option<&HostHandle>,
    peer: &str,
    upgrade: bool,
) -> Result<PeerEntry, String> {
    let status = state.host_status.lock().map_err(|_| "被控状态不可用")?;
    if !matches!(*status, super::HostStatus::Listening { .. })
        && !(upgrade && handle.is_none() && matches!(*status, super::HostStatus::Stopped))
    {
        return Err("请先结束远控，再在本机确认配对".into());
    }
    let id = parse_endpoint_id(peer).map_err(|_| "设备身份无效")?;
    if id == state.secret_key.public() {
        return Err("无法与本机配对".into());
    }
    let _offline = handle
        .is_none()
        .then(|| AppConfig::pairing_guard(&state.config_path))
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut cfg = AppConfig::load_or_default(&state.config_path);
    let entry = grant(&mut cfg, peer, upgrade)?;
    if let Some(handle) = handle {
        handle.save_local_pairing(&cfg, &state.config_path)?;
    } else {
        cfg.save_settings_only(&state.config_path)
            .map_err(|_| "配对未保存")?;
    }
    state.agent_hub.sync_app_config(&cfg);
    Ok(entry)
}

fn grant(cfg: &mut AppConfig, peer: &str, upgrade: bool) -> Result<PeerEntry, String> {
    let existing = cfg
        .allowed_peers
        .iter()
        .find(|p| p.id.trim().eq_ignore_ascii_case(peer.trim()));
    if upgrade {
        if !existing.is_some_and(|p| p.is_active_at(now_unix_secs())) {
            return Err("原配对已过期或解除，请对方重新申请".into());
        }
    } else if existing.is_some_and(|p| {
        p.expires_at_unix.is_none()
            && PeerCapability::ALL
                .iter()
                .any(|cap| has_capability(&p.permissions, *cap))
    }) {
        // A paired identity is defined by holding an active grant, not by every
        // connection service being enabled; new pairings only get screen view.
        return Err("该设备已配对，请在本机设置中管理".into());
    }
    cfg.confirm_pairing(peer, "").cloned().map_err(String::from)
}

#[tauri::command]
pub(super) fn decide_pairing(
    ticket: u64,
    peer: String,
    allow: bool,
    state: State<'_, DesktopBridgeState>,
) -> Result<Option<PeerEntry>, String> {
    let guard = state.host_handle.lock().map_err(|_| "被控服务不可用")?;
    let handle = guard.as_ref().ok_or("被控服务已停止")?;
    let endpoint = handle.shared_endpoint().ok_or("被控服务已停止")?;
    let inbox = endpoint.pairing_inbox().ok_or("配对未启用")?;
    let mut result = None;
    inbox.decide(ticket, allow, |authenticated| {
        if authenticated != peer {
            return Err("申请设备已变更，请重新核对".into());
        }
        result = Some(confirm(&state, Some(handle), authenticated, false)?);
        Ok(())
    })?;
    Ok(result)
}

#[tauri::command]
pub(super) fn upgrade_pairing(
    peer: String,
    state: State<'_, DesktopBridgeState>,
) -> Result<PeerEntry, String> {
    let guard = state.host_handle.lock().map_err(|_| "被控服务不可用")?;
    confirm(&state, guard.as_ref(), &peer, true)
}

#[tauri::command]
pub(super) fn revoke_pairing(
    peer: String,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    let guard = state.host_handle.lock().map_err(|_| "被控服务不可用")?;
    let _offline = guard
        .is_none()
        .then(|| AppConfig::pairing_guard(&state.config_path))
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut cfg = AppConfig::load_or_default(&state.config_path);
    let before = cfg.allowed_peers.len();
    cfg.allowed_peers
        .retain(|p| !p.id.trim().eq_ignore_ascii_case(peer.trim()));
    if cfg.allowed_peers.len() == before {
        return Err("未找到该配对".into());
    }
    cfg.save_settings_only(&state.config_path)
        .map_err(|_| "解除配对未保存")?;
    if let Some(handle) = guard.as_ref() {
        handle.set_allowed_peer_ids(cfg.active_allowed_peer_ids());
        handle.set_peer_permissions(&cfg.allowed_peers);
    }
    state.agent_hub.sync_app_config(&cfg);
    Ok(())
}

// The receiver lives exactly as long as the command. Cancelling a request
// drops only its pending QUIC exchange, never the shared desktop endpoint.
#[derive(Default)]
pub(super) struct Outgoing {
    active: std::sync::Mutex<Option<(String, tokio::sync::watch::Sender<bool>)>>,
}

impl Outgoing {
    pub(super) fn busy(&self) -> bool {
        self.active.lock().map_or(true, |slot| {
            slot.as_ref().is_some_and(|(_, tx)| !tx.is_closed())
        })
    }

    fn begin(&self, id: &str) -> Result<tokio::sync::watch::Receiver<bool>, String> {
        let mut slot = self.active.lock().map_err(|_| "配对暂不可用")?;
        if slot.as_ref().is_some_and(|(_, tx)| !tx.is_closed()) {
            return Err("请先取消当前授权申请，或等对方处理后再试".into());
        }
        let (tx, rx) = tokio::sync::watch::channel(false);
        *slot = Some((id.into(), tx));
        Ok(rx)
    }

    fn cancel(&self, id: &str) -> Result<(), String> {
        let slot = self.active.lock().map_err(|_| "配对暂不可用")?;
        if let Some((active, tx)) = slot.as_ref() {
            if active == id {
                let _ = tx.send(true);
            }
        }
        Ok(())
    }
}

#[tauri::command]
pub(super) fn cancel_pairing(
    host_id: String,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    state.outgoing_pairing.cancel(&host_id)
}

#[tauri::command]
pub(super) async fn request_pairing(
    host_id: String,
    progress: tauri::ipc::Channel<String>,
    state: State<'_, DesktopBridgeState>,
) -> Result<Option<Verdict>, String> {
    let mut cancel = state.outgoing_pairing.begin(&host_id)?;
    let cfg = AppConfig::load_or_default(&state.config_path);
    let host = cfg
        .saved_hosts
        .iter()
        .find(|h| h.id == host_id)
        .ok_or("请先保存设备")?;
    let id = parse_endpoint_id(&host.id).map_err(|_| "设备身份格式不正确")?;
    if id == state.secret_key.public() {
        return Err("无法向本机申请授权".into());
    }
    let mut target = EndpointAddr::new(id);
    if !host.direct_addr.trim().is_empty() {
        target = target.with_ip_addr(
            host.direct_addr
                .trim()
                .parse()
                .map_err(|_| "直连地址无效")?,
        );
    }
    for relay in cfg.all_relay_urls() {
        target = target.with_relay_url(relay.parse().map_err(|_| "中继地址无效")?);
    }
    let shared = state
        .host_handle
        .lock()
        .map_err(|_| "被控服务不可用")?
        .as_ref()
        .and_then(|h| h.shared_endpoint());
    let shared = {
        let mut viewer = state.viewer.lock().map_err(|_| "远控会话不可用")?;
        viewer.probe = None;
        match (shared, &viewer.handle) {
            (None, Some(handle)) => Some(
                handle
                    .shared_endpoint()
                    .ok_or("正在建立远控连接，请稍后再试")?,
            ),
            (endpoint, _) => endpoint,
        }
    };
    let owned = shared.is_none();
    let ep = match shared {
        Some(ep) => ep,
        None => AetherEndpoint::bind(
            cfg.build_transport_config(false),
            Some(state.secret_key.clone()),
        )
        .await
        .map_err(|_| "无法启动配对连接")?,
    };
    let result = tokio::select! {
        biased;
        verdict = ep.request_pairing(target, || {
            let _ = progress.send("pending".into());
        }) => verdict.map(Some),
        _ = cancel.changed() => Ok(None),
    };
    if owned {
        ep.close().await;
    }
    result.map_err(|_| "授权申请未送达或连接中断，请检查双方版本、网络和对方被控服务".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outgoing_cancellation_is_scoped_and_resets_after_return() {
        let outgoing = Outgoing::default();
        assert!(!outgoing.busy());
        let first = outgoing.begin("one").unwrap();
        assert!(outgoing.busy());
        assert!(outgoing.begin("two").is_err());
        outgoing.cancel("two").unwrap();
        assert!(!*first.borrow());
        outgoing.cancel("one").unwrap();
        assert!(*first.borrow());
        assert!(outgoing.begin("one").is_err());
        drop(first);
        assert!(!outgoing.busy());
        let next = outgoing.begin("two").unwrap();
        outgoing.cancel("one").unwrap();
        assert!(!*next.borrow());
    }

    #[test]
    fn legacy_upgrade_is_explicit_and_does_not_reenable_host_input() {
        use aether_core::protocol::tunnel::PeerPermissions;
        let id = aether_core::transport::SecretKey::generate()
            .public()
            .to_string();
        let mut cfg = AppConfig {
            disable_os_input: true,
            ..Default::default()
        };
        assert!(grant(&mut cfg, &id, true).is_err());
        assert!(cfg.add_allowed_peer(&id, "Old name"));
        cfg.allowed_peers[0].permissions = PeerPermissions::view_only();
        cfg.allowed_peers[0].expires_at_unix = Some(1);
        assert!(grant(&mut cfg, &id, true).is_err());
        assert!(!cfg.allowed_peers[0].permissions.remote_terminal);
        cfg.allowed_peers[0].expires_at_unix = Some(u64::MAX);
        // A timed legacy grant is not treated as a permanent pairing; it may be re-confirmed.
        assert!(grant(&mut cfg.clone(), &id, false).is_ok());
        assert!(grant(&mut cfg.clone(), &id, true).is_ok());
        let peer = grant(&mut cfg, &id, true).unwrap();
        assert_eq!(peer.label, "Old name");
        assert_eq!(peer.expires_at_unix, None);
        // Upgrading re-confirms with the minimal Host default, never the full preset.
        assert_eq!(peer.permissions, pairing_default_permissions());
        assert!(peer.permissions.desktop_view);
        assert!(!peer.permissions.input_control);
        assert!(!peer.permissions.audio);
        assert!(!peer.permissions.agent_hub);
        assert!(!peer.permissions.remote_terminal);
        assert!(!peer.permissions.file_transfer);
        assert!(!peer.permissions.port_forward);
        assert!(!peer.permissions.power_control);
        assert!(!peer.permissions.audit_read);
        let mut stale = AppConfig::default();
        preserve_native_settings(&mut stale, cfg).unwrap();
        assert!(stale.disable_os_input);
        assert_eq!(stale.allowed_peers, vec![peer]);
    }

    #[test]
    fn stale_save_cannot_grant_restore_or_erase_consent() {
        let mut cfg = AppConfig::default();
        let mut stale = cfg.clone();
        use aether_core::protocol::tunnel::PeerPermissions;
        let id = aether_core::transport::SecretKey::generate()
            .public()
            .to_string();
        let entry = grant(&mut cfg, &id, false).unwrap();
        assert_eq!(entry.permissions, pairing_default_permissions());
        // A permanent minimal pairing is already paired; replaying the request is rejected.
        assert!(grant(&mut cfg, &id, false).is_err());
        assert_eq!(
            entry.permissions,
            PeerPermissions {
                desktop_view: true,
                input_control: false,
                clipboard: false,
                audio: false,
                file_transfer: false,
                port_forward: false,
                remote_terminal: false,
                privacy_screen: false,
                power_control: false,
                agent_hub: false,
                audit_read: false
            }
        );
        let roundtrip: AppConfig =
            serde_json::from_slice(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert_eq!(roundtrip.allowed_peers[0].permissions, entry.permissions);
        preserve_native_settings(&mut stale, cfg.clone()).unwrap();
        assert_eq!(stale.allowed_peers, vec![entry]);
        cfg.allowed_peers.clear();
        preserve_native_settings(&mut stale, cfg).unwrap();
        assert!(stale.allowed_peers.is_empty());
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
mod live;
