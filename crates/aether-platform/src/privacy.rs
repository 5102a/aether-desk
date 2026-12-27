//! Native Host Privacy Screen (anti-peeping curtain + custom screensaver),
//! gated remote system power actions, and one-click OS system shortcuts.
//!
//! Security & Capture Exclusion Design:
//! - **Windows**: Topmost borderless Win32 overlay spanning the entire virtual desktop with
//!   `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` (`0x11`) so physical monitors
//!   show ONLY the curtain/screensaver while DXGI Desktop Duplication excludes it and streams
//!   the real desktop underneath. Uses `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`
//!   so remote `SendInput` events pass directly through to real windows. Optional local physical
//!   input blocking hooks (`WH_KEYBOARD_LL`/`WH_MOUSE_LL`) ignore injected events (`LL*HF_INJECTED`)
//!   and always preserve the local emergency unlock hotkey (`Ctrl+Alt+Shift+Esc`).
//! - **macOS**: Borderless `NSWindow` per `NSScreen` at `.screenSaver` level with
//!   `sharingType = .none` + dynamic `SCContentFilter(display:excludingWindows:)` exclusion,
//!   `ignoresMouseEvents = true`, and global `Ctrl+Opt+Cmd+Esc` emergency unlock.
//! - **Guaranteed Auto-Teardown**: Dropping `PrivacyCurtainController` (or session disconnect)
//!   always hides the curtain and removes any input hooks so the user can never be locked out.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

// Global physical-pixel rect of the Host Safety Floating Orb & expanded safety popover.
// - Remote `InputInjector` drops any remote pointer/click/wheel events landing inside this rect.
// - Local physical input blocker (`WH_MOUSE_LL`) ALWAYS allows the local Host user's physical
//   mouse to reach and click inside this rect so the Host user can ALWAYS force-disconnect.
static SAFETY_ORB_ACTIVE: AtomicBool = AtomicBool::new(false);
static SAFETY_ORB_LEFT: AtomicI32 = AtomicI32::new(0);
static SAFETY_ORB_TOP: AtomicI32 = AtomicI32::new(0);
static SAFETY_ORB_RIGHT: AtomicI32 = AtomicI32::new(0);
static SAFETY_ORB_BOTTOM: AtomicI32 = AtomicI32::new(0);

/// Update (or clear) the physical-pixel screen rectangle occupied by the Host Safety Floating Orb
/// and its expanded control menu.
pub fn set_local_safety_orb_rect(rect: Option<(i32, i32, i32, i32)>) {
    match rect {
        Some((l, t, r, b)) if r > l && b > t => {
            SAFETY_ORB_LEFT.store(l, Ordering::Relaxed);
            SAFETY_ORB_TOP.store(t, Ordering::Relaxed);
            SAFETY_ORB_RIGHT.store(r, Ordering::Relaxed);
            SAFETY_ORB_BOTTOM.store(b, Ordering::Relaxed);
            SAFETY_ORB_ACTIVE.store(true, Ordering::Release);
        }
        _ => {
            SAFETY_ORB_ACTIVE.store(false, Ordering::Release);
        }
    }
}

/// Returns `true` when the Host Safety Floating Orb is currently visible on the Host desktop.
pub fn has_local_safety_orb() -> bool {
    SAFETY_ORB_ACTIVE.load(Ordering::Acquire)
}

/// Returns `true` if physical screen coordinate `(x, y)` lies inside the Host Safety Floating Orb
/// (with a small 4px safety halo so remote clicks cannot graze its edge).
pub fn point_in_local_safety_orb(x: i32, y: i32) -> bool {
    if !SAFETY_ORB_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let l = SAFETY_ORB_LEFT.load(Ordering::Relaxed) - 4;
    let t = SAFETY_ORB_TOP.load(Ordering::Relaxed) - 4;
    let r = SAFETY_ORB_RIGHT.load(Ordering::Relaxed) + 4;
    let b = SAFETY_ORB_BOTTOM.load(Ordering::Relaxed) + 4;
    x >= l && x <= r && y >= t && y <= b
}

#[cfg(all(target_os = "macos", feature = "host-os"))]
use aether_media::qoi::decode_to_rgba8;
#[cfg(feature = "host-os")]
use aether_media::qoi::encode_rgba8;
#[cfg(all(target_os = "macos", feature = "host-os"))]
use aether_protocol::control::PrivacyScreenFit;
use aether_protocol::control::{
    PrivacyScreenConfig, PrivacyScreenMode, PrivacyScreenStatus, RemotePowerAction, SystemShortcut,
};
#[cfg(all(any(target_os = "windows", target_os = "macos"), feature = "host-os"))]
use tracing::{info, warn};

use crate::PlatformError;

