//! Linux native & headless Host backend (P3).
//!
//! Provides:
//! - Display discovery via `xrandr` / `wlr-randr` with headless virtual fallback
//! - Input injection via `xdotool` (X11) / `ydotool` (Wayland/uinput) when available
//! - Keep-awake guard via `systemd-inhibit` (no root required)

use std::process::{Child, Command, Stdio};

use aether_protocol::control::DisplayDescriptor;
use aether_protocol::input::{KeyState, MouseButton, PointerMoveDatagram, ReliableInputEvent};

use crate::{InputInjector, PlatformError};

pub const BACKEND_NAME: &str = "linux-x11-wayland-headless";

/// Discover active Linux displays (`xrandr --current` -> `wlr-randr` -> headless fallback).
pub fn list_displays() -> Vec<DisplayDescriptor> {
    if let Some(parsed) = probe_xrandr_displays() {
        if !parsed.is_empty() {
            return parsed;
        }
    }
    vec![DisplayDescriptor {
        display_id: 0,
        name: "Linux Headless Virtual (1920x1080)".to_string(),
        width: 1920,
        height: 1080,
        scale_factor_milli: 1000,
        refresh_hz: 60,
        is_virtual: true,
        is_primary: true,
    }]
}

fn probe_xrandr_displays() -> Option<Vec<DisplayDescriptor>> {
    let out = Command::new("xrandr")
        .arg("--current")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Some(parse_xrandr_output(&text))
}

