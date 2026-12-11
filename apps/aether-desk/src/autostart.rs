//! Native OS launch-at-startup registration for Windows (`HKCU\...\Run`) and macOS
//! (`~/Library/LaunchAgents/com.aetherdesk.app.plist`).

#[cfg(any(target_os = "macos", test))]
use std::path::PathBuf;

/// Enable or disable OS login auto-start (launches AetherDesk silently into the system tray with
/// `--minimized` so the Host service comes online automatically after reboot/login).
pub fn set_launch_at_startup(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        const VALUE_NAME: &str = "AetherDesk";

        if enabled {
            let exe =
                std::env::current_exe().map_err(|e| format!("无法获取当前可执行文件路径：{e}"))?;
            let cmd_value = format!("\"{}\" --minimized", exe.display());
            let status = std::process::Command::new("reg.exe")
                .args([
                    "add", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", &cmd_value, "/f",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .map_err(|e| format!("写入开机自启注册表失败：{e}"))?;
            if !status.success() {
                return Err(format!("reg.exe 返回错误码 {:?}", status.code()));
            }
        } else {
            let _ = std::process::Command::new("reg.exe")
                .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let plist_path = macos_launch_agent_path()
            .ok_or_else(|| "无法解析 HOME 目录以配置 LaunchAgent".to_string())?;
        if enabled {
            if let Some(parent) = plist_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建 LaunchAgents 目录失败：{e}"))?;
            }
            let exe = std::env::current_exe()
                .ok()
                .filter(|p| p.exists())
                .unwrap_or_else(|| {
                    PathBuf::from("/Applications/AetherDesk.app/Contents/MacOS/AetherDesk")
                });
            let plist = render_macos_launch_agent_plist(&exe.display().to_string());
            std::fs::write(&plist_path, plist)
                .map_err(|e| format!("写入 LaunchAgent plist 失败：{e}"))?;
        } else if plist_path.exists() {
            let _ = std::fs::remove_file(&plist_path);
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = enabled;
        Err("当前平台暂未实现开机自启配置".to_string())
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_launch_agent_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("LaunchAgents")
            .join("com.aetherdesk.app.plist"),
    )
}

#[cfg(any(target_os = "macos", test))]
fn render_macos_launch_agent_plist(exe_path: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.aetherdesk.app</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_path}</string>
        <string>--minimized</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_launch_agent_plist_includes_minimized_flag() {
        let xml = render_macos_launch_agent_plist(
            "/Applications/AetherDesk.app/Contents/MacOS/AetherDesk",
        );
        assert!(xml.contains("com.aetherdesk.app"));
        assert!(xml.contains("--minimized"));
        assert!(xml.contains("<key>RunAtLoad</key>"));
        let _ = macos_launch_agent_path();
    }
}
