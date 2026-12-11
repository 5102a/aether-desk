//! Windows Interactive Desktop Synchronization, Kernel SAS (`Ctrl+Alt+Del`), and Native
//! `NT AUTHORITY\SYSTEM` Session-0 -> Active-Console-Session Service Broker (`AetherDeskService`).
//!
//! Why this module exists (first principles):
//! 1. **Hidden / Sandboxed / Switched Desktops (`exebox-*`, `Winlogon`, `Screen-saver`)**:
//!    Windows ties both `IDXGIOutput1::DuplicateOutput` and `SendInput` to the calling thread's
//!    assigned desktop (`GetThreadDesktop`). If a process is launched from a non-`Default` desktop
//!    (e.g. a sandbox/terminal/updater desktop) OR if the user locks Windows / triggers a UAC prompt
//!    (switching input to `Winlogon`), `DuplicateOutput` returns `E_ACCESSDENIED (0x80070005)` and
//!    `SendInput` silently drops input unless the thread follows `OpenInputDesktop` via
//!    `SetThreadDesktop`.
//! 2. **Full Lock Screen & UAC Secure Desktop Operation**:
//!    Windows Session 0 Isolation forbids `DXGI` / `SendInput` from Session 0, while Windows UIPI
//!    and desktop ACLs forbid Medium-integrity user processes from accessing `Winlogon` or elevated
//!    admin windows. The documented Microsoft architecture used by Parsec/RustDesk/UU Remote is a
//!    `LocalSystem` Session-0 Service Broker (`AetherDeskService`) that duplicates its `SYSTEM`
//!    primary token into `WTSGetActiveConsoleSessionId()` (Session 1+) and spawns `aether-host
//!    daemon --system-service --config-dir <user_cfg>` directly inside `winsta0\default`.

use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use tracing::{debug, info, warn};
use windows::core::{s, w, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_SERVICE_ALREADY_RUNNING,
    ERROR_SERVICE_DOES_NOT_EXIST, HANDLE, HLOCAL, NO_ERROR, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, IsWellKnownSid, SecurityIdentification,
    SetTokenInformation, TokenElevation, TokenPrimary, TokenSessionId, TokenUser,
    WinLocalSystemSid, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_ALL_ACCESS,
    TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_SET_VALUE,
    REG_DWORD, REG_OPTION_NON_VOLATILE,
};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
    QueryServiceObjectSecurity, QueryServiceStatusEx, RegisterServiceCtrlHandlerExW,
    SetServiceObjectSecurity, SetServiceStatus, StartServiceCtrlDispatcherW, StartServiceW,
    QUERY_SERVICE_CONFIGW, SC_ACTION, SC_ACTION_RESTART, SC_HANDLE, SC_MANAGER_ALL_ACCESS,
    SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_ACCEPT_SESSIONCHANGE,
    SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS, SERVICE_AUTO_START,
    SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SESSIONCHANGE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW,
    SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE,
    SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOPPED, SERVICE_STOP_PENDING,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop, SetThreadDesktop,
    DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_ENUMERATE, DESKTOP_READOBJECTS,
    DESKTOP_SWITCHDESKTOP, DESKTOP_WRITEOBJECTS, HDESK, UOI_NAME,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateProcessAsUserW, GetCurrentProcess, GetCurrentThreadId, OpenProcessToken,
    SetEvent, TerminateProcess, WaitForMultipleObjects, WaitForSingleObject, CREATE_NO_WINDOW,
    NORMAL_PRIORITY_CLASS, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::windows_sddl::append_user_service_control_ace_to_sddl;

pub const WINDOWS_SERVICE_NAME: &str = "AetherDeskService";
pub const WINDOWS_SERVICE_DISPLAY_NAME: &str = "AetherDesk System Remote Service";
const CREATE_NO_WINDOW_U32: u32 = 0x0800_0000;

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn pwstr_to_string(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.0.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len))
}

/// Resolve the current process user SID as an SDDL string (e.g. `"S-1-5-21-..."`).
fn current_user_sid_string() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return None;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        let mut sid_out = None;
        if needed > 0 && needed <= 4096 {
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
            .is_ok()
            {
                let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
                let mut sid_pwstr = PWSTR::null();
                if ConvertSidToStringSidW(user.User.Sid, &mut sid_pwstr).is_ok()
                    && !sid_pwstr.is_null()
                {
                    let s = pwstr_to_string(sid_pwstr);
                    let _ = LocalFree(Some(HLOCAL(sid_pwstr.0.cast())));
                    if !s.is_empty() {
                        sid_out = Some(s);
                    }
                }
            }
        }
        let _ = CloseHandle(token);
        sid_out
    }
}