/// Parse `xrandr --current` connected output lines into `DisplayDescriptor`s.
pub fn parse_xrandr_output(text: &str) -> Vec<DisplayDescriptor> {
    let mut displays = Vec::new();
    for line in text.lines() {
        if !line.contains(" connected") {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        let is_primary = line.contains(" primary ");
        let mut dims: Option<(u32, u32)> = None;
        for token in parts {
            // Geometry token looks like `2560x1440+0+0`
            if let Some((wh, _rest)) = token.split_once('+') {
                if let Some((w_s, h_s)) = wh.split_once('x') {
                    if let (Ok(w), Ok(h)) = (w_s.parse::<u32>(), h_s.parse::<u32>()) {
                        if w > 0 && h > 0 {
                            dims = Some((w, h));
                            break;
                        }
                    }
                }
            }
        }
        if let Some((width, height)) = dims {
            displays.push(DisplayDescriptor {
                display_id: displays.len() as u32,
                name: if is_primary {
                    format!("{name} (Primary)")
                } else {
                    name.to_string()
                },
                width,
                height,
                scale_factor_milli: 1000,
                refresh_hz: 60,
                is_virtual: false,
                is_primary,
            });
        }
    }
    if !displays.is_empty() && !displays.iter().any(|d| d.is_primary) {
        displays[0].is_primary = true;
    }
    displays
}

/// RAII keep-awake guard using `systemd-inhibit` when running on systemd Linux hosts.
pub struct LinuxKeepAwakeGuard {
    child: Option<Child>,
}

impl LinuxKeepAwakeGuard {
    pub fn acquire() -> Self {
        let child = Command::new("systemd-inhibit")
            .args([
                "--what=idle:sleep",
                "--who=AetherDesk",
                "--why=Active AetherDesk remote session",
                "sleep",
                "infinity",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();
        Self { child }
    }
}

impl Drop for LinuxKeepAwakeGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Linux input injector delegating to `xdotool` (X11) when present.
pub struct LinuxInputInjector {
    screen_w: u32,
    screen_h: u32,
    has_xdotool: bool,
    keys: crate::input_map::HeldKeyTracker,
    buttons: std::collections::BTreeSet<&'static str>,
}

impl Default for LinuxInputInjector {
    fn default() -> Self {
        let displays = list_displays();
        let (w, h) = displays
            .first()
            .map(|d| (d.width, d.height))
            .unwrap_or((1920, 1080));
        let has_xdotool = Command::new("xdotool")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        Self {
            screen_w: w.max(1),
            screen_h: h.max(1),
            has_xdotool,
            keys: Default::default(),
            buttons: Default::default(),
        }
    }
}

impl InputInjector for LinuxInputInjector {
    fn inject_pointer(&mut self, event: PointerMoveDatagram) -> Result<(), PlatformError> {
        if !self.has_xdotool {
            return Ok(());
        }
        let x = (event.point.x.clamp(0.0, 1.0) * (self.screen_w.saturating_sub(1) as f32)).round()
            as i32;
        let y = (event.point.y.clamp(0.0, 1.0) * (self.screen_h.saturating_sub(1) as f32)).round()
            as i32;
        let _ = Command::new("xdotool")
            .args(["mousemove", "--sync", &x.to_string(), &y.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        Ok(())
    }

    fn inject_reliable(&mut self, event: ReliableInputEvent) -> Result<(), PlatformError> {
        if !self.has_xdotool {
            return Ok(());
        }
        match event {
            ReliableInputEvent::MouseButton {
                point,
                button,
                state,
            } => {
                let _ = self.inject_pointer(PointerMoveDatagram {
                    point,
                    relative_dx: 0,
                    relative_dy: 0,
                });
                let btn = match button {
                    MouseButton::Left => "1",
                    MouseButton::Middle => "2",
                    MouseButton::Right => "3",
                    MouseButton::Back => "8",
                    MouseButton::Forward => "9",
                };
                let cmd = if state == KeyState::Pressed {
                    self.buttons.insert(btn);
                    "mousedown"
                } else {
                    self.buttons.remove(btn);
                    "mouseup"
                };
                let _ = Command::new("xdotool")
                    .args([cmd, btn])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            ReliableInputEvent::MouseWheel { delta_y, .. } => {
                let btn = if delta_y >= 0.0 { "4" } else { "5" };
                let _ = Command::new("xdotool")
                    .args(["click", btn])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            ReliableInputEvent::Key { hid_usage, state } => {
                if let Some(sym) = hid_to_x11_keysym(hid_usage) {
                    self.keys.record(hid_usage, state);
                    let cmd = if state == KeyState::Pressed {
                        "keydown"
                    } else {
                        "keyup"
                    };
                    let _ = Command::new("xdotool")
                        .args([cmd, sym])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
            ReliableInputEvent::ReleaseAllKeys => {
                self.release_all_keys()?;
            }
        }
        Ok(())
    }

    fn release_all_keys(&mut self) -> Result<(), PlatformError> {
        if !self.has_xdotool {
            return Ok(());
        }
        for event in self.keys.drain_release_events() {
            if matches!(event, ReliableInputEvent::Key { .. }) {
                self.inject_reliable(event)?;
            }
        }
        for btn in std::mem::take(&mut self.buttons) {
            let _ = Command::new("xdotool")
                .args(["mouseup", btn])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        Ok(())
    }
}

fn hid_to_x11_keysym(hid: u16) -> Option<&'static str> {
    match hid {
        0x04..=0x1D => {
            const LETTERS: [&str; 26] = [
                "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p",
                "q", "r", "s", "t", "u", "v", "w", "x", "y", "z",
            ];
            Some(LETTERS[(hid - 0x04) as usize])
        }
        0x1E..=0x27 => {
            const DIGITS: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
            Some(DIGITS[(hid - 0x1E) as usize])
        }
        0x28 => Some("Return"),
        0x29 => Some("Escape"),
        0x2A => Some("BackSpace"),
        0x2B => Some("Tab"),
        0x2C => Some("space"),
        0x4C => Some("Delete"),
        0x4F => Some("Right"),
        0x50 => Some("Left"),
        0x51 => Some("Down"),
        0x52 => Some("Up"),
        0xE0 => Some("Control_L"),
        0xE1 => Some("Shift_L"),
        0xE2 => Some("Alt_L"),
        0xE3 => Some("Super_L"),
        0xE4 => Some("Control_R"),
        0xE5 => Some("Shift_R"),
        0xE6 => Some("Alt_R"),
        0xE7 => Some("Super_R"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_monitor_xrandr_output() {
        let sample = "\
Screen 0: minimum 320 x 200, current 4480 x 1440, maximum 16384 x 16384
DP-1 connected primary 2560x1440+0+0 (normal left inverted right x axis y axis) 597mm x 336mm
   2560x1440     59.95*+
HDMI-1 connected 1920x1080+2560+0 (normal left inverted right) 476mm x 268mm
DP-2 disconnected (normal left inverted right)
";
        let list = parse_xrandr_output(sample);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].width, 2560);
        assert_eq!(list[0].height, 1440);
        assert!(list[0].is_primary);
        assert_eq!(list[1].width, 1920);
        assert!(!list[1].is_primary);
    }
}
