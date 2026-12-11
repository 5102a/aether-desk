//! Cross-platform System Service Installer/Uninstaller for the single-instance headless core daemon
//! (`aether-host daemon`):
//! - Windows: User logon Scheduled Task (`AetherDeskHostDaemon`, no UAC required, hidden window)
//! - macOS: LaunchAgent (`~/Library/LaunchAgents/com.aetherdesk.daemon.plist`, KeepAlive)
//! - Linux: `systemd --user` service (`~/.config/systemd/user/aetherdesk-host.service`)

use std::path::Path;

use crate::CoreError;

#[derive(Debug, Clone)]
pub struct ServiceStatus {
    pub platform: &'static str,
    pub installed: bool,
    pub unit_or_task: String,
    pub detail: String,
}

/// Generate the systemd user unit contents for Linux headless operation.
pub fn render_linux_systemd_unit(host_exe: &Path) -> String {
    format!(
        "[Unit]\n\
         Description=AetherDesk Core Daemon (Zero-Trust Remote Desktop & Tunnel)\n\
         After=network-online.target\n\
         Wants=network-online.target\n\n\
         [Service]\n\
         Type=simple\n\
         ExecStart=\"{}\" daemon\n\
         Restart=on-failure\n\
         RestartSec=3\n\
         Environment=RUST_LOG=info\n\n\
         [Install]\n\
         WantedBy=default.target\n",
        host_exe.display()
    )
}

/// Generate the macOS LaunchAgent plist contents for background single-instance daemon.
pub fn render_macos_launch_agent(host_exe: &Path, log_path: &Path) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
           <key>Label</key>\n\
           <string>com.aetherdesk.daemon</string>\n\
           <key>ProgramArguments</key>\n\
           <array>\n\
             <string>{}</string>\n\
             <string>daemon</string>\n\
           </array>\n\
           <key>RunAtLoad</key>\n\
           <true/>\n\
           <key>KeepAlive</key>\n\
           <dict>\n\
             <key>SuccessfulExit</key>\n\
             <false/>\n\
           </dict>\n\
           <key>StandardOutPath</key>\n\
           <string>{}</string>\n\
           <key>StandardErrorPath</key>\n\
           <string>{}</string>\n\
         </dict>\n\
         </plist>\n",
        host_exe.display(),
        log_path.display(),
        log_path.display()
    )
}

pub fn install_host_service(host_exe: &Path) -> Result<String, CoreError> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Remove any legacy user-mode logon task so only the privileged SYSTEM service owns Hosting.
        let _ = std::process::Command::new("schtasks.exe")
            .args(["/Delete", "/TN", "AetherDeskHostDaemon", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let config_dir = crate::app_config::DeskAppConfig::config_dir();
        aether_platform::windows::install_system_service(host_exe, &config_dir)
            .map_err(CoreError::Tunnel)
    }

    #[cfg(target_os = "macos")]
    {
        let home =
            std::env::var("HOME").map_err(|_| CoreError::Tunnel("HOME env not set".into()))?;
        let agents_dir = Path::new(&home).join("Library/LaunchAgents");
        std::fs::create_dir_all(&agents_dir)?;
        let plist_path = agents_dir.join("com.aetherdesk.daemon.plist");
        let log_path = crate::app_config::DeskAppConfig::log_file_path();
        let plist = render_macos_launch_agent(host_exe, &log_path);
        std::fs::write(&plist_path, plist)?;
        let _ = std::process::Command::new("launchctl")
            .args(["unload", "-w"])
            .arg(&plist_path)
            .output();
        let out = std::process::Command::new("launchctl")
            .args(["load", "-w"])
            .arg(&plist_path)
            .output()?;
        if !out.status.success() {
            return Err(CoreError::Tunnel(format!(
                "launchctl load failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(format!(
            "macOS LaunchAgent installed at {}",
            plist_path.display()
        ))
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let home =
            std::env::var("HOME").map_err(|_| CoreError::Tunnel("HOME env not set".into()))?;
        let unit_dir = Path::new(&home).join(".config/systemd/user");
        std::fs::create_dir_all(&unit_dir)?;
        let unit_path = unit_dir.join("aetherdesk-host.service");
        std::fs::write(&unit_path, render_linux_systemd_unit(host_exe))?;
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .output();
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "enable", "--now", "aetherdesk-host.service"])
            .output();
        Ok(format!(
            "Linux systemd user service installed at {}",
            unit_path.display()
        ))
    }
}