/// Grant minimal `Query / Start / Stop / Interrogate` SCM rights on `AetherDeskService` to the
/// specific installing user SID so all future app updates can stop, replace, and restart the
/// service with ZERO UAC prompts (never grants `ChangeConfig`, `Delete`, `WriteDac`, or `Everyone`).
fn grant_user_service_control_rights(svc: SC_HANDLE, user_sid: &str) -> Result<(), String> {
    unsafe {
        let mut needed = 0u32;
        let _ = QueryServiceObjectSecurity(svc, DACL_SECURITY_INFORMATION.0, None, 0, &mut needed);
        if needed == 0 {
            return Err("QueryServiceObjectSecurity returned 0 bytes".to_string());
        }
        let mut sd_buf = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let sd = PSECURITY_DESCRIPTOR(sd_buf.as_mut_ptr().cast());
        QueryServiceObjectSecurity(
            svc,
            DACL_SECURITY_INFORMATION.0,
            Some(sd),
            (sd_buf.len() * size_of::<u64>()) as u32,
            &mut needed,
        )
        .map_err(|e| format!("QueryServiceObjectSecurity failed: {e}"))?;

        let mut sddl_pwstr = PWSTR::null();
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut sddl_pwstr,
            None,
        )
        .map_err(|e| format!("ConvertSecurityDescriptorToStringSecurityDescriptorW failed: {e}"))?;
        let current_sddl = pwstr_to_string(sddl_pwstr);
        let _ = LocalFree(Some(HLOCAL(sddl_pwstr.0.cast())));

        let updated_sddl = append_user_service_control_ace_to_sddl(&current_sddl, user_sid);
        if updated_sddl == current_sddl {
            return Ok(());
        }

        let updated_w = wide_null(&updated_sddl);
        let mut new_sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(updated_w.as_ptr()),
            SDDL_REVISION_1,
            &mut new_sd,
            None,
        )
        .map_err(|e| format!("ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {e}"))?;

        let set_res = SetServiceObjectSecurity(svc, DACL_SECURITY_INFORMATION, new_sd);
        let _ = LocalFree(Some(HLOCAL(new_sd.0)));
        set_res.map_err(|e| format!("SetServiceObjectSecurity failed: {e}"))?;
        info!(
            user_sid,
            "granted zero-UAC Start/Stop rights on AetherDeskService to installing user"
        );
        Ok(())
    }
}

/// Add Windows Defender Firewall inbound UDP/TCP allow rules once during elevated service install
/// so subsequent zero-UAC updates never need administrator privileges for firewall setup.
fn ensure_windows_firewall_rules_elevated(host_exe: &Path) {
    let mut bins = vec![("aether-host.exe", host_exe.to_path_buf())];
    if let Some(dir) = host_exe.parent() {
        let gui = dir.join("AetherDesk.exe");
        if gui.exists() {
            bins.push(("AetherDesk.exe", gui));
        }
    }
    for (label, path) in bins {
        let prog = path.to_string_lossy().to_string();
        for (proto, suffix) in [("UDP", ""), ("TCP", " TCP")] {
            let rule_name = format!("AetherDesk ({label}){suffix}");
            let _ = std::process::Command::new("netsh.exe")
                .args([
                    "advfirewall",
                    "firewall",
                    "delete",
                    "rule",
                    &format!("name={rule_name}"),
                ])
                .creation_flags(CREATE_NO_WINDOW_U32)
                .output();
            let _ = std::process::Command::new("netsh.exe")
                .args([
                    "advfirewall",
                    "firewall",
                    "add",
                    "rule",
                    &format!("name={rule_name}"),
                    "dir=in",
                    "action=allow",
                    &format!("program={prog}"),
                    &format!("protocol={proto}"),
                    "profile=any",
                    "enable=yes",
                ])
                .creation_flags(CREATE_NO_WINDOW_U32)
                .output();
        }
    }
}

fn wait_service_state(
    svc: SC_HANDLE,
    target: SERVICE_STATUS_CURRENT_STATE,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        unsafe {
            let mut ssp = SERVICE_STATUS_PROCESS::default();
            let mut needed = 0u32;
            let slice = std::slice::from_raw_parts_mut(
                (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
                size_of::<SERVICE_STATUS_PROCESS>(),
            );
            if QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, Some(slice), &mut needed).is_ok()
                && ssp.dwCurrentState == target
            {
                return true;
            }
        }
        thread::sleep(Duration::from_millis(120));
    }
    false
}

