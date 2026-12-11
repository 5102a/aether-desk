use serde::{Deserialize, Serialize};

/// Normalized screen coordinates in `[0.0, 1.0]` independent of HiDPI / Retina scaling.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedPoint {
    pub display_id: u32,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyState {
    Pressed,
    Released,
}

/// Strategy for translating Windows/Linux modifier keys to macOS (`Cmd`/`Ctrl`/`Option`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModifierMapMode {
    /// Pass physical USB HID keys verbatim.
    Native,
    /// Map Ctrl <-> Cmd for office productivity when controlling macOS from Windows.
    OfficeProductivity,
}

/// Reliable input events transmitted over a dedicated ordered QUIC stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ReliableInputEvent {
    MouseButton {
        point: NormalizedPoint,
        button: MouseButton,
        state: KeyState,
    },
    MouseWheel {
        point: NormalizedPoint,
        delta_x: f32,
        delta_y: f32,
        pixel_precise: bool,
    },
    /// Physical USB HID usage code (Usage Page 0x07) to avoid IME layout conflicts.
    Key { hid_usage: u16, state: KeyState },
    /// Force-release every held key on disconnect or viewer window focus loss.
    ReleaseAllKeys,
}

/// Unreliable high-frequency pointer update transmitted via QUIC datagrams.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointerMoveDatagram {
    pub point: NormalizedPoint,
    pub relative_dx: i16,
    pub relative_dy: i16,
}
