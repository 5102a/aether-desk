//! WebView2 frame mailbox. The UI thread owns one read-only script mapping for
//! one reader and viewer generation. An awaited, small IPC response signals
//! that the next picture is complete. Script copies it synchronously to a
//! VideoFrame before requesting another. No process address crosses IPC.
use super::{frame_ipc, DesktopBridgeState};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use tauri::{Manager, State, WebviewWindow};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Environment12, ICoreWebView2SharedBuffer, ICoreWebView2_17,
    COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY,
};
use windows_core::{Interface, HSTRING, PWSTR};

struct Mailbox {
    stream: u32,
    generation: u64,
    serial: u32,
    size: usize,
    buffer: ICoreWebView2SharedBuffer,
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        // SAFETY: Created and closed on the same WebView2 STA.
        unsafe {
            let _ = self.buffer.Close();
        }
    }
}

thread_local! {
    static SLOT: RefCell<Option<Mailbox>> = const { RefCell::new(None) };
}

fn write(
    webview: tauri::webview::PlatformWebview,
    stream: u32,
    generation: u64,
    bytes: &[u8],
) -> Option<u32> {
    static SERIAL: AtomicU32 = AtomicU32::new(1);
    // SAFETY: with_webview runs this callback on the controller's UI thread.
    // Only the bundled main-frame origin can receive desktop pixels.
    let core = unsafe { webview.controller().CoreWebView2().ok()? };
    let mut source = PWSTR::null();
    unsafe { core.Source(&mut source).ok()? };
    let url = tauri::Url::parse(&webview2_com::take_pwstr(source)).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str() != Some("tauri.localhost")
        || url.port().is_some()
    {
        return None;
    }
    SLOT.with(|slot| {
        let mut current = slot.try_borrow_mut().ok()?;
        let replace = current.as_ref().is_none_or(|m| {
            m.stream != stream || m.generation != generation || m.size != bytes.len()
        });
        if replace {
            let env = webview
                .environment()
                .cast::<ICoreWebView2Environment12>()
                .ok()?;
            let buffer = unsafe { env.CreateSharedBuffer(bytes.len() as u64).ok()? };
            *current = Some(Mailbox {
                stream,
                generation,
                size: bytes.len(),
                buffer,
                serial: SERIAL.fetch_add(1, Ordering::Relaxed),
            });
        }
        let m = current.as_ref()?;
        let mut ptr = std::ptr::null_mut();
        // SAFETY: the mapped buffer is still owned by the mailbox and was
        // created with exactly this length. The source is a separate Rust Vec.
        unsafe {
            m.buffer.Buffer(&mut ptr).ok()?;
            if ptr.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        }
        if replace {
            let view = core.cast::<ICoreWebView2_17>().ok()?;
            let meta = HSTRING::from(
                serde_json::json!({
                    "kind": "ad-frame", "stream":stream, "serial":m.serial,
                })
                .to_string(),
            );
            // SAFETY: script receives a read-only view. Its lifetime is governed
            // by releaseBuffer on the renderer and Close on this thread.
            unsafe {
                view.PostSharedBufferToScript(
                    &m.buffer,
                    COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY,
                    &meta,
                )
                .ok()?;
            }
        }
        Some(m.serial)
    })
}

#[tauri::command]
pub(super) async fn take_shared_viewer_frame(
    window: WebviewWindow,
    stream: u32,
    display_id: Option<u32>,
    state: State<'_, DesktopBridgeState>,
) -> Result<Option<u32>, ()> {
    if window.label() != "main" {
        return Err(());
    }
    let (generation, frame) = {
        let viewer = state.viewer.lock().map_err(|_| ())?;
        let frame = viewer
            .handle
            .as_ref()
            .and_then(|h| h.take_display_frame(display_id));
        (viewer.generation, frame)
    };
    let Some(frame) = frame else { return Ok(None) };
    let bytes = frame_ipc::encode(frame, true).ok_or(())?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app = window.app_handle().clone();
    window
        .with_webview(move |webview| {
            let live = app
                .state::<DesktopBridgeState>()
                .viewer
                .lock()
                .is_ok_and(|v| v.current(generation).is_some());
            if live && !tx.is_closed() {
                let _ = tx.send(write(webview, stream, generation, &bytes));
            }
        })
        .map_err(|_| ())?;
    let serial = tokio::time::timeout(Duration::from_secs(2), rx)
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?
        .ok_or(())?;
    Ok(Some(serial))
}

#[tauri::command]
pub(super) fn release_shared_viewer_frame(window: WebviewWindow, stream: u32) {
    if window.label() == "main" {
        let _ = window.with_webview(move |_| {
            SLOT.with(|slot| {
                if let Ok(mut current) = slot.try_borrow_mut() {
                    if current.as_ref().is_some_and(|m| m.stream == stream) {
                        current.take();
                    }
                }
            });
        });
    }
}