/// Check whether `AetherDeskService` is already installed with the exact same `bin_path` AND
/// already allows the current non-elevated user to Start/Stop it. If so, start it directly
/// without triggering any UAC prompt.
fn try_zero_uac_ensure_running(expected_bin_path: &str) -> Option<Result<String, String>> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).ok()?;
        let svc_name_w = wide_null(WINDOWS_SERVICE_NAME);
        let access = SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS | SERVICE_START | SERVICE_STOP;
        let svc = match OpenServiceW(scm, PCWSTR(svc_name_w.as_ptr()), access) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseServiceHandle(scm);
                return None;
            }
        };

        let mut needed = 0u32;
        let _ = QueryServiceConfigW(svc, None, 0, &mut needed);
        let mut matches_bin = false;
        if needed > 0 && needed <= 65_536 {
            let mut buf = vec![0u64; (needed as usize).div_ceil(8).max(1)];
            if QueryServiceConfigW(
                svc,
                Some(buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>()),
                (buf.len() * size_of::<u64>()) as u32,
                &mut needed,
            )
            .is_ok()
            {
                let cfg = &*(buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>());
                let existing_bin = pwstr_to_string(cfg.lpBinaryPathName);
                matches_bin = existing_bin
                    .trim()
                    .eq_ignore_ascii_case(expected_bin_path.trim());
            }
        }

        if !matches_bin {
            let _ = CloseServiceHandle(svc);
            let _ = CloseServiceHandle(scm);
            return None;
        }

        let mut ssp = SERVICE_STATUS_PROCESS::default();
        let mut st_needed = 0u32;
        let slice = std::slice::from_raw_parts_mut(
            (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
            size_of::<SERVICE_STATUS_PROCESS>(),
        );
        let already_running =
            QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, Some(slice), &mut st_needed).is_ok()
                && ssp.dwCurrentState == SERVICE_RUNNING;

        let res = if already_running {
            Ok("AetherDeskService 已安装并运行中（配置一致，无需 UAC）".to_string())
        } else {
            match StartServiceW(svc, None) {
                Ok(()) => {
                    let _ = wait_service_state(svc, SERVICE_RUNNING, Duration::from_secs(5));
                    Ok("AetherDeskService 已免 UAC 直接启动".to_string())
                }
                Err(_) if GetLastError() == ERROR_SERVICE_ALREADY_RUNNING => {
                    Ok("AetherDeskService 已在运行中（无需 UAC）".to_string())
                }
                Err(e) => Err(format!("免 UAC 启动 AetherDeskService 失败: {e}")),
            }
        };

        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        Some(res)
    }
}

/// Restart `AetherDeskService` cleanly without UAC (succeeds once the installing user SID was
/// granted Start/Stop rights during the one-time installation).
pub fn restart_system_service() -> Result<String, String> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
            .map_err(|e| format!("OpenSCManagerW failed: {e}"))?;
        let svc_name_w = wide_null(WINDOWS_SERVICE_NAME);
        let svc = OpenServiceW(
            scm,
            PCWSTR(svc_name_w.as_ptr()),
            SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS,
        )
        .map_err(|e| {
            let _ = CloseServiceHandle(scm);
            format!(
                "无法无 UAC 控制 AetherDeskService ({e})，请先执行一次 install-service 授予当前用户启停权限"
            )
        })?;

        let mut st = SERVICE_STATUS::default();
        let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut st);
        let _ = wait_service_state(svc, SERVICE_STOPPED, Duration::from_secs(8));

        let start_res = StartServiceW(svc, None);
        let ok = match start_res {
            Ok(()) => {
                let _ = wait_service_state(svc, SERVICE_RUNNING, Duration::from_secs(5));
                Ok("AetherDeskService 已免 UAC 重启并运行".to_string())
            }
            Err(_) if GetLastError() == ERROR_SERVICE_ALREADY_RUNNING => {
                Ok("AetherDeskService 已在运行中".to_string())
            }
            Err(e) => Err(format!("StartServiceW failed: {e}")),
        };
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        ok
    }
}

/// Outcome of synchronizing the calling thread to Windows' live interactive input desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopSyncOutcome {
    /// Calling thread is already attached to the active input desktop (e.g. `"Default"` or `"Winlogon"`).
    Unchanged(String),
    /// Calling thread was switched from `from` (e.g. `"exebox-..."` or `"Default"`) to `to`.
    Switched { from: String, to: String },
    /// Input desktop is a secure desktop (`Winlogon` / Lock Screen / UAC) and current non-SYSTEM
    /// process lacks privilege to open it.
    AccessDeniedSecureDesktop(String),
    /// Other transient Win32 error while querying or switching desktop.
    Error(String),
}

fn query_desktop_name(hdesk: HDESK) -> Option<String> {
    if hdesk.is_invalid() {
        return None;
    }
    unsafe {
        let mut buf = [0u16; 256];
        let mut needed = 0u32;
        if GetUserObjectInformationW(
            HANDLE(hdesk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * size_of::<u16>()) as u32,
            Some(&mut needed),
        )
        .is_ok()
        {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            return Some(String::from_utf16_lossy(&buf[..len]));
        }
    }
    None
}