/// Load a local PNG/JPEG/WebP/BMP/GIF wallpaper image (or extract a crisp poster frame from an
/// MP4/MOV/MKV/WebM video via `ffmpeg` if available), cap dimensions to 1920x1080 while preserving
/// aspect ratio, and encode to compact lossless QOI RGBA8 for `PrivacyScreenMode::CustomImage`.
#[cfg(feature = "host-os")]
pub fn encode_image_file_to_privacy_qoi(path: &Path) -> Result<(u32, u32, Vec<u8>), PlatformError> {
    let clean_str = path
        .to_string_lossy()
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_string();
    let clean_path = Path::new(&clean_str);
    let ext = clean_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let loaded_img = if matches!(ext.as_str(), "mp4" | "mov" | "mkv" | "webm" | "avi") {
        // Extract first crisp frame from video via ffmpeg into a temporary PNG
        let tmp_png =
            std::env::temp_dir().join(format!("aether-privacy-video-{}.png", std::process::id()));
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-ss",
                "00:00:00.5",
                "-i",
                &clean_str,
                "-frames:v",
                "1",
                "-vf",
                "scale='min(1920,iw)':-2",
                tmp_png.to_string_lossy().as_ref(),
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let img = match status {
            Ok(s) if s.success() && tmp_png.exists() => image::open(&tmp_png)
                .map_err(|e| PlatformError::VirtualDisplay(format!("无法读取视频封面帧：{e}")))?,
            _ => {
                return Err(PlatformError::VirtualDisplay(
                    "视频壁纸需要系统安装 ffmpeg 以提取画面，请改用 PNG/JPG/WebP 图片或安装 ffmpeg"
                        .to_string(),
                ));
            }
        };
        let _ = std::fs::remove_file(&tmp_png);
        img
    } else {
        image::open(clean_path).map_err(|e| {
            PlatformError::VirtualDisplay(format!("无法加载壁纸文件 {}: {e}", clean_path.display()))
        })?
    };

    let resized = if loaded_img.width() > 1920 || loaded_img.height() > 1080 {
        loaded_img.resize(1920, 1080, image::imageops::FilterType::Triangle)
    } else {
        loaded_img
    };
    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    let qoi = encode_rgba8(w, h, rgba.as_raw()).map_err(|e| {
        PlatformError::VirtualDisplay(format!("failed to encode privacy wallpaper to QOI: {e}"))
    })?;
    // Guard against exceeding protocol control frame cap (~3 MiB safe budget).
    if qoi.len() > 3 * 1024 * 1024 {
        let smaller = resized.resize(1280, 720, image::imageops::FilterType::Triangle);
        let rgba2 = smaller.to_rgba8();
        let (w2, h2) = rgba2.dimensions();
        let qoi2 = encode_rgba8(w2, h2, rgba2.as_raw()).map_err(|e| {
            PlatformError::VirtualDisplay(format!(
                "failed to encode resized privacy wallpaper: {e}"
            ))
        })?;
        return Ok((w2, h2, qoi2));
    }
    Ok((w, h, qoi))
}

#[cfg(not(feature = "host-os"))]
pub fn encode_image_file_to_privacy_qoi(
    _path: &Path,
) -> Result<(u32, u32, Vec<u8>), PlatformError> {
    Err(PlatformError::NotImplemented(
        "privacy wallpaper image encoding requires `host-os` feature",
    ))
}

/// Summarize a `PrivacyScreenMode` into a concise human-readable label.
pub fn summarize_privacy_mode(mode: &PrivacyScreenMode) -> String {
    match mode {
        PrivacyScreenMode::SolidBlack => "纯黑防窥屏".to_string(),
        PrivacyScreenMode::CustomColor { r, g, b } => format!("纯色屏保 #{r:02X}{g:02X}{b:02X}"),
        PrivacyScreenMode::CustomText { title, .. } => {
            let clean = title.trim();
            if clean.is_empty() {
                "文字屏保".to_string()
            } else {
                format!("文字屏保: {clean}")
            }
        }
        PrivacyScreenMode::CustomImage {
            width, height, fit, ..
        } => {
            format!("自定义壁纸 ({width}x{height}, {fit:?})")
        }
    }
}

/// Thread-safe Host-side Privacy Screen controller shared between Desktop Host, Tunnel Host, and GUI.
#[derive(Clone)]
pub struct PrivacyCurtainController {
    inner: Arc<PrivacyInner>,
}

struct PrivacyInner {
    active: AtomicBool,
    blocking_input: AtomicBool,
    mode_summary: Mutex<String>,
    #[cfg(all(target_os = "windows", feature = "host-os"))]
    win_state: Mutex<Option<win_curtain::WinCurtainHandle>>,
}

impl Default for PrivacyCurtainController {
    fn default() -> Self {
        Self::new()
    }
}

