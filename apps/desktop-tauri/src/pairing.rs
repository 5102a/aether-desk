//! Desktop-only consent. Saving a host is never authority to control this computer.
use super::{AppConfig, DesktopBridgeState, HostHandle, State};
use aether_core::{
    app_config::PeerEntry,
    protocol::tunnel::PeerPermissions,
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

fn grant(cfg: &mut AppConfig, peer: &str, view_only: bool) -> Result<PeerEntry, String> {
    if cfg.disable_os_input && !view_only {
        return Err("本机已禁用远程键鼠，请选择仅查看".into());
    }
    if cfg
        .allowed_peers
        .iter()
        .any(|p| p.id.eq_ignore_ascii_case(peer))
    {
        return Err("该设备已有授权记录，请先核对原有权限".into());
    }
    if !cfg.add_allowed_peer(peer, "") {
        return Err("设备身份无效".into());
    }
    let entry = cfg.allowed_peers.last_mut().ok_or("未能添加授权")?;
    entry.permissions = PeerPermissions {
        input_control: !view_only,
        audio: false,
        ..PeerPermissions::view_only()
    };
    Ok(entry.clone())
}

fn persist(
    state: &DesktopBridgeState,
    handle: Option<&HostHandle>,
    cfg: &AppConfig,
) -> Result<(), String> {
    cfg.save_settings_only(&state.config_path)
        .map_err(|_| "授权变更未保存")?;
    if let Some(handle) = handle {
        handle.set_peer_permissions(&cfg.allowed_peers);
        handle.set_allowed_peer_ids(cfg.active_allowed_peer_ids());
    }
    state.agent_hub.sync_app_config(cfg);
    Ok(())
}

#[tauri::command]
pub(super) fn decide_pairing(
    ticket: u64,
    allow: bool,
    view_only: Option<bool>,
    state: State<'_, DesktopBridgeState>,
) -> Result<Option<PeerEntry>, String> {
    let guard = state.host_handle.lock().map_err(|_| "被控服务不可用")?;
    let handle = guard.as_ref().ok_or("被控服务已停止")?;
    let endpoint = handle.shared_endpoint().ok_or("被控服务已停止")?;
    if allow
        && !matches!(
            *state.host_status.lock().map_err(|_| "被控状态不可用")?,
            super::HostStatus::Listening { .. }
        )
    {
        return Err("请先结束现有远控会话，再授权新设备".into());
    }
    // Check before consuming the ticket so the local user can confirm
    // Accessibility and try again, or choose view-only in the same dialog.
    #[cfg(target_os = "macos")]
    if allow
        && view_only == Some(false)
        && !aether_core::platform::macos::preflight_permissions().accessibility_granted
    {
        return Err("请先在本机允许辅助功能，或选择仅查看".into());
    }
    let inbox = endpoint.pairing_inbox().ok_or("配对未启用")?;
    let mut result = None;
    inbox.decide(ticket, allow, |peer| {
        let mut cfg = AppConfig::load_or_default(&state.config_path);
        result = Some(grant(&mut cfg, peer, view_only.unwrap_or(true))?);
        persist(&state, Some(handle), &cfg)
    })?;
    Ok(result)
}

#[tauri::command]
pub(super) fn revoke_pairing(
    peer: String,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    let guard = state.host_handle.lock().map_err(|_| "被控服务不可用")?;
    let mut cfg = AppConfig::load_or_default(&state.config_path);
    let i = cfg
        .allowed_peers
        .iter()
        .position(|p| p.id == peer)
        .ok_or("未找到该授权")?;
    cfg.allowed_peers.remove(i);
    persist(&state, guard.as_ref(), &cfg)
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
    fn disabled_input_cannot_be_overridden_by_a_grant_or_stale_autosave() {
        let mut cfg = AppConfig {
            disable_os_input: true,
            ..AppConfig::default()
        };
        assert!(grant(&mut cfg, "test-viewer", false).is_err());
        assert!(cfg.allowed_peers.is_empty());
        assert!(
            !grant(&mut cfg, "test-viewer", true)
                .unwrap()
                .permissions
                .input_control
        );
        let mut stale = AppConfig::default();
        preserve_native_settings(&mut stale, cfg).unwrap();
        assert!(stale.disable_os_input);
    }

    #[test]
    fn view_only_consent_grants_only_the_desktop_stream() {
        let mut cfg = AppConfig::default();
        let peer = grant(&mut cfg, "test-viewer", true).unwrap();
        assert_eq!(
            peer.permissions,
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
                audit_read: false,
            }
        );
        assert!(grant(&mut cfg, "test-viewer", false).is_err());
    }

    #[test]
    fn stale_save_cannot_grant_restore_or_erase_consent() {
        let mut cfg = AppConfig::default();
        let mut stale = cfg.clone();
        let entry = grant(&mut cfg, "test-device", false).unwrap();
        assert_eq!(
            entry.permissions,
            PeerPermissions {
                desktop_view: true,
                input_control: true,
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
        assert!(grant(&mut cfg, "test-device", false).is_err());
        preserve_native_settings(&mut stale, cfg.clone()).unwrap();
        assert_eq!(stale.allowed_peers, vec![entry]);
        cfg.allowed_peers.clear();
        preserve_native_settings(&mut stale, cfg).unwrap();
        assert!(stale.allowed_peers.is_empty());
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
mod live;