/// Attach the calling thread (which must own zero USER windows/hooks) to Windows' current live
/// interactive input desktop (`Default`, `Winlogon` lock screen, UAC secure desktop, or screensaver).
///
/// Always safe to call repeatedly on `aether-win-host-capture`, `aether-host-input`, and cursor
/// helper threads; closes the opened desktop handle after `SetThreadDesktop` (the kernel holds an
/// internal thread reference) so handles never leak.
pub fn sync_thread_to_input_desktop(last_name: &mut String) -> DesktopSyncOutcome {
    unsafe {
        let cur_name = GetThreadDesktop(GetCurrentThreadId())
            .ok()
            .and_then(query_desktop_name)
            .unwrap_or_default();

        // Try full desktop access first (succeeds for SYSTEM on Winlogon and for users on Default),
        // then fall back to minimal capture+input rights for restricted tokens.
        let full_rights = DESKTOP_ACCESS_FLAGS(0x01FF);
        let min_rights = DESKTOP_ACCESS_FLAGS(
            DESKTOP_READOBJECTS.0
                | DESKTOP_WRITEOBJECTS.0
                | DESKTOP_SWITCHDESKTOP.0
                | DESKTOP_ENUMERATE.0,
        );
        let h_in = match OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, full_rights)
            .or_else(|_| OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, min_rights))
        {
            Ok(h) => h,
            Err(e) => {
                if GetLastError() == ERROR_ACCESS_DENIED {
                    return DesktopSyncOutcome::AccessDeniedSecureDesktop(cur_name);
                }
                return DesktopSyncOutcome::Error(format!("OpenInputDesktop failed: {e}"));
            }
        };

        let in_name = query_desktop_name(h_in).unwrap_or_else(|| "Unknown".to_string());
        if !cur_name.is_empty() && cur_name.eq_ignore_ascii_case(&in_name) {
            let _ = CloseDesktop(h_in);
            *last_name = in_name.clone();
            return DesktopSyncOutcome::Unchanged(in_name);
        }

        let set_res = SetThreadDesktop(h_in);
        let _ = CloseDesktop(h_in);
        match set_res {
            Ok(()) => {
                *last_name = in_name.clone();
                DesktopSyncOutcome::Switched {
                    from: cur_name,
                    to: in_name,
                }
            }
            Err(e) => DesktopSyncOutcome::Error(format!(
                "SetThreadDesktop({cur_name} -> {in_name}) failed: {e}"
            )),
        }
    }
}

/// Returns `true` if the current process token is `NT AUTHORITY\SYSTEM`.
pub fn is_running_as_system() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        let mut result = false;
        if needed > 0 && needed <= 4096 {
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
            .is_ok()
            {
                let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
                result = IsWellKnownSid(user.User.Sid, WinLocalSystemSid).as_bool();
            }
        }
        let _ = CloseHandle(token);
        result
    }
}

