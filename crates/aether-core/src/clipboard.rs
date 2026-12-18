//! Bidirectional OS clipboard synchronization (UTF-8 text + lossless QOI RGBA8 images)
//! with BLAKE3 content hashing and loop-prevention so Host and Viewer never echo changes.

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::borrow::Cow;
use std::sync::atomic::{AtomicUsize, Ordering};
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
    Refresh,
    ApplyRemote(usize, Box<ControlMessage>),
    Stop,
}

/// Handle to a background OS clipboard sync thread (`arboard` runs on a dedicated thread so
/// native Win32/AppKit clipboard calls never stall Tokio async workers).
pub struct ClipboardSyncHandle {
    // Odd generations are enabled. Never reuse queued updates after a disable/enable cycle.
    generation: Arc<AtomicUsize>,
    cmd_tx: std::sync::mpsc::Sender<ClipboardCmd>,
}

impl ClipboardSyncHandle {
    pub fn set_enabled(&self, enabled: bool) {
        let mut current = self.generation.load(Ordering::Acquire);
        while (current & 1 == 1) != enabled {
            match self.generation.compare_exchange_weak(
                current,
                current.wrapping_add(1),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    let _ = self.cmd_tx.send(ClipboardCmd::Refresh);
                    break;
                }
                Err(actual) => current = actual,
            }
        }
    }

    pub fn is_current(&self, generation: usize) -> bool {
        generation & 1 == 1 && self.generation.load(Ordering::Acquire) == generation
    }

    pub fn is_enabled(&self) -> bool {
        self.generation.load(Ordering::Acquire) & 1 == 1
    }

    /// Apply a remote `ClipboardText` or `ClipboardImage` message to the local OS clipboard
    /// while recording its BLAKE3 hash to prevent echo loops.
    pub fn apply_remote(&self, msg: ControlMessage) {
        let generation = self.generation.load(Ordering::Acquire);
        if generation & 1 == 0 {
            return;
        }
        let _ = self
            .cmd_tx
            .send(ClipboardCmd::ApplyRemote(generation, Box::new(msg)));
    }
}

impl Drop for ClipboardSyncHandle {
    fn drop(&mut self) {
        self.set_enabled(false);
        let _ = self.cmd_tx.send(ClipboardCmd::Stop);
    }
}

/// Spawn a non-blocking bidirectional clipboard sync worker.
///
/// Outgoing local clipboard changes are emitted to `outbound_tx` (`ControlMessage::ClipboardText`
/// or `ControlMessage::ClipboardImage`). Initial clipboard contents at startup are hashed without
/// being sent so connecting never overwrites the remote peer's existing clipboard.
pub fn spawn_clipboard_sync(
    initial_enabled: bool,
    outbound_tx: mpsc::Sender<ControlMessage>,
) -> ClipboardSyncHandle {
    spawn_worker(initial_enabled, outbound_tx, |_, msg| msg)
}

