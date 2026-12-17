//! Re-exports OS login auto-start from `aether_desk_runtime::autostart`.

pub use aether_desk_runtime::autostart::set_launch_at_startup;

#[cfg(test)]
use aether_desk_runtime::autostart::{macos_launch_agent_path, render_macos_launch_agent_plist};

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