/// Returns `true` if the current process has an elevated administrator or `SYSTEM` token.
pub fn is_running_elevated() -> bool {
    if is_running_as_system() {
        return true;
    }
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elev as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

/// Enable Windows `SoftwareSASGeneration = 3` (Services + Ease of Access) so `sas.dll!SendSAS`
/// can synthesize a genuine kernel `Ctrl+Alt+Del` Secure Attention Sequence on the Lock Screen.
pub fn enable_software_sas_policy() -> Result<(), String> {
    unsafe {
        let mut hkey = HKEY::default();
        let rc = RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System"),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        );
        if rc != NO_ERROR {
            return Err(format!("RegCreateKeyExW(Policies\\System) failed: {rc:?}"));
        }
        let val = 3u32.to_le_bytes();
        let set_rc = RegSetValueExW(
            hkey,
            w!("SoftwareSASGeneration"),
            None,
            REG_DWORD,
            Some(&val),
        );
        let _ = RegCloseKey(hkey);
        if set_rc != NO_ERROR {
            return Err(format!(
                "RegSetValueExW(SoftwareSASGeneration) failed: {set_rc:?}"
            ));
        }
        Ok(())
    }
}

/// Synthesize a genuine Windows kernel Secure Attention Sequence (`Ctrl+Alt+Del`) via `sas.dll`.
/// Succeeds when running under `NT AUTHORITY\SYSTEM` (with `SoftwareSASGeneration` enabled).
pub fn send_sas_ctrl_alt_del() -> Result<(), String> {
    if !is_running_as_system() {
        return Err("SendSAS requires AetherDesk SYSTEM service".to_string());
    }
    let _ = enable_software_sas_policy();
    unsafe {
        let module = LoadLibraryW(w!("sas.dll"))
            .map_err(|e| format!("LoadLibraryW(sas.dll) failed: {e}"))?;
        let proc = GetProcAddress(module, s!("SendSAS"))
            .ok_or_else(|| "GetProcAddress(SendSAS) returned null".to_string())?;
        let send_sas: unsafe extern "system" fn(BOOL) = std::mem::transmute(proc);
        // AsUser = FALSE (0) when called from LocalSystem service/worker.
        send_sas(BOOL(0));
        Ok(())
    }
}

/// Live query result for the Windows `AetherDeskService` SCM entry (zero subprocesses).
#[derive(Debug, Clone)]
pub struct WinSystemServiceStatus {
    pub installed: bool,
    pub running: bool,
    pub pid: u32,
    pub running_as_system: bool,
    pub detail: String,
}

/// Query `AetherDeskService` directly via Win32 SCM APIs without spawning `sc.exe` or `schtasks`.
pub fn query_system_service_status() -> WinSystemServiceStatus {
    let running_as_system = is_running_as_system();
    unsafe {
        let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else {
            return WinSystemServiceStatus {
                installed: false,
                running: false,
                pid: 0,
                running_as_system,
                detail: "无法连接 Windows 服务管理器".to_string(),
            };
        };
        let svc_name = wide_null(WINDOWS_SERVICE_NAME);
        let svc_res = OpenServiceW(scm, PCWSTR(svc_name.as_ptr()), SERVICE_QUERY_STATUS);
        let svc = match svc_res {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseServiceHandle(scm);
                return WinSystemServiceStatus {
                    installed: false,
                    running: false,
                    pid: 0,
                    running_as_system,
                    detail: "未安装 SYSTEM 系统服务（普通用户模式无法采集锁屏与 UAC 弹窗）"
                        .to_string(),
                };
            }
        };

        let mut ssp = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0u32;
        let slice = std::slice::from_raw_parts_mut(
            (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
            size_of::<SERVICE_STATUS_PROCESS>(),
        );
        let ok =
            QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, Some(slice), &mut needed).is_ok();
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);

        if !ok {
            return WinSystemServiceStatus {
                installed: true,
                running: false,
                pid: 0,
                running_as_system,
                detail: "SYSTEM 服务已安装（状态查询失败）".to_string(),
            };
        }
        let running = ssp.dwCurrentState == SERVICE_RUNNING;
        WinSystemServiceStatus {
            installed: true,
            running,
            pid: ssp.dwProcessId,
            running_as_system,
            detail: if running {
                format!(
                    "SYSTEM 系统服务运行中 (PID {}) · 全程支持锁屏、UAC 弹窗与管理员窗口",
                    ssp.dwProcessId
                )
            } else {
                "SYSTEM 系统服务已安装但未运行".to_string()
            },
        }
    }
}