/// Preserve the generation across backpressure until the transport is ready.
pub fn spawn_tagged_clipboard_sync(
    initial_enabled: bool,
    outbound_tx: mpsc::Sender<(usize, ControlMessage)>,
) -> ClipboardSyncHandle {
    spawn_worker(initial_enabled, outbound_tx, |generation, msg| {
        (generation, msg)
    })
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn spawn_worker<T>(
    initial_enabled: bool,
    _outbound_tx: mpsc::Sender<T>,
    _wrap: fn(usize, ControlMessage) -> T,
) -> ClipboardSyncHandle {
    let generation = Arc::new(AtomicUsize::new(usize::from(initial_enabled)));
    let (cmd_tx, _cmd_rx) = std::sync::mpsc::channel::<ClipboardCmd>();
    ClipboardSyncHandle { generation, cmd_tx }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn spawn_worker<T: Send + 'static>(
    initial_enabled: bool,
    outbound_tx: mpsc::Sender<T>,
    wrap: fn(usize, ControlMessage) -> T,
) -> ClipboardSyncHandle {
    let generation = Arc::new(AtomicUsize::new(usize::from(initial_enabled)));
    let worker_generation = Arc::clone(&generation);
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<ClipboardCmd>();

    let _ = std::thread::Builder::new()
        .name("aether-clipboard-sync".to_string())
        .spawn(move || {
            let mut active = None;
            let poll_interval = Duration::from_millis(400);
            loop {
                let generation = worker_generation.load(Ordering::Acquire);
                if generation & 1 == 0 {
                    active = None;
                } else if !matches!(active, Some((current, _, _)) if current == generation) {
                    // Treat contents copied while disabled like contents present at startup.
                    let mut board = match arboard::Clipboard::new() {
                        Ok(b) => b,
                        Err(e) => {
                            debug!(error = %e, "OS clipboard unavailable; retrying");
                            match cmd_rx.recv_timeout(poll_interval) {
                                Ok(ClipboardCmd::Stop)
                                | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                                _ => continue,
                            }
                        }
                    };
                    if worker_generation.load(Ordering::Acquire) != generation {
                        continue;
                    }
                    let baseline = snapshot_current_hash(&mut board);
                    active = Some((generation, board, baseline));
                }

                let cmd = match cmd_rx.recv_timeout(poll_interval) {
                    Ok(ClipboardCmd::Stop)
                    | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    Ok(ClipboardCmd::Refresh) => continue,
                    Ok(ClipboardCmd::ApplyRemote(epoch, msg)) if epoch == generation => Some(msg),
                    Ok(ClipboardCmd::ApplyRemote(..)) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                };
                let Some((_, board, last_hash)) = active.as_mut() else {
                    continue;
                };
                if worker_generation.load(Ordering::Acquire) != generation {
                    continue;
                }
                if outbound_tx.is_closed() {
                    break;
                }
                if last_hash.is_err() {
                    // Never publish the first readable value after a transient failure.
                    *last_hash = snapshot_current_hash(board);
                    if cmd.is_none() {
                        continue;
                    }
                }
                let Ok(baseline) = last_hash else { continue };
                if let Some(msg) = cmd {
                    apply_remote_message(board, &msg, baseline, || {
                        worker_generation.load(Ordering::Acquire) == generation
                    });
                } else if let Some((hash, msg)) = poll_local_change(board, *baseline) {
                    if worker_generation.load(Ordering::Acquire) == generation
                        && outbound_tx.try_send(wrap(generation, msg)).is_ok()
                    {
                        *baseline = Some(hash);
                    }
                }
            }
        });

    ClipboardSyncHandle { generation, cmd_tx }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn snapshot_current_hash(
    board: &mut arboard::Clipboard,
) -> Result<Option<[u8; 32]>, arboard::Error> {
    match board.get_text() {
        Ok(text) if !text.is_empty() && text.len() <= MAX_CLIPBOARD_TEXT_BYTES => {
            return Ok(Some(hash_text(&text)))
        }
        Ok(_) => {}
        Err(arboard::Error::ContentNotAvailable) => {
            #[cfg(windows)]
            if aether_platform::has_clipboard_text() {
                // arboard also maps a failed get_string to ContentNotAvailable.
                return Err(arboard::Error::ContentNotAvailable);
            }
        }
        Err(err) => return Err(err),
    }
    match board.get_image() {
        Ok(img) => {
            let pixels = img.width.saturating_mul(img.height);
            Ok((pixels > 0 && pixels <= MAX_CLIPBOARD_IMAGE_PIXELS)
                .then(|| hash_image(img.width as u32, img.height as u32, &img.bytes)))
        }
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(err) => Err(err),
    }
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
    still_current: impl Fn() -> bool,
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
            let value = text.clone();
            if still_current() && board.set_text(value).is_ok() {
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
            if still_current() && board.set_image(img_data).is_ok() {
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
    fn clipboard_toggle_invalidates_pending_updates_only_on_real_transitions() {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let sync = ClipboardSyncHandle {
            generation: Arc::new(AtomicUsize::new(0)),
            cmd_tx,
        };
        sync.apply_remote(ControlMessage::ClipboardText("disabled".into()));
        assert!(cmd_rx.try_recv().is_err());
        sync.set_enabled(true);
        sync.set_enabled(true);
        assert!(matches!(cmd_rx.try_recv(), Ok(ClipboardCmd::Refresh)));
        sync.apply_remote(ControlMessage::ClipboardText("old".into()));
        sync.set_enabled(false);
        sync.set_enabled(true);
        let Ok(ClipboardCmd::ApplyRemote(previous, _)) = cmd_rx.try_recv() else {
            panic!("expected a queued clipboard message");
        };
        assert!(!sync.is_current(previous));
        assert!(sync.is_enabled());
    }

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
