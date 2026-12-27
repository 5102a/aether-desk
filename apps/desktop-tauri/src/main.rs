#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! AetherDesk Tauri v2 desktop shell.
//!
//! Architecture boundary:
//! - UI & AI Agent Workspace: HeroUI v3 (`apps/web-desktop`)
//! - Core orchestration: `aether-desk-runtime` + `aether-core` (all config/keys via `aether_core::app_config`)
//! - Hot-paths kept native: hardware video decode (`aether-desk-runtime` / `aether-media`),
//!   binary IPC frame drain (`tauri::ipc::Response`), real QUIC Host/Viewer/A2A Agent Hub.

mod frame_ipc;
#[cfg(windows)]
mod install_version;
mod pairing;
#[cfg(windows)]
mod shared_frames;

use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use aether_core::agent_hub::a2a::{build_message_rpc_request, TaskState};
use aether_core::agent_hub::gateway::AgentHubGatewayHandle;
use aether_core::agent_hub::{AgentHubService, AgentHubSnapshot};
use aether_core::app_config::{now_unix_secs, LocalAgentConfig, PerHostViewerOverrides};
use aether_core::audit::AuditLogger;
use aether_core::platform::privacy::PrivacyCurtainController;
use aether_core::protocol::agent::AgentStreamFrame;
use aether_core::protocol::control::{
    ControlMessage, DisplayDescriptor, KeyframeReason, PathMode, PrivacyScreenConfig,
    RemotePowerAction, SystemShortcut,
};
use aether_core::protocol::input::{
    KeyState, MouseButton, NormalizedPoint, PointerMoveDatagram, ReliableInputEvent,
};
use aether_core::protocol::media::{BitDepth, ChromaSubsampling, VideoCodec, VideoDeliveryMode};
use aether_core::transport::SecretKey;
use aether_desk_runtime::backend::{
    spawn_saved_hosts_online_probe, start_host_service, start_viewer_session, HostHandle,
    ViewerSessionHandle,
};
use aether_desk_runtime::diagnostics::TelemetryHistory;
use aether_desk_runtime::{
    autostart, AppConfig, HostStatus, RuntimeEvent, RuntimeEventSender, ViewerSessionInfo,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::oneshot;

type ConnectWaiter = oneshot::Sender<Result<UiViewerSessionInfo, String>>;

// The handle and its waiter must change under one lock. The generation also
// guards callbacks still in flight after a local disconnect or timeout.
struct ViewerSlot<H, W> {
    generation: u64,
    handle: Option<H>,
    waiter: Option<W>,
    probe: Option<oneshot::Sender<()>>,
}

impl<H, W> ViewerSlot<H, W> {
    fn new() -> Self {
        Self {
            generation: 0,
            handle: None,
            waiter: None,
            probe: None,
        }
    }

    fn start(
        &mut self,
        waiter: W,
        launch: impl FnOnce(u64) -> Result<H, String>,
    ) -> Result<u64, String> {
        if self.handle.is_some() {
            return Err("已有远控会话或正在连接，请先断开".to_string());
        }
        self.probe = None;
        self.generation = self.generation.wrapping_add(1);
        self.handle = Some(launch(self.generation)?);
        self.waiter = Some(waiter);
        Ok(self.generation)
    }

    fn current(&self, generation: u64) -> Option<&H> {
        self.handle
            .as_ref()
            .filter(|_| self.generation == generation)
    }

    fn finish(&mut self, generation: u64) -> Option<(H, Option<W>)> {
        self.current(generation)?;
        Some((self.handle.take()?, self.waiter.take()))
    }
}

type DesktopViewer = ViewerSlot<ViewerSessionHandle, ConnectWaiter>;

fn stop_viewer(viewer: &mut DesktopViewer, generation: u64) {
    if let Some((handle, waiter)) = viewer.finish(generation) {
        if let Some(tx) = waiter {
            let _ = tx.send(Err("已取消连接".to_string()));
        }
        let _ = handle.reliable_tx.send(ReliableInputEvent::ReleaseAllKeys);
        handle.disconnect();
    }
}

struct DesktopBridgeState {
    config_path: PathBuf,
    secret_key: SecretKey,
    endpoint_id: String,
    privacy: PrivacyCurtainController,
    agent_hub: Arc<AgentHubService>,
    agent_gateway: Mutex<Option<AgentHubGatewayHandle>>,
    host_handle: Mutex<Option<HostHandle>>,
    host_generation: AtomicU64,
    host_status: Mutex<HostStatus>,
    viewer: Mutex<DesktopViewer>,
    outgoing_pairing: pairing::Outgoing,
    telemetry_history: Mutex<TelemetryHistory>,
    recent_logs: Mutex<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum UiHostStatus {
    Stopped,
    Starting,
    Listening {
        relay_online: bool,
        direct_addrs: Vec<String>,
    },
    Connected {
        peer_id: String,
        client_name: String,
        client_os: String,
        input_control: bool,
        path_mode: PathMode,
        delivery_mode: VideoDeliveryMode,
    },
    Error {
        message: String,
    },
}

impl From<&HostStatus> for UiHostStatus {
    fn from(value: &HostStatus) -> Self {
        match value {
            HostStatus::Stopped => Self::Stopped,
            HostStatus::Starting => Self::Starting,
            HostStatus::Listening {
                relay_online,
                direct_addrs,
            } => Self::Listening {
                relay_online: *relay_online,
                direct_addrs: direct_addrs.clone(),
            },
            HostStatus::Connected {
                peer_id,
                client_name,
                client_os,
                input_control,
                path_mode,
                delivery_mode,
            } => Self::Connected {
                peer_id: peer_id.clone(),
                client_name: client_name.clone(),
                client_os: client_os.clone(),
                input_control: *input_control,
                path_mode: *path_mode,
                delivery_mode: *delivery_mode,
            },
            HostStatus::Error(message) => Self::Error {
                message: message.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct UiDisplayDescriptor {
    id: u32,
    name: String,
    width: u32,
    height: u32,
    is_primary: bool,
}

impl From<&DisplayDescriptor> for UiDisplayDescriptor {
    fn from(d: &DisplayDescriptor) -> Self {
        Self {
            id: d.display_id,
            name: d.name.clone(),
            width: d.width,
            height: d.height,
            is_primary: d.is_primary,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct UiViewerSessionInfo {
    host_name: String,
    host_id: String,
    desktop_access: Option<aether_core::protocol::control::DesktopAccess>,
    codec: VideoCodec,
    bit_depth: BitDepth,
    chroma: ChromaSubsampling,
    still_rgb_enabled: bool,
    display_width: u32,
    display_height: u32,
    displays: Vec<UiDisplayDescriptor>,
}

impl From<&ViewerSessionInfo> for UiViewerSessionInfo {
    fn from(info: &ViewerSessionInfo) -> Self {
        Self {
            host_name: info.host_name.clone(),
            host_id: info.host_id.clone(),
            desktop_access: info.desktop_access,
            codec: info.codec,
            bit_depth: info.bit_depth,
            chroma: info.chroma,
            still_rgb_enabled: info.still_rgb_enabled,
            display_width: info.display_width,
            display_height: info.display_height,
            displays: info
                .displays
                .iter()
                .map(UiDisplayDescriptor::from)
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct UiAgentCard {
    id: String,
    name: String,
    description: String,
    skills: Vec<String>,
    streaming: bool,
    host_endpoint_id: Option<String>,
    host_device_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct UiRemotePeerCatalog {
    endpoint_id: String,
    device_name: String,
    os: String,
    online: bool,
    rtt_ms: Option<f64>,
    agents: Vec<UiAgentCard>,
    last_synced_unix: u64,
}

#[derive(Debug, Clone, Serialize)]
struct UiHubTaskSummary {
    task_id: String,
    agent_id: String,
    target_peer_id: Option<String>,
    target_device_name: String,
    state: String,
    prompt_preview: String,
    output_preview: String,
    created_unix_secs: u64,
    updated_unix_secs: u64,
}

#[derive(Debug, Clone, Serialize)]
struct UiAgentHubSnapshot {
    enabled: bool,
    local_endpoint_id: String,
    local_device_name: String,
    gateway_url: Option<String>,
    local_agents: Vec<LocalAgentConfig>,
    remote_peers: Vec<UiRemotePeerCatalog>,
    recent_tasks: Vec<UiHubTaskSummary>,
}

#[derive(Debug, Clone, Serialize)]
struct AgentDispatchResult {
    task_id: String,
    output: String,
}

#[derive(Debug, Clone, Deserialize)]
struct AgentDispatchArgs {
    agent_id: String,
    target_peer_id: Option<String>,
    prompt: String,
    task_id: Option<String>,
}

fn to_ui_agent_hub_snapshot(cfg: &AppConfig, snap: AgentHubSnapshot) -> UiAgentHubSnapshot {
    UiAgentHubSnapshot {
        enabled: snap.enabled,
        local_endpoint_id: snap.endpoint_id,
        local_device_name: snap.device_name,
        gateway_url: snap.gateway_url,
        local_agents: cfg.agent_hub.agents.clone(),
        remote_peers: snap
            .remote_peers
            .into_iter()
            .map(|peer| {
                let host_id = peer.peer_id.clone();
                let host_name = if peer.device_name.trim().is_empty() {
                    peer.peer_label.clone()
                } else {
                    peer.device_name.clone()
                };
                UiRemotePeerCatalog {
                    endpoint_id: host_id.clone(),
                    device_name: host_name.clone(),
                    os: peer.os,
                    online: peer.online,
                    rtt_ms: None,
                    agents: peer
                        .agents
                        .into_iter()
                        .map(|card| UiAgentCard {
                            id: card.id,
                            name: card.name,
                            description: card.description,
                            skills: card.skills,
                            streaming: card.streaming,
                            host_endpoint_id: Some(host_id.clone()),
                            host_device_name: Some(host_name.clone()),
                        })
                        .collect(),
                    last_synced_unix: peer.last_refreshed_unix,
                }
            })
            .collect(),
        recent_tasks: snap
            .recent_tasks
            .into_iter()
            .map(|task| UiHubTaskSummary {
                task_id: task.task_id,
                agent_id: task.target_agent,
                target_peer_id: if task.target_peer.trim().is_empty() {
                    None
                } else {
                    Some(task.target_peer.clone())
                },
                target_device_name: if task.target_peer.trim().is_empty() {
                    "Local".to_string()
                } else {
                    task.target_peer
                },
                state: task.state.as_str().to_string(),
                prompt_preview: task.prompt_preview,
                output_preview: task.output_preview,
                created_unix_secs: task.updated_at_unix,
                updated_unix_secs: task.updated_at_unix,
            })
            .collect(),
    }
}

#[derive(Debug, Clone, Serialize)]
struct LocalIdentityPayload {
    endpoint_id: String,
    device_name: String,
    os: &'static str,
    arch: &'static str,
    app_version: &'static str,
    git_sha: &'static str,
    native_hotpaths: NativeHotpathInfo,
}

#[derive(Debug, Clone, Serialize)]
struct NativeHotpathInfo {
    video_renderer: &'static str,
    safety_orb_mode: &'static str,
    zero_copy_media_pipeline: bool,
}

fn extract_a2a_stream_delta(raw_json: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(raw_json).ok()?;
    let res = val.get("result")?;
    if res.get("kind").and_then(|k| k.as_str()) != Some("status-update") {
        return None;
    }
    if res.get("final").and_then(|f| f.as_bool()).unwrap_or(false) {
        return None;
    }
    extract_a2a_text(raw_json)
}

fn extract_a2a_text(raw_json: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(raw_json).ok()?;
    if let Some(err) = val
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
    {
        return Some(format!("Error: {err}"));
    }
    let res = val.get("result")?;
    let parts = res
        .get("status")
        .and_then(|s| s.get("message"))
        .and_then(|m| m.get("parts"))
        .and_then(|p| p.as_array())?;
    let mut out = String::new();
    for p in parts {
        if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
            out.push_str(t);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn viewer_event_sender(app: AppHandle, generation: u64) -> RuntimeEventSender {
    RuntimeEventSender::from_fn(move |event| {
        let state = app.state::<DesktopBridgeState>();
        let Ok(mut viewer) = state.viewer.lock() else {
            return false;
        };
        if viewer.current(generation).is_none() {
            return false;
        }
        match event {
            RuntimeEvent::ViewerConnected(info) => {
                let ui_info = UiViewerSessionInfo::from(&info);
                if let Some(tx) = viewer.waiter.take() {
                    if tx.send(Ok(ui_info.clone())).is_err() {
                        stop_viewer(&mut viewer, generation);
                        return false;
                    }
                }
                app.emit("aether://viewer-connected", &ui_info).is_ok()
            }
            RuntimeEvent::ViewerReconnecting(attempt) => {
                app.emit("aether://viewer-reconnecting", attempt).is_ok()
            }
            RuntimeEvent::ViewerResumed(info) => app
                .emit("aether://viewer-resumed", UiViewerSessionInfo::from(&info))
                .is_ok(),
            RuntimeEvent::ViewerVideoFrameReady => {
                app.emit("aether://viewer-frame-ready", ()).is_ok()
            }
            RuntimeEvent::ViewerTelemetry(tel) => {
                if let Ok(mut hist) = state.telemetry_history.lock() {
                    hist.push(&tel);
                }
                app.emit("aether://viewer-telemetry", &tel).is_ok()
            }
            RuntimeEvent::ViewerDisplaysUpdated(displays) => {
                let ui_displays: Vec<UiDisplayDescriptor> =
                    displays.iter().map(UiDisplayDescriptor::from).collect();
                app.emit("aether://viewer-displays", &ui_displays).is_ok()
            }
            RuntimeEvent::ViewerPrivacyState(privacy_status) => {
                app.emit("aether://viewer-privacy", &privacy_status).is_ok()
            }
            RuntimeEvent::ViewerHostNotice(level, message) => app
                .emit(
                    "aether://viewer-notice",
                    serde_json::json!({ "level": level, "message": message }),
                )
                .is_ok(),
            RuntimeEvent::ViewerDisconnected(reason) => {
                if let Some((_, Some(tx))) = viewer.finish(generation) {
                    // Initial failure is reported by the outstanding command.
                    return tx.send(Err(reason)).is_ok();
                }
                app.emit("aether://viewer-disconnected", &reason).is_ok()
            }
            _ => true,
        }
    })
}

fn tauri_event_sender(app: AppHandle, generation: Option<u64>) -> RuntimeEventSender {
    RuntimeEventSender::from_fn(move |event| {
        let state = app.state::<DesktopBridgeState>();
        match event {
            RuntimeEvent::HostStateChanged(status) => {
                // A delayed completion from a stopped listener cannot overwrite its successor.
                let Ok(mut slot) = state.host_handle.lock() else {
                    return false;
                };
                if generation != Some(state.host_generation.load(Ordering::Relaxed))
                    || slot.is_none()
                {
                    return false;
                }
                if let Ok(mut guard) = state.host_status.lock() {
                    *guard = status.clone();
                }
                match status {
                    HostStatus::Listening { .. } => {
                        if let Some(ep) = slot.as_ref().and_then(|h| h.shared_endpoint()) {
                            state.agent_hub.set_shared_endpoint(Some(ep));
                        }
                    }
                    HostStatus::Error(_) | HostStatus::Stopped => {
                        slot.take();
                        state.agent_hub.set_shared_endpoint(None);
                    }
                    _ => {}
                }
                let ui_status = UiHostStatus::from(&status);
                app.emit("aether://host-status", &ui_status).is_ok()
            }
            RuntimeEvent::HostPairingChanged { arriving } => {
                if generation != Some(state.host_generation.load(Ordering::Relaxed)) {
                    return false;
                }
                if let Some(window) = app.get_webview_window("main") {
                    if arriving && matches!(window.is_focused(), Ok(false)) {
                        let _ = window
                            .request_user_attention(Some(tauri::UserAttentionType::Informational));
                    }
                    // No peer data in the event. The window reads the current local inbox.
                    return window.emit("aether://pairing-changed", ()).is_ok();
                }
                false
            }
            RuntimeEvent::HostLog(line) => {
                if let Ok(mut logs) = state.recent_logs.lock() {
                    if logs.len() >= 500 {
                        logs.remove(0);
                    }
                    logs.push(line.clone());
                }
                app.emit("aether://host-log", &line).is_ok()
            }
            RuntimeEvent::HostOnlineProbeResult {
                id,
                online,
                rtt_ms,
                os,
                path_mode,
                privacy_active,
            } => app
                .emit(
                    "aether://host-probe",
                    serde_json::json!({
                        "id": id,
                        "online": online,
                        "rtt_ms": rtt_ms,
                        "os": os,
                        "path_mode": path_mode,
                        "privacy_active": privacy_active,
                    }),
                )
                .is_ok(),
            RuntimeEvent::TunnelConnected(info) => {
                app.emit("aether://tunnel-connected", &info).is_ok()
            }
            RuntimeEvent::TunnelDisconnected(reason) => {
                app.emit("aether://tunnel-disconnected", &reason).is_ok()
            }
            _ => true,
        }
    })
}

#[tauri::command]
fn load_app_config(state: State<'_, DesktopBridgeState>) -> Result<AppConfig, String> {
    Ok(AppConfig::load_or_default(&state.config_path))
}

#[tauri::command]
fn save_app_config(
    mut config: AppConfig,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    // Webview snapshots can predate a local pairing decision. Only the native
    // decision commands may mutate the allowlist, never a pending UI autosave.
    let guard = state.host_handle.lock().map_err(|_| "被控服务状态不可用")?;
    let _offline = guard
        .is_none()
        .then(|| AppConfig::pairing_guard(&state.config_path))
        .transpose()
        .map_err(|e| e.to_string())?;
    let current = AppConfig::load_or_default(&state.config_path);
    pairing::preserve_native_settings(&mut config, current)?;
    config
        .save_settings_only(&state.config_path)
        .map_err(|e| e.to_string())?;
    state.agent_hub.sync_app_config(&config);
    if let Some(handle) = guard.as_ref() {
        handle.set_tunnel_capabilities(config.tunnel_capabilities);
        handle.set_allow_power_control(config.allow_power_control);
        handle.set_peer_permissions(&config.allowed_peers);
    }
    Ok(())
}

#[tauri::command]
fn get_local_identity(
    state: State<'_, DesktopBridgeState>,
) -> Result<LocalIdentityPayload, String> {
    let cfg = AppConfig::load_or_default(&state.config_path);
    Ok(LocalIdentityPayload {
        endpoint_id: state.endpoint_id.clone(),
        device_name: cfg.effective_device_name(),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        app_version: aether_core::version::APP_VERSION,
        git_sha: aether_core::version::GIT_SHA,
        native_hotpaths: NativeHotpathInfo {
            video_renderer: "aether-desk-runtime-native-decoder-ipc",
            safety_orb_mode: "native-host-controls",
            zero_copy_media_pipeline: false,
        },
    })
}

#[tauri::command]
fn get_host_status_command(state: State<'_, DesktopBridgeState>) -> Result<UiHostStatus, String> {
    let st = state
        .host_status
        .lock()
        .map_err(|_| "host status lock poisoned".to_string())?;
    Ok(UiHostStatus::from(&*st))
}

#[tauri::command]
async fn start_host_command(
    app: AppHandle,
    state: State<'_, DesktopBridgeState>,
) -> Result<UiHostStatus, String> {
    let mut guard = state
        .host_handle
        .lock()
        .map_err(|_| "host lock poisoned".to_string())?;
    if guard.is_some() {
        let current = state
            .host_status
            .lock()
            .map(|s| UiHostStatus::from(&*s))
            .unwrap_or(UiHostStatus::Starting);
        return Ok(current);
    }
    let pairing_guard = AppConfig::pairing_guard(&state.config_path).map_err(|e| e.to_string())?;
    let cfg = AppConfig::load_or_default(&state.config_path);
    let rt = tokio::runtime::Handle::current();
    let generation = state
        .host_generation
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    if let Ok(mut viewer) = state.viewer.lock() {
        viewer.probe = None;
    }
    let events = tauri_event_sender(app, Some(generation));
    let handle = start_host_service(
        &rt,
        state.secret_key.clone(),
        None,
        cfg,
        state.privacy.clone(),
        Arc::clone(&state.agent_hub),
        RuntimeEventSender::from_fn(move |event| {
            let _keep_until_host_stops = &pairing_guard;
            events.send_event(event)
        }),
    );
    *guard = Some(handle);
    if let Ok(mut st) = state.host_status.lock() {
        *st = HostStatus::Starting;
    }
    Ok(UiHostStatus::Starting)
}

#[tauri::command]
fn stop_host_command(state: State<'_, DesktopBridgeState>) -> Result<UiHostStatus, String> {
    let mut slot = state.host_handle.lock().map_err(|_| "被控服务不可用")?;
    state.host_generation.fetch_add(1, Ordering::Relaxed);
    if let Some(handle) = slot.take() {
        handle.stop();
    }
    state.agent_hub.set_shared_endpoint(None);
    if let Ok(mut st) = state.host_status.lock() {
        *st = HostStatus::Stopped;
    }
    Ok(UiHostStatus::Stopped)
}

#[tauri::command]
fn host_disconnect_active_peer_command(state: State<'_, DesktopBridgeState>) -> Result<(), String> {
    if let Ok(guard) = state.host_handle.lock() {
        if let Some(handle) = guard.as_ref() {
            handle.disconnect_active_peer();
        }
    }
    Ok(())
}

#[tauri::command]
fn host_set_input_allowed_command(
    allowed: bool,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    if let Ok(guard) = state.host_handle.lock() {
        if let Some(handle) = guard.as_ref() {
            handle.set_active_input_allowed(allowed);
        }
    }
    Ok(())
}

#[tauri::command]
fn host_disable_privacy_command(state: State<'_, DesktopBridgeState>) -> Result<(), String> {
    if let Ok(guard) = state.host_handle.lock() {
        if let Some(handle) = guard.as_ref() {
            handle.disable_privacy();
        }
    }
    Ok(())
}

#[tauri::command]
async fn probe_saved_hosts_command(
    app: AppHandle,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    let cfg = AppConfig::load_or_default(&state.config_path);
    let shared_ep = state
        .host_handle
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(|h| h.shared_endpoint()));
    let rt = tokio::runtime::Handle::current();
    let mut viewer = state.viewer.lock().map_err(|_| "远控会话不可用")?;
    let shared_ep = shared_ep.or_else(|| {
        viewer
            .handle
            .as_ref()
            .and_then(ViewerSessionHandle::shared_endpoint)
    });
    if shared_ep.is_none() && (viewer.handle.is_some() || state.outgoing_pairing.busy()) {
        // Binding a second endpoint here would evict a foreground dial.
        return Ok(());
    }
    viewer.probe = None;
    viewer.probe = spawn_saved_hosts_online_probe(
        &rt,
        state.secret_key.clone(),
        shared_ep,
        cfg,
        tauri_event_sender(app, None),
    );
    Ok(())
}

#[tauri::command]
async fn connect_viewer_command(
    host_id: String,
    direct_addr: Option<String>,
    overrides: Option<PerHostViewerOverrides>,
    app: AppHandle,
    state: State<'_, DesktopBridgeState>,
) -> Result<UiViewerSessionInfo, String> {
    let mut cfg = AppConfig::load_or_default(&state.config_path);
    let saved_ov = cfg
        .saved_hosts
        .iter()
        .find(|h| h.id == host_id)
        .map(|h| h.viewer_overrides.clone())
        .unwrap_or_default();
    let effective_ov = overrides.unwrap_or(saved_ov);

    // Apply per-host overrides ONLY to this cloned session config (never mutating global defaults).
    if let Some(qp) = effective_ov.quality_preset {
        cfg.quality_preset = qp;
    }
    if let Some(fps) = effective_ov.target_fps {
        cfg.target_fps = fps;
    }
    if let Some(audio) = effective_ov.enable_audio {
        cfg.enable_audio = audio;
    }
    if let Some(clip) = effective_ov.enable_clipboard_sync {
        cfg.enable_clipboard_sync = clip;
    }

    let resolved_direct = direct_addr
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            cfg.saved_hosts
                .iter()
                .find(|h| h.id == host_id)
                .map(|h| h.direct_addr.clone())
        })
        .unwrap_or_default();

    let shared_ep = state
        .host_handle
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(|h| h.shared_endpoint()));

    let (tx, rx) = oneshot::channel();
    let rt = tokio::runtime::Handle::current();
    // start_viewer_session only validates and spawns. Publish the handle before
    // the spawned pipeline can deliver its first event, then unlock before await.
    let generation = state
        .viewer
        .lock()
        .map_err(|_| "无法读取远控会话状态".to_string())?
        .start(tx, |generation| {
            start_viewer_session(
                &rt,
                state.secret_key.clone(),
                shared_ep,
                cfg,
                host_id,
                resolved_direct,
                viewer_event_sender(app, generation),
            )
            .map_err(|e| e.to_string())
        })?;

    // Outer guard for endpoint startup, initial dial and application handshake.
    let outcome = tokio::time::timeout(Duration::from_secs(45), rx).await;
    let mut viewer = state
        .viewer
        .lock()
        .map_err(|_| "无法读取远控会话状态".to_string())?;
    match outcome {
        Ok(Ok(Ok(info))) => {
            let h = viewer
                .current(generation)
                .ok_or_else(|| "已取消连接".to_string())?;
            if effective_ov.view_only == Some(true) {
                h.send_control(ControlMessage::SetInputMode {
                    relative_mouse: false,
                    view_only: true,
                });
            }
            if let Some(privacy_enabled) = effective_ov.privacy_screen {
                h.send_control(ControlMessage::SetPrivacyScreen(PrivacyScreenConfig {
                    enabled: privacy_enabled,
                    block_local_input: privacy_enabled,
                    ..PrivacyScreenConfig::default()
                }));
            }
            Ok(info)
        }
        Ok(Ok(Err(reason))) => Err(reason),
        failed => {
            stop_viewer(&mut viewer, generation);
            if failed.is_err() {
                Err("连接超时，请检查局域网权限、中继设置和被控端白名单".to_string())
            } else {
                Err("连接握手被取消".to_string())
            }
        }
    }
}

#[tauri::command]
fn disconnect_viewer_command(
    app: AppHandle,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    let mut viewer = state
        .viewer
        .lock()
        .map_err(|_| "无法读取远控会话状态".to_string())?;
    if viewer.handle.is_some() {
        let generation = viewer.generation;
        stop_viewer(&mut viewer, generation);
        // The stopped pipeline’s late event is ignored. Publish once before a new dial.
        let _ = app.emit("aether://viewer-disconnected", "已主动断开连接");
    }
    Ok(())
}

#[tauri::command(async)]
fn take_latest_viewer_frame(
    display_id: Option<u32>,
    compact: Option<bool>,
    state: State<'_, DesktopBridgeState>,
) -> Result<tauri::ipc::Response, String> {
    let frame = state
        .viewer
        .lock()
        .map_err(|_| "远控会话不可用")?
        .handle
        .as_ref()
        .and_then(|h| h.take_display_frame(display_id));
    let bytes = match frame {
        Some(frame) => frame_ipc::encode(frame, compact.unwrap_or(false))
            .ok_or("无法读取解码画面，请尝试重新连接")?,
        None => Vec::new(),
    };
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
fn viewer_send_pointer_move(
    display_id: u32,
    x: f32,
    y: f32,
    dx: i16,
    dy: i16,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    if let Ok(guard) = state.viewer.lock() {
        if let Some(h) = guard.handle.as_ref() {
            let _ = h.pointer_tx.send(PointerMoveDatagram {
                point: NormalizedPoint {
                    display_id,
                    x: x.clamp(0.0, 1.0),
                    y: y.clamp(0.0, 1.0),
                },
                relative_dx: dx,
                relative_dy: dy,
            });
        }
    }
    Ok(())
}

#[tauri::command]
fn viewer_send_mouse_button(
    display_id: u32,
    x: f32,
    y: f32,
    button: String,
    pressed: bool,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    let btn = match button.as_str() {
        "right" => MouseButton::Right,
        "middle" => MouseButton::Middle,
        "back" => MouseButton::Back,
        "forward" => MouseButton::Forward,
        _ => MouseButton::Left,
    };
    if let Ok(guard) = state.viewer.lock() {
        if let Some(h) = guard.handle.as_ref() {
            let _ = h.reliable_tx.send(ReliableInputEvent::MouseButton {
                point: NormalizedPoint {
                    display_id,
                    x: x.clamp(0.0, 1.0),
                    y: y.clamp(0.0, 1.0),
                },
                button: btn,
                state: if pressed {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                },
            });
        }
    }
    Ok(())
}

#[tauri::command]
fn viewer_send_mouse_wheel(
    display_id: u32,
    x: f32,
    y: f32,
    delta_x: f32,
    delta_y: f32,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    if let Ok(guard) = state.viewer.lock() {
        if let Some(h) = guard.handle.as_ref() {
            let _ = h.reliable_tx.send(ReliableInputEvent::MouseWheel {
                point: NormalizedPoint {
                    display_id,
                    x: x.clamp(0.0, 1.0),
                    y: y.clamp(0.0, 1.0),
                },
                delta_x,
                delta_y,
                pixel_precise: false,
            });
        }
    }
    Ok(())
}

#[tauri::command]
fn viewer_send_key(
    hid_usage: u16,
    pressed: bool,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    if let Ok(guard) = state.viewer.lock() {
        if let Some(h) = guard.handle.as_ref() {
            let _ = h.reliable_tx.send(ReliableInputEvent::Key {
                hid_usage,
                state: if pressed {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                },
            });
        }
    }
    Ok(())
}

#[tauri::command]
fn viewer_release_all_keys(state: State<'_, DesktopBridgeState>) -> Result<(), String> {
    if let Ok(guard) = state.viewer.lock() {
        if let Some(h) = guard.handle.as_ref() {
            let _ = h.reliable_tx.send(ReliableInputEvent::ReleaseAllKeys);
        }
    }
    Ok(())
}

#[tauri::command]
fn viewer_select_display(
    display_id: u32,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    let guard = state.viewer.lock().map_err(|_| "远控会话不可用")?;
    let h = guard.handle.as_ref().ok_or("远控已断开")?;
    h.send_control(ControlMessage::SelectDisplay { display_id });
    h.send_control(ControlMessage::RequestKeyframe {
        display_id,
        reason: KeyframeReason::DisplayChanged,
    });
    Ok(())
}

#[tauri::command]
fn viewer_request_keyframe(
    display_id: u32,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    let guard = state.viewer.lock().map_err(|_| "远控会话不可用")?;
    let h = guard.handle.as_ref().ok_or("远控已断开")?;
    h.send_control(ControlMessage::RequestKeyframe {
        display_id,
        reason: KeyframeReason::PacketLoss,
    });
    Ok(())
}

#[tauri::command]
fn viewer_update_overrides(
    overrides: PerHostViewerOverrides,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    let cfg = AppConfig::load_or_default(&state.config_path);
    let mut pref = cfg.build_viewer_config().default_preference;
    if let Some(qp) = overrides.quality_preset {
        pref.quality_preset = qp;
    }
    if let Some(fps) = overrides.target_fps {
        pref.target_fps = fps.clamp(30, 120) as u16;
    }
    if let Some(audio) = overrides.enable_audio {
        pref.enable_audio = audio;
    }
    if let Some(clip) = overrides.enable_clipboard_sync {
        pref.enable_clipboard_sync = clip;
    }
    let guard = state
        .viewer
        .lock()
        .map_err(|_| "无法读取远控会话状态".to_string())?;
    let h = guard
        .handle
        .as_ref()
        .filter(|h| !h.reliable_tx.is_closed())
        .ok_or_else(|| "当前未建立远控会话".to_string())?;
    h.set_audio_enabled(pref.enable_audio);
    h.set_clipboard_sync(pref.enable_clipboard_sync);
    h.send_control(ControlMessage::UpdatePreference(pref));
    if let Some(view_only) = overrides.view_only {
        h.send_control(ControlMessage::SetInputMode {
            relative_mouse: false,
            view_only,
        });
    }
    if let Some(privacy) = overrides.privacy_screen {
        h.send_control(ControlMessage::SetPrivacyScreen(PrivacyScreenConfig {
            enabled: privacy,
            block_local_input: privacy,
            ..PrivacyScreenConfig::default()
        }));
    }
    Ok(())
}

#[tauri::command]
fn viewer_send_power_action(
    action: RemotePowerAction,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    if let Ok(guard) = state.viewer.lock() {
        if let Some(h) = guard.handle.as_ref() {
            return h
                .send_control(ControlMessage::PowerAction(action))
                .then_some(())
                .ok_or_else(|| "连接已中断，未发送电源操作".to_string());
        }
    }
    Err("当前未建立远控会话".to_string())
}

#[tauri::command]
fn viewer_send_system_shortcut(
    shortcut: SystemShortcut,
    state: State<'_, DesktopBridgeState>,
) -> Result<(), String> {
    if let Ok(guard) = state.viewer.lock() {
        if let Some(h) = guard.handle.as_ref() {
            if !h.send_control(ControlMessage::SendSystemShortcut(shortcut)) {
                return Err("连接已中断，未发送快捷键".to_string());
            }
        }
    }
    Ok(())
}

#[tauri::command]
fn get_agent_hub_snapshot(
    state: State<'_, DesktopBridgeState>,
) -> Result<UiAgentHubSnapshot, String> {
    let cfg = AppConfig::load_or_default(&state.config_path);
    Ok(to_ui_agent_hub_snapshot(&cfg, state.agent_hub.snapshot()))
}

#[tauri::command]
async fn discover_agent_hub_peers(
    state: State<'_, DesktopBridgeState>,
) -> Result<UiAgentHubSnapshot, String> {
    let _ = state.agent_hub.discover_all_peers().await;
    let cfg = AppConfig::load_or_default(&state.config_path);
    Ok(to_ui_agent_hub_snapshot(&cfg, state.agent_hub.snapshot()))
}

#[tauri::command]
async fn dispatch_agent_task_command(
    payload: AgentDispatchArgs,
    app: AppHandle,
    state: State<'_, DesktopBridgeState>,
) -> Result<AgentDispatchResult, String> {
    let task_id = payload
        .task_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("a2a-{}", now_unix_secs()));
    let agent_id = payload.agent_id.trim().to_string();
    let prompt = payload.prompt.trim().to_string();
    if agent_id.is_empty() || prompt.is_empty() {
        return Err("agent_id 和 prompt 不能为空".to_string());
    }

    let rpc_body =
        build_message_rpc_request(&task_id, "message/stream", &prompt, Vec::new(), None, None);
    let hub = Arc::clone(&state.agent_hub);
    let peer_opt = payload
        .target_peer_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("local"));

    match peer_opt {
        None => {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let app_c = app.clone();
            let tid_c = task_id.clone();
            let pump = tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    if let Some(delta) = extract_a2a_stream_delta(&ev) {
                        let _ = app_c.emit(
                            "aether://agent-delta",
                            serde_json::json!({ "task_id": tid_c, "delta": delta }),
                        );
                    }
                }
            });
            let final_json = hub
                .handle_local_a2a_rpc(
                    &agent_id,
                    &rpc_body,
                    "local",
                    Some("aether-desktop-tauri"),
                    None,
                    0,
                    Some(tx),
                )
                .await;
            let _ = pump.await;
            let output = extract_a2a_text(&final_json).unwrap_or(final_json);
            Ok(AgentDispatchResult { task_id, output })
        }
        Some(peer) => {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AgentStreamFrame>();
            let worker_hub = Arc::clone(&hub);
            let peer_c = peer.clone();
            let agent_c = agent_id.clone();
            let worker = tokio::spawn(async move {
                worker_hub
                    .call_remote_agent_stream(
                        &peer_c,
                        &agent_c,
                        rpc_body,
                        Some("aether-desktop-tauri".into()),
                        None,
                        0,
                        tx,
                    )
                    .await
            });

            let mut collected = String::new();
            let mut err_msg: Option<String> = None;
            while let Some(frame) = rx.recv().await {
                match frame {
                    AgentStreamFrame::Event { data_json } => {
                        if let Some(txt) = extract_a2a_text(&data_json) {
                            collected = txt;
                        }
                        if let Some(delta) = extract_a2a_stream_delta(&data_json) {
                            let _ = app.emit(
                                "aether://agent-delta",
                                serde_json::json!({ "task_id": task_id, "delta": delta }),
                            );
                        }
                    }
                    AgentStreamFrame::End => break,
                    AgentStreamFrame::Error { message } => {
                        err_msg = Some(message);
                        break;
                    }
                }
            }
            let join_res = worker.await;
            if let Some(err) = err_msg {
                hub.record_outbound_task_summary(
                    &task_id,
                    "gui",
                    &peer,
                    &agent_id,
                    &prompt,
                    TaskState::Failed,
                    &err,
                );
                return Err(err);
            }
            if let Ok(Err(err)) = join_res {
                let msg = err.to_string();
                hub.record_outbound_task_summary(
                    &task_id,
                    "gui",
                    &peer,
                    &agent_id,
                    &prompt,
                    TaskState::Failed,
                    &msg,
                );
                return Err(msg);
            }
            hub.record_outbound_task_summary(
                &task_id,
                "gui",
                &peer,
                &agent_id,
                &prompt,
                TaskState::Completed,
                &collected,
            );
            Ok(AgentDispatchResult {
                task_id,
                output: collected,
            })
        }
    }
}

#[tauri::command]
fn cancel_agent_task_command(
    task_id: String,
    state: State<'_, DesktopBridgeState>,
) -> Result<bool, String> {
    Ok(state.agent_hub.cancel_local_task(&task_id).is_some())
}

#[tauri::command]
fn set_launch_at_startup_command(enabled: bool) -> Result<(), String> {
    autostart::set_launch_at_startup(enabled)
}

#[tauri::command]
fn export_diagnostic_bundle_command(
    state: State<'_, DesktopBridgeState>,
) -> Result<String, String> {
    let cfg = AppConfig::load_or_default(&state.config_path);
    let history = state
        .telemetry_history
        .lock()
        .map_err(|_| "telemetry lock poisoned".to_string())?;
    let logs = state
        .recent_logs
        .lock()
        .map_err(|_| "logs lock poisoned".to_string())?;
    let path = aether_desk_runtime::diagnostics::export_sanitized_diagnostic_bundle(
        &cfg,
        &state.endpoint_id,
        &history,
        &logs,
    )
    .map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

#[derive(Debug, Clone, Serialize)]
struct UpdateProgressPayload {
    stage: &'static str,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    percent: Option<u8>,
    message: String,
}

fn emit_update_progress(
    app: &AppHandle,
    stage: &'static str,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    message: impl Into<String>,
) {
    let percent = total_bytes
        .and_then(|total| downloaded_bytes.saturating_mul(100).checked_div(total))
        .map(|p| p.min(100) as u8);
    let _ = app.emit(
        "aether://update-progress",
        UpdateProgressPayload {
            stage,
            downloaded_bytes,
            total_bytes,
            percent,
            message: message.into(),
        },
    );
}

#[tauri::command]
async fn check_for_update_command(
    manifest_url_override: Option<String>,
) -> Result<aether_core::updater::UpdateCheckResult, String> {
    aether_core::updater::check_for_update(manifest_url_override.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn install_update_command(
    asset: aether_core::updater::ReleaseAssetInfo,
    app: AppHandle,
    state: State<'_, DesktopBridgeState>,
) -> Result<String, String> {
    if asset.archive_url.trim().is_empty() || asset.archive_sha256.trim().len() != 64 {
        return Err("更新清单缺少有效的安装包地址或 SHA-256 校验摘要".to_string());
    }

    let stage_dir =
        std::env::temp_dir().join(format!("aether-self-update-stage-{}", std::process::id()));

    emit_update_progress(
        &app,
        "downloading",
        0,
        None,
        "正在连接发布镜像并下载更新包…",
    );

    let mut last_emitted_pct: Option<u8> = None;
    let mut last_emitted_bytes: u64 = 0;
    let app_for_progress = app.clone();
    aether_core::updater::download_and_stage_release_with_progress(
        &asset,
        &stage_dir,
        move |downloaded, total| {
            let pct = total
                .and_then(|t| downloaded.saturating_mul(100).checked_div(t))
                .map(|p| p.min(100) as u8);
            let should_emit = downloaded == 0
                || pct != last_emitted_pct
                || downloaded.saturating_sub(last_emitted_bytes) >= 512 * 1024;
            if should_emit {
                last_emitted_pct = pct;
                last_emitted_bytes = downloaded;
                let msg = match (pct, total) {
                    (Some(p), Some(t)) => format!(
                        "正在下载更新包 {:.1} MB / {:.1} MB ({p}%)",
                        downloaded as f64 / (1024.0 * 1024.0),
                        t as f64 / (1024.0 * 1024.0),
                    ),
                    _ => format!(
                        "正在下载更新包 {:.1} MB…",
                        downloaded as f64 / (1024.0 * 1024.0),
                    ),
                };
                emit_update_progress(&app_for_progress, "downloading", downloaded, total, msg);
            }
        },
    )
    .await
    .map_err(|e| {
        emit_update_progress(&app, "error", 0, None, format!("更新包下载或校验失败: {e}"));
        e.to_string()
    })?;

    emit_update_progress(
        &app,
        "verifying",
        0,
        None,
        "SHA-256 完整性校验与解包完成，正在准备原子替换并重启…",
    );

    if let Ok(mut viewer) = state.viewer.lock() {
        let generation = viewer.generation;
        stop_viewer(&mut viewer, generation);
    }
    if let Ok(mut guard) = state.host_handle.lock() {
        if let Some(handle) = guard.take() {
            handle.stop();
        }
    }

    aether_core::updater::spawn_self_update_helper(&stage_dir, true).map_err(|e| {
        emit_update_progress(&app, "error", 0, None, format!("启动热替换助手失败: {e}"));
        e.to_string()
    })?;

    emit_update_progress(&app, "restarting", 0, None, "即将自动重启并切换至新版本…");

    let app_exit = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        app_exit.exit(0);
    });

    Ok("restarting".to_string())
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    #[cfg(target_os = "macos")]
    if tracing::enabled!(tracing::Level::DEBUG) {
        let access = aether_core::platform::macos::preflight_permissions();
        tracing::debug!(
            revision = aether_core::version::GIT_SHA,
            screen = access.screen_capture_granted,
            keyboard = access.accessibility_granted,
            "desktop permission preflight"
        );
    }
    let config_path = AppConfig::config_file_path();
    let key_path = AppConfig::key_file_path();
    let cfg = AppConfig::load_or_default(&config_path);
    let secret_key = AppConfig::load_or_create_device_key(&key_path)
        .expect("failed to load or generate AetherDesk device key");
    let endpoint_id = secret_key.public().to_string();
    let agent_hub = AgentHubService::new(
        endpoint_id.clone(),
        &cfg,
        Some(secret_key.clone()),
        AppConfig::agent_artifacts_dir(),
        Some(AuditLogger::new(AppConfig::audit_log_file_path())),
    );
    let should_start_gateway = cfg.agent_hub.enabled;

    let state = DesktopBridgeState {
        config_path,
        secret_key,
        endpoint_id,
        privacy: PrivacyCurtainController::new(),
        agent_hub,
        agent_gateway: Mutex::new(None),
        host_handle: Mutex::new(None),
        host_generation: AtomicU64::new(0),
        host_status: Mutex::new(HostStatus::Stopped),
        viewer: Mutex::new(DesktopViewer::new()),
        outgoing_pairing: pairing::Outgoing::default(),
        telemetry_history: Mutex::new(TelemetryHistory::default()),
        recent_logs: Mutex::new(Vec::new()),
    };

    let context = tauri::generate_context!();
    #[cfg(target_os = "windows")]
    let context = {
        let mut context = context;
        for window in &mut context.config_mut().app.windows {
            if window.label == "main" {
                window.decorations = false;
            }
        }
        context
    };
    tauri::Builder::default()
        .manage(state)
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            if let Some(main) = app.get_webview_window("main") {
                // SAFETY: setup runs on the AppKit thread and the window is alive
                // for the duration of this call. No ownership is transferred.
                unsafe { aether_core::platform::macos::install_window_chrome(main.ns_window()?) };
            }
            #[cfg(windows)]
            if let Err(error) = install_version::sync() {
                tracing::warn!(%error, "could not refresh per-user installation version");
            }
            if should_start_gateway {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let st = handle.state::<DesktopBridgeState>();
                    let hub = Arc::clone(&st.agent_hub);
                    let desc_path = AppConfig::agent_hub_descriptor_file_path();
                    if let Ok(gw) = hub.start_local_gateway(desc_path).await {
                        if let Ok(mut guard) = st.agent_gateway.lock() {
                            *guard = Some(gw);
                        }
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            load_app_config,
            save_app_config,
            pairing::discover_nearby,
            pairing::set_nearby_visible,
            pairing::nearby_seconds_left,
            pairing::mac_host_access,
            pairing::request_mac_access,
            pairing::pairing_requests,
            pairing::decide_pairing,
            pairing::upgrade_pairing,
            pairing::request_pairing,
            pairing::cancel_pairing,
            pairing::revoke_pairing,
            get_local_identity,
            get_host_status_command,
            start_host_command,
            stop_host_command,
            host_disconnect_active_peer_command,
            host_set_input_allowed_command,
            host_disable_privacy_command,
            probe_saved_hosts_command,
            connect_viewer_command,
            disconnect_viewer_command,
            take_latest_viewer_frame,
            #[cfg(windows)]
            shared_frames::take_shared_viewer_frame,
            #[cfg(windows)]
            shared_frames::release_shared_viewer_frame,
            viewer_send_pointer_move,
            viewer_send_mouse_button,
            viewer_send_mouse_wheel,
            viewer_send_key,
            viewer_release_all_keys,
            viewer_select_display,
            viewer_request_keyframe,
            viewer_update_overrides,
            viewer_send_power_action,
            viewer_send_system_shortcut,
            get_agent_hub_snapshot,
            discover_agent_hub_peers,
            dispatch_agent_task_command,
            cancel_agent_task_command,
            set_launch_at_startup_command,
            export_diagnostic_bundle_command,
            check_for_update_command,
            install_update_command,
        ])
        .run(context)
        .expect("error while running AetherDesk Tauri desktop shell");
}

#[cfg(test)]
mod viewer_generation_tests {
    use super::ViewerSlot;

    #[test]
    fn foreground_dial_cancels_the_background_probe_before_launch() {
        let mut viewer = ViewerSlot::new();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        viewer.probe = Some(tx);
        viewer
            .start(1, |_| {
                assert_eq!(
                    rx.try_recv(),
                    Err(tokio::sync::oneshot::error::TryRecvError::Closed)
                );
                Ok("viewer")
            })
            .unwrap();
        assert!(viewer.probe.is_none());
    }

    #[test]
    fn duplicate_connect_cannot_replace_pending_or_connected_viewer() {
        let mut viewer = ViewerSlot::new();
        let id = viewer
            .start("first waiter", |_| Ok("first handle"))
            .unwrap();
        assert!(viewer
            .start("second", |_| panic!("duplicate launch"))
            .is_err());
        assert_eq!(viewer.waiter.take(), Some("first waiter"));
        assert!(viewer
            .start("second", |_| panic!("active session evicted"))
            .is_err());
        assert_eq!(viewer.current(id), Some(&"first handle"));
    }

    #[test]
    fn late_disconnect_timeout_and_handshake_cannot_touch_new_generation() {
        let mut viewer = ViewerSlot::new();
        let old = viewer.start(1, |_| Ok("old")).unwrap();
        assert_eq!(viewer.finish(old), Some(("old", Some(1))));
        let new = viewer.start(2, |_| Ok("new")).unwrap();
        assert!(viewer.current(old).is_none());
        assert!(viewer.finish(old).is_none());
        assert_eq!(viewer.current(new), Some(&"new"));
        assert_eq!(viewer.finish(new), Some(("new", Some(2))));
        assert!(viewer.finish(new).is_none());
    }

    #[test]
    fn startup_error_leaves_no_waiter_and_allows_retry() {
        let mut viewer = ViewerSlot::new();
        assert!(viewer.start(1, |_| Err("invalid address".into())).is_err());
        assert!(viewer.waiter.is_none());
        let current = viewer.start(2, |_| Ok(7)).unwrap();
        assert_eq!(viewer.finish(current), Some((7, Some(2))));
    }
}