/// Install (or update) and immediately start `AetherDeskService` as `NT AUTHORITY\SYSTEM`.
///
/// If called from a standard Medium-integrity GUI process, automatically triggers a single clean
/// UAC elevation prompt (`ShellExecuteW("runas")`) running `aether-host.exe install-service
/// --config-dir <config_dir>` so the service inherits the exact user `device.key` and `app-config.json`.
pub fn install_system_service(host_exe: &Path, config_dir: &Path) -> Result<String, String> {
    if !host_exe.exists() {
        return Err(format!("aether-host.exe 不存在：{}", host_exe.display()));
    }

    let bin_path = format!(
        "\"{}\" --win-service --config-dir \"{}\"",
        host_exe.display(),
        config_dir.display()
    );

    if !is_running_elevated() {
        // Zero-UAC fast path: if the service is already installed with identical binary/config
        // paths and this user already has Start/Stop permissions, never prompt UAC again.
        if let Some(res) = try_zero_uac_ensure_running(&bin_path) {
            return res;
        }

        let exe_w = wide_null(&host_exe.to_string_lossy());
        let mut params = format!("install-service --config-dir \"{}\"", config_dir.display());
        if let Some(sid) = current_user_sid_string() {
            params.push_str(&format!(" --allow-user-sid \"{sid}\""));
        }
        let params_w = wide_null(&params);
        let inst = unsafe {
            ShellExecuteW(
                None,
                w!("runas"),
                PCWSTR(exe_w.as_ptr()),
                PCWSTR(params_w.as_ptr()),
                PCWSTR::null(),
                SW_HIDE,
            )
        };
        if (inst.0 as isize) <= 32 {
            return Err(format!(
                "管理员授权被取消或启动失败 (code={})",
                inst.0 as isize
            ));
        }
        return Ok(
            "已发起一次性管理员 UAC 授权安装 AetherDeskService（授权后支持锁屏与 UAC 弹窗操作，后续更新免 UAC）"
                .to_string(),
        );
    }

    let _ = enable_software_sas_policy();
    ensure_windows_firewall_rules_elevated(host_exe);
    let svc_name_w = wide_null(WINDOWS_SERVICE_NAME);
    let disp_name_w = wide_null(WINDOWS_SERVICE_DISPLAY_NAME);
    let bin_path_w = wide_null(&bin_path);

    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ALL_ACCESS)
            .map_err(|e| format!("OpenSCManagerW failed: {e}"))?;

        let svc = match OpenServiceW(scm, PCWSTR(svc_name_w.as_ptr()), SERVICE_ALL_ACCESS) {
            Ok(existing) => {
                // Stop existing service cleanly if running so the updated binary/config takes effect.
                let mut st = SERVICE_STATUS::default();
                let _ = ControlService(existing, SERVICE_CONTROL_STOP, &mut st);
                let _ = wait_service_state(existing, SERVICE_STOPPED, Duration::from_secs(6));
                ChangeServiceConfigW(
                    existing,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    PCWSTR(bin_path_w.as_ptr()),
                    PCWSTR::null(),
                    None,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR(disp_name_w.as_ptr()),
                )
                .map_err(|e| {
                    let _ = CloseServiceHandle(existing);
                    let _ = CloseServiceHandle(scm);
                    format!("ChangeServiceConfigW failed: {e}")
                })?;
                existing
            }
            Err(_) => CreateServiceW(
                scm,
                PCWSTR(svc_name_w.as_ptr()),
                PCWSTR(disp_name_w.as_ptr()),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                PCWSTR(bin_path_w.as_ptr()),
                PCWSTR::null(),
                None,
                PCWSTR::null(),
                PCWSTR::null(), // LocalSystem (NT AUTHORITY\SYSTEM)
                PCWSTR::null(),
            )
            .map_err(|e| {
                let _ = CloseServiceHandle(scm);
                format!("CreateServiceW failed: {e}")
            })?,
        };

        // Grant minimal Start/Stop/Query rights to the installing user SID so future binary
        // updates can stop & restart AetherDeskService with zero UAC prompts.
        let mut sids_to_grant = Vec::new();
        if let Ok(explicit_sid) = std::env::var("AETHER_ALLOW_USER_SID") {
            let trimmed = explicit_sid.trim().to_string();
            if !trimmed.is_empty() {
                sids_to_grant.push(trimmed);
            }
        }
        if !is_running_as_system() {
            if let Some(cur_sid) = current_user_sid_string() {
                if !sids_to_grant
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&cur_sid))
                {
                    sids_to_grant.push(cur_sid);
                }
            }
        }
        for sid in &sids_to_grant {
            if let Err(e) = grant_user_service_control_rights(svc, sid) {
                warn!(user_sid = %sid, error = %e, "failed granting zero-UAC service control rights");
            }
        }

        // Configure SCM automatic restart on unexpected crash (2s delay).
        let mut actions = [
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 2_000,
            },
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 5_000,
            },
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 10_000,
            },
        ];
        let fail_cfg = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 60,
            lpRebootMsg: PWSTR::null(),
            lpCommand: PWSTR::null(),
            cActions: actions.len() as u32,
            lpsaActions: actions.as_mut_ptr(),
        };
        let _ = ChangeServiceConfig2W(
            svc,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            Some((&fail_cfg as *const SERVICE_FAILURE_ACTIONSW).cast()),
        );

        if let Err(e) = StartServiceW(svc, None) {
            if GetLastError() != ERROR_SERVICE_ALREADY_RUNNING {
                let _ = CloseServiceHandle(svc);
                let _ = CloseServiceHandle(scm);
                return Err(format!("StartServiceW failed: {e}"));
            }
        }
        let _ = wait_service_state(svc, SERVICE_RUNNING, Duration::from_secs(5));

        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
    }

    Ok(format!(
        "AetherDeskService (NT AUTHORITY\\SYSTEM) 已安装并启动（已授予当前用户免 UAC 启停权限），配置目录：{}",
        config_dir.display()
    ))
}

/// Stop and remove `AetherDeskService` (automatically prompts for UAC elevation when non-elevated).
pub fn uninstall_system_service(host_exe: &Path) -> Result<String, String> {
    if !is_running_elevated() {
        let exe_w = wide_null(&host_exe.to_string_lossy());
        let params_w = wide_null("uninstall-service");
        let inst = unsafe {
            ShellExecuteW(
                None,
                w!("runas"),
                PCWSTR(exe_w.as_ptr()),
                PCWSTR(params_w.as_ptr()),
                PCWSTR::null(),
                SW_HIDE,
            )
        };
        if (inst.0 as isize) <= 32 {
            return Err(format!(
                "管理员授权被取消或卸载启动失败 (code={})",
                inst.0 as isize
            ));
        }
        return Ok("已发起管理员授权卸载 AetherDeskService".to_string());
    }

    let svc_name_w = wide_null(WINDOWS_SERVICE_NAME);
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ALL_ACCESS)
            .map_err(|e| format!("OpenSCManagerW failed: {e}"))?;
        let svc = match OpenServiceW(scm, PCWSTR(svc_name_w.as_ptr()), SERVICE_ALL_ACCESS) {
            Ok(h) => h,
            Err(e) => {
                let err = GetLastError();
                let _ = CloseServiceHandle(scm);
                if err == ERROR_SERVICE_DOES_NOT_EXIST {
                    return Ok("AetherDeskService 未安装".to_string());
                }
                return Err(format!("OpenServiceW failed: {e}"));
            }
        };
        let mut st = SERVICE_STATUS::default();
        let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut st);
        thread::sleep(Duration::from_millis(800));
        let del_res = DeleteService(svc);
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        del_res.map_err(|e| format!("DeleteService failed: {e}"))?;
    }
    Ok("AetherDeskService 已停止并卸载".to_string())
}

