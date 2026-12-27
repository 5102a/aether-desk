use std::sync::Arc;

use aether_core::protocol::control::{DisplayDescriptor, PathMode, PrivacyScreenStatus};
use aether_core::protocol::media::{
    BitDepth, ChromaSubsampling, CursorShapeUpdate, StillRefinementFrame, VideoCodec,
    VideoDeliveryMode,
};
use aether_core::protocol::tunnel::FsListResponse;
use serde::Serialize;

use crate::tunnel_backend::{GuiForwardEntry, TunnelConnectedInfo};

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum HostStatus {
    Stopped,
    Starting,
    Listening {
        relay_online: bool,
        direct_addrs: Vec<String>,
    },
    Connected {
        peer_id: String,
        client_name: String,
        client_os: String,
        input_control: bool,
        path_mode: PathMode,
        delivery_mode: VideoDeliveryMode,
    },
    Error(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewerSessionInfo {
    pub host_name: String,
    pub host_id: String,
    pub desktop_access: Option<aether_core::protocol::control::DesktopAccess>,
    pub codec: VideoCodec,
    pub bit_depth: BitDepth,
    pub chroma: ChromaSubsampling,
    pub still_rgb_enabled: bool,
    pub display_width: u32,
    pub display_height: u32,
    pub displays: Vec<DisplayDescriptor>,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct ViewerLiveTelemetry {
    pub path_mode: PathMode,
    pub delivery_mode: VideoDeliveryMode,
    pub rtt_ms: f32,
    pub fps: f32,
    pub bitrate_kbps: f32,
    pub decode_ms: f32,
    pub packet_loss_pct: f32,
    pub fec_recoveries: u32,
    pub still_frames: u32,
}

/// Framework-agnostic runtime events emitted by Host, Viewer, Tunnel, and background workers.
#[derive(Debug)]
pub enum RuntimeEvent {
    HostStateChanged(HostStatus),
    HostPairingChanged {
        arriving: bool,
    },
    HostLog(String),
    ViewerConnected(ViewerSessionInfo),
    ViewerReconnecting(u32),
    ViewerResumed(ViewerSessionInfo),
    ViewerTelemetry(ViewerLiveTelemetry),
    ViewerVideoFrameReady,
    ViewerStillRefinement(StillRefinementFrame),
    ViewerCursorUpdate(CursorShapeUpdate),
    ViewerPrivacyState(PrivacyScreenStatus),
    ViewerDisplaysUpdated(Vec<DisplayDescriptor>),
    ViewerHostNotice(u8, String),
    ViewerDisconnected(String),
    HostOnlineProbeResult {
        id: String,
        online: bool,
        rtt_ms: Option<f32>,
        os: Option<String>,
        path_mode: Option<PathMode>,
        privacy_active: bool,
    },
    TunnelConnected(TunnelConnectedInfo),
    TunnelDisconnected(String),
    TunnelForwardAdded(GuiForwardEntry),
    TunnelForwardRemoved(u64),
    TunnelForwardError(String),
    TunnelSocks5State {
        active: bool,
        bind_addr: Option<String>,
        error: Option<String>,
    },
    TunnelExecChunk {
        is_stderr: bool,
        text: String,
    },
    TunnelExecFinished {
        exit_code: i32,
        error: Option<String>,
    },
    TunnelPtyStarted {
        pty_id: u64,
    },
    TunnelPtyRawBytes {
        pty_id: u64,
        bytes: Vec<u8>,
    },
    TunnelPtyExited {
        pty_id: u64,
        message: String,
    },
    TunnelFsListed(FsListResponse),
    TunnelFsOpResult {
        ok: bool,
        message: String,
    },
    TunnelRemoteUpdateResult(Result<String, String>),
    TunnelFileProgress {
        label: String,
        done: u64,
        total: u64,
    },
    TunnelFileFinished {
        ok: bool,
        message: String,
    },
    DesktopDropUploadResult {
        ok: bool,
        message: String,
    },
}

/// Sink implemented by any UI host (Tauri `AppHandle`, `winit::EventLoopProxy`, tests, CLI).
pub trait RuntimeEventSink: Send + Sync + 'static {
    fn emit(&self, event: RuntimeEvent) -> bool;
}

struct FnEventSink<F>(F);

impl<F> RuntimeEventSink for FnEventSink<F>
where
    F: Fn(RuntimeEvent) -> bool + Send + Sync + 'static,
{
    fn emit(&self, event: RuntimeEvent) -> bool {
        (self.0)(event)
    }
}

/// Cloneable, thread-safe runtime event publisher.
#[derive(Clone)]
pub struct RuntimeEventSender {
    sink: Arc<dyn RuntimeEventSink>,
}

impl RuntimeEventSender {
    pub fn new(sink: Arc<dyn RuntimeEventSink>) -> Self {
        Self { sink }
    }

    pub fn from_fn<F>(f: F) -> Self
    where
        F: Fn(RuntimeEvent) -> bool + Send + Sync + 'static,
    {
        Self {
            sink: Arc::new(FnEventSink(f)),
        }
    }

    pub fn send_event(&self, event: RuntimeEvent) -> bool {
        self.sink.emit(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn runtime_event_sender_dispatches_to_sink() {
        let count = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&count);
        let sender = RuntimeEventSender::from_fn(move |ev| {
            if matches!(ev, RuntimeEvent::HostLog(_)) {
                c.fetch_add(1, Ordering::Relaxed);
                true
            } else {
                false
            }
        });
        assert!(sender.send_event(RuntimeEvent::HostLog("ready".into())));
        assert!(!sender.send_event(RuntimeEvent::ViewerVideoFrameReady));
        assert_eq!(count.load(Ordering::Relaxed), 1);
    }
}