impl PrivacyCurtainController {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(PrivacyInner {
                active: AtomicBool::new(false),
                blocking_input: AtomicBool::new(false),
                mode_summary: Mutex::new("已关闭".to_string()),
                #[cfg(all(target_os = "windows", feature = "host-os"))]
                win_state: Mutex::new(None),
            }),
        }
    }

    pub fn is_active(&self) -> bool {
        #[cfg(all(target_os = "macos", feature = "host-os"))]
        {
            let live = crate::macos::privacy_curtain_is_active();
            if !live && self.inner.active.load(Ordering::Relaxed) {
                self.inner.active.store(false, Ordering::Relaxed);
                self.inner.blocking_input.store(false, Ordering::Relaxed);
            }
            live
        }
        #[cfg(not(all(target_os = "macos", feature = "host-os")))]
        {
            self.inner.active.load(Ordering::Relaxed)
        }
    }

    pub fn status(&self) -> PrivacyScreenStatus {
        let active = self.is_active();
        let mode_summary = self
            .inner
            .mode_summary
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "未知".to_string());
        PrivacyScreenStatus {
            active,
            blocking_local_input: active && self.inner.blocking_input.load(Ordering::Relaxed),
            mode_summary: if active {
                mode_summary
            } else {
                "已关闭".to_string()
            },
            error: None,
        }
    }

    pub fn apply(&self, cfg: PrivacyScreenConfig) -> PrivacyScreenStatus {
        if !cfg.enabled {
            self.disable();
            return self.status();
        }

        let summary = summarize_privacy_mode(&cfg.mode);

        #[cfg(all(target_os = "windows", feature = "host-os"))]
        {
            let active_flag = Arc::new(AtomicBool::new(true));
            let active_flag_sync = Arc::clone(&active_flag);
            let inner_ref = Arc::clone(&self.inner);
            match win_curtain::show_or_update(&self.inner.win_state, cfg.clone(), move || {
                active_flag_sync.store(false, Ordering::Relaxed);
                inner_ref.active.store(false, Ordering::Relaxed);
                inner_ref.blocking_input.store(false, Ordering::Relaxed);
                if let Ok(mut m) = inner_ref.mode_summary.lock() {
                    *m = "已由本地热键解除".to_string();
                }
            }) {
                Ok(()) => {
                    self.inner.active.store(true, Ordering::Relaxed);
                    self.inner
                        .blocking_input
                        .store(cfg.block_local_input, Ordering::Relaxed);
                    if let Ok(mut m) = self.inner.mode_summary.lock() {
                        *m = summary.clone();
                    }
                    info!(mode = %summary, block_input = cfg.block_local_input, "Windows privacy curtain active");
                    PrivacyScreenStatus {
                        active: true,
                        blocking_local_input: cfg.block_local_input,
                        mode_summary: summary,
                        error: None,
                    }
                }
                Err(err) => {
                    warn!(error = %err, "failed to activate Windows privacy curtain");
                    self.inner.active.store(false, Ordering::Relaxed);
                    self.inner.blocking_input.store(false, Ordering::Relaxed);
                    PrivacyScreenStatus {
                        active: false,
                        blocking_local_input: false,
                        mode_summary: "开启失败".to_string(),
                        error: Some(err),
                    }
                }
            }
        }

        #[cfg(all(target_os = "macos", feature = "host-os"))]
        {
            match apply_macos_curtain(&cfg) {
                Ok(()) => {
                    self.inner.active.store(true, Ordering::Relaxed);
                    self.inner
                        .blocking_input
                        .store(cfg.block_local_input, Ordering::Relaxed);
                    if let Ok(mut m) = self.inner.mode_summary.lock() {
                        *m = summary.clone();
                    }
                    info!(mode = %summary, block_input = cfg.block_local_input, "macOS privacy curtain active");
                    PrivacyScreenStatus {
                        active: true,
                        blocking_local_input: cfg.block_local_input,
                        mode_summary: summary,
                        error: None,
                    }
                }
                Err(err) => {
                    warn!(error = %err, "failed to activate macOS privacy curtain");
                    PrivacyScreenStatus {
                        active: false,
                        blocking_local_input: false,
                        mode_summary: "开启失败".to_string(),
                        error: Some(err),
                    }
                }
            }
        }

        #[cfg(not(all(any(target_os = "windows", target_os = "macos"), feature = "host-os")))]
        {
            let _ = summary;
            PrivacyScreenStatus {
                active: false,
                blocking_local_input: false,
                mode_summary: "Linux 无头模式暂不支持物理防窥幕布".to_string(),
                error: Some("privacy curtain requires Windows or macOS desktop compositor".into()),
            }
        }
    }

    pub fn disable(&self) {
        #[cfg(all(target_os = "windows", feature = "host-os"))]
        {
            win_curtain::hide(&self.inner.win_state);
        }
        #[cfg(all(target_os = "macos", feature = "host-os"))]
        {
            crate::macos::privacy_curtain_hide();
        }
        self.inner.active.store(false, Ordering::Relaxed);
        self.inner.blocking_input.store(false, Ordering::Relaxed);
        if let Ok(mut m) = self.inner.mode_summary.lock() {
            *m = "已关闭".to_string();
        }
    }
}

impl Drop for PrivacyInner {
    fn drop(&mut self) {
        #[cfg(all(target_os = "windows", feature = "host-os"))]
        {
            win_curtain::hide(&self.win_state);
        }
        #[cfg(all(target_os = "macos", feature = "host-os"))]
        {
            crate::macos::privacy_curtain_hide();
        }
    }
}

#[cfg(all(target_os = "macos", feature = "host-os"))]
fn apply_macos_curtain(cfg: &PrivacyScreenConfig) -> Result<(), String> {
    match &cfg.mode {
        PrivacyScreenMode::SolidBlack => {
            crate::macos::privacy_curtain_show_color(0, 0, 0, cfg.block_local_input)
        }
        PrivacyScreenMode::CustomColor { r, g, b } => {
            crate::macos::privacy_curtain_show_color(*r, *g, *b, cfg.block_local_input)
        }
        PrivacyScreenMode::CustomText {
            title,
            subtitle,
            bg_rgb,
            fg_rgb,
        } => crate::macos::privacy_curtain_show_text(
            title,
            subtitle,
            *bg_rgb,
            *fg_rgb,
            cfg.block_local_input,
        ),
        PrivacyScreenMode::CustomImage { qoi_rgba, fit, .. } => {
            let (w, h, rgba) = decode_to_rgba8(qoi_rgba)
                .map_err(|e| format!("decode privacy QOI image failed: {e}"))?;
            let fit_code = match fit {
                PrivacyScreenFit::Cover => 0,
                PrivacyScreenFit::Contain => 1,
                PrivacyScreenFit::Stretch => 2,
                PrivacyScreenFit::Center => 3,
            };
            crate::macos::privacy_curtain_show_image(w, h, &rgba, fit_code, cfg.block_local_input)
        }
    }
}

