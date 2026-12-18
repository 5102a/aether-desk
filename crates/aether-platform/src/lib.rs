//! OS-specific native integration contracts and hardware backends for macOS, Windows, and Linux.

pub mod hdr_tonemap;
pub mod input_map;
#[cfg(feature = "host-os")]
pub mod linux;
#[cfg(feature = "host-os")]
pub mod macos;
pub mod privacy;
#[cfg(feature = "host-os")]
pub mod windows;
#[cfg(all(target_os = "windows", feature = "host-os"))]
mod windows_host;
pub mod windows_sddl;
#[cfg(all(target_os = "windows", feature = "host-os"))]
pub mod windows_service;

pub use aether_media::traits::{
    CapturedFrame, EncodedFrame, EncoderConfig, MediaError, NativeFrameHandle, ScreenCapturer,
    VideoDecoder, VideoEncoder,
};
use aether_protocol::control::OsKind;
use aether_protocol::input::{PointerMoveDatagram, ReliableInputEvent};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("missing OS permission: {0}")]
    MissingPermission(String),
    #[error("input injection error: {0}")]
    InputInjection(String),
    #[error("virtual display error: {0}")]
    VirtualDisplay(String),
    #[error("backend not yet implemented on this OS: {0}")]
    NotImplemented(&'static str),
}

/// Platform input injector (`CGEvent` on macOS, `SendInput` on Windows, `uinput`/Portal on Linux).
pub trait InputInjector: Send {
    fn inject_pointer(&mut self, event: PointerMoveDatagram) -> Result<(), PlatformError>;
    fn inject_reliable(&mut self, event: ReliableInputEvent) -> Result<(), PlatformError>;
    fn release_all_keys(&mut self) -> Result<(), PlatformError>;
}

/// Detects the current host operating system at compile time.
pub const fn current_os() -> OsKind {
    #[cfg(target_os = "windows")]
    {
        OsKind::Windows
    }
    #[cfg(target_os = "macos")]
    {
        OsKind::MacOs
    }
    #[cfg(target_os = "linux")]
    {
        OsKind::Linux
    }
    #[cfg(target_os = "android")]
    {
        OsKind::Android
    }
    #[cfg(target_os = "ios")]
    {
        OsKind::Ios
    }
}

#[cfg(windows)]
pub fn has_clipboard_text() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsClipboardFormatAvailable(format: u32) -> i32;
    }
    const CF_UNICODETEXT: u32 = 13;
    // SAFETY: This query takes only a predefined Win32 format ID and no pointers.
    unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 }
}
