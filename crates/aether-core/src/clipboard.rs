//! Bidirectional OS clipboard synchronization (UTF-8 text + lossless QOI RGBA8 images)
//! with BLAKE3 content hashing and loop-prevention so Host and Viewer never echo changes.

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::time::Duration;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use aether_media::qoi::{decode_to_rgba8, encode_rgba8};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use aether_protocol::control::ClipboardImagePayload;
use aether_protocol::control::ControlMessage;
use tokio::sync::mpsc;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tracing::debug;

/// Maximum UTF-8 clipboard text size synced over the control channel (1.5 MiB).
pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 1_500_000;
/// Maximum QOI-compressed clipboard image size synced over the control channel (3 MiB).
pub const MAX_CLIPBOARD_QOI_BYTES: usize = 3_000_000;
/// Maximum raw image pixel count considered for clipboard sync (4K UHD: 3840x2160).
pub const MAX_CLIPBOARD_IMAGE_PIXELS: usize = 3840 * 2160;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hash_text(text: &str) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"aether-clip-text-v1\0");
    h.update(text.as_bytes());
    *h.finalize().as_bytes()
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hash_image(width: u32, height: u32, rgba: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"aether-clip-rgba-v1\0");
    h.update(&width.to_le_bytes());
    h.update(&height.to_le_bytes());
    h.update(rgba);
    *h.finalize().as_bytes()
}

#[allow(dead_code)]
enum ClipboardCmd {
    ApplyRemote(Box<ControlMessage>),
    Stop,
}

/// Handle to a background OS clipboard sync thread (`arboard` runs on a dedicated thread so
/// native Win32/AppKit clipboard calls never stall Tokio async workers).
pub struct ClipboardSyncHandle {
    enabled: Arc<AtomicBool>,
    cmd_tx: std::sync::mpsc::Sender<ClipboardCmd>,
}

impl ClipboardSyncHandle {
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Apply a remote `ClipboardText` or `ClipboardImage` message to the local OS clipboard
    /// while recording its BLAKE3 hash to prevent echo loops.
    pub fn apply_remote(&self, msg: ControlMessage) {
        if !self.is_enabled() {
            return;
        }
        let _ = self.cmd_tx.send(ClipboardCmd::ApplyRemote(Box::new(msg)));
    }
}

impl Drop for ClipboardSyncHandle {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(ClipboardCmd::Stop);
    }
}