/// Execute a gated OS power action (Host MUST verify `allow_power_control` + peer ACL first!).
pub fn execute_power_action(action: RemotePowerAction) -> Result<String, PlatformError> {
    #[cfg(all(target_os = "windows", feature = "host-os"))]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        match action {
            RemotePowerAction::LockScreen => {
                unsafe {
                    windows::Win32::System::Shutdown::LockWorkStation().map_err(|e| {
                        PlatformError::InputInjection(format!("LockWorkStation failed: {e}"))
                    })?;
                }
                Ok("已锁定 Windows 屏幕".into())
            }
            RemotePowerAction::Sleep => {
                let status = std::process::Command::new("rundll32.exe")
                    .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .map_err(|e| PlatformError::InputInjection(format!("sleep failed: {e}")))?;
                let _ = status;
                Ok("已发送 Windows 睡眠指令".into())
            }
            RemotePowerAction::Restart => {
                std::process::Command::new("shutdown.exe")
                    .args(["/r", "/t", "3", "/c", "AetherDesk remote restart"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .map_err(|e| PlatformError::InputInjection(format!("restart failed: {e}")))?;
                Ok("Windows 将在 3 秒后重启".into())
            }
            RemotePowerAction::Shutdown => {
                std::process::Command::new("shutdown.exe")
                    .args(["/s", "/t", "3", "/c", "AetherDesk remote shutdown"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .map_err(|e| PlatformError::InputInjection(format!("shutdown failed: {e}")))?;
                Ok("Windows 将在 3 秒后关机".into())
            }
        }
    }

    #[cfg(all(target_os = "macos", feature = "host-os"))]
    {
        match action {
            RemotePowerAction::LockScreen => {
                // Trigger macOS lock screen via Ctrl+Cmd+Q or CGSession/pmset.
                let _ = std::process::Command::new("pmset")
                    .arg("displaysleepnow")
                    .spawn();
                Ok("已发送 macOS 锁屏/息屏指令".into())
            }
            RemotePowerAction::Sleep => {
                let _ = std::process::Command::new("pmset").arg("sleepnow").spawn();
                Ok("已发送 macOS 睡眠指令".into())
            }
            RemotePowerAction::Restart => {
                let _ = std::process::Command::new("osascript")
                    .args(["-e", "tell application \"System Events\" to restart"])
                    .spawn();
                Ok("已发送 macOS 重启指令".into())
            }
            RemotePowerAction::Shutdown => {
                let _ = std::process::Command::new("osascript")
                    .args(["-e", "tell application \"System Events\" to shut down"])
                    .spawn();
                Ok("已发送 macOS 关机指令".into())
            }
        }
    }

    #[cfg(not(all(any(target_os = "windows", target_os = "macos"), feature = "host-os")))]
    {
        match action {
            RemotePowerAction::LockScreen => {
                let _ = std::process::Command::new("loginctl")
                    .arg("lock-session")
                    .spawn();
                Ok("已发送 Linux 锁屏指令".into())
            }
            RemotePowerAction::Sleep => {
                let _ = std::process::Command::new("systemctl")
                    .arg("suspend")
                    .spawn();
                Ok("已发送 Linux 休眠指令".into())
            }
            RemotePowerAction::Restart => {
                let _ = std::process::Command::new("systemctl")
                    .arg("reboot")
                    .spawn();
                Ok("已发送 Linux 重启指令".into())
            }
            RemotePowerAction::Shutdown => {
                let _ = std::process::Command::new("systemctl")
                    .arg("poweroff")
                    .spawn();
                Ok("已发送 Linux 关机指令".into())
            }
        }
    }
}

/// Trigger a one-click OS system shortcut (UU Remote style toolbar helpers).
pub fn execute_system_shortcut(
    shortcut: SystemShortcut,
    injector: &mut dyn crate::InputInjector,
) -> Result<(), PlatformError> {
    use aether_protocol::input::{KeyState, ReliableInputEvent};

    let send_combo =
        |inj: &mut dyn crate::InputInjector, hids: &[u16]| -> Result<(), PlatformError> {
            for &h in hids {
                inj.inject_reliable(ReliableInputEvent::Key {
                    hid_usage: h,
                    state: KeyState::Pressed,
                })?;
            }
            for &h in hids.iter().rev() {
                inj.inject_reliable(ReliableInputEvent::Key {
                    hid_usage: h,
                    state: KeyState::Released,
                })?;
            }
            Ok(())
        };

    // USB HID usage IDs:
    // LeftCtrl=0xE0, LeftShift=0xE1, LeftAlt=0xE2, LeftGui(Win/Cmd)=0xE3
    // Esc=0x29, Tab=0x2B, Space=0x2C, Delete=0x4C, D=0x07, L=0x0F, Q=0x14, F3=0x3C
    match shortcut {
        SystemShortcut::LockScreen => {
            #[cfg(target_os = "windows")]
            {
                let _ = execute_power_action(RemotePowerAction::LockScreen);
                Ok(())
            }
            #[cfg(target_os = "macos")]
            {
                // Ctrl + Cmd + Q locks macOS immediately
                send_combo(injector, &[0xE0, 0xE3, 0x14])
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            {
                let _ = execute_power_action(RemotePowerAction::LockScreen);
                Ok(())
            }
        }
        SystemShortcut::CtrlAltDel => {
            #[cfg(all(target_os = "windows", feature = "host-os"))]
            {
                // When running as NT AUTHORITY\SYSTEM service, synthesize a genuine kernel SAS
                // Ctrl+Alt+Del (works on the Windows Lock Screen & Desktop!). Fall back to
                // Task Manager (Ctrl+Shift+Esc) only in non-SYSTEM user mode.
                if crate::windows::send_sas_ctrl_alt_del().is_ok() {
                    return Ok(());
                }
                send_combo(injector, &[0xE0, 0xE1, 0x29])
            }
            #[cfg(target_os = "macos")]
            {
                // Force Quit Applications dialog: Cmd + Option + Esc
                send_combo(injector, &[0xE3, 0xE2, 0x29])
            }
            #[cfg(not(any(all(target_os = "windows", feature = "host-os"), target_os = "macos")))]
            {
                send_combo(injector, &[0xE0, 0xE2, 0x4C])
            }
        }
        SystemShortcut::TaskManager => {
            #[cfg(target_os = "windows")]
            {
                send_combo(injector, &[0xE0, 0xE1, 0x29]) // Ctrl+Shift+Esc
            }
            #[cfg(target_os = "macos")]
            {
                let _ = std::process::Command::new("open")
                    .args(["-a", "Activity Monitor"])
                    .spawn();
                Ok(())
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            {
                send_combo(injector, &[0xE0, 0xE1, 0x29])
            }
        }
        SystemShortcut::ShowDesktop => {
            #[cfg(target_os = "windows")]
            {
                send_combo(injector, &[0xE3, 0x07]) // Win+D
            }
            #[cfg(target_os = "macos")]
            {
                send_combo(injector, &[0xE3, 0x44]) // Cmd+F11
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            {
                send_combo(injector, &[0xE0, 0xE2, 0x07])
            }
        }
        SystemShortcut::SwitchWindow => {
            #[cfg(target_os = "macos")]
            {
                send_combo(injector, &[0xE3, 0x2B]) // Cmd+Tab
            }
            #[cfg(not(target_os = "macos"))]
            {
                send_combo(injector, &[0xE2, 0x2B]) // Alt+Tab
            }
        }
        SystemShortcut::SpotlightOrSearch => {
            #[cfg(target_os = "macos")]
            {
                send_combo(injector, &[0xE3, 0x2C]) // Cmd+Space
            }
            #[cfg(not(target_os = "macos"))]
            {
                send_combo(injector, &[0xE3, 0x16]) // Win+S
            }
        }
    }
}

#[cfg(all(target_os = "windows", feature = "host-os"))]
mod win_curtain {
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread::JoinHandle;

    use aether_media::qoi::decode_to_rgba8;
    use aether_protocol::control::{PrivacyScreenConfig, PrivacyScreenFit, PrivacyScreenMode};
    use windows::core::{w, BOOL};
    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
        EnumDisplayMonitors, FillRect, IntersectClipRect, InvalidateRect, RestoreDC, SaveDC,
        SelectObject, SetBkMode, SetStretchBltMode, SetTextColor, StretchDIBits, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
        DIB_RGB_COLORS, DT_CENTER, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FF_SWISS,
        FW_BOLD, FW_NORMAL, HALFTONE, HDC, HMONITOR, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
        PROOF_QUALITY, SRCCOPY, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT,
        MOD_CONTROL, MOD_SHIFT, VK_CONTROL, VK_ESCAPE, VK_MENU, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetMessageW, GetSystemMetrics, PostMessageW, PostQuitMessage, RegisterClassW,
        SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowPos, SetWindowsHookExW,
        ShowWindow, TranslateMessage, UnhookWindowsHookEx, CS_HREDRAW, CS_VREDRAW, HHOOK,
        HWND_TOPMOST, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LWA_ALPHA, MSG, MSLLHOOKSTRUCT,
        SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WH_KEYBOARD_LL,
        WH_MOUSE_LL, WM_APP, WM_CLOSE, WM_DESTROY, WM_HOTKEY, WM_PAINT, WNDCLASSW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
    };

    const WM_PRIVACY_REFRESH: u32 = WM_APP + 1;
    const HOTKEY_EMERGENCY_ID: i32 = 0xAE77;
    const LLMHF_INJECTED_FLAG: u32 = 0x0000_0001;

    struct DecodedCurtainContent {
        bg_rgb: [u8; 3],
        fg_rgb: [u8; 3],
        title: Option<String>,
        subtitle: Option<String>,
        /// Decoded bottom-up BGRA32 bitmap ready for zero-copy GDI `StretchDIBits`.
        image_bgra: Option<(u32, u32, Vec<u8>, PrivacyScreenFit)>,
        block_local_input: bool,
    }

    impl DecodedCurtainContent {
        fn from_config(cfg: &PrivacyScreenConfig) -> Self {
            match &cfg.mode {
                PrivacyScreenMode::SolidBlack => Self {
                    bg_rgb: [0, 0, 0],
                    fg_rgb: [120, 130, 150],
                    title: None,
                    subtitle: None,
                    image_bgra: None,
                    block_local_input: cfg.block_local_input,
                },
                PrivacyScreenMode::CustomColor { r, g, b } => Self {
                    bg_rgb: [*r, *g, *b],
                    fg_rgb: [220, 226, 236],
                    title: None,
                    subtitle: None,
                    image_bgra: None,
                    block_local_input: cfg.block_local_input,
                },
                PrivacyScreenMode::CustomText {
                    title,
                    subtitle,
                    bg_rgb,
                    fg_rgb,
                } => Self {
                    bg_rgb: *bg_rgb,
                    fg_rgb: *fg_rgb,
                    title: Some(title.clone()),
                    subtitle: Some(subtitle.clone()),
                    image_bgra: None,
                    block_local_input: cfg.block_local_input,
                },
                PrivacyScreenMode::CustomImage { qoi_rgba, fit, .. } => {
                    let img = decode_to_rgba8(qoi_rgba).ok().map(|(w, h, rgba)| {
                        // Convert straight RGBA8 -> top-down BGRA32 (using negative biHeight in GDI).
                        let mut bgra = Vec::with_capacity(rgba.len());
                        for px in rgba.as_chunks::<4>().0 {
                            bgra.push(px[2]);
                            bgra.push(px[1]);
                            bgra.push(px[0]);
                            bgra.push(255);
                        }
                        (w, h, bgra, *fit)
                    });
                    Self {
                        bg_rgb: [8, 10, 16],
                        fg_rgb: [226, 232, 240],
                        title: if img.is_none() {
                            Some("AetherDesk 防窥屏".into())
                        } else {
                            None
                        },
                        subtitle: None,
                        image_bgra: img,
                        block_local_input: cfg.block_local_input,
                    }
                }
            }
        }
    }

    struct GlobalCurtainState {
        content: Mutex<Option<DecodedCurtainContent>>,
        block_input: AtomicBool,
        active_hwnd: AtomicIsize,
        on_emergency: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    }

    static GLOBAL_STATE: OnceLock<GlobalCurtainState> = OnceLock::new();

    fn state() -> &'static GlobalCurtainState {
        GLOBAL_STATE.get_or_init(|| GlobalCurtainState {
            content: Mutex::new(None),
            block_input: AtomicBool::new(false),
            active_hwnd: AtomicIsize::new(0),
            on_emergency: Mutex::new(None),
        })
    }

    pub struct WinCurtainHandle {
        hwnd: isize,
        thread: Option<JoinHandle<()>>,
    }

    impl WinCurtainHandle {
        fn close(mut self) {
            if self.hwnd != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(self.hwnd as *mut _)),
                        WM_CLOSE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    pub fn show_or_update<F>(
        slot: &Mutex<Option<WinCurtainHandle>>,
        cfg: PrivacyScreenConfig,
        on_emergency_unlock: F,
    ) -> Result<(), String>
    where
        F: Fn() + Send + Sync + 'static,
    {
        let decoded = DecodedCurtainContent::from_config(&cfg);
        let block = decoded.block_local_input;
        {
            let mut c = state()
                .content
                .lock()
                .map_err(|_| "curtain mutex poisoned".to_string())?;
            *c = Some(decoded);
        }
        state().block_input.store(block, Ordering::Relaxed);
        if let Ok(mut cb) = state().on_emergency.lock() {
            *cb = Some(Arc::new(on_emergency_unlock));
        }

        let mut guard = slot
            .lock()
            .map_err(|_| "curtain handle mutex poisoned".to_string())?;
        if let Some(existing) = guard.as_ref() {
            if existing.hwnd != 0 && state().active_hwnd.load(Ordering::Relaxed) == existing.hwnd {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(existing.hwnd as *mut _)),
                        WM_PRIVACY_REFRESH,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                return Ok(());
            }
            // Thread exited via emergency hotkey; clean up old handle.
            if let Some(old) = guard.take() {
                old.close();
            }
        }

        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<isize, String>>(1);
        let thread = std::thread::Builder::new()
            .name("aether-win-privacy".to_string())
            .spawn(move || run_curtain_window_loop(ready_tx))
            .map_err(|e| format!("failed to spawn privacy curtain thread: {e}"))?;

        match ready_rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(Ok(hwnd)) => {
                *guard = Some(WinCurtainHandle {
                    hwnd,
                    thread: Some(thread),
                });
                Ok(())
            }
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err("timed out creating Windows privacy curtain window".into()),
        }
    }

    pub fn hide(slot: &Mutex<Option<WinCurtainHandle>>) {
        state().block_input.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = slot.lock() {
            if let Some(handle) = guard.take() {
                handle.close();
            }
        }
        state().active_hwnd.store(0, Ordering::Relaxed);
    }

    fn run_curtain_window_loop(ready_tx: std::sync::mpsc::SyncSender<Result<isize, String>>) {
        unsafe {
            let hmod = match GetModuleHandleW(None) {
                Ok(m) => m,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("GetModuleHandleW failed: {e}")));
                    return;
                }
            };
            let hinstance = HINSTANCE(hmod.0);
            let class_name = w!("AetherDeskPrivacyCurtainClass");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(curtain_wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(640);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(480);

            let ex_style = WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT;

            let hwnd = match CreateWindowExW(
                ex_style,
                class_name,
                w!("AetherDesk Privacy Curtain"),
                WS_POPUP | WS_VISIBLE,
                vx,
                vy,
                vw,
                vh,
                None,
                None,
                Some(hinstance),
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("CreateWindowExW failed: {e}")));
                    return;
                }
            };

            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            if let Err(e) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
                let _ = DestroyWindow(hwnd);
                let _ = ready_tx.send(Err(format!(
                    "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed (requires Windows 10 2004+): {e}"
                )));
                return;
            }

            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                vx,
                vy,
                vw,
                vh,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );

            // Mandatory local emergency unlock shortcut: Ctrl + Alt + Shift + Esc
            let _ = RegisterHotKey(
                Some(hwnd),
                HOTKEY_EMERGENCY_ID,
                HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0),
                VK_ESCAPE.0 as u32,
            );

            // Low-level hooks to block physical (non-injected) local input when requested,
            // while allowing remote SendInput events and always keeping emergency unlock alive.
            let kb_hook: Option<HHOOK> =
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), Some(hinstance), 0).ok();
            let ms_hook: Option<HHOOK> =
                SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), Some(hinstance), 0).ok();

            let raw_hwnd = hwnd.0 as isize;
            state().active_hwnd.store(raw_hwnd, Ordering::Relaxed);
            let _ = ready_tx.send(Ok(raw_hwnd));

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if let Some(h) = kb_hook {
                let _ = UnhookWindowsHookEx(h);
            }
            if let Some(h) = ms_hook {
                let _ = UnhookWindowsHookEx(h);
            }
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_EMERGENCY_ID);
            state().active_hwnd.store(0, Ordering::Relaxed);
        }
    }

    unsafe extern "system" fn ll_keyboard_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && state().block_input.load(Ordering::Relaxed) {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            // Always allow remote injected SendInput events (`LLKHF_INJECTED`).
            if (kb.flags.0 & LLKHF_INJECTED.0) == 0 {
                // Always allow emergency unlock combo: Ctrl+Alt+Shift+Esc!
                let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
                let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                if kb.vkCode == VK_ESCAPE.0 as u32 && ctrl && alt && shift {
                    trigger_emergency_unlock();
                    return LRESULT(1);
                }
                // Let modifier keys pass through state tracking so emergency combo is detectable,
                // block all non-modifier physical keystrokes.
                let is_mod = matches!(
                    kb.vkCode as u16,
                    0x10 | 0x11 | 0x12 | 0xA0 | 0xA1 | 0xA2 | 0xA3 | 0xA4 | 0xA5
                );
                if !is_mod {
                    return LRESULT(1);
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    unsafe extern "system" fn ll_mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 && state().block_input.load(Ordering::Relaxed) {
            let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            // Allow remote injected mouse events (`LLMHF_INJECTED`).
            // For local physical mouse input: ALWAYS allow moving cursor toward & interacting with
            // the Host Safety Floating Orb so the Host user can NEVER be locked out from disconnecting!
            if (ms.flags & LLMHF_INJECTED_FLAG) == 0 {
                const WM_MOUSEMOVE_CODE: usize = 0x0200;
                if super::point_in_local_safety_orb(ms.pt.x, ms.pt.y)
                    || (wparam.0 == WM_MOUSEMOVE_CODE && super::has_local_safety_orb())
                {
                    return CallNextHookEx(None, code, wparam, lparam);
                }
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    fn trigger_emergency_unlock() {
        state().block_input.store(false, Ordering::Relaxed);
        let hwnd = state().active_hwnd.load(Ordering::Relaxed);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Ok(guard) = state().on_emergency.lock() {
            if let Some(cb) = guard.as_ref() {
                cb();
            }
        }
    }

    unsafe extern "system" fn curtain_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_HOTKEY if wparam.0 as i32 == HOTKEY_EMERGENCY_ID => {
                trigger_emergency_unlock();
                LRESULT(0)
            }
            WM_PRIVACY_REFRESH => {
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let rc = ps.rcPaint;
                if let Ok(guard) = state().content.lock() {
                    if let Some(content) = guard.as_ref() {
                        let [r, g, b] = content.bg_rgb;
                        let bg_color =
                            COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16));
                        let brush = CreateSolidBrush(bg_color);
                        FillRect(hdc, &rc, brush);
                        let _ = DeleteObject(brush.into());

                        // Enumerate all physical monitors so multi-monitor desktops render the
                        // wallpaper & screensaver text INDEPENDENTLY on each display instead of
                        // stretching one image across all monitors!
                        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                        let mut monitors = enumerate_monitor_client_rects(vx, vy);
                        if monitors.is_empty() {
                            monitors.push(rc);
                        }

                        for mon_rc in monitors {
                            let mw = (mon_rc.right - mon_rc.left).max(1);
                            let mh = (mon_rc.bottom - mon_rc.top).max(1);
                            let saved_dc = SaveDC(hdc);
                            IntersectClipRect(
                                hdc,
                                mon_rc.left,
                                mon_rc.top,
                                mon_rc.right,
                                mon_rc.bottom,
                            );

                            if let Some((iw, ih, ref bgra, fit)) = content.image_bgra {
                                let (dx, dy, dw, dh) =
                                    compute_fit_rect(mw, mh, iw as i32, ih as i32, fit);
                                let bmi = BITMAPINFO {
                                    bmiHeader: BITMAPINFOHEADER {
                                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                                        biWidth: iw as i32,
                                        biHeight: -(ih as i32), // top-down DIB
                                        biPlanes: 1,
                                        biBitCount: 32,
                                        biCompression: BI_RGB.0,
                                        ..Default::default()
                                    },
                                    ..Default::default()
                                };
                                let _ = SetStretchBltMode(hdc, HALFTONE);
                                let _ = StretchDIBits(
                                    hdc,
                                    mon_rc.left + dx,
                                    mon_rc.top + dy,
                                    dw,
                                    dh,
                                    0,
                                    0,
                                    iw as i32,
                                    ih as i32,
                                    Some(bgra.as_ptr().cast()),
                                    &bmi,
                                    DIB_RGB_COLORS,
                                    SRCCOPY,
                                );
                            }

                            if content.title.is_some() || content.subtitle.is_some() {
                                let [fr, fg, fb] = content.fg_rgb;
                                let fg_color = COLORREF(
                                    (fr as u32) | ((fg as u32) << 8) | ((fb as u32) << 16),
                                );
                                SetBkMode(hdc, TRANSPARENT);
                                SetTextColor(hdc, fg_color);

                                if let Some(title) = &content.title {
                                    let font = CreateFontW(
                                        -54,
                                        0,
                                        0,
                                        0,
                                        FW_BOLD.0 as i32,
                                        0,
                                        0,
                                        0,
                                        DEFAULT_CHARSET,
                                        OUT_DEFAULT_PRECIS,
                                        CLIP_DEFAULT_PRECIS,
                                        PROOF_QUALITY,
                                        (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                                        w!("Microsoft YaHei UI"),
                                    );
                                    let old = SelectObject(hdc, font.into());
                                    let mut wide: Vec<u16> = title.encode_utf16().collect();
                                    let mut title_rc = RECT {
                                        left: mon_rc.left + 64,
                                        top: mon_rc.top + mh / 2 - 76,
                                        right: mon_rc.right - 64,
                                        bottom: mon_rc.top + mh / 2 + 12,
                                    };
                                    DrawTextW(
                                        hdc,
                                        &mut wide,
                                        &mut title_rc,
                                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
                                    );
                                    SelectObject(hdc, old);
                                    let _ = DeleteObject(font.into());
                                }

                                if let Some(sub) = &content.subtitle {
                                    let font = CreateFontW(
                                        -24,
                                        0,
                                        0,
                                        0,
                                        FW_NORMAL.0 as i32,
                                        0,
                                        0,
                                        0,
                                        DEFAULT_CHARSET,
                                        OUT_DEFAULT_PRECIS,
                                        CLIP_DEFAULT_PRECIS,
                                        PROOF_QUALITY,
                                        (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                                        w!("Microsoft YaHei UI"),
                                    );
                                    let old = SelectObject(hdc, font.into());
                                    let mut wide: Vec<u16> = sub.encode_utf16().collect();
                                    let mut sub_rc = RECT {
                                        left: mon_rc.left + 64,
                                        top: mon_rc.top + mh / 2 + 18,
                                        right: mon_rc.right - 64,
                                        bottom: mon_rc.top + mh / 2 + 120,
                                    };
                                    DrawTextW(
                                        hdc,
                                        &mut wide,
                                        &mut sub_rc,
                                        DT_CENTER | DT_WORDBREAK,
                                    );
                                    SelectObject(hdc, old);
                                    let _ = DeleteObject(font.into());
                                }
                            }

                            if saved_dc > 0 {
                                let _ = RestoreDC(hdc, saved_dc);
                            }
                        }
                    }
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn compute_fit_rect(
        vw: i32,
        vh: i32,
        iw: i32,
        ih: i32,
        fit: PrivacyScreenFit,
    ) -> (i32, i32, i32, i32) {
        if iw <= 0 || ih <= 0 {
            return (0, 0, vw, vh);
        }
        match fit {
            PrivacyScreenFit::Stretch => (0, 0, vw, vh),
            PrivacyScreenFit::Center => ((vw - iw) / 2, (vh - ih) / 2, iw, ih),
            PrivacyScreenFit::Contain => {
                let sx = vw as f64 / iw as f64;
                let sy = vh as f64 / ih as f64;
                let s = sx.min(sy);
                let dw = (iw as f64 * s).round() as i32;
                let dh = (ih as f64 * s).round() as i32;
                ((vw - dw) / 2, (vh - dh) / 2, dw, dh)
            }
            PrivacyScreenFit::Cover => {
                let sx = vw as f64 / iw as f64;
                let sy = vh as f64 / ih as f64;
                let s = sx.max(sy);
                let dw = (iw as f64 * s).round() as i32;
                let dh = (ih as f64 * s).round() as i32;
                ((vw - dw) / 2, (vh - dh) / 2, dw, dh)
            }
        }
    }

    unsafe fn enumerate_monitor_client_rects(vx: i32, vy: i32) -> Vec<RECT> {
        struct CollectCtx {
            vx: i32,
            vy: i32,
            rects: Vec<RECT>,
        }
        unsafe extern "system" fn enum_proc(
            _hmon: HMONITOR,
            _hdc: HDC,
            lprect: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            if !lprect.is_null() && lparam.0 != 0 {
                let ctx = &mut *(lparam.0 as *mut CollectCtx);
                let r = *lprect;
                ctx.rects.push(RECT {
                    left: r.left - ctx.vx,
                    top: r.top - ctx.vy,
                    right: r.right - ctx.vx,
                    bottom: r.bottom - ctx.vy,
                });
            }
            BOOL(1)
        }
        let mut ctx = CollectCtx {
            vx,
            vy,
            rects: Vec::new(),
        };
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM(&mut ctx as *mut CollectCtx as isize),
        );
        ctx.rects
    }
}

#[cfg(all(test, feature = "host-os"))]
mod tests {
    use aether_media::qoi::decode_to_rgba8;

    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn headless_disconnect_without_curtain_never_waits_for_appkit() {
        let controller = PrivacyCurtainController::new();
        assert!(!controller.is_active());
        let start = std::time::Instant::now();
        controller.disable();
        drop(controller);
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn encodes_custom_png_wallpaper_into_privacy_qoi_and_summarizes_modes() {
        let tmp =
            std::env::temp_dir().join(format!("aether-privacy-wall-{}.png", std::process::id()));
        let img = image::RgbaImage::from_fn(64, 36, |x, y| {
            image::Rgba([(x * 4) as u8, (y * 6) as u8, 128, 255])
        });
        img.save(&tmp).expect("save test wallpaper");

        let (w, h, qoi) = encode_image_file_to_privacy_qoi(&tmp).expect("encode qoi");
        assert_eq!((w, h), (64, 36));
        let (dw, dh, rgba) = decode_to_rgba8(&qoi).expect("decode qoi");
        assert_eq!((dw, dh), (64, 36));
        assert_eq!(rgba.len(), 64 * 36 * 4);
        let _ = std::fs::remove_file(&tmp);

        assert!(summarize_privacy_mode(&PrivacyScreenMode::SolidBlack).contains("纯黑"));
        assert!(summarize_privacy_mode(&PrivacyScreenMode::CustomText {
            title: "维护中".into(),
            subtitle: "".into(),
            bg_rgb: [0, 0, 0],
            fg_rgb: [255, 255, 255],
        })
        .contains("维护中"));
    }
}
