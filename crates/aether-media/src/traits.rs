use std::ffi::c_void;
use std::sync::Arc;

use aether_protocol::control::DisplayDescriptor;
use aether_protocol::media::{BitDepth, ChromaSubsampling, VideoCodec};
use bytes::Bytes;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("hardware backend unavailable: {0}")]
    BackendUnavailable(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("capture/encode failure: {0}")]
    Pipeline(String),
}

struct OpaqueGpuFrameInner {
    ptr: usize,
    release_fn: Option<unsafe extern "C" fn(*mut c_void)>,
}

impl Drop for OpaqueGpuFrameInner {
    fn drop(&mut self) {
        if self.ptr != 0 {
            if let Some(release) = self.release_fn {
                unsafe { release(self.ptr as *mut c_void) };
            }
        }
    }
}

/// Reference-counted RAII wrapper around an OS GPU surface handle (`CVPixelBufferRef` /
/// `ID3D11Texture2D`) ensuring zero leaks even when obsolete frames are dropped before upload.
#[derive(Clone)]
pub struct OpaqueGpuFrame {
    inner: Arc<OpaqueGpuFrameInner>,
}

impl std::fmt::Debug for OpaqueGpuFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpaqueGpuFrame")
            .field("ptr", &format_args!("0x{:x}", self.inner.ptr))
            .finish()
    }
}

impl OpaqueGpuFrame {
    /// Wrap a retained raw OS GPU pointer together with its release callback.
    ///
    /// # Safety
    /// `ptr` must be a valid retained handle (e.g., via `CFRetain` / `AddRef`) that can safely
    /// be shared across threads and freed once by `release_fn` when the final clone drops.
    pub unsafe fn from_raw(ptr: usize, release_fn: unsafe extern "C" fn(*mut c_void)) -> Self {
        Self {
            inner: Arc::new(OpaqueGpuFrameInner {
                ptr,
                release_fn: Some(release_fn),
            }),
        }
    }

    /// Raw underlying OS handle pointer (valid for at least the lifetime of this `OpaqueGpuFrame`).
    pub fn as_ptr(&self) -> *mut c_void {
        self.inner.ptr as *mut c_void
    }
}

/// Platform-native GPU surface handle or planar decoded frame passed across capture/decode/render.
#[derive(Debug, Clone)]
pub enum NativeFrameHandle {
    /// macOS `CVPixelBufferRef` backed by `IOSurface` (zero-copy unified memory on Apple Silicon).
    MacCvPixelBuffer {
        frame: OpaqueGpuFrame,
        width: u32,
        height: u32,
        is_p010: bool,
    },
    /// Windows `ID3D11Texture2D` GPU texture.
    WinD3d11Texture { ptr: usize },
    /// Linux DMA-BUF file descriptor.
    LinuxDmaBuf { fd: i32 },
    /// 8-bit 4:2:0 semi-planar YUV (Y plane `width*height` bytes, interleaved UV plane `width*(height/2)` bytes).
    CpuNv12 {
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
        y_plane: Bytes,
        uv_plane: Bytes,
    },
    /// 10-bit 4:2:0 semi-planar YUV (Windows/macOS P010: top 10 bits in little-endian u16 samples).
    CpuP010 {
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
        y_plane: Bytes,
        uv_plane: Bytes,
    },
    /// Software / RGB fallback buffer (BGRA8).
    CpuBgra {
        width: u32,
        height: u32,
        stride: u32,
        data: Bytes,
    },
}

#[derive(Debug)]
pub struct CapturedFrame {
    pub display_id: u32,
    pub timestamp_us: u64,
    pub dirty_rect_count: u32,
    pub handle: NativeFrameHandle,
}

#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub frame_id: u32,
    pub display_id: u32,
    pub codec: VideoCodec,
    pub chroma: ChromaSubsampling,
    pub bit_depth: BitDepth,
    pub is_keyframe: bool,
    pub timestamp_us: u64,
    pub encode_us: u32,
    pub payload: Bytes,
}

#[derive(Debug, Clone, Copy)]
pub struct EncoderConfig {
    pub codec: VideoCodec,
    pub chroma: ChromaSubsampling,
    pub bit_depth: BitDepth,
    pub width: u32,
    pub height: u32,
    pub target_fps: u16,
    pub bitrate_kbps: u32,
    pub intra_refresh: bool,
    pub allow_still_rgb_refinement: bool,
}

/// Platform screen capturer (`ScreenCaptureKit` / `DXGI` / `PipeWire`).
pub trait ScreenCapturer: Send {
    fn list_displays(&self) -> Result<Vec<DisplayDescriptor>, MediaError>;
    fn next_frame(&mut self) -> Result<Option<CapturedFrame>, MediaError>;
}

/// Hardware-accelerated zero-latency video encoder (`VideoToolbox` / `NVENC` / `VA-API`).
pub trait VideoEncoder: Send {
    fn configure(&mut self, config: EncoderConfig) -> Result<(), MediaError>;
    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), MediaError>;
    fn force_keyframe(&mut self);
    fn encode(&mut self, frame: &CapturedFrame) -> Result<Option<EncodedFrame>, MediaError>;
}

/// Hardware-accelerated video decoder (`DXVA/NVDEC` / `VideoToolbox` / `MediaCodec`).
pub trait VideoDecoder: Send {
    fn decode(&mut self, frame: &EncodedFrame) -> Result<Option<NativeFrameHandle>, MediaError>;
}