pub fn uninstall_host_service() -> Result<String, CoreError> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("schtasks.exe")
            .args(["/Delete", "/TN", "AetherDeskHostDaemon", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let host_exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("aether-host.exe")))
            .unwrap_or_else(|| std::path::PathBuf::from("aether-host.exe"));
        aether_platform::windows::uninstall_system_service(&host_exe).map_err(CoreError::Tunnel)
    }

    #[cfg(target_os = "macos")]
    {
        let home =
            std::env::var("HOME").map_err(|_| CoreError::Tunnel("HOME env not set".into()))?;
        let plist_path = Path::new(&home).join("Library/LaunchAgents/com.aetherdesk.daemon.plist");
        let _ = std::process::Command::new("launchctl")
            .args(["unload", "-w"])
            .arg(&plist_path)
            .output();
        let _ = std::fs::remove_file(&plist_path);
        Ok(format!(
            "macOS LaunchAgent removed ({})",
            plist_path.display()
        ))
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let home =
            std::env::var("HOME").map_err(|_| CoreError::Tunnel("HOME env not set".into()))?;
        let unit_path = Path::new(&home).join(".config/systemd/user/aetherdesk-host.service");
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "disable", "--now", "aetherdesk-host.service"])
            .output();
        let _ = std::fs::remove_file(&unit_path);
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .output();
        Ok(format!(
            "Linux systemd user service removed ({})",
            unit_path.display()
        ))
    }
}

pub fn query_host_service_status() -> ServiceStatus {
    #[cfg(target_os = "windows")]
    {
        let st = aether_platform::windows::query_system_service_status();
        ServiceStatus {
            platform: "windows",
            installed: st.installed,
            unit_or_task: aether_platform::windows::WINDOWS_SERVICE_NAME.into(),
            detail: st.detail,
        }
    }

    #[cfg(target_os = "macos")]
    {
        let plist = std::env::var("HOME")
            .map(|h| Path::new(&h).join("Library/LaunchAgents/com.aetherdesk.daemon.plist"))
            .unwrap_or_default();
        let installed = plist.exists();
        ServiceStatus {
            platform: "macos",
            installed,
            unit_or_task: plist.display().to_string(),
            detail: if installed {
                "LaunchAgent plist present".into()
            } else {
                "Not installed".into()
            },
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let unit = std::env::var("HOME")
            .map(|h| Path::new(&h).join(".config/systemd/user/aetherdesk-host.service"))
            .unwrap_or_default();
        let installed = unit.exists();
        ServiceStatus {
            platform: "linux",
            installed,
            unit_or_task: unit.display().to_string(),
            detail: if installed {
                "systemd --user unit present".into()
            } else {
                "Not installed".into()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_systemd_and_launchd_manifests() {
        let systemd = render_linux_systemd_unit(Path::new("/usr/local/bin/aether-host"));
        assert!(systemd.contains("ExecStart=\"/usr/local/bin/aether-host\" daemon"));
        assert!(systemd.contains("WantedBy=default.target"));

        let plist = render_macos_launch_agent(
            Path::new("/Applications/AetherDesk.app/Contents/MacOS/aether-host"),
            Path::new("/tmp/aether.log"),
        );
        assert!(plist.contains("com.aetherdesk.daemon"));
        assert!(plist.contains("<string>daemon</string>"));
    }
}