/// Spawn a non-blocking bidirectional clipboard sync worker.
///
/// Outgoing local clipboard changes are emitted to `outbound_tx` (`ControlMessage::ClipboardText`
/// or `ControlMessage::ClipboardImage`). Initial clipboard contents at startup are hashed without
/// being sent so connecting never overwrites the remote peer's existing clipboard.
#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn spawn_clipboard_sync(
    initial_enabled: bool,
    _outbound_tx: mpsc::Sender<ControlMessage>,
) -> ClipboardSyncHandle {
    let enabled = Arc::new(AtomicBool::new(initial_enabled));
    let (cmd_tx, _cmd_rx) = std::sync::mpsc::channel::<ClipboardCmd>();
    ClipboardSyncHandle { enabled, cmd_tx }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn spawn_clipboard_sync(
    initial_enabled: bool,
    outbound_tx: mpsc::Sender<ControlMessage>,
) -> ClipboardSyncHandle {
    let enabled = Arc::new(AtomicBool::new(initial_enabled));
    let enabled_thread = Arc::clone(&enabled);
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<ClipboardCmd>();

    let _ = std::thread::Builder::new()
        .name("aether-clipboard-sync".to_string())
        .spawn(move || {
            let mut board = match arboard::Clipboard::new() {
                Ok(b) => b,
                Err(e) => {
                    debug!(error = %e, "OS clipboard unavailable; clipboard sync inactive");
                    return;
                }
            };

            let mut last_hash: Option<[u8; 32]> = snapshot_current_hash(&mut board);
            let poll_interval = Duration::from_millis(400);

            loop {
                match cmd_rx.recv_timeout(poll_interval) {
                    Ok(ClipboardCmd::Stop)
                    | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        break;
                    }
                    Ok(ClipboardCmd::ApplyRemote(msg)) => {
                        apply_remote_message(&mut board, &msg, &mut last_hash);
                        // Drain any queued remote updates before polling local state.
                        while let Ok(next) = cmd_rx.try_recv() {
                            match next {
                                ClipboardCmd::Stop => return,
                                ClipboardCmd::ApplyRemote(m) => {
                                    apply_remote_message(&mut board, &m, &mut last_hash);
                                }
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if !enabled_thread.load(Ordering::Relaxed) {
                            continue;
                        }
                        if outbound_tx.is_closed() {
                            break;
                        }
                        if let Some((hash, msg)) = poll_local_change(&mut board, last_hash) {
                            last_hash = Some(hash);
                            if outbound_tx.try_send(msg).is_err() && outbound_tx.is_closed() {
                                break;
                            }
                        }
                    }
                }
            }
        });

    ClipboardSyncHandle { enabled, cmd_tx }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn snapshot_current_hash(board: &mut arboard::Clipboard) -> Option<[u8; 32]> {
    if let Ok(text) = board.get_text() {
        if !text.is_empty() && text.len() <= MAX_CLIPBOARD_TEXT_BYTES {
            return Some(hash_text(&text));
        }
    }
    if let Ok(img) = board.get_image() {
        let pixels = img.width.saturating_mul(img.height);
        if pixels > 0 && pixels <= MAX_CLIPBOARD_IMAGE_PIXELS {
            return Some(hash_image(img.width as u32, img.height as u32, &img.bytes));
        }
    }
    None
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn poll_local_change(
    board: &mut arboard::Clipboard,
    last_hash: Option<[u8; 32]>,
) -> Option<([u8; 32], ControlMessage)> {
    if let Ok(text) = board.get_text() {
        if !text.is_empty() && text.len() <= MAX_CLIPBOARD_TEXT_BYTES {
            let h = hash_text(&text);
            if last_hash != Some(h) {
                return Some((h, ControlMessage::ClipboardText(text)));
            }
            return None;
        }
    }
    if let Ok(img) = board.get_image() {
        let w = img.width as u32;
        let h_px = img.height as u32;
        let pixels = (img.width).saturating_mul(img.height);
        if pixels > 0 && pixels <= MAX_CLIPBOARD_IMAGE_PIXELS {
            let h = hash_image(w, h_px, &img.bytes);
            if last_hash != Some(h) {
                if let Ok(qoi_rgba) = encode_rgba8(w, h_px, &img.bytes) {
                    if qoi_rgba.len() <= MAX_CLIPBOARD_QOI_BYTES {
                        return Some((
                            h,
                            ControlMessage::ClipboardImage(ClipboardImagePayload {
                                width: w,
                                height: h_px,
                                qoi_rgba,
                            }),
                        ));
                    }
                }
            }
        }
    }
    None
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_remote_message(
    board: &mut arboard::Clipboard,
    msg: &ControlMessage,
    last_hash: &mut Option<[u8; 32]>,
) {
    match msg {
        ControlMessage::ClipboardText(text) => {
            if text.is_empty() || text.len() > MAX_CLIPBOARD_TEXT_BYTES {
                return;
            }
            let h = hash_text(text);
            if *last_hash == Some(h) {
                return;
            }
            if board.set_text(text.clone()).is_ok() {
                *last_hash = Some(h);
                debug!(bytes = text.len(), "applied remote clipboard text");
            }
        }
        ControlMessage::ClipboardImage(payload) => {
            if payload.qoi_rgba.is_empty() || payload.qoi_rgba.len() > MAX_CLIPBOARD_QOI_BYTES {
                return;
            }
            let Ok((w, h_px, rgba)) = decode_to_rgba8(&payload.qoi_rgba) else {
                return;
            };
            if (w as usize).saturating_mul(h_px as usize) > MAX_CLIPBOARD_IMAGE_PIXELS {
                return;
            }
            let h = hash_image(w, h_px, &rgba);
            if *last_hash == Some(h) {
                return;
            }
            let img_data = arboard::ImageData {
                width: w as usize,
                height: h_px as usize,
                bytes: Cow::Owned(rgba),
            };
            if board.set_image(img_data).is_ok() {
                *last_hash = Some(h);
                debug!(width = w, height = h_px, "applied remote clipboard image");
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_qoi_rgba_payload_roundtrips_with_alpha_and_stable_hash() {
        let mut rgba = vec![0u8; 64 * 32 * 4];
        for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = (i % 256) as u8;
            px[1] = ((i * 3) % 256) as u8;
            px[2] = ((i * 7) % 256) as u8;
            px[3] = if i % 5 == 0 { 128 } else { 255 };
        }
        let qoi = encode_rgba8(64, 32, &rgba).expect("encode qoi rgba");
        let (dw, dh, decoded) = decode_to_rgba8(&qoi).expect("decode qoi rgba");
        assert_eq!((dw, dh), (64, 32));
        assert_eq!(decoded, rgba);
        assert_eq!(hash_image(64, 32, &rgba), hash_image(dw, dh, &decoded));
    }
}