// ============================================================================
// Session-0 Windows Service Control Manager (SCM) Interactive Session Broker
// ============================================================================

struct BrokerConfig {
    host_exe: PathBuf,
    config_dir: PathBuf,
}

static BROKER_CONFIG: OnceLock<BrokerConfig> = OnceLock::new();
static BROKER_STOP: AtomicBool = AtomicBool::new(false);
static BROKER_SESSION_CHANGED: AtomicBool = AtomicBool::new(false);
static BROKER_STATUS_HANDLE: AtomicUsize = AtomicUsize::new(0);
static BROKER_STOP_EVENT: AtomicUsize = AtomicUsize::new(0);

fn report_service_state(state: SERVICE_STATUS_CURRENT_STATE, wait_hint_ms: u32, exit_code: u32) {
    let raw = BROKER_STATUS_HANDLE.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    let handle = SERVICE_STATUS_HANDLE(raw as *mut core::ffi::c_void);
    let accepted = if state == SERVICE_RUNNING {
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE
    } else {
        0
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: if matches!(state, SERVICE_START_PENDING | SERVICE_STOP_PENDING) {
            1
        } else {
            0
        },
        dwWaitHint: wait_hint_ms,
    };
    unsafe {
        let _ = SetServiceStatus(handle, &status);
    }
}

unsafe extern "system" fn service_ctrl_handler(
    dwcontrol: u32,
    _dweventtype: u32,
    _lpeventdata: *mut core::ffi::c_void,
    _lpcontext: *mut core::ffi::c_void,
) -> u32 {
    match dwcontrol {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            BROKER_STOP.store(true, Ordering::Release);
            let ev = BROKER_STOP_EVENT.load(Ordering::Acquire);
            if ev != 0 {
                let _ = SetEvent(HANDLE(ev as *mut core::ffi::c_void));
            }
            report_service_state(SERVICE_STOP_PENDING, 4_000, 0);
            NO_ERROR.0
        }
        SERVICE_CONTROL_SESSIONCHANGE => {
            BROKER_SESSION_CHANGED.store(true, Ordering::Release);
            NO_ERROR.0
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
        _ => NO_ERROR.0,
    }
}

fn spawn_system_worker_in_session(
    session_id: u32,
    host_exe: &Path,
    config_dir: &Path,
) -> Result<(HANDLE, u32), String> {
    unsafe {
        let mut self_tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut self_tok)
            .map_err(|e| format!("OpenProcessToken failed: {e}"))?;

        let mut dup_tok = HANDLE::default();
        let dup_res = DuplicateTokenEx(
            self_tok,
            TOKEN_ALL_ACCESS,
            None,
            SecurityIdentification,
            TokenPrimary,
            &mut dup_tok,
        );
        let _ = CloseHandle(self_tok);
        dup_res.map_err(|e| format!("DuplicateTokenEx failed: {e}"))?;

        if let Err(e) = SetTokenInformation(
            dup_tok,
            TokenSessionId,
            (&session_id as *const u32).cast(),
            size_of::<u32>() as u32,
        ) {
            let _ = CloseHandle(dup_tok);
            return Err(format!(
                "SetTokenInformation(TokenSessionId={session_id}) failed: {e}"
            ));
        }

        let cmdline = format!(
            "\"{}\" daemon --system-service --config-dir \"{}\"",
            host_exe.display(),
            config_dir.display()
        );
        let mut cmd_w = wide_null(&cmdline);
        let mut desk_w = wide_null("winsta0\\default");

        let si = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desk_w.as_mut_ptr()),
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        let create_res = CreateProcessAsUserW(
            Some(dup_tok),
            PCWSTR::null(),
            Some(PWSTR(cmd_w.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW | NORMAL_PRIORITY_CLASS,
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        );
        let _ = CloseHandle(dup_tok);
        create_res
            .map_err(|e| format!("CreateProcessAsUserW(session={session_id}) failed: {e}"))?;
        let _ = CloseHandle(pi.hThread);
        Ok((pi.hProcess, pi.dwProcessId))
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let svc_name_w = wide_null(WINDOWS_SERVICE_NAME);
    let Ok(status_handle) = RegisterServiceCtrlHandlerExW(
        PCWSTR(svc_name_w.as_ptr()),
        Some(service_ctrl_handler),
        None,
    ) else {
        return;
    };
    BROKER_STATUS_HANDLE.store(status_handle.0 as usize, Ordering::Release);
    report_service_state(SERVICE_START_PENDING, 5_000, 0);

    let Some(cfg) = BROKER_CONFIG.get() else {
        report_service_state(SERVICE_STOPPED, 0, 1);
        return;
    };

    let _ = enable_software_sas_policy();
    let stop_event = CreateEventW(None, true, false, PCWSTR::null()).ok();
    if let Some(ev) = stop_event {
        BROKER_STOP_EVENT.store(ev.0 as usize, Ordering::Release);
    }
    info!(
        host_exe = %cfg.host_exe.display(),
        config_dir = %cfg.config_dir.display(),
        "AetherDeskService Session-0 broker started"
    );
    report_service_state(SERVICE_RUNNING, 0, 0);

    let mut active_child: Option<(HANDLE, u32, u32)> = None; // (hProcess, pid, session_id)

    while !BROKER_STOP.load(Ordering::Acquire) {
        let console_sid = WTSGetActiveConsoleSessionId();
        let _ = BROKER_SESSION_CHANGED.swap(false, Ordering::AcqRel);

        // If console session changed (e.g. user logoff/switch), restart the worker in the new session.
        if let Some((hproc, pid, child_sid)) = active_child {
            let exited = WaitForSingleObject(hproc, 0) == WAIT_OBJECT_0;
            let wrong_session = console_sid != 0xFFFF_FFFF && console_sid != child_sid;
            if exited || wrong_session {
                if !exited {
                    info!(
                        pid,
                        old_session = child_sid,
                        new_session = console_sid,
                        "console session changed; restarting SYSTEM worker in active session"
                    );
                    let _ = TerminateProcess(hproc, 0);
                    let _ = WaitForSingleObject(hproc, 2_000);
                } else {
                    warn!(
                        pid,
                        session = child_sid,
                        "SYSTEM interactive worker exited; will respawn"
                    );
                }
                let _ = CloseHandle(hproc);
                active_child = None;
                if exited {
                    if let Some(ev) = stop_event {
                        let _ = WaitForSingleObject(ev, 1_000);
                    } else {
                        thread::sleep(Duration::from_secs(1));
                    }
                }
            }
        }

        if BROKER_STOP.load(Ordering::Acquire) {
            break;
        }

        if active_child.is_none() && console_sid != 0xFFFF_FFFF {
            match spawn_system_worker_in_session(console_sid, &cfg.host_exe, &cfg.config_dir) {
                Ok((hproc, pid)) => {
                    info!(
                        pid,
                        session_id = console_sid,
                        "spawned SYSTEM interactive AetherDesk host worker in active console session"
                    );
                    active_child = Some((hproc, pid, console_sid));
                }
                Err(e) => {
                    warn!(
                        session_id = console_sid,
                        error = %e,
                        "failed spawning SYSTEM worker in console session; retrying in 2s"
                    );
                    if let Some(ev) = stop_event {
                        let _ = WaitForSingleObject(ev, 2_000);
                    } else {
                        thread::sleep(Duration::from_secs(2));
                    }
                }
            }
        }

        match (stop_event, active_child) {
            (Some(ev), Some((hproc, _, _))) => {
                let handles = [ev, hproc];
                let _ = WaitForMultipleObjects(&handles, false, 500);
            }
            (Some(ev), None) => {
                let _ = WaitForSingleObject(ev, 500);
            }
            (None, Some((hproc, _, _))) => {
                let _ = WaitForSingleObject(hproc, 500);
            }
            (None, None) => {
                thread::sleep(Duration::from_millis(500));
            }
        }
    }

    if let Some((hproc, pid, _)) = active_child.take() {
        info!(
            pid,
            "stopping SYSTEM interactive worker for service shutdown"
        );
        let _ = TerminateProcess(hproc, 0);
        let _ = WaitForSingleObject(hproc, 3_000);
        let _ = CloseHandle(hproc);
    }

    BROKER_STOP_EVENT.store(0, Ordering::Release);
    if let Some(ev) = stop_event {
        let _ = CloseHandle(ev);
    }

    debug!("AetherDeskService stopped cleanly");
    report_service_state(SERVICE_STOPPED, 0, 0);
}

/// Entry point invoked by Windows SCM when running `aether-host.exe --win-service --config-dir ...`.
pub fn run_windows_service_broker(host_exe: PathBuf, config_dir: PathBuf) -> Result<(), String> {
    let _ = BROKER_CONFIG.set(BrokerConfig {
        host_exe,
        config_dir,
    });
    let mut svc_name_w = wide_null(WINDOWS_SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(svc_name_w.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    unsafe {
        StartServiceCtrlDispatcherW(table.as_ptr()).map_err(|e| {
            format!("StartServiceCtrlDispatcherW failed (must be launched by SCM): {e}")
        })
    }
}
