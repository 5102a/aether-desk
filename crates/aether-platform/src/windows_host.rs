//! Windows Host native backend:
//! - Multi-GPU aware DXGI Desktop Duplication (`IDXGIOutputDuplication`)
//! - GPU D3D11 VideoProcessor (`BGRA8 -> NV12` + aspect-preserving scaling) with CPU BT.709 fallback
//! - Media Foundation Hardware Async (NVENC / QSV / AMF) & Sync (Microsoft H.264) Video Encoder MFT
//! - Win32 `SendInput` normalized multi-monitor mouse & USB HID scancode keyboard injection
//! - `SetThreadExecutionState` keep-awake guard & `CreateMutexW` single-instance guard

use std::collections::BTreeSet;
use std::mem::{size_of, ManuallyDrop};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Once};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_media::qoi::{diff_dirty_rects_4bpp, encode_subrect_4bpp};
use aether_media::traits::{EncodedFrame, MediaError};
use aether_protocol::control::DisplayDescriptor;
use aether_protocol::input::{KeyState, MouseButton, PointerMoveDatagram, ReliableInputEvent};
use aether_protocol::media::{
    BitDepth, ChromaSubsampling, CursorShapeUpdate, StillPatchCodec, StillRefinementFrame,
    StillRefinementTile, VideoCodec,
};
use bytes::Bytes;
use tracing::{debug, info, warn};
use windows::core::{s, w, Interface, BOOL, GUID, HRESULT, PCSTR};
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE, HMODULE, HWND, LPARAM,
    RECT,
};
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, ID3D11VideoContext, ID3D11VideoContext1,
    ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_CONSTANT_BUFFER,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_READ,
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_MAP_WRITE_DISCARD, D3D11_RASTERIZER_DESC, D3D11_SDK_VERSION, D3D11_TEX2D_VPIV,
    D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC,
    D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VIEWPORT,
    D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_RGB_STUDIO_G2084_NONE_P2020,
    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_NV12, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_RATIONAL,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutput6, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX,
};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_PeakConstrainedVBR,
    CODECAPI_AVEncCommonMaxBitRate, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
    ICodecAPI, IMFActivate, IMFDXGIDeviceManager, IMFMediaEventGenerator, IMFSample, IMFTransform,
    METransformDrainComplete, METransformHaveOutput, METransformNeedInput,
    MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFMediaType_Video, MFNominalRange_16_235, MFSampleExtension_CleanPoint,
    MFStartup, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFVideoPrimaries_BT709, MFVideoTransFunc_709,
    MFVideoTransferMatrix_BT709, MFSTARTUP_NOSOCKET, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_LOCALMFT,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT, MF_E_NO_EVENTS_AVAILABLE,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY,
    MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION,
    MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_SA_D3D11_AWARE,
    MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetCursorInfo, GetIconInfo, GetSystemMetrics, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, SetForegroundWindow, ShowWindow, CURSORINFO,
    CURSOR_SHOWING, HICON, ICONINFO, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_RESTORE, SW_SHOW, WHEEL_DELTA,
    XBUTTON1, XBUTTON2,
};

use crate::hdr_tonemap::{
    compute_hdr_peak_ratio, sanitize_sdr_white_nits, sdr_white_level_raw_to_nits,
    tonemap_r10g10b10a2_row_to_bgra8, tonemap_scrgb_fp16_row_to_bgra8, HdrInputMode,
    DEFAULT_HDR_MAX_LUMINANCE_NITS, DEFAULT_SDR_WHITE_NITS, SCRGB_REFERENCE_NITS,
};
use crate::input_map::hid_to_windows_scancode;
use crate::windows_service::{
    is_running_as_system, sync_thread_to_input_desktop, DesktopSyncOutcome,
};
use crate::{InputInjector, PlatformError};

static HOST_MF_INIT: Once = Once::new();

fn ensure_host_mf() -> Result<(), MediaError> {
    let mut err_msg: Option<String> = None;
    HOST_MF_INIT.call_once(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) {
            err_msg = Some(format!("MFStartup failed: {e}"));
        }
    });
    if let Some(msg) = err_msg {
        return Err(MediaError::BackendUnavailable(msg));
    }
    Ok(())
}

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

fn codec_to_mf_guid(codec: VideoCodec) -> Result<GUID, MediaError> {
    match codec {
        VideoCodec::H264 => Ok(MFVideoFormat_H264),
        VideoCodec::Hevc => Ok(MFVideoFormat_HEVC),
        VideoCodec::Av1 => Err(MediaError::BackendUnavailable(
            "AV1 encoding is not yet wired in WinCapturePipeline".to_string(),
        )),
    }
}

/// RAII keep-awake guard preventing Windows display / system sleep while Host serves a session.
pub struct WinKeepAwakeGuard;

impl WinKeepAwakeGuard {
    pub fn acquire() -> Self {
        unsafe {
            let _ =
                SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        }
        info!("acquired Windows SetThreadExecutionState keep-awake");
        Self
    }
}

impl Drop for WinKeepAwakeGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

/// Named Win32 mutex preventing duplicate `AetherDesk.exe` GUI instances from colliding on the
/// same `EndpointId` on the relay server.
pub struct WinSingleInstanceGuard {
    handle: HANDLE,
}

unsafe impl Send for WinSingleInstanceGuard {}

impl WinSingleInstanceGuard {
    /// Returns `Ok(Some(guard))` if this process is the sole GUI instance, or `Ok(None)` if
    /// another `AetherDesk.exe` instance is already active in this user session.
    pub fn try_acquire() -> Result<Option<Self>, PlatformError> {
        unsafe {
            let handle = CreateMutexW(None, false, w!("Local\\AetherDeskGuiSingleInstance"))
                .map_err(|e| PlatformError::InputInjection(format!("CreateMutexW failed: {e}")))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return Ok(None);
            }
            Ok(Some(Self { handle }))
        }
    }

    /// Brings an existing `AetherDesk` top-level window in the current desktop to the foreground
    /// (restoring it if minimized) so double-clicking the app icon always gives visual feedback.
    pub fn focus_existing_window() -> bool {
        struct SearchState {
            current_pid: u32,
            found: Option<HWND>,
        }

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let state = &mut *(lparam.0 as *mut SearchState);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == state.current_pid {
                return BOOL(1);
            }
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, &mut buf);
            if len > 0 {
                let title = String::from_utf16_lossy(&buf[..len as usize]);
                if title.starts_with("AetherDesk") {
                    state.found = Some(hwnd);
                    return BOOL(0);
                }
            }
            BOOL(1)
        }

        unsafe {
            let mut state = SearchState {
                current_pid: GetCurrentProcessId(),
                found: None,
            };
            let _ = EnumWindows(
                Some(enum_proc),
                LPARAM(&mut state as *mut SearchState as isize),
            );
            if let Some(hwnd) = state.found {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                let _ = SetForegroundWindow(hwnd);
                return true;
            }
            false
        }
    }
}

impl Drop for WinSingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

// GetDesc and GetSystemMetrics use logical coordinates on a DPI-unaware thread.
// DXGI duplication always yields physical pixels. Restore the caller's context
// on every return so this does not change WebView or other worker settings.
struct PhysicalPixels {
    previous: DPI_AWARENESS_CONTEXT,
}

impl PhysicalPixels {
    fn enter() -> Self {
        Self {
            previous: unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            },
        }
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        if !self.previous.0.is_null() {
            unsafe {
                let _ = SetThreadDpiAwarenessContext(self.previous);
            }
        }
    }
}

struct DiscoveredDisplay {
    adapter_idx: u32,
    output_idx: u32,
    rect: RECT,
    name: String,
    is_primary: bool,
}

fn enumerate_dxgi_displays_raw() -> Vec<DiscoveredDisplay> {
    let _dpi = PhysicalPixels::enter();
    let mut found = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return found;
        };
        let mut a_idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(a_idx) {
            let mut o_idx = 0u32;
            while let Ok(output) = adapter.EnumOutputs(o_idx) {
                if let Ok(desc) = output.GetDesc() {
                    if desc.AttachedToDesktop.as_bool() {
                        let r = desc.DesktopCoordinates;
                        let w = (r.right - r.left).unsigned_abs();
                        let h = (r.bottom - r.top).unsigned_abs();
                        if w >= 64 && h >= 64 {
                            let is_primary = r.left == 0 && r.top == 0;
                            let raw_name = String::from_utf16_lossy(
                                &desc.DeviceName[..desc
                                    .DeviceName
                                    .iter()
                                    .position(|&c| c == 0)
                                    .unwrap_or(desc.DeviceName.len())],
                            );
                            found.push(DiscoveredDisplay {
                                adapter_idx: a_idx,
                                output_idx: o_idx,
                                rect: r,
                                name: if is_primary {
                                    format!("Windows Display ({raw_name}, Primary)")
                                } else {
                                    format!("Windows Display ({raw_name})")
                                },
                                is_primary,
                            });
                        }
                    }
                }
                o_idx += 1;
            }
            a_idx += 1;
        }
    }

    found.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.rect.left.cmp(&b.rect.left))
            .then_with(|| a.rect.top.cmp(&b.rect.top))
    });
    found
}

/// Enumerate all attached Windows desktop monitors via DXGI across all GPUs (e.g. RTX 4090 + iGPU).
pub fn list_displays() -> Vec<DisplayDescriptor> {
    let raw = enumerate_dxgi_displays_raw();
    raw.into_iter()
        .enumerate()
        .map(|(idx, d)| DisplayDescriptor {
            display_id: idx as u32,
            name: d.name,
            width: (d.rect.right - d.rect.left).unsigned_abs(),
            height: (d.rect.bottom - d.rect.top).unsigned_abs(),
            scale_factor_milli: 1000,
            refresh_hz: 60,
            is_virtual: false,
            is_primary: d.is_primary,
        })
        .collect()
}

fn find_adapter_and_output(
    display_id: u32,
) -> Result<(IDXGIAdapter1, IDXGIOutput1, RECT), MediaError> {
    let raw = enumerate_dxgi_displays_raw();
    let chosen = raw
        .get(display_id as usize)
        .or_else(|| raw.first())
        .ok_or_else(|| {
            MediaError::BackendUnavailable("no attached desktop displays found via DXGI".into())
        })?;
    let rect = chosen.rect;
    let adapter_idx = chosen.adapter_idx;
    let output_idx = chosen.output_idx;

    unsafe {
        let factory = CreateDXGIFactory1::<IDXGIFactory1>().map_err(|e| {
            MediaError::BackendUnavailable(format!("CreateDXGIFactory1 failed: {e}"))
        })?;
        let adapter = factory.EnumAdapters1(adapter_idx).map_err(|e| {
            MediaError::BackendUnavailable(format!("EnumAdapters1({adapter_idx}) failed: {e}"))
        })?;
        let output = adapter.EnumOutputs(output_idx).map_err(|e| {
            MediaError::BackendUnavailable(format!("EnumOutputs({output_idx}) failed: {e}"))
        })?;
        let output1 = output.cast::<IDXGIOutput1>().map_err(|e| {
            MediaError::BackendUnavailable(format!("cast IDXGIOutput1 failed: {e}"))
        })?;
        Ok((adapter, output1, rect))
    }
}

fn display_rect_for_id(display_id: u32) -> RECT {
    let raw = enumerate_dxgi_displays_raw();
    if let Some(d) = raw.get(display_id as usize).or_else(|| raw.first()) {
        return d.rect;
    }
    unsafe {
        RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN).max(1),
            bottom: GetSystemMetrics(SM_CYSCREEN).max(1),
        }
    }
}

/// Probe which Media Foundation video encoders (`Hevc`, `H264`) are available on this Windows PC.
pub fn probe_windows_hardware_encoders() -> Vec<VideoCodec> {
    if ensure_host_mf().is_err() {
        return vec![VideoCodec::H264];
    }
    let mut found = Vec::new();
    for codec in [VideoCodec::Hevc, VideoCodec::H264] {
        if has_encoder_mft(codec) {
            found.push(codec);
        }
    }
    if found.is_empty() {
        found.push(VideoCodec::H264);
    }
    found
}

fn has_encoder_mft(codec: VideoCodec) -> bool {
    let Ok(guid) = codec_to_mf_guid(codec) else {
        return false;
    };
    let output_type = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: guid,
    };
    let flags = MFT_ENUM_FLAG_HARDWARE
        | MFT_ENUM_FLAG_ASYNCMFT
        | MFT_ENUM_FLAG_SYNCMFT
        | MFT_ENUM_FLAG_LOCALMFT
        | MFT_ENUM_FLAG_SORTANDFILTER;
    unsafe {
        let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        let res = MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            None,
            Some(&output_type),
            &mut activates,
            &mut count,
        );
        if res.is_ok() && !activates.is_null() {
            let slice = std::slice::from_raw_parts_mut(activates, count as usize);
            for slot in slice.iter_mut() {
                let _ = slot.take();
            }
            CoTaskMemFree(Some(activates.cast()));
            return count > 0;
        }
    }
    false
}

// ============================================================================
// Windows SendInput Mouse & Keyboard Injector (Anti-Stuck-Key Guarded)
// ============================================================================

#[derive(Debug, Default)]
pub struct WinInputInjector {
    pressed_keys: BTreeSet<(u16, bool)>,
    left_down: bool,
    right_down: bool,
    middle_down: bool,
    last_desktop: String,
    last_desktop_sync: Option<Instant>,
}

impl WinInputInjector {
    fn sync_input_desktop(&mut self, force: bool) {
        let due = force
            || self
                .last_desktop_sync
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(80));
        if !due {
            return;
        }
        self.last_desktop_sync = Some(Instant::now());
        if let DesktopSyncOutcome::Switched { from, to } =
            sync_thread_to_input_desktop(&mut self.last_desktop)
        {
            info!(
                from = %from,
                to = %to,
                "switched WinInputInjector thread to active input desktop"
            );
        }
    }

    fn map_to_virtual_desk_abs(
        &mut self,
        display_id: u32,
        nx: f32,
        ny: f32,
    ) -> (i32, i32, i32, i32) {
        self.sync_input_desktop(false);
        let _dpi = PhysicalPixels::enter();
        let rect = display_rect_for_id(display_id);
        let disp_w = (rect.right - rect.left).max(1) as f64;
        let disp_h = (rect.bottom - rect.top).max(1) as f64;
        let px = rect.left as f64 + (nx.clamp(0.0, 1.0) as f64) * (disp_w - 1.0).max(0.0);
        let py = rect.top as f64 + (ny.clamp(0.0, 1.0) as f64) * (disp_h - 1.0).max(0.0);

        unsafe {
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN) as f64;
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN) as f64;
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as f64;
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as f64;

            let ax = (((px - vx) * 65535.0) / (vw - 1.0).max(1.0))
                .round()
                .clamp(0.0, 65535.0) as i32;
            let ay = (((py - vy) * 65535.0) / (vh - 1.0).max(1.0))
                .round()
                .clamp(0.0, 65535.0) as i32;
            (ax, ay, px.round() as i32, py.round() as i32)
        }
    }

    fn send_inputs(&mut self, inputs: &[INPUT]) {
        if inputs.is_empty() {
            return;
        }
        self.sync_input_desktop(false);
        unsafe {
            let sent = SendInput(inputs, size_of::<INPUT>() as i32);
            if sent == 0 {
                // Input desktop may have just transitioned (e.g. Default <-> Winlogon UAC/Lock);
                // immediately re-attach and retry once so the click/key is never lost.
                self.sync_input_desktop(true);
                let _ = SendInput(inputs, size_of::<INPUT>() as i32);
            }
        }
    }

    fn make_key_input(scancode: u16, extended: bool, pressed: bool) -> INPUT {
        let mut flags = KEYEVENTF_SCANCODE;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !pressed {
            flags |= KEYEVENTF_KEYUP;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: Default::default(),
                    wScan: scancode,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }
}

impl InputInjector for WinInputInjector {
    fn inject_pointer(&mut self, event: PointerMoveDatagram) -> Result<(), PlatformError> {
        let (dx, dy, px, py) =
            self.map_to_virtual_desk_abs(event.point.display_id, event.point.x, event.point.y);
        // Security boundary: remote controller cannot hover/activate the local-only Host Safety Orb.
        if crate::privacy::point_in_local_safety_orb(px, py) {
            return Ok(());
        }
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        self.send_inputs(&[input]);
        Ok(())
    }

    fn inject_reliable(&mut self, event: ReliableInputEvent) -> Result<(), PlatformError> {
        match event {
            ReliableInputEvent::MouseButton {
                point,
                button,
                state,
            } => {
                let is_down = state == KeyState::Pressed;
                let (dx, dy, px, py) =
                    self.map_to_virtual_desk_abs(point.display_id, point.x, point.y);
                // Security boundary: never allow remote mouse clicks inside the Host Safety Orb!
                if crate::privacy::point_in_local_safety_orb(px, py) {
                    return Ok(());
                }
                let (btn_flag, mouse_data) = match button {
                    MouseButton::Left => {
                        self.left_down = is_down;
                        (
                            if is_down {
                                MOUSEEVENTF_LEFTDOWN
                            } else {
                                MOUSEEVENTF_LEFTUP
                            },
                            0,
                        )
                    }
                    MouseButton::Right => {
                        self.right_down = is_down;
                        (
                            if is_down {
                                MOUSEEVENTF_RIGHTDOWN
                            } else {
                                MOUSEEVENTF_RIGHTUP
                            },
                            0,
                        )
                    }
                    MouseButton::Middle => {
                        self.middle_down = is_down;
                        (
                            if is_down {
                                MOUSEEVENTF_MIDDLEDOWN
                            } else {
                                MOUSEEVENTF_MIDDLEUP
                            },
                            0,
                        )
                    }
                    MouseButton::Back => (
                        if is_down {
                            MOUSEEVENTF_XDOWN
                        } else {
                            MOUSEEVENTF_XUP
                        },
                        XBUTTON1 as u32,
                    ),
                    MouseButton::Forward => (
                        if is_down {
                            MOUSEEVENTF_XDOWN
                        } else {
                            MOUSEEVENTF_XUP
                        },
                        XBUTTON2 as u32,
                    ),
                };
                let input = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx,
                            dy,
                            mouseData: mouse_data,
                            dwFlags: MOUSEEVENTF_MOVE
                                | MOUSEEVENTF_ABSOLUTE
                                | MOUSEEVENTF_VIRTUALDESK
                                | btn_flag,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                self.send_inputs(&[input]);
            }
            ReliableInputEvent::MouseWheel {
                delta_x,
                delta_y,
                pixel_precise,
                ..
            } => {
                let scale = if pixel_precise {
                    4.0_f32
                } else {
                    WHEEL_DELTA as f32
                };
                let mut inputs = Vec::with_capacity(2);
                if delta_y.abs() > 0.001 {
                    let amount = (delta_y * scale).round() as i32;
                    let amount = if amount == 0 {
                        if delta_y > 0.0 {
                            30
                        } else {
                            -30
                        }
                    } else {
                        amount
                    };
                    inputs.push(INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouseData: amount as u32,
                                dwFlags: MOUSEEVENTF_WHEEL,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    });
                }
                if delta_x.abs() > 0.001 {
                    let amount = (delta_x * scale).round() as i32;
                    let amount = if amount == 0 {
                        if delta_x > 0.0 {
                            30
                        } else {
                            -30
                        }
                    } else {
                        amount
                    };
                    inputs.push(INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouseData: amount as u32,
                                dwFlags: MOUSEEVENTF_HWHEEL,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    });
                }
                self.send_inputs(&inputs);
            }
            ReliableInputEvent::Key { hid_usage, state } => {
                if let Some((sc, ext)) = hid_to_windows_scancode(hid_usage) {
                    let pressed = state == KeyState::Pressed;
                    if pressed {
                        self.pressed_keys.insert((sc, ext));
                    } else {
                        self.pressed_keys.remove(&(sc, ext));
                    }
                    self.send_inputs(&[Self::make_key_input(sc, ext, pressed)]);
                }
            }
            ReliableInputEvent::ReleaseAllKeys => {
                self.release_all_keys()?;
            }
        }
        Ok(())
    }

    fn release_all_keys(&mut self) -> Result<(), PlatformError> {
        let mut inputs = Vec::new();
        for (sc, ext) in std::mem::take(&mut self.pressed_keys) {
            inputs.push(Self::make_key_input(sc, ext, false));
        }
        if self.left_down {
            self.left_down = false;
            inputs.push(INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: MOUSEEVENTF_LEFTUP,
                        ..Default::default()
                    },
                },
            });
        }
        if self.right_down {
            self.right_down = false;
            inputs.push(INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: MOUSEEVENTF_RIGHTUP,
                        ..Default::default()
                    },
                },
            });
        }
        if self.middle_down {
            self.middle_down = false;
            inputs.push(INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: MOUSEEVENTF_MIDDLEUP,
                        ..Default::default()
                    },
                },
            });
        }
        self.send_inputs(&inputs);
        Ok(())
    }
}

// ============================================================================
// Windows HDR Detection, SDRWhiteLevel Query & Zero-Copy D3D11 GPU Tone-Mapper
// ============================================================================

#[derive(Debug, Clone)]
struct DisplayHdrMeta {
    gdi_device_name: [u16; 32],
    gdi_name: String,
    is_hdr: bool,
    color_space_raw: i32,
    sdr_white_raw: u32,
    sdr_white_nits: f32,
    max_luminance_nits: f32,
}

fn utf16z_slice(buf: &[u16]) -> &[u16] {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    &buf[..end]
}

/// Query Windows' live per-monitor "SDR Content Brightness" setting (`DISPLAYCONFIG_SDR_WHITE_LEVEL`)
/// matching `gdi_device_name` (e.g. `\\.\DISPLAY1`).
/// Returns `(raw_level, sdr_white_nits)` where `raw_level == 1000` means `80 nits` (`3000 == 240 nits`).
unsafe fn query_sdr_white_level_nits(gdi_device_name: &[u16; 32]) -> (u32, f32) {
    let target_name = utf16z_slice(gdi_device_name);
    if target_name.is_empty() {
        return (0, DEFAULT_SDR_WHITE_NITS);
    }

    let mut num_paths = 0u32;
    let mut num_modes = 0u32;
    if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes)
        != ERROR_SUCCESS
        || num_paths == 0
    {
        return (0, DEFAULT_SDR_WHITE_NITS);
    }

    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); num_paths as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); num_modes.max(1) as usize];
    if QueryDisplayConfig(
        QDC_ONLY_ACTIVE_PATHS,
        &mut num_paths,
        paths.as_mut_ptr(),
        &mut num_modes,
        modes.as_mut_ptr(),
        None,
    ) != ERROR_SUCCESS
    {
        return (0, DEFAULT_SDR_WHITE_NITS);
    }
    paths.truncate(num_paths as usize);

    for path in &paths {
        let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        if DisplayConfigGetDeviceInfo(&mut src_name.header) != 0 {
            continue;
        }
        if utf16z_slice(&src_name.viewGdiDeviceName) != target_name {
            continue;
        }

        // CRITICAL: `GET_SDR_WHITE_LEVEL` is queried on the TARGET adapter/id, not source.
        let mut sdr_level = DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            },
            SDRWhiteLevel: 0,
        };
        if DisplayConfigGetDeviceInfo(&mut sdr_level.header) == 0 && sdr_level.SDRWhiteLevel >= 500
        {
            return (
                sdr_level.SDRWhiteLevel,
                sdr_white_level_raw_to_nits(sdr_level.SDRWhiteLevel),
            );
        }
    }

    (0, DEFAULT_SDR_WHITE_NITS)
}

/// Inspect `IDXGIOutput6::GetDesc1()` + Win32 `DisplayConfig` to discover whether the captured
/// monitor currently has Windows HDR enabled, its exact `SDRWhiteLevel`, and peak luminance.
unsafe fn query_output_hdr_meta(output1: &IDXGIOutput1) -> DisplayHdrMeta {
    let mut gdi_device_name = [0u16; 32];
    if let Ok(desc) = output1.GetDesc() {
        gdi_device_name = desc.DeviceName;
    }

    let mut is_hdr = false;
    let mut color_space_raw = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709.0;
    let mut max_luminance_nits = DEFAULT_HDR_MAX_LUMINANCE_NITS;

    if let Ok(output6) = output1.cast::<IDXGIOutput6>() {
        if let Ok(desc1) = output6.GetDesc1() {
            gdi_device_name = desc1.DeviceName;
            color_space_raw = desc1.ColorSpace.0;
            is_hdr = desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
                || desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709
                || desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_STUDIO_G2084_NONE_P2020;
            if desc1.MaxLuminance.is_finite() && desc1.MaxLuminance > 100.0 {
                max_luminance_nits = desc1.MaxLuminance;
            }
        }
    }

    let gdi_name = String::from_utf16_lossy(utf16z_slice(&gdi_device_name));
    let (sdr_white_raw, sdr_white_nits) = query_sdr_white_level_nits(&gdi_device_name);

    DisplayHdrMeta {
        gdi_device_name,
        gdi_name,
        is_hdr,
        color_space_raw,
        sdr_white_raw,
        sdr_white_nits,
        max_luminance_nits,
    }
}

/// Acquire `IDXGIOutputDuplication` via `IDXGIOutput5::DuplicateOutput1` requesting native scRGB
/// FP16 (`DXGI_FORMAT_R16G16B16A16_FLOAT`) on HDR monitors so Windows DWM does NOT clip/overexpose
/// HDR desktops down to 8-bit `BGRA8` before we tone-map them. Falls back cleanly to legacy
/// `IDXGIOutput1::DuplicateOutput` if `IDXGIOutput5` is unavailable.
unsafe fn duplicate_output_hdr_aware(
    output1: &IDXGIOutput1,
    d3d_device: &ID3D11Device,
    output_is_hdr: bool,
) -> windows::core::Result<IDXGIOutputDuplication> {
    if let Ok(output5) = output1.cast::<IDXGIOutput5>() {
        let formats: &[DXGI_FORMAT] = if output_is_hdr {
            &[
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                DXGI_FORMAT_B8G8R8A8_UNORM,
            ]
        } else {
            &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM]
        };
        match output5.DuplicateOutput1(d3d_device, 0, formats) {
            Ok(dupl) => return Ok(dupl),
            Err(e) => {
                debug!(
                    error = %e,
                    output_is_hdr,
                    "IDXGIOutput5::DuplicateOutput1 failed; falling back to IDXGIOutput1::DuplicateOutput"
                );
            }
        }
    }
    output1.DuplicateOutput(d3d_device)
}

const HDR_TONEMAP_HLSL: &str = r#"
Texture2D<float4> srcTex : register(t0);

cbuffer TonemapParams : register(b0) {
    float scrgbScale;
    float invSdrWhite;
    float hdrPeak;
    uint inputMode;
};

float4 vs_main(uint vid : SV_VertexID) : SV_Position {
    float2 uv = float2((vid << 1) & 2, vid & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float3 pq_to_linear_nits(float3 pq) {
    const float m1_inv = 1.0 / 0.1593017578125;
    const float m2_inv = 1.0 / 78.84375;
    const float c1 = 0.8359375;
    const float c2 = 18.8515625;
    const float c3 = 18.6875;
    float3 v = saturate(pq);
    float3 p = pow(max(v, 0.0), m2_inv);
    float3 num = max(p - c1, 0.0);
    float3 den = max(c2 - c3 * p, 1e-6);
    return 10000.0 * pow(num / den, m1_inv);
}

float3 rec2020_to_rec709(float3 rgb) {
    return float3(
         1.6604910 * rgb.r - 0.5876411 * rgb.g - 0.0728499 * rgb.b,
        -0.1245505 * rgb.r + 1.1328999 * rgb.g - 0.0083494 * rgb.b,
        -0.0181508 * rgb.r - 0.1005789 * rgb.g + 1.1187297 * rgb.b
    );
}

float tonemap_shoulder(float x, float peak) {
    const float knee = 0.88;
    if (x <= knee) {
        return max(x, 0.0);
    }
    const float m = 1.0 - knee;
    float p = max(peak - knee, m + 0.05);
    float t = x - knee;
    float k = (p - m) / (m * p);
    return saturate(knee + t / (1.0 + k * t));
}

float3 linear_to_srgb(float3 c) {
    float3 x = saturate(c);
    float3 lo = 12.92 * x;
    float3 hi = 1.055 * pow(max(x, 1e-7), 1.0 / 2.4) - 0.055;
    return (x <= 0.0031308) ? lo : hi;
}

float4 ps_main(float4 pos : SV_Position) : SV_Target {
    float3 c = srcTex.Load(int3(int2(pos.xy), 0)).rgb;

    // Guard against NaN / ±Inf from scRGB FP16 surfaces.
    c = (c == c) ? clamp(c, -65504.0, 65504.0) : float3(0.0, 0.0, 0.0);

    if (inputMode == 0u) {
        return float4(saturate(c), 1.0);
    }

    if (inputMode == 1u) {
        // Windows DWM scRGB linear FP16 (1.0 = 80 nits, Rec.709 primaries)
        c = c * scrgbScale;
    } else {
        // Exclusive fullscreen HDR10 ST.2084 PQ Rec.2020
        float3 lin2020 = pq_to_linear_nits(c);
        c = rec2020_to_rec709(lin2020) * invSdrWhite;
    }

    // Softly map negative wide-gamut Rec.709 channels toward luminance Y without hue inversion.
    float y = dot(c, float3(0.2126, 0.7152, 0.0722));
    if (y <= 0.0) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    float minCh = min(c.r, min(c.g, c.b));
    if (minCh < 0.0) {
        float blend = y / (y - minCh);
        c = y + (c - y) * blend;
    }
    c = max(c, 0.0);

    // Hue-preserving C1 max-RGB highlight shoulder.
    float maxCh = max(c.r, max(c.g, c.b));
    if (maxCh > 0.88) {
        float mapped = tonemap_shoulder(maxCh, hdrPeak);
        c *= (mapped / maxCh);
    }

    return float4(linear_to_srgb(c), 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct HdrTonemapCb {
    scrgb_scale: f32,
    inv_sdr_white: f32,
    hdr_peak: f32,
    input_mode: u32,
}

type D3DCompileFn = unsafe extern "system" fn(
    *const std::ffi::c_void,
    usize,
    PCSTR,
    *const std::ffi::c_void,
    *const std::ffi::c_void,
    PCSTR,
    PCSTR,
    u32,
    u32,
    *mut Option<ID3DBlob>,
    *mut Option<ID3DBlob>,
) -> HRESULT;

unsafe fn compile_hlsl_dynamic(
    source: &str,
    entry: PCSTR,
    target: PCSTR,
) -> Result<Vec<u8>, String> {
    let module = windows::Win32::System::LibraryLoader::LoadLibraryW(w!("d3dcompiler_47.dll"))
        .map_err(|e| format!("LoadLibraryW(d3dcompiler_47.dll) failed: {e}"))?;
    let proc = windows::Win32::System::LibraryLoader::GetProcAddress(module, s!("D3DCompile"))
        .ok_or_else(|| "GetProcAddress(D3DCompile) returned null".to_string())?;
    let d3d_compile: D3DCompileFn = std::mem::transmute(proc);

    let mut code_blob: Option<ID3DBlob> = None;
    let mut err_blob: Option<ID3DBlob> = None;
    let hr = d3d_compile(
        source.as_ptr().cast(),
        source.len(),
        s!("aether_hdr_tonemap.hlsl"),
        std::ptr::null(),
        std::ptr::null(),
        entry,
        target,
        1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
        0,
        &mut code_blob,
        &mut err_blob,
    );
    if hr.is_err() {
        let err_msg = err_blob
            .as_ref()
            .map(|b| {
                let ptr = b.GetBufferPointer().cast::<u8>();
                let len = b.GetBufferSize();
                if ptr.is_null() || len == 0 {
                    String::new()
                } else {
                    String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned()
                }
            })
            .unwrap_or_default();
        return Err(format!("D3DCompile failed ({hr:?}): {err_msg}"));
    }
    let blob = code_blob.ok_or_else(|| "D3DCompile returned null bytecode blob".to_string())?;
    let ptr = blob.GetBufferPointer().cast::<u8>();
    let len = blob.GetBufferSize();
    if ptr.is_null() || len == 0 {
        return Err("D3DCompile produced empty bytecode".to_string());
    }
    Ok(std::slice::from_raw_parts(ptr, len).to_vec())
}

/// Zero-copy D3D11 GPU HDR-to-SDR tone-mapper (`R16G16B16A16_FLOAT` / `R10G10B10A2_UNORM`
/// -> VRAM `B8G8R8A8_UNORM`). Runs in `< 0.05 ms` at 4K with zero PCIe readback.
struct D3D11HdrToneMapper {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    rasterizer: ID3D11RasterizerState,
    out_tex: Option<ID3D11Texture2D>,
    out_rtv: Option<ID3D11RenderTargetView>,
    out_w: u32,
    out_h: u32,
}

impl D3D11HdrToneMapper {
    unsafe fn new(d3d_device: &ID3D11Device) -> Result<Self, String> {
        let vs_bc = compile_hlsl_dynamic(HDR_TONEMAP_HLSL, s!("vs_main"), s!("vs_4_0"))?;
        let ps_bc = compile_hlsl_dynamic(HDR_TONEMAP_HLSL, s!("ps_main"), s!("ps_4_0"))?;

        let mut vs: Option<ID3D11VertexShader> = None;
        d3d_device
            .CreateVertexShader(&vs_bc, None, Some(&mut vs))
            .map_err(|e| format!("CreateVertexShader failed: {e}"))?;
        let vs = vs.ok_or_else(|| "CreateVertexShader returned null".to_string())?;

        let mut ps: Option<ID3D11PixelShader> = None;
        d3d_device
            .CreatePixelShader(&ps_bc, None, Some(&mut ps))
            .map_err(|e| format!("CreatePixelShader failed: {e}"))?;
        let ps = ps.ok_or_else(|| "CreatePixelShader returned null".to_string())?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<HdrTonemapCb>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cb: Option<ID3D11Buffer> = None;
        d3d_device
            .CreateBuffer(&cb_desc, None, Some(&mut cb))
            .map_err(|e| format!("CreateBuffer(HDR cbuffer) failed: {e}"))?;
        let cb = cb.ok_or_else(|| "CreateBuffer returned null".to_string())?;

        let rast_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            FrontCounterClockwise: false.into(),
            DepthBias: 0,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: 0.0,
            DepthClipEnable: false.into(),
            ScissorEnable: false.into(),
            MultisampleEnable: false.into(),
            AntialiasedLineEnable: false.into(),
        };
        let mut rasterizer: Option<ID3D11RasterizerState> = None;
        d3d_device
            .CreateRasterizerState(&rast_desc, Some(&mut rasterizer))
            .map_err(|e| format!("CreateRasterizerState failed: {e}"))?;
        let rasterizer =
            rasterizer.ok_or_else(|| "CreateRasterizerState returned null".to_string())?;

        Ok(Self {
            vs,
            ps,
            cb,
            rasterizer,
            out_tex: None,
            out_rtv: None,
            out_w: 0,
            out_h: 0,
        })
    }

    unsafe fn ensure_target(
        &mut self,
        d3d_device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        if self.out_tex.is_some() && self.out_w == width && self.out_h == height {
            return Ok(());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        d3d_device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .map_err(|e| format!("CreateTexture2D(HDR BGRA RT) failed: {e}"))?;
        let tex = tex.ok_or_else(|| "null HDR BGRA RT".to_string())?;

        let mut rtv: Option<ID3D11RenderTargetView> = None;
        d3d_device
            .CreateRenderTargetView(&tex, None, Some(&mut rtv))
            .map_err(|e| format!("CreateRenderTargetView(HDR BGRA) failed: {e}"))?;
        let rtv = rtv.ok_or_else(|| "null HDR BGRA RTV".to_string())?;

        self.out_tex = Some(tex);
        self.out_rtv = Some(rtv);
        self.out_w = width;
        self.out_h = height;
        Ok(())
    }

    unsafe fn tonemap(
        &mut self,
        d3d_device: &ID3D11Device,
        d3d_context: &ID3D11DeviceContext,
        src_tex: &ID3D11Texture2D,
        spec: HdrTonemapSpec,
    ) -> Result<ID3D11Texture2D, String> {
        let HdrTonemapSpec {
            width,
            height,
            mode,
            sdr_white_nits,
            max_luminance_nits,
            ..
        } = spec;
        self.ensure_target(d3d_device, width, height)?;

        let mut srv: Option<ID3D11ShaderResourceView> = None;
        d3d_device
            .CreateShaderResourceView(src_tex, None, Some(&mut srv))
            .map_err(|e| format!("CreateShaderResourceView(HDR src) failed: {e}"))?;
        let srv = srv.ok_or_else(|| "null HDR src SRV".to_string())?;

        let sdr = sanitize_sdr_white_nits(sdr_white_nits);
        let params = HdrTonemapCb {
            scrgb_scale: SCRGB_REFERENCE_NITS / sdr,
            inv_sdr_white: 1.0 / sdr,
            hdr_peak: compute_hdr_peak_ratio(sdr, max_luminance_nits),
            input_mode: mode as u32,
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        d3d_context
            .Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
            .map_err(|e| format!("Map(HDR cbuffer) failed: {e}"))?;
        std::ptr::copy_nonoverlapping(
            (&params as *const HdrTonemapCb).cast::<u8>(),
            mapped.pData.cast::<u8>(),
            size_of::<HdrTonemapCb>(),
        );
        d3d_context.Unmap(&self.cb, 0);

        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let rtv = self
            .out_rtv
            .as_ref()
            .ok_or_else(|| "missing HDR BGRA RTV".to_string())?;

        d3d_context.IASetInputLayout(None);
        d3d_context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        d3d_context.RSSetState(&self.rasterizer);
        d3d_context.RSSetViewports(Some(&[vp]));
        d3d_context.OMSetBlendState(None, None, 0xFFFF_FFFF);
        d3d_context.OMSetDepthStencilState(None, 0);
        d3d_context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        d3d_context.VSSetShader(&self.vs, None);
        d3d_context.PSSetShader(&self.ps, None);
        d3d_context.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        d3d_context.PSSetShaderResources(0, Some(&[Some(srv)]));
        d3d_context.Draw(3, 0);

        // Immediately unbind SRV and RTV to release the DXGI acquisition texture before
        // `ReleaseFrame()` and avoid hazards when `ID3D11VideoProcessor` reads `out_tex`.
        d3d_context.PSSetShaderResources(0, Some(&[None]));
        d3d_context.OMSetRenderTargets(Some(&[None]), None);

        self.out_tex
            .clone()
            .ok_or_else(|| "missing HDR BGRA texture".to_string())
    }
}

/// CPU fallback tone-mapper used only if `d3dcompiler_47.dll` is unavailable on a stripped Windows build.
#[derive(Default)]
struct CpuHdrToneMapperFallback {
    src_staging: Option<ID3D11Texture2D>,
    src_fmt: DXGI_FORMAT,
    out_gpu: Option<ID3D11Texture2D>,
    w: u32,
    h: u32,
    bgra_buf: Vec<u8>,
}

#[derive(Clone, Copy)]
struct HdrTonemapSpec {
    width: u32,
    height: u32,
    src_fmt: DXGI_FORMAT,
    mode: HdrInputMode,
    sdr_white_nits: f32,
    max_luminance_nits: f32,
}

impl CpuHdrToneMapperFallback {
    unsafe fn tonemap(
        &mut self,
        d3d_device: &ID3D11Device,
        d3d_context: &ID3D11DeviceContext,
        src_tex: &ID3D11Texture2D,
        spec: HdrTonemapSpec,
    ) -> Result<ID3D11Texture2D, String> {
        let HdrTonemapSpec {
            width,
            height,
            src_fmt,
            mode,
            sdr_white_nits,
            max_luminance_nits,
        } = spec;
        if self.src_staging.is_none()
            || self.w != width
            || self.h != height
            || self.src_fmt != src_fmt
        {
            let st_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: src_fmt,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut st: Option<ID3D11Texture2D> = None;
            d3d_device
                .CreateTexture2D(&st_desc, None, Some(&mut st))
                .map_err(|e| format!("CreateTexture2D(HDR CPU staging) failed: {e}"))?;
            self.src_staging = st;

            let gpu_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut gpu: Option<ID3D11Texture2D> = None;
            d3d_device
                .CreateTexture2D(&gpu_desc, None, Some(&mut gpu))
                .map_err(|e| format!("CreateTexture2D(HDR CPU->GPU BGRA) failed: {e}"))?;
            self.out_gpu = gpu;
            self.w = width;
            self.h = height;
            self.src_fmt = src_fmt;
            self.bgra_buf
                .resize((width as usize) * (height as usize) * 4, 0);
        }

        let staging = self
            .src_staging
            .as_ref()
            .ok_or_else(|| "null HDR CPU staging".to_string())?;
        let out_gpu = self
            .out_gpu
            .as_ref()
            .ok_or_else(|| "null HDR CPU->GPU BGRA".to_string())?;

        d3d_context.CopyResource(staging, src_tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        d3d_context
            .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("Map(HDR CPU staging) failed: {e}"))?;

        let pitch = mapped.RowPitch as usize;
        let w = width as usize;
        let h = height as usize;
        let dst_stride = w * 4;
        let src_ptr = mapped.pData.cast::<u8>();
        for y in 0..h {
            let src_row = std::slice::from_raw_parts(src_ptr.add(y * pitch), pitch);
            let dst_row = &mut self.bgra_buf[y * dst_stride..(y + 1) * dst_stride];
            if src_fmt == DXGI_FORMAT_R16G16B16A16_FLOAT {
                tonemap_scrgb_fp16_row_to_bgra8(
                    src_row,
                    dst_row,
                    w,
                    sdr_white_nits,
                    max_luminance_nits,
                );
            } else {
                tonemap_r10g10b10a2_row_to_bgra8(
                    src_row,
                    dst_row,
                    w,
                    mode == HdrInputMode::Hdr10PqRec2020,
                    sdr_white_nits,
                    max_luminance_nits,
                );
            }
        }
        d3d_context.Unmap(staging, 0);

        d3d_context.UpdateSubresource(
            out_gpu,
            0,
            None,
            self.bgra_buf.as_ptr().cast(),
            dst_stride as u32,
            0,
        );
        Ok(out_gpu.clone())
    }
}

// ============================================================================
// Windows DXGI Desktop Duplication + D3D11 VideoProcessor + MF Encoder Pipeline
// ============================================================================

const NV12_GPU_RING_LEN: usize = 3;

struct GpuBgraToNv12 {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    nv12_ring: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    ring_idx: usize,
    nv12_staging: Option<ID3D11Texture2D>,
    dst_w: u32,
    dst_h: u32,
}

impl GpuBgraToNv12 {
    unsafe fn new(
        d3d_device: &ID3D11Device,
        d3d_context: &ID3D11DeviceContext,
        src_size: (u32, u32),
        dst_size: (u32, u32),
        fps: u32,
        allocate_staging: bool,
    ) -> Result<Self, String> {
        let (src_w, src_h) = src_size;
        let (dst_w, dst_h) = dst_size;
        let video_device: ID3D11VideoDevice = d3d_device
            .cast()
            .map_err(|e| format!("cast ID3D11VideoDevice failed: {e}"))?;
        let video_context: ID3D11VideoContext = d3d_context
            .cast()
            .map_err(|e| format!("cast ID3D11VideoContext failed: {e}"))?;

        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: fps,
                Denominator: 1,
            },
            InputWidth: src_w,
            InputHeight: src_h,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: fps,
                Denominator: 1,
            },
            OutputWidth: dst_w,
            OutputHeight: dst_h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let enumerator = video_device
            .CreateVideoProcessorEnumerator(&content_desc)
            .map_err(|e| format!("CreateVideoProcessorEnumerator failed: {e}"))?;
        let processor = video_device
            .CreateVideoProcessor(&enumerator, 0)
            .map_err(|e| format!("CreateVideoProcessor failed: {e}"))?;

        // Disable driver "auto video enhancement" (dynamic contrast / adaptive brightness)
        // and lock exact color conversion: full-range sRGB/BT.709 RGB -> BT.709 studio-range NV12
        // matching our wgpu BT.709 limited-range decoder shader bit-for-bit.
        video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
        if let Ok(vc1) = video_context.cast::<ID3D11VideoContext1>() {
            vc1.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            vc1.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
        }

        let rt_desc = D3D11_TEXTURE2D_DESC {
            Width: dst_w,
            Height: dst_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let out_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };

        let mut nv12_ring = Vec::with_capacity(NV12_GPU_RING_LEN);
        for _ in 0..NV12_GPU_RING_LEN {
            let mut nv12_rt: Option<ID3D11Texture2D> = None;
            d3d_device
                .CreateTexture2D(&rt_desc, None, Some(&mut nv12_rt))
                .map_err(|e| format!("CreateTexture2D NV12 RT failed: {e}"))?;
            let nv12_rt = nv12_rt.ok_or_else(|| "null NV12 RT texture".to_string())?;

            let mut nv12_out_view: Option<ID3D11VideoProcessorOutputView> = None;
            video_device
                .CreateVideoProcessorOutputView(
                    &nv12_rt,
                    &enumerator,
                    &out_view_desc,
                    Some(&mut nv12_out_view),
                )
                .map_err(|e| format!("CreateVideoProcessorOutputView failed: {e}"))?;
            let nv12_out_view = nv12_out_view.ok_or_else(|| "null NV12 output view".to_string())?;
            nv12_ring.push((nv12_rt, nv12_out_view));
        }

        let nv12_staging = if allocate_staging {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: dst_w,
                Height: dst_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            d3d_device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .map_err(|e| format!("CreateTexture2D NV12 staging failed: {e}"))?;
            Some(staging.ok_or_else(|| "null NV12 staging texture".to_string())?)
        } else {
            None
        };

        Ok(Self {
            video_device,
            video_context,
            enumerator,
            processor,
            nv12_ring,
            ring_idx: 0,
            nv12_staging,
            dst_w,
            dst_h,
        })
    }

    /// Zero-copy GPU-only `BGRA8 -> NV12` conversion into the next ring render-target texture.
    /// The returned `ID3D11Texture2D` stays entirely in VRAM for direct `MFCreateDXGISurfaceBuffer`
    /// submission into NVENC/QSV/AMF without any PCIe readback or CPU copy.
    unsafe fn blt_to_gpu_surface(
        &mut self,
        src_bgra: &ID3D11Texture2D,
    ) -> Result<ID3D11Texture2D, String> {
        let in_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        let mut in_view: Option<ID3D11VideoProcessorInputView> = None;
        self.video_device
            .CreateVideoProcessorInputView(
                src_bgra,
                &self.enumerator,
                &in_view_desc,
                Some(&mut in_view),
            )
            .map_err(|e| format!("CreateVideoProcessorInputView failed: {e}"))?;
        let in_view = in_view.ok_or_else(|| "null video processor input view".to_string())?;

        let slot = self.ring_idx % self.nv12_ring.len();
        self.ring_idx = self.ring_idx.wrapping_add(1);
        let (nv12_rt, nv12_out_view) = &self.nv12_ring[slot];

        let streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: ManuallyDrop::new(Some(in_view)),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        }];
        let blt_res =
            self.video_context
                .VideoProcessorBlt(&self.processor, nv12_out_view, 0, &streams);
        let [stream] = streams;
        let _ = ManuallyDrop::into_inner(stream.pInputSurface);
        blt_res.map_err(|e| format!("VideoProcessorBlt failed: {e}"))?;

        Ok(nv12_rt.clone())
    }

    unsafe fn convert_to_cpu(
        &mut self,
        d3d_device: &ID3D11Device,
        d3d_context: &ID3D11DeviceContext,
        src_bgra: &ID3D11Texture2D,
        nv12_out: &mut Vec<u8>,
    ) -> Result<(), String> {
        let nv12_rt = self.blt_to_gpu_surface(src_bgra)?;
        if self.nv12_staging.is_none() {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: self.dst_w,
                Height: self.dst_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            d3d_device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .map_err(|e| format!("CreateTexture2D NV12 staging failed: {e}"))?;
            self.nv12_staging = staging;
        }
        let staging = self
            .nv12_staging
            .as_ref()
            .ok_or_else(|| "null NV12 staging texture".to_string())?;
        d3d_context.CopyResource(staging, &nv12_rt);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        d3d_context
            .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("NV12 staging Map failed: {e}"))?;

        let w = self.dst_w as usize;
        let h = self.dst_h as usize;
        let pitch = mapped.RowPitch as usize;
        let needed = w * h * 3 / 2;
        nv12_out.resize(needed, 0);
        let src_ptr = mapped.pData.cast::<u8>();

        // Copy tightly packed Y plane (stride == dst_w)
        for row in 0..h {
            let src_row = std::slice::from_raw_parts(src_ptr.add(row * pitch), w);
            nv12_out[row * w..(row + 1) * w].copy_from_slice(src_row);
        }
        // Copy tightly packed UV plane (stride == dst_w, height == dst_h / 2)
        let uv_base_src = src_ptr.add(h * pitch);
        let uv_base_dst = w * h;
        for row in 0..(h / 2) {
            let src_row = std::slice::from_raw_parts(uv_base_src.add(row * pitch), w);
            nv12_out[uv_base_dst + row * w..uv_base_dst + (row + 1) * w].copy_from_slice(src_row);
        }

        d3d_context.Unmap(staging, 0);
        Ok(())
    }
}

/// CPU BT.709 `BGRA8 -> NV12` conversion (with nearest scaling) used as fallback if D3D11
/// VideoProcessor is unavailable on a virtual or legacy display adapter.
fn cpu_bgra_to_nv12_scaled(
    bgra: &[u8],
    bgra_pitch: usize,
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    nv12_out: &mut Vec<u8>,
) {
    nv12_out.resize(dst_w * dst_h * 3 / 2, 0);
    let (y_plane, uv_plane) = nv12_out.split_at_mut(dst_w * dst_h);

    for dy in 0..dst_h {
        let sy = (dy * src_h) / dst_h;
        let row_off = sy * bgra_pitch;
        let y_row = &mut y_plane[dy * dst_w..(dy + 1) * dst_w];
        for (dx, y_pixel) in y_row.iter_mut().enumerate().take(dst_w) {
            let sx = (dx * src_w) / dst_w;
            let p = row_off + sx * 4;
            let b = bgra[p] as i32;
            let g = bgra[p + 1] as i32;
            let r = bgra[p + 2] as i32;
            // BT.709 limited-range luma
            let y = ((47 * r + 157 * g + 16 * b + 128) >> 8) + 16;
            *y_pixel = y.clamp(16, 235) as u8;
        }
    }

    for dy in 0..(dst_h / 2) {
        let sy = ((dy * 2) * src_h) / dst_h;
        let row_off = sy * bgra_pitch;
        let uv_row = &mut uv_plane[dy * dst_w..(dy + 1) * dst_w];
        for dx in 0..(dst_w / 2) {
            let sx = ((dx * 2) * src_w) / dst_w;
            let p = row_off + sx * 4;
            let b = bgra[p] as i32;
            let g = bgra[p + 1] as i32;
            let r = bgra[p + 2] as i32;
            let u = ((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 102 * g - 10 * b + 128) >> 8) + 128;
            uv_row[dx * 2] = u.clamp(16, 240) as u8;
            uv_row[dx * 2 + 1] = v.clamp(16, 240) as u8;
        }
    }
}

/// Scans an Annex-B H.264 / HEVC buffer to verify whether it contains an IDR / IRAP keyframe slice.
fn annex_b_has_keyframe_nal(codec: VideoCodec, data: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 4 < data.len() {
        let sc_len = if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1 {
            4
        } else if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            3
        } else {
            0
        };
        if sc_len > 0 && i + sc_len < data.len() {
            let hdr = data[i + sc_len];
            let is_idr = match codec {
                VideoCodec::H264 => (hdr & 0x1F) == 5,
                VideoCodec::Hevc => {
                    let nal_type = (hdr >> 1) & 0x3F;
                    (16..=21).contains(&nal_type)
                }
                VideoCodec::Av1 => false,
            };
            if is_idr {
                return true;
            }
            i += sc_len + 1;
        } else {
            i += 1;
        }
    }
    false
}

// Keep the activation alive through the final work-queue callback. Media Foundation
// requires a matching ShutdownObject, including when a candidate fails partway through setup.
struct EncoderActivation(IMFActivate);

impl Drop for EncoderActivation {
    fn drop(&mut self) {
        unsafe {
            if let Err(error) = self.0.ShutdownObject() {
                warn!(%error, "failed to shut down the encoder activation");
            }
        }
    }
}

struct MfVideoEncoder {
    // Rust drops struct fields in declaration order, after MfVideoEncoder::drop.
    _activation: EncoderActivation,
    mft: IMFTransform,
    codec_api: Option<ICodecAPI>,
    event_gen: Option<IMFMediaEventGenerator>,
    _dxgi_manager: Option<IMFDXGIDeviceManager>,
    d3d11_zero_copy: bool,
    is_async: bool,
    pending_input_slots: u32,
    codec: VideoCodec,
    fps: u32,
}

impl MfVideoEncoder {
    unsafe fn new(
        codec: VideoCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        dxgi_manager: Option<&IMFDXGIDeviceManager>,
    ) -> Result<Self, MediaError> {
        ensure_host_mf()?;
        let out_guid = codec_to_mf_guid(codec)?;
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: out_guid,
        };
        let flags = MFT_ENUM_FLAG_HARDWARE
            | MFT_ENUM_FLAG_ASYNCMFT
            | MFT_ENUM_FLAG_SYNCMFT
            | MFT_ENUM_FLAG_LOCALMFT
            | MFT_ENUM_FLAG_SORTANDFILTER;

        let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            None,
            Some(&out_info),
            &mut activates,
            &mut count,
        )
        .map_err(|e| {
            MediaError::BackendUnavailable(format!("MFTEnumEx encoder({codec:?}) failed: {e}"))
        })?;

        if count == 0 || activates.is_null() {
            return Err(MediaError::BackendUnavailable(format!(
                "no Media Foundation video encoder registered for {codec:?}"
            )));
        }

        let mut list = Vec::with_capacity(count as usize);
        let slice = std::slice::from_raw_parts_mut(activates, count as usize);
        for slot in slice.iter_mut() {
            if let Some(act) = slot.take() {
                list.push(act);
            }
        }
        CoTaskMemFree(Some(activates.cast()));

        let mut last_err = String::new();
        for act in list {
            match Self::try_init_candidate(
                &act,
                codec,
                out_guid,
                width,
                height,
                fps,
                bitrate_kbps,
                dxgi_manager,
            ) {
                Ok(enc) => return Ok(enc),
                Err(e) => {
                    debug!(codec = ?codec, error = %e, "encoder MFT candidate skipped");
                    last_err = e;
                }
            }
        }

        Err(MediaError::BackendUnavailable(format!(
            "failed initializing any {codec:?} encoder MFT: {last_err}"
        )))
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn try_init_candidate(
        act: &IMFActivate,
        codec: VideoCodec,
        out_guid: GUID,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        dxgi_manager: Option<&IMFDXGIDeviceManager>,
    ) -> Result<Self, String> {
        let mft: IMFTransform = act
            .ActivateObject()
            .map_err(|e| format!("ActivateObject failed: {e}"))?;

        let activation = EncoderActivation(act.clone());
        let mut is_async = false;
        let mut event_gen: Option<IMFMediaEventGenerator> = None;
        let mut d3d11_zero_copy = false;
        let mut kept_mgr: Option<IMFDXGIDeviceManager> = None;
        if let Ok(attrs) = mft.GetAttributes() {
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                attrs
                    .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                    .map_err(|e| format!("MF_TRANSFORM_ASYNC_UNLOCK failed: {e}"))?;
                event_gen = Some(
                    mft.cast::<IMFMediaEventGenerator>()
                        .map_err(|e| format!("cast IMFMediaEventGenerator failed: {e}"))?,
                );
                is_async = true;
            }
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0 {
                if let Some(mgr) = dxgi_manager {
                    let raw_mgr = mgr.as_raw() as usize;
                    if mft
                        .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, raw_mgr)
                        .is_ok()
                    {
                        d3d11_zero_copy = true;
                        kept_mgr = Some(mgr.clone());
                    }
                }
            }
        }

        let codec_api = mft.cast::<ICodecAPI>().ok();
        let bitrate_bps = bitrate_kbps.clamp(1_000, 120_000).saturating_mul(1_000);
        if let Some(api) = &codec_api {
            let low_lat = VARIANT::from(true);
            let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &low_lat);
            // Prefer Peak-Constrained VBR so static coding screens consume near-zero bitrate,
            // falling back cleanly to CBR if the hardware MFT only supports CBR in low-latency mode.
            let vbr_mode = VARIANT::from(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32);
            if api
                .SetValue(&CODECAPI_AVEncCommonRateControlMode, &vbr_mode)
                .is_err()
            {
                let cbr_mode = VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32);
                let _ = api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &cbr_mode);
            }
            let br = VARIANT::from(bitrate_bps);
            let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &br);
            let max_br = VARIANT::from(bitrate_bps.saturating_mul(3) / 2);
            let _ = api.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &max_br);
            let b_frames = VARIANT::from(0u32);
            let _ = api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &b_frames);
            // Long GOP (30s safety net) — rely on instant PLI `RequestKeyframe` on any packet loss
            // instead of periodic 2-second IDR bitrate spikes.
            let gop = VARIANT::from(fps.max(1).saturating_mul(30));
            let _ = api.SetValue(&CODECAPI_AVEncMPVGOPSize, &gop);
        }

        // Media Foundation encoders require OutputType BEFORE InputType.
        let out_type = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType(out): {e}"))?;
        out_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| e.to_string())?;
        out_type
            .SetGUID(&MF_MT_SUBTYPE, &out_guid)
            .map_err(|e| e.to_string())?;
        out_type
            .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)
            .map_err(|e| e.to_string())?;
        out_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| e.to_string())?;
        out_type
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
            .map_err(|e| e.to_string())?;
        out_type
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1))
            .map_err(|e| e.to_string())?;
        // Tag BT.709 studio-range color space metadata so NVENC/QSV/AMF embed explicit VUI flags
        // (`colour_primaries=1, transfer=1, matrix=1, video_full_range_flag=0`). If a picky MFT
        // rejects optional VUI attributes on `SetOutputType`, retry cleanly without them.
        let _ = out_type.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
        let _ = out_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
        let _ = out_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
        let _ = out_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
        if let Err(first_err) = mft.SetOutputType(0, &out_type, 0) {
            let plain_out =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType(out retry): {e}"))?;
            plain_out
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            plain_out
                .SetGUID(&MF_MT_SUBTYPE, &out_guid)
                .map_err(|e| e.to_string())?;
            plain_out
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)
                .map_err(|e| e.to_string())?;
            plain_out
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| e.to_string())?;
            plain_out
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| e.to_string())?;
            plain_out
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1))
                .map_err(|e| e.to_string())?;
            mft.SetOutputType(0, &plain_out, 0).map_err(|e| {
                format!("SetOutputType({codec:?}) failed: {e} (with VUI: {first_err})")
            })?;
        }

        let in_type = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType(in): {e}"))?;
        in_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| e.to_string())?;
        in_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
            .map_err(|e| e.to_string())?;
        in_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| e.to_string())?;
        in_type
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
            .map_err(|e| e.to_string())?;
        in_type
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1))
            .map_err(|e| e.to_string())?;
        let _ = in_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, width);
        let _ = in_type.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
        let _ = in_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
        let _ = in_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
        let _ = in_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
        if let Err(first_err) = mft.SetInputType(0, &in_type, 0) {
            let plain_in =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType(in retry): {e}"))?;
            plain_in
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            plain_in
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| e.to_string())?;
            plain_in
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| e.to_string())?;
            plain_in
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| e.to_string())?;
            plain_in
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1))
                .map_err(|e| e.to_string())?;
            let _ = plain_in.SetUINT32(&MF_MT_DEFAULT_STRIDE, width);
            mft.SetInputType(0, &plain_in, 0)
                .map_err(|e| format!("SetInputType(NV12) failed: {e} (with VUI: {first_err})"))?;
        }

        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

        info!(
            codec = ?codec,
            is_async,
            d3d11_zero_copy,
            width,
            height,
            fps,
            bitrate_kbps,
            "initialized Windows Media Foundation video encoder"
        );

        Ok(Self {
            _activation: activation,
            mft,
            codec_api,
            event_gen,
            _dxgi_manager: kept_mgr,
            d3d11_zero_copy,
            is_async,
            pending_input_slots: 0,
            codec,
            fps: fps.max(1),
        })
    }

    fn is_d3d11_zero_copy(&self) -> bool {
        self.d3d11_zero_copy
    }

    fn set_bitrate_kbps(&self, bitrate_kbps: u32) {
        if let Some(api) = &self.codec_api {
            let br = VARIANT::from(bitrate_kbps.clamp(1_000, 120_000).saturating_mul(1_000));
            unsafe {
                let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &br);
            }
        }
    }

    fn request_keyframe(&self) {
        if let Some(api) = &self.codec_api {
            let force = VARIANT::from(1u32);
            unsafe {
                let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &force);
            }
        }
    }

    unsafe fn drain_async_events(
        &mut self,
        out_frames: &mut Vec<(Bytes, bool)>,
    ) -> Result<(), String> {
        let Some(gen) = self.event_gen.clone() else {
            return Ok(());
        };
        for _ in 0..32 {
            match gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(ev) => {
                    let ev_type = ev.GetType().unwrap_or(0);
                    if ev_type == METransformNeedInput.0 as u32 {
                        self.pending_input_slots = self.pending_input_slots.saturating_add(1);
                    } else if ev_type == METransformHaveOutput.0 as u32 {
                        if let Some(frame) = self.read_one_output()? {
                            out_frames.push(frame);
                        }
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                Err(e) => return Err(format!("IMFMediaEventGenerator::GetEvent failed: {e}")),
            }
        }
        Ok(())
    }

    unsafe fn read_one_output(&mut self) -> Result<Option<(Bytes, bool)>, String> {
        let info = self
            .mft
            .GetOutputStreamInfo(0)
            .map_err(|e| format!("GetOutputStreamInfo: {e}"))?;
        let mft_provides = (info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
            != 0;
        let sample_opt = if mft_provides {
            None
        } else {
            let s = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
            let buf = MFCreateMemoryBuffer(info.cbSize.max(256 * 1024))
                .map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
            s.AddBuffer(&buf).map_err(|e| format!("AddBuffer: {e}"))?;
            Some(s)
        };

        let mut output_buf = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(sample_opt),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let res = self.mft.ProcessOutput(0, &mut output_buf, &mut status);
        let [out_entry] = output_buf;
        let out_sample = ManuallyDrop::into_inner(out_entry.pSample);
        let _ = ManuallyDrop::into_inner(out_entry.pEvents);

        match res {
            Ok(()) => {
                let Some(sample) = out_sample else {
                    return Ok(None);
                };
                let clean_point = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
                let buf = sample
                    .ConvertToContiguousBuffer()
                    .map_err(|e| format!("ConvertToContiguousBuffer: {e}"))?;
                let mut ptr = std::ptr::null_mut();
                let mut cur_len = 0u32;
                buf.Lock(&mut ptr, None, Some(&mut cur_len))
                    .map_err(|e| format!("output Lock: {e}"))?;
                let payload = if cur_len > 0 && !ptr.is_null() {
                    Bytes::copy_from_slice(std::slice::from_raw_parts(ptr, cur_len as usize))
                } else {
                    Bytes::new()
                };
                let _ = buf.Unlock();
                if payload.is_empty() {
                    return Ok(None);
                }
                let is_keyframe = clean_point || annex_b_has_keyframe_nal(self.codec, &payload);
                Ok(Some((payload, is_keyframe)))
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                if let Ok(mt) = self.mft.GetOutputAvailableType(0, 0) {
                    let _ = self.mft.SetOutputType(0, &mt, 0);
                }
                Ok(None)
            }
            Err(e) => Err(format!("encoder ProcessOutput failed: {e}")),
        }
    }

    unsafe fn wait_for_async_input_slot(
        &mut self,
        out_frames: &mut Vec<(Bytes, bool)>,
        stop_flag: &AtomicBool,
    ) -> Result<bool, String> {
        if !self.is_async {
            return Ok(true);
        }
        // Yield/spin briefly for the first 500us (hardware NVENC typically responds in <1ms)
        // before falling back to 1ms sleep (guarded by `WinHighResTimerGuard` = true 1ms timer).
        let wait_start = Instant::now();
        let deadline = wait_start + Duration::from_millis(80);
        while self.pending_input_slots == 0 && !stop_flag.load(Ordering::Relaxed) {
            self.drain_async_events(out_frames)?;
            if self.pending_input_slots > 0 || Instant::now() >= deadline {
                break;
            }
            if wait_start.elapsed() < Duration::from_micros(500) {
                thread::yield_now();
            } else {
                thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(self.pending_input_slots > 0)
    }

    unsafe fn submit_sample(
        &mut self,
        sample: &IMFSample,
        frame_idx: u64,
        force_keyframe: bool,
        mut out_frames: Vec<(Bytes, bool)>,
        stop_flag: &AtomicBool,
    ) -> Result<Vec<(Bytes, bool)>, String> {
        if stop_flag.load(Ordering::Relaxed) {
            return Ok(out_frames);
        }
        if force_keyframe {
            self.request_keyframe();
        }
        let frame_dur_100ns = (10_000_000u64 / (self.fps as u64).max(1)) as i64;
        let _ = sample.SetSampleTime((frame_idx as i64).saturating_mul(frame_dur_100ns));
        let _ = sample.SetSampleDuration(frame_dur_100ns);

        if self.is_async {
            self.pending_input_slots = self.pending_input_slots.saturating_sub(1);
            self.mft
                .ProcessInput(0, sample, 0)
                .map_err(|e| format!("async ProcessInput failed: {e}"))?;
            // Low-latency wait for encoded output: yield briefly (<1.2ms covers RTX 4090 NVENC
            // without any kernel timer sleep!), then 1ms high-res sleep up to 25ms deadline.
            let out_start = Instant::now();
            let out_deadline = out_start + Duration::from_millis(25);
            // Cancellation may skip the *next* input, never the bounded wait for a
            // sample already owned by the asynchronous hardware encoder.
            while out_frames.is_empty() {
                self.drain_async_events(&mut out_frames)?;
                if !out_frames.is_empty() || Instant::now() >= out_deadline {
                    break;
                }
                if out_start.elapsed() < Duration::from_micros(1_200) {
                    thread::yield_now();
                } else {
                    thread::sleep(Duration::from_millis(1));
                }
            }
        } else {
            if let Err(e) = self.mft.ProcessInput(0, sample, 0) {
                while let Some(f) = self.read_one_output()? {
                    out_frames.push(f);
                }
                self.mft
                    .ProcessInput(0, sample, 0)
                    .map_err(|e2| format!("sync ProcessInput failed: {e} / {e2}"))?;
            }
            for _ in 0..4 {
                match self.read_one_output()? {
                    Some(f) => out_frames.push(f),
                    None => break,
                }
            }
        }
        Ok(out_frames)
    }

    /// True zero-copy GPU encode path: wraps a VRAM `ID3D11Texture2D` (NV12) directly via
    /// `MFCreateDXGISurfaceBuffer` and feeds it to the D3D11-aware NVENC/QSV/AMF MFT.
    unsafe fn encode_d3d11_surface(
        &mut self,
        surface: &ID3D11Texture2D,
        frame_idx: u64,
        force_keyframe: bool,
        stop_flag: &AtomicBool,
    ) -> Result<Vec<(Bytes, bool)>, String> {
        let mut out_frames = Vec::new();
        if !self.wait_for_async_input_slot(&mut out_frames, stop_flag)? {
            return Ok(out_frames);
        }
        let sample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
        let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, surface, 0, false)
            .map_err(|e| format!("MFCreateDXGISurfaceBuffer: {e}"))?;
        sample
            .AddBuffer(&buf)
            .map_err(|e| format!("AddBuffer(DXGI): {e}"))?;
        self.submit_sample(&sample, frame_idx, force_keyframe, out_frames, stop_flag)
    }

    unsafe fn encode_nv12(
        &mut self,
        nv12: &[u8],
        frame_idx: u64,
        force_keyframe: bool,
        stop_flag: &AtomicBool,
    ) -> Result<Vec<(Bytes, bool)>, String> {
        let mut out_frames = Vec::new();
        if !self.wait_for_async_input_slot(&mut out_frames, stop_flag)? {
            return Ok(out_frames);
        }
        let len = u32::try_from(nv12.len()).map_err(|_| "NV12 frame too large".to_string())?;
        let sample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
        let buf = MFCreateMemoryBuffer(len).map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
        let mut dst = std::ptr::null_mut();
        buf.Lock(&mut dst, None, None)
            .map_err(|e| format!("input Lock: {e}"))?;
        std::ptr::copy_nonoverlapping(nv12.as_ptr(), dst, nv12.len());
        buf.Unlock().map_err(|e| format!("input Unlock: {e}"))?;
        buf.SetCurrentLength(len)
            .map_err(|e| format!("SetCurrentLength: {e}"))?;
        sample
            .AddBuffer(&buf)
            .map_err(|e| format!("AddBuffer: {e}"))?;
        self.submit_sample(&sample, frame_idx, force_keyframe, out_frames, stop_flag)
    }
}

impl MfVideoEncoder {
    /// Stop receiving input before releasing D3D surfaces. An asynchronous MFT
    /// may still own a sample when the session is cancelled mid-encode.
    unsafe fn finish_async_output(&mut self) -> bool {
        let Some(events) = self.event_gen.clone() else {
            return false;
        };
        if self
            .mft
            .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
            .is_err()
        {
            return false;
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            match events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(event) => match event.GetType() {
                    Ok(kind) if kind == METransformDrainComplete.0 as u32 => return true,
                    Ok(kind) if kind == METransformHaveOutput.0 as u32 => {
                        if self.read_one_output().is_err() {
                            return false;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => return false,
                },
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(_) => return false,
            }
        }
        false
    }
}

impl Drop for MfVideoEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            if !self.finish_async_output() {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

fn next_capture_deadline(previous: Instant, now: Instant, interval: Duration) -> Instant {
    let next = previous + interval;
    if next <= now {
        now + interval
    } else {
        next
    }
}

fn fit_even_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let sw = src_w.max(16) as f64;
    let sh = src_h.max(16) as f64;
    let scale = (max_w.max(16) as f64 / sw)
        .min(max_h.max(16) as f64 / sh)
        .min(1.0);
    let w = (((sw * scale).round() as u32) & !1).max(16);
    let h = (((sh * scale).round() as u32) & !1).max(16);
    (w, h)
}

/// Scoped RAII guard requesting 1 ms Windows multimedia timer granularity (`timeBeginPeriod(1)`)
/// via `winmm.dll` so `thread::sleep(1ms)` never degrades to the default 15.625 ms Windows tick.
struct WinHighResTimerGuard {
    active: bool,
    end_fn: Option<unsafe extern "system" fn(u32) -> u32>,
}

impl WinHighResTimerGuard {
    fn acquire() -> Self {
        unsafe {
            let name = windows::core::w!("winmm.dll");
            let Ok(module) = windows::Win32::System::LibraryLoader::LoadLibraryW(name) else {
                return Self {
                    active: false,
                    end_fn: None,
                };
            };
            let begin = windows::Win32::System::LibraryLoader::GetProcAddress(
                module,
                windows::core::s!("timeBeginPeriod"),
            );
            let end = windows::Win32::System::LibraryLoader::GetProcAddress(
                module,
                windows::core::s!("timeEndPeriod"),
            );
            if let (Some(b), Some(e)) = (begin, end) {
                let begin_fn: unsafe extern "system" fn(u32) -> u32 = std::mem::transmute(b);
                let end_fn: unsafe extern "system" fn(u32) -> u32 = std::mem::transmute(e);
                if begin_fn(1) == 0 {
                    return Self {
                        active: true,
                        end_fn: Some(end_fn),
                    };
                }
            }
            Self {
                active: false,
                end_fn: None,
            }
        }
    }
}

impl Drop for WinHighResTimerGuard {
    fn drop(&mut self) {
        if self.active {
            if let Some(end_fn) = self.end_fn {
                unsafe {
                    let _ = end_fn(1);
                }
            }
        }
    }
}

/// Thread-safe cloneable control handle for live bitrate, PLI keyframe, and still-RGB triggers.
#[derive(Clone)]
pub struct WinCaptureControl {
    force_keyframe_flag: Arc<AtomicBool>,
    still_req_flag: Arc<AtomicBool>,
    target_bitrate_kbps: Arc<AtomicU32>,
}

impl WinCaptureControl {
    pub fn set_bitrate_kbps(&self, bitrate_kbps: u32) {
        self.target_bitrate_kbps
            .store(bitrate_kbps.max(1_000), Ordering::Relaxed);
    }

    pub fn force_keyframe(&self) {
        self.force_keyframe_flag.store(true, Ordering::Relaxed);
    }

    pub fn request_still_rgb(&self) {
        self.still_req_flag.store(true, Ordering::Relaxed);
    }
}

/// Active Windows `DXGI Desktop Duplication -> D3D11 VideoProcessor -> MF Encoder` pipeline.
pub struct WinCapturePipeline {
    stop_flag: Arc<AtomicBool>,
    force_keyframe_flag: Arc<AtomicBool>,
    still_req_flag: Arc<AtomicBool>,
    target_bitrate_kbps: Arc<AtomicU32>,
    join: Option<JoinHandle<()>>,
    pub video_rx: mpsc::Receiver<EncodedFrame>,
    pub still_rx: mpsc::Receiver<StillRefinementFrame>,
    pub negotiated_width: u32,
    pub negotiated_height: u32,
}

impl WinCapturePipeline {
    pub fn start(
        display_id: u32,
        codec: VideoCodec,
        width_cap: u32,
        height_cap: u32,
        target_fps: u16,
        bitrate_kbps: u32,
    ) -> Result<Self, MediaError> {
        ensure_host_mf()?;

        let (video_tx, video_rx) = mpsc::sync_channel::<EncodedFrame>(4);
        let (still_tx, still_rx) = mpsc::sync_channel::<StillRefinementFrame>(2);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let force_keyframe_flag = Arc::new(AtomicBool::new(true));
        let still_req_flag = Arc::new(AtomicBool::new(false));
        let target_bitrate_kbps = Arc::new(AtomicU32::new(bitrate_kbps.max(1_000)));

        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(u32, u32), MediaError>>(1);
        let stop_t = Arc::clone(&stop_flag);
        let kf_t = Arc::clone(&force_keyframe_flag);
        let still_t = Arc::clone(&still_req_flag);
        let br_t = Arc::clone(&target_bitrate_kbps);

        let join = thread::Builder::new()
            .name("aether-win-host-capture".to_string())
            .spawn(move || {
                run_win_capture_thread(
                    display_id,
                    codec,
                    width_cap,
                    height_cap,
                    target_fps.clamp(15, 120) as u32,
                    br_t,
                    stop_t,
                    kf_t,
                    still_t,
                    video_tx,
                    still_tx,
                    ready_tx,
                );
            })
            .map_err(|e| MediaError::Pipeline(format!("spawn capture thread failed: {e}")))?;

        let (negotiated_width, negotiated_height) = ready_rx.recv().map_err(|_| {
            MediaError::Pipeline("Windows capture thread exited before init".into())
        })??;

        Ok(Self {
            stop_flag,
            force_keyframe_flag,
            still_req_flag,
            target_bitrate_kbps,
            join: Some(join),
            video_rx,
            still_rx,
            negotiated_width,
            negotiated_height,
        })
    }

    pub fn control_handle(&self) -> WinCaptureControl {
        WinCaptureControl {
            force_keyframe_flag: Arc::clone(&self.force_keyframe_flag),
            still_req_flag: Arc::clone(&self.still_req_flag),
            target_bitrate_kbps: Arc::clone(&self.target_bitrate_kbps),
        }
    }

    pub fn set_bitrate_kbps(&self, bitrate_kbps: u32) {
        self.target_bitrate_kbps
            .store(bitrate_kbps.max(1_000), Ordering::Relaxed);
    }

    pub fn force_keyframe(&self) {
        self.force_keyframe_flag.store(true, Ordering::Relaxed);
    }

    pub fn request_still_rgb(&self) {
        self.still_req_flag.store(true, Ordering::Relaxed);
    }
}

impl Drop for WinCapturePipeline {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_win_capture_thread(
    display_id: u32,
    codec: VideoCodec,
    width_cap: u32,
    height_cap: u32,
    fps: u32,
    target_bitrate_kbps: Arc<AtomicU32>,
    stop_flag: Arc<AtomicBool>,
    force_keyframe_flag: Arc<AtomicBool>,
    still_req_flag: Arc<AtomicBool>,
    video_tx: mpsc::SyncSender<EncodedFrame>,
    still_tx: mpsc::SyncSender<StillRefinementFrame>,
    ready_tx: mpsc::SyncSender<Result<(u32, u32), MediaError>>,
) {
    unsafe {
        let _dpi = PhysicalPixels::enter();
        let _timer_guard = WinHighResTimerGuard::acquire();
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        // Immediately bind the capture thread to Windows' live interactive input desktop
        // (`Default`, `Winlogon` lock screen, or UAC secure desktop). This fixes `E_ACCESSDENIED`
        // both when launched from a hidden/sandboxed desktop (e.g. `exebox-*`) and when capturing
        // Lock Screen / UAC under the SYSTEM service.
        let mut current_desktop = String::new();
        match sync_thread_to_input_desktop(&mut current_desktop) {
            DesktopSyncOutcome::Switched { from, to } => {
                info!(
                    from = %from,
                    to = %to,
                    running_as_system = is_running_as_system(),
                    "attached Windows capture thread to active input desktop"
                );
            }
            DesktopSyncOutcome::Unchanged(name) => {
                debug!(desktop = %name, running_as_system = is_running_as_system(), "Windows capture thread desktop verified");
            }
            DesktopSyncOutcome::AccessDeniedSecureDesktop(cur) => {
                let msg = format!(
                    "无法采集 Windows 锁屏或 UAC 安全桌面（当前线程桌面={cur}，运行于普通用户权限；请在被控端安装 AetherDesk SYSTEM 系统服务，或在本地先解锁屏幕）"
                );
                warn!("{msg}");
                let _ = ready_tx.send(Err(MediaError::Pipeline(msg)));
                return;
            }
            DesktopSyncOutcome::Error(e) => {
                warn!(error = %e, "initial Windows input desktop sync warning; continuing DXGI init");
            }
        }

        let (adapter, mut output1, rect) = match find_adapter_and_output(display_id) {
            Ok(v) => v,
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };

        let src_w = (rect.right - rect.left).unsigned_abs().max(16);
        let src_h = (rect.bottom - rect.top).unsigned_abs().max(16);
        let (enc_w, enc_h) = fit_even_dimensions(src_w, src_h, width_cap, height_cap);

        let adapter_base: IDXGIAdapter = match adapter.cast() {
            Ok(a) => a,
            Err(e) => {
                let _ = ready_tx.send(Err(MediaError::BackendUnavailable(format!(
                    "cast IDXGIAdapter failed: {e}"
                ))));
                return;
            }
        };
        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut d3d_device: Option<ID3D11Device> = None;
        let mut d3d_context: Option<ID3D11DeviceContext> = None;
        let mut actual_level = D3D_FEATURE_LEVEL::default();
        if let Err(e) = D3D11CreateDevice(
            &adapter_base,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut d3d_device),
            Some(&mut actual_level),
            Some(&mut d3d_context),
        ) {
            let _ = ready_tx.send(Err(MediaError::BackendUnavailable(format!(
                "D3D11CreateDevice on display adapter failed: {e}"
            ))));
            return;
        }
        let (Some(d3d_device), Some(d3d_context)) = (d3d_device, d3d_context) else {
            let _ = ready_tx.send(Err(MediaError::BackendUnavailable(
                "D3D11CreateDevice returned null".into(),
            )));
            return;
        };
        if let Ok(mt) = d3d_device.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }

        let mut hdr_meta = query_output_hdr_meta(&output1);
        info!(
            display = %hdr_meta.gdi_name,
            is_hdr = hdr_meta.is_hdr,
            color_space = hdr_meta.color_space_raw,
            sdr_white_raw = hdr_meta.sdr_white_raw,
            sdr_white_nits = hdr_meta.sdr_white_nits,
            max_luminance_nits = hdr_meta.max_luminance_nits,
            "queried Windows display HDR metadata"
        );

        let mut dupl: Option<IDXGIOutputDuplication> = None;
        let mut last_dupl_err = String::new();
        for attempt in 0..3u32 {
            match duplicate_output_hdr_aware(&output1, &d3d_device, hdr_meta.is_hdr) {
                Ok(d) => {
                    dupl = Some(d);
                    break;
                }
                Err(e) => {
                    last_dupl_err = e.to_string();
                    let _ = sync_thread_to_input_desktop(&mut current_desktop);
                    if let Ok((_, fresh_out, _)) = find_adapter_and_output(display_id) {
                        output1 = fresh_out;
                        hdr_meta = query_output_hdr_meta(&output1);
                    }
                    if attempt < 2 {
                        thread::sleep(Duration::from_millis(120));
                    }
                }
            }
        }
        if dupl.is_none() {
            let sys = is_running_as_system();
            let hint = if !sys {
                "若被控端正处于锁屏或 UAC 安全桌面，请在被控端安装 AetherDesk SYSTEM 系统服务以获得全程操作权限"
            } else {
                "系统桌面可能正在切换，将自动重试"
            };
            let _ = ready_tx.send(Err(MediaError::Pipeline(format!(
                "IDXGIOutput1::DuplicateOutput failed (desktop={current_desktop}, system={sys}; {hint}): {last_dupl_err}"
            ))));
            return;
        }

        let dxgi_manager: Option<IMFDXGIDeviceManager> = {
            let mut reset_token = 0u32;
            let mut mgr: Option<IMFDXGIDeviceManager> = None;
            if MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr).is_ok() {
                mgr.filter(|m| m.ResetDevice(&d3d_device, reset_token).is_ok())
            } else {
                None
            }
        };

        let mut last_bitrate = target_bitrate_kbps.load(Ordering::Relaxed);
        let mut encoder = match MfVideoEncoder::new(
            codec,
            enc_w,
            enc_h,
            fps,
            last_bitrate,
            dxgi_manager.as_ref(),
        ) {
            Ok(enc) => enc,
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };

        let mut use_gpu_zero_copy = encoder.is_d3d11_zero_copy();
        let mut gpu_conv = match GpuBgraToNv12::new(
            &d3d_device,
            &d3d_context,
            (src_w, src_h),
            (enc_w, enc_h),
            fps,
            !use_gpu_zero_copy,
        ) {
            Ok(conv) => {
                info!(
                    src_w,
                    src_h,
                    enc_w,
                    enc_h,
                    gpu_zero_copy = use_gpu_zero_copy,
                    "using D3D11 VideoProcessor GPU BGRA->NV12"
                );
                Some(conv)
            }
            Err(e) => {
                use_gpu_zero_copy = false;
                warn!(error = %e, "D3D11 VideoProcessor unavailable; falling back to CPU BT.709 BGRA->NV12");
                None
            }
        };

        let bgra_last_gpu_desc = D3D11_TEXTURE2D_DESC {
            Width: src_w,
            Height: src_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: 0,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut bgra_last_gpu: Option<ID3D11Texture2D> = None;
        let _ = d3d_device.CreateTexture2D(&bgra_last_gpu_desc, None, Some(&mut bgra_last_gpu));

        let bgra_staging_desc = D3D11_TEXTURE2D_DESC {
            Width: src_w,
            Height: src_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut bgra_staging: Option<ID3D11Texture2D> = None;
        let _ = d3d_device.CreateTexture2D(&bgra_staging_desc, None, Some(&mut bgra_staging));

        let _ = ready_tx.send(Ok((enc_w, enc_h)));

        let frame_interval = Duration::from_micros(1_000_000 / (fps as u64).max(1));
        let mut nv12_buf: Vec<u8> = if use_gpu_zero_copy {
            Vec::new()
        } else {
            Vec::with_capacity((enc_w * enc_h * 3 / 2) as usize)
        };
        let mut last_gpu_nv12: Option<ID3D11Texture2D> = None;
        let mut prev_still_bgra: Option<Vec<u8>> = None;
        let mut has_last_bgra = false;
        let mut last_desktop_change = Instant::now();
        let mut still_emitted_for_change = true;
        let mut has_nv12 = false;
        let mut frame_id = 0u32;
        let mut sample_idx = 0u64;
        let mut last_emit = Instant::now() - frame_interval;
        let mut next_capture = Instant::now();
        let mut last_keyframe = Instant::now() - Duration::from_secs(10);
        let mut last_desktop_check = Instant::now();
        let mut last_reattach_warn = Instant::now() - Duration::from_secs(10);
        let mut last_sdr_white_poll = Instant::now();
        let mut hdr_tonemapper: Option<D3D11HdrToneMapper> = None;
        let mut hdr_tonemapper_failed = false;
        let mut cpu_hdr_fallback = CpuHdrToneMapperFallback::default();
        let mut last_logged_tex_fmt: Option<DXGI_FORMAT> = None;

        while !stop_flag.load(Ordering::Relaxed) {
            let cur_br = target_bitrate_kbps.load(Ordering::Relaxed);
            if cur_br != last_bitrate {
                encoder.set_bitrate_kbps(cur_br);
                last_bitrate = cur_br;
            }

            // Follow Windows active input desktop transitions (`Default` <-> `Winlogon` Lock/UAC)
            // dynamically without dropping the capture session.
            if dupl.is_none() || last_desktop_check.elapsed() >= Duration::from_millis(150) {
                last_desktop_check = Instant::now();
                match sync_thread_to_input_desktop(&mut current_desktop) {
                    DesktopSyncOutcome::Switched { from, to } => {
                        info!(
                            from = %from,
                            to = %to,
                            "active Windows desktop switched; re-attaching DXGI Desktop Duplication"
                        );
                        dupl = None;
                    }
                    DesktopSyncOutcome::AccessDeniedSecureDesktop(_) if dupl.is_some() => {
                        warn!("entered secure desktop (Lock/UAC) without SYSTEM service; pausing DXGI until return");
                        dupl = None;
                    }
                    _ => {}
                }
            }

            if dupl.is_none() {
                if let Ok((_, fresh_out, _)) = find_adapter_and_output(display_id) {
                    output1 = fresh_out;
                    hdr_meta = query_output_hdr_meta(&output1);
                }
                match duplicate_output_hdr_aware(&output1, &d3d_device, hdr_meta.is_hdr) {
                    Ok(new_dupl) => {
                        dupl = Some(new_dupl);
                        last_logged_tex_fmt = None;
                        force_keyframe_flag.store(true, Ordering::Relaxed);
                        info!(
                            desktop = %current_desktop,
                            display_id,
                            display = %hdr_meta.gdi_name,
                            is_hdr = hdr_meta.is_hdr,
                            sdr_white_nits = hdr_meta.sdr_white_nits,
                            max_luminance_nits = hdr_meta.max_luminance_nits,
                            "DXGI Desktop Duplication attached cleanly"
                        );
                    }
                    Err(e) => {
                        if last_reattach_warn.elapsed() >= Duration::from_secs(3) {
                            last_reattach_warn = Instant::now();
                            warn!(
                                error = %e,
                                desktop = %current_desktop,
                                running_as_system = is_running_as_system(),
                                "waiting to re-attach DXGI Desktop Duplication across desktop transition"
                            );
                        }
                        thread::sleep(Duration::from_millis(150));
                        continue;
                    }
                }
            }

            // AcquireNextFrame's timeout only bounds how long it waits on an idle
            // display. Pace busy displays before acquisition so DXGI coalesces changes
            // without building an encode queue or holding a borrowed texture.
            let delay = next_capture.saturating_duration_since(Instant::now());
            if !delay.is_zero() && !force_keyframe_flag.load(Ordering::Relaxed) {
                thread::sleep(delay);
            }
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            let timeout_ms = frame_interval.as_millis().clamp(4, 33) as u32;
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut desktop_res: Option<IDXGIResource> = None;

            let got_new_frame = match dupl.as_ref().unwrap().AcquireNextFrame(
                timeout_ms,
                &mut frame_info,
                &mut desktop_res,
            ) {
                Ok(()) => {
                    // Cursor-only DXGI updates have `LastPresentTime == 0 && AccumulatedFrames == 0`:
                    // skip GPU color conversion, staging copy, and NVENC encode completely when
                    // desktop pixels did not change (unless an explicit still-RGB capture was asked).
                    let has_desktop_pixels =
                        frame_info.LastPresentTime != 0 || frame_info.AccumulatedFrames > 0;
                    if has_nv12 && !has_desktop_pixels && !still_req_flag.load(Ordering::Relaxed) {
                        if let Some(d) = &dupl {
                            let _ = d.ReleaseFrame();
                        }
                        false
                    } else {
                        let mut converted = false;
                        if let Some(res) = desktop_res {
                            if let Ok(raw_tex) = res.cast::<ID3D11Texture2D>() {
                                let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
                                raw_tex.GetDesc(&mut tex_desc);

                                // Determine whether the DXGI frame needs GPU HDR->SDR tone mapping.
                                let needs_tonemap = tex_desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM;
                                if needs_tonemap
                                    && last_sdr_white_poll.elapsed() >= Duration::from_millis(1500)
                                {
                                    last_sdr_white_poll = Instant::now();
                                    let (raw_lv, nits) =
                                        query_sdr_white_level_nits(&hdr_meta.gdi_device_name);
                                    if raw_lv >= 500 && (nits - hdr_meta.sdr_white_nits).abs() > 1.0
                                    {
                                        info!(
                                            display = %hdr_meta.gdi_name,
                                            old_sdr_white_nits = hdr_meta.sdr_white_nits,
                                            new_sdr_white_nits = nits,
                                            sdr_white_raw = raw_lv,
                                            "Windows HDR SDRWhiteLevel slider changed live"
                                        );
                                        hdr_meta.sdr_white_raw = raw_lv;
                                        hdr_meta.sdr_white_nits = nits;
                                    }
                                }

                                let effective_tex: Option<ID3D11Texture2D> = if !needs_tonemap {
                                    if last_logged_tex_fmt != Some(tex_desc.Format) {
                                        last_logged_tex_fmt = Some(tex_desc.Format);
                                        info!(
                                            format = tex_desc.Format.0,
                                            width = tex_desc.Width,
                                            height = tex_desc.Height,
                                            is_hdr = hdr_meta.is_hdr,
                                            "DXGI capture format active (SDR direct BGRA8 path)"
                                        );
                                    }
                                    Some(raw_tex)
                                } else {
                                    let mode = if tex_desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT
                                    {
                                        HdrInputMode::ScRgbLinear
                                    } else if tex_desc.Format == DXGI_FORMAT_R10G10B10A2_UNORM
                                        && hdr_meta.is_hdr
                                    {
                                        HdrInputMode::Hdr10PqRec2020
                                    } else {
                                        HdrInputMode::SdrPassthrough
                                    };

                                    if hdr_tonemapper.is_none() && !hdr_tonemapper_failed {
                                        match D3D11HdrToneMapper::new(&d3d_device) {
                                            Ok(tm) => {
                                                info!(
                                                    display = %hdr_meta.gdi_name,
                                                    format = tex_desc.Format.0,
                                                    mode = ?mode,
                                                    sdr_white_nits = hdr_meta.sdr_white_nits,
                                                    max_luminance_nits = hdr_meta.max_luminance_nits,
                                                    "initialized zero-copy D3D11 GPU HDR->SDR tone-mapper"
                                                );
                                                hdr_tonemapper = Some(tm);
                                            }
                                            Err(e) => {
                                                hdr_tonemapper_failed = true;
                                                warn!(
                                                    error = %e,
                                                    "D3D11 GPU HDR tone-mapper init failed; falling back to CPU HDR tone-mapper"
                                                );
                                            }
                                        }
                                    }

                                    if last_logged_tex_fmt != Some(tex_desc.Format) {
                                        last_logged_tex_fmt = Some(tex_desc.Format);
                                        info!(
                                            format = tex_desc.Format.0,
                                            width = tex_desc.Width,
                                            height = tex_desc.Height,
                                            mode = ?mode,
                                            gpu_shader = hdr_tonemapper.is_some(),
                                            sdr_white_nits = hdr_meta.sdr_white_nits,
                                            max_luminance_nits = hdr_meta.max_luminance_nits,
                                            "DXGI HDR capture format active with SDR tone-mapping"
                                        );
                                    }

                                    let tonemap_spec = HdrTonemapSpec {
                                        width: tex_desc.Width,
                                        height: tex_desc.Height,
                                        src_fmt: tex_desc.Format,
                                        mode,
                                        sdr_white_nits: hdr_meta.sdr_white_nits,
                                        max_luminance_nits: hdr_meta.max_luminance_nits,
                                    };
                                    if let Some(tm) = &mut hdr_tonemapper {
                                        match tm.tonemap(
                                            &d3d_device,
                                            &d3d_context,
                                            &raw_tex,
                                            tonemap_spec,
                                        ) {
                                            Ok(bgra) => Some(bgra),
                                            Err(e) => {
                                                warn!(error = %e, "GPU HDR tone-map pass failed; retrying via CPU fallback");
                                                cpu_hdr_fallback
                                                    .tonemap(
                                                        &d3d_device,
                                                        &d3d_context,
                                                        &raw_tex,
                                                        tonemap_spec,
                                                    )
                                                    .ok()
                                            }
                                        }
                                    } else {
                                        cpu_hdr_fallback
                                            .tonemap(
                                                &d3d_device,
                                                &d3d_context,
                                                &raw_tex,
                                                tonemap_spec,
                                            )
                                            .ok()
                                    }
                                };

                                if let Some(tex) = effective_tex {
                                    // Pure VRAM-to-VRAM copy (~0.04 ms on RTX 4090, 0 PCIe traffic)
                                    // of the tone-mapped BGRA8 frame so lossless QOI still refinement
                                    // matches video colors 100% consistently on both SDR & HDR displays.
                                    if tex_desc.Width == src_w && tex_desc.Height == src_h {
                                        if let Some(last_gpu) = &bgra_last_gpu {
                                            d3d_context.CopyResource(last_gpu, &tex);
                                            has_last_bgra = true;
                                            last_desktop_change = Instant::now();
                                            still_emitted_for_change = false;
                                        }
                                    }
                                    if let Some(conv) = &mut gpu_conv {
                                        if use_gpu_zero_copy {
                                            if let Ok(gpu_surf) = conv.blt_to_gpu_surface(&tex) {
                                                last_gpu_nv12 = Some(gpu_surf);
                                                has_nv12 = true;
                                                converted = true;
                                            }
                                        } else if conv
                                            .convert_to_cpu(
                                                &d3d_device,
                                                &d3d_context,
                                                &tex,
                                                &mut nv12_buf,
                                            )
                                            .is_ok()
                                        {
                                            has_nv12 = true;
                                            converted = true;
                                        }
                                    }
                                    if !converted
                                        && tex_desc.Width == src_w
                                        && tex_desc.Height == src_h
                                    {
                                        if let Some(staging) = bgra_staging.as_ref() {
                                            d3d_context.CopyResource(staging, &tex);
                                            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                                            if d3d_context
                                                .Map(
                                                    staging,
                                                    0,
                                                    D3D11_MAP_READ,
                                                    0,
                                                    Some(&mut mapped),
                                                )
                                                .is_ok()
                                            {
                                                let pitch = mapped.RowPitch as usize;
                                                let bgra_slice = std::slice::from_raw_parts(
                                                    mapped.pData.cast::<u8>(),
                                                    pitch * (src_h as usize),
                                                );
                                                cpu_bgra_to_nv12_scaled(
                                                    bgra_slice,
                                                    pitch,
                                                    src_w as usize,
                                                    src_h as usize,
                                                    enc_w as usize,
                                                    enc_h as usize,
                                                    &mut nv12_buf,
                                                );
                                                last_gpu_nv12 = None;
                                                has_nv12 = true;
                                                converted = true;
                                                d3d_context.Unmap(staging, 0);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(d) = &dupl {
                            let _ = d.ReleaseFrame();
                        }
                        converted
                    }
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => false,
                Err(e)
                    if e.code() == DXGI_ERROR_ACCESS_LOST || e.code().0 as u32 == 0x8007_0005 =>
                {
                    warn!(
                        error = %e,
                        desktop = %current_desktop,
                        "DXGI Desktop Duplication lost (desktop switch / Lock / UAC); self-healing reattach"
                    );
                    dupl = None;
                    let _ = sync_thread_to_input_desktop(&mut current_desktop);
                    thread::sleep(Duration::from_millis(80));
                    continue;
                }
                Err(e) => {
                    warn!(error = %e, "DXGI AcquireNextFrame error");
                    thread::sleep(Duration::from_millis(50));
                    false
                }
            };

            // Automatic Route A2 lossless QOI still-RGB refinement: fires ONCE after the desktop
            // has been visually still for 250 ms (0 PCIe traffic / 0 CPU during active motion, and
            // 0 CPU once emitted until the next desktop pixel update).
            let auto_still_due = has_last_bgra
                && frame_id > 0
                && !still_emitted_for_change
                && last_desktop_change.elapsed() >= Duration::from_millis(250);
            let manual_still_due =
                has_last_bgra && frame_id > 0 && still_req_flag.swap(false, Ordering::Relaxed);
            if auto_still_due || manual_still_due {
                if let (Some(staging), Some(last_gpu)) =
                    (bgra_staging.as_ref(), bgra_last_gpu.as_ref())
                {
                    still_emitted_for_change = true;
                    d3d_context.CopyResource(staging, last_gpu);
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    if d3d_context
                        .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                        .is_ok()
                    {
                        let pitch = mapped.RowPitch as usize;
                        let bgra_slice = std::slice::from_raw_parts(
                            mapped.pData.cast::<u8>(),
                            pitch * (src_h as usize),
                        );
                        let packed_stride = (enc_w as usize) * 4;
                        let mut scaled_bgra = Vec::with_capacity(packed_stride * (enc_h as usize));
                        if src_w == enc_w && src_h == enc_h {
                            for y in 0..(enc_h as usize) {
                                let row = &bgra_slice[y * pitch..y * pitch + packed_stride];
                                scaled_bgra.extend_from_slice(row);
                            }
                        } else {
                            for dy in 0..(enc_h as usize) {
                                let sy = (dy * src_h as usize) / enc_h as usize;
                                let row_off = sy * pitch;
                                for dx in 0..(enc_w as usize) {
                                    let sx = (dx * src_w as usize) / enc_w as usize;
                                    let p = row_off + sx * 4;
                                    scaled_bgra.extend_from_slice(&bgra_slice[p..p + 4]);
                                }
                            }
                        }
                        d3d_context.Unmap(staging, 0);

                        let rects = diff_dirty_rects_4bpp(
                            prev_still_bgra.as_deref(),
                            &scaled_bgra,
                            packed_stride,
                            enc_w,
                            enc_h,
                        );
                        if !rects.is_empty() {
                            let mut tiles = Vec::with_capacity(rects.len());
                            let mut total_qoi_bytes = 0usize;
                            for rect in rects {
                                if let Ok(qoi) = encode_subrect_4bpp(
                                    &scaled_bgra,
                                    packed_stride,
                                    rect.x,
                                    rect.y,
                                    rect.width,
                                    rect.height,
                                    true,
                                ) {
                                    total_qoi_bytes += qoi.len();
                                    tiles.push(StillRefinementTile {
                                        x: rect.x,
                                        y: rect.y,
                                        width: rect.width,
                                        height: rect.height,
                                        codec: StillPatchCodec::QoiRgb,
                                        data: qoi,
                                    });
                                }
                            }
                            if !tiles.is_empty() && total_qoi_bytes <= 12 * 1024 * 1024 {
                                info!(
                                    base_frame_id = frame_id,
                                    tiles = tiles.len(),
                                    qoi_bytes = total_qoi_bytes,
                                    "emitted lossless QOI still refinement frame"
                                );
                                let _ = still_tx.try_send(StillRefinementFrame {
                                    base_frame_id: frame_id,
                                    display_id,
                                    timestamp_us: now_us(),
                                    tiles,
                                });
                                prev_still_bgra = Some(scaled_bgra);
                            }
                        }
                    }
                }
            }

            // Gentle 5s keepalive only on long-idle screens; rely on instant PLI `force_keyframe_flag`
            // (with 30s safety net) instead of spamming 2s IDR keyframes and 500ms static re-encodes.
            let periodic_refresh = has_nv12 && last_emit.elapsed() >= Duration::from_secs(5);
            let want_keyframe = force_keyframe_flag.load(Ordering::Relaxed)
                || last_keyframe.elapsed() >= Duration::from_secs(30);

            if !has_nv12
                || (!got_new_frame
                    && !periodic_refresh
                    && !force_keyframe_flag.load(Ordering::Relaxed))
            {
                continue;
            }

            let enc_start = Instant::now();
            next_capture = next_capture_deadline(next_capture, enc_start, frame_interval);
            let do_kf = force_keyframe_flag.swap(false, Ordering::Relaxed) || want_keyframe;
            let encode_res = if use_gpu_zero_copy {
                if let Some(gpu_surf) = &last_gpu_nv12 {
                    match encoder.encode_d3d11_surface(gpu_surf, sample_idx, do_kf, &stop_flag) {
                        Ok(pkts) => Ok(pkts),
                        Err(e) => {
                            warn!(error = %e, "D3D11 zero-copy encode failed; disabling GPU surface path and falling back to CPU NV12");
                            use_gpu_zero_copy = false;
                            last_gpu_nv12 = None;
                            Err(e)
                        }
                    }
                } else {
                    encoder.encode_nv12(&nv12_buf, sample_idx, do_kf, &stop_flag)
                }
            } else {
                encoder.encode_nv12(&nv12_buf, sample_idx, do_kf, &stop_flag)
            };
            match encode_res {
                Ok(packets) => {
                    sample_idx += 1;
                    let encode_us = enc_start.elapsed().as_micros().min(u32::MAX as u128) as u32;
                    for (payload, is_keyframe) in packets {
                        frame_id = frame_id.wrapping_add(1);
                        if is_keyframe {
                            last_keyframe = Instant::now();
                        }
                        last_emit = Instant::now();
                        let _ = video_tx.try_send(EncodedFrame {
                            frame_id,
                            display_id,
                            codec,
                            chroma: ChromaSubsampling::Yuv420,
                            bit_depth: BitDepth::Bit8,
                            is_keyframe,
                            timestamp_us: now_us(),
                            encode_us,
                            payload,
                        });
                    }
                }
                Err(e) => {
                    warn!(error = %e, "Windows MF encode frame error");
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        // Tear down the hardware MFT before dropping the texture ring and its D3D manager.
        drop(encoder);
    }
}

struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0 .0));
            }
        }
    }
}

struct ScreenDc(HDC);

impl Drop for ScreenDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = ReleaseDC(None, self.0);
            }
        }
    }
}

fn fnv1a_cursor_hash(width: u16, height: u16, hotspot_x: u16, hotspot_y: u16, rgba: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    for v in [
        width as u64,
        height as u64,
        hotspot_x as u64,
        hotspot_y as u64,
    ] {
        hash ^= v;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    for chunk in rgba.as_chunks::<4>().0 {
        let packed = (chunk[0] as u64)
            | ((chunk[1] as u64) << 8)
            | ((chunk[2] as u64) << 16)
            | ((chunk[3] as u64) << 24);
        hash ^= packed;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Capture the current global Windows system cursor shape, hotspot, and physical-pixel straight
/// RGBA8 bitmap (supporting both 32-bit ARGB color cursors and classic monochrome AND/XOR cursors
/// such as the I-beam).
pub fn capture_system_cursor() -> Option<CursorShapeUpdate> {
    unsafe {
        let mut ci = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut ci).is_err() {
            return None;
        }
        if (ci.flags.0 & CURSOR_SHOWING.0) == 0 || ci.hCursor.is_invalid() {
            return Some(CursorShapeUpdate {
                cursor_hash: 0,
                visible: false,
                width: 0,
                height: 0,
                hotspot_x: 0,
                hotspot_y: 0,
                rgba: Vec::new(),
            });
        }

        let mut icon_info = ICONINFO::default();
        if GetIconInfo(HICON(ci.hCursor.0), &mut icon_info).is_err() {
            return None;
        }
        let color_guard = OwnedBitmap(icon_info.hbmColor);
        let mask_guard = OwnedBitmap(icon_info.hbmMask);

        let hdc = ScreenDc(GetDC(None));
        if hdc.0.is_invalid() {
            return None;
        }

        let read_dib_bgra = |hbm: HBITMAP, w: u32, h: u32| -> Option<Vec<u8>> {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
            let rows = GetDIBits(
                hdc.0,
                hbm,
                0,
                h,
                Some(buf.as_mut_ptr().cast()),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if rows == 0 {
                None
            } else {
                Some(buf)
            }
        };

        let (raw_w, raw_h, rgba) = if !color_guard.0.is_invalid() {
            let mut bmp = BITMAP::default();
            if GetObjectW(
                HGDIOBJ(color_guard.0 .0),
                size_of::<BITMAP>() as i32,
                Some(&mut bmp as *mut BITMAP as *mut _),
            ) == 0
            {
                return None;
            }
            let w = bmp.bmWidth.max(0) as u32;
            let h = bmp.bmHeight.unsigned_abs();
            if w == 0 || h == 0 || w > 256 || h > 256 {
                return None;
            }
            let color_bgra = read_dib_bgra(color_guard.0, w, h)?;
            let has_alpha = color_bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
            let mask_bgra = if !has_alpha && !mask_guard.0.is_invalid() {
                read_dib_bgra(mask_guard.0, w, h)
            } else {
                None
            };
            let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
            for i in 0..((w as usize) * (h as usize)) {
                let off = i * 4;
                let (b, g, r, a) = (
                    color_bgra[off],
                    color_bgra[off + 1],
                    color_bgra[off + 2],
                    color_bgra[off + 3],
                );
                if has_alpha {
                    if a > 0 {
                        out[off] = r;
                        out[off + 1] = g;
                        out[off + 2] = b;
                        out[off + 3] = a;
                    }
                } else if let Some(mask) = &mask_bgra {
                    // Legacy color cursor: mask == 0 means opaque pixel; mask != 0 means transparent.
                    if mask[off] == 0 {
                        out[off] = r;
                        out[off + 1] = g;
                        out[off + 2] = b;
                        out[off + 3] = 255;
                    }
                } else {
                    out[off] = r;
                    out[off + 1] = g;
                    out[off + 2] = b;
                    out[off + 3] = 255;
                }
            }
            (w, h, out)
        } else if !mask_guard.0.is_invalid() {
            // Monochrome cursor (e.g. Windows I-beam / crosshair): top half = AND, bottom half = XOR.
            let mut bmp = BITMAP::default();
            if GetObjectW(
                HGDIOBJ(mask_guard.0 .0),
                size_of::<BITMAP>() as i32,
                Some(&mut bmp as *mut BITMAP as *mut _),
            ) == 0
            {
                return None;
            }
            let w = bmp.bmWidth.max(0) as u32;
            let total_h = bmp.bmHeight.unsigned_abs();
            let h = total_h / 2;
            if w == 0 || h == 0 || w > 256 || h > 256 {
                return None;
            }
            let mask_bgra = read_dib_bgra(mask_guard.0, w, total_h)?;
            let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
            let mut xor_pixels = vec![false; (w as usize) * (h as usize)];
            for y in 0..h {
                for x in 0..w {
                    let idx = (y * w + x) as usize;
                    let and_off = idx * 4;
                    let xor_off = (((y + h) * w + x) as usize) * 4;
                    let and_set = mask_bgra[and_off] != 0;
                    let xor_set = mask_bgra[xor_off] != 0;
                    match (and_set, xor_set) {
                        (false, false) => {
                            out[and_off..and_off + 4].copy_from_slice(&[0, 0, 0, 255]);
                        }
                        (false, true) => {
                            out[and_off..and_off + 4].copy_from_slice(&[255, 255, 255, 255]);
                        }
                        (true, false) => {} // transparent
                        (true, true) => {
                            // XOR invert pixel: render high-contrast charcoal core + 1px white outline below.
                            out[and_off..and_off + 4].copy_from_slice(&[18, 18, 18, 255]);
                            xor_pixels[idx] = true;
                        }
                    }
                }
            }
            // Add a crisp 1px white halo around XOR-inverted pixels so I-beams remain clearly
            // legible on both dark-mode code editors and light backgrounds.
            let w_usize = w as usize;
            let h_usize = h as usize;
            for y in 0..h_usize {
                for x in 0..w_usize {
                    let idx = y * w_usize + x;
                    if out[idx * 4 + 3] != 0 {
                        continue;
                    }
                    let mut near_xor = false;
                    for dy in -1i32..=1 {
                        for dx in -1i32..=1 {
                            if dx == 0 && dy == 0 {
                                continue;
                            }
                            let nx = x as i32 + dx;
                            let ny = y as i32 + dy;
                            if nx >= 0
                                && ny >= 0
                                && (nx as usize) < w_usize
                                && (ny as usize) < h_usize
                                && xor_pixels[(ny as usize) * w_usize + (nx as usize)]
                            {
                                near_xor = true;
                                break;
                            }
                        }
                        if near_xor {
                            break;
                        }
                    }
                    if near_xor {
                        let off = idx * 4;
                        out[off..off + 4].copy_from_slice(&[255, 255, 255, 230]);
                    }
                }
            }
            (w, h, out)
        } else {
            return None;
        };

        let (w, h, hx, hy, final_rgba) = if raw_w <= 128 && raw_h <= 128 {
            let hx = icon_info.xHotspot.min(raw_w - 1) as u16;
            let hy = icon_info.yHotspot.min(raw_h - 1) as u16;
            (raw_w as u16, raw_h as u16, hx, hy, rgba)
        } else {
            let cap_scale = 128.0 / (raw_w.max(raw_h) as f64);
            let dst_w = ((raw_w as f64 * cap_scale).round() as u32).clamp(1, 128);
            let dst_h = ((raw_h as f64 * cap_scale).round() as u32).clamp(1, 128);
            let mut down = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
            for y in 0..dst_h {
                let sy =
                    ((y as u64) * (raw_h as u64) / (dst_h as u64)).min((raw_h - 1) as u64) as usize;
                for x in 0..dst_w {
                    let sx = ((x as u64) * (raw_w as u64) / (dst_w as u64)).min((raw_w - 1) as u64)
                        as usize;
                    let src_off = (sy * (raw_w as usize) + sx) * 4;
                    let dst_off = ((y * dst_w + x) as usize) * 4;
                    down[dst_off..dst_off + 4].copy_from_slice(&rgba[src_off..src_off + 4]);
                }
            }
            let hx = ((icon_info.xHotspot as f64 * cap_scale).round() as u32).min(dst_w - 1) as u16;
            let hy = ((icon_info.yHotspot as f64 * cap_scale).round() as u32).min(dst_h - 1) as u16;
            (dst_w as u16, dst_h as u16, hx, hy, down)
        };

        let cursor_hash = fnv1a_cursor_hash(w, h, hx, hy, &final_rgba);
        Some(CursorShapeUpdate {
            cursor_hash,
            visible: true,
            width: w,
            height: h,
            hotspot_x: hx,
            hotspot_y: hy,
            rgba: final_rgba,
        })
    }
}

/// Native Windows WASAPI Loopback system audio capturer emitting interleaved 48 kHz stereo `f32`
/// PCM chunks (uses Windows Audio Engine's built-in `AUTOCONVERTPCM` resampler for any DAC rate).
pub struct WinAudioCapturer {
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    pub audio_rx: mpsc::Receiver<Vec<f32>>,
}

impl WinAudioCapturer {
    pub fn start() -> Result<Self, MediaError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_t = Arc::clone(&stop_flag);
        let (audio_tx, audio_rx) = mpsc::sync_channel::<Vec<f32>>(16);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), MediaError>>(1);

        let join = thread::Builder::new()
            .name("aether-win-wasapi-loopback".to_string())
            .spawn(move || {
                run_wasapi_loopback_thread(stop_t, audio_tx, ready_tx);
            })
            .map_err(|e| MediaError::Pipeline(format!("spawn WASAPI loopback thread: {e}")))?;

        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Self {
                stop_flag,
                join: Some(join),
                audio_rx,
            }),
            Ok(Err(e)) => {
                stop_flag.store(true, Ordering::Relaxed);
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                stop_flag.store(true, Ordering::Relaxed);
                Err(MediaError::Pipeline(
                    "WASAPI loopback init timed out".into(),
                ))
            }
        }
    }
}

impl Drop for WinAudioCapturer {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn run_wasapi_loopback_thread(
    stop_flag: Arc<AtomicBool>,
    audio_tx: mpsc::SyncSender<Vec<f32>>,
    ready_tx: mpsc::SyncSender<Result<(), MediaError>>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                Ok(e) => e,
                Err(e) => {
                    let _ = ready_tx.send(Err(MediaError::BackendUnavailable(format!(
                        "MMDeviceEnumerator failed: {e}"
                    ))));
                    return;
                }
            };
        let device = match enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
            Ok(d) => d,
            Err(e) => {
                let _ = ready_tx.send(Err(MediaError::BackendUnavailable(format!(
                    "no default Windows render audio endpoint: {e}"
                ))));
                return;
            }
        };
        let client: IAudioClient = match device.Activate(CLSCTX_ALL, None) {
            Ok(c) => c,
            Err(e) => {
                let _ = ready_tx.send(Err(MediaError::BackendUnavailable(format!(
                    "IAudioClient activate failed: {e}"
                ))));
                return;
            }
        };

        // WAVE_FORMAT_IEEE_FLOAT = 3 (48 kHz, 2-ch stereo, 32-bit float interleaved).
        let wfex = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 48_000 * 2 * 4,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // 20 ms buffer in 100-nanosecond units (200_000).
        if let Err(e) = client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 200_000, 0, &wfex, None)
        {
            let _ = ready_tx.send(Err(MediaError::Pipeline(format!(
                "WASAPI loopback Initialize failed: {e}"
            ))));
            return;
        }
        let capture: IAudioCaptureClient = match client.GetService() {
            Ok(c) => c,
            Err(e) => {
                let _ = ready_tx.send(Err(MediaError::Pipeline(format!(
                    "WASAPI GetService<IAudioCaptureClient> failed: {e}"
                ))));
                return;
            }
        };
        if let Err(e) = client.Start() {
            let _ = ready_tx.send(Err(MediaError::Pipeline(format!(
                "WASAPI loopback Start failed: {e}"
            ))));
            return;
        }
        let _ = ready_tx.send(Ok(()));

        while !stop_flag.load(Ordering::Relaxed) {
            let mut got_any = false;
            loop {
                let Ok(pkt_len) = capture.GetNextPacketSize() else {
                    break;
                };
                if pkt_len == 0 {
                    break;
                }
                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut buf_flags = 0u32;
                if capture
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut buf_flags, None, None)
                    .is_err()
                {
                    break;
                }
                if num_frames > 0 {
                    got_any = true;
                    let sample_count = (num_frames as usize) * 2;
                    let samples = if (buf_flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                        || data_ptr.is_null()
                    {
                        vec![0.0f32; sample_count]
                    } else {
                        let f32_ptr = data_ptr as *const f32;
                        std::slice::from_raw_parts(f32_ptr, sample_count).to_vec()
                    };
                    let _ = audio_tx.try_send(samples);
                }
                let _ = capture.ReleaseBuffer(num_frames);
            }
            if !got_any {
                thread::sleep(Duration::from_millis(5));
            }
        }
        let _ = client.Stop();
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    #[test]
    fn capture_pacing_does_not_accumulate_timer_drift_or_burst_after_idle() {
        let start = Instant::now();
        let tick = Duration::from_millis(16);
        assert_eq!(
            next_capture_deadline(start, start + Duration::from_millis(1), tick),
            start + tick
        );
        let after_idle = start + Duration::from_secs(30);
        assert_eq!(
            next_capture_deadline(start, after_idle, tick),
            after_idle + tick
        );
    }

    /// Run on a Windows test desktop with continuous motion. No images are saved.
    #[test]
    // reason: a real capture device and an interactive Windows desktop are unavailable on CI workers.
    #[ignore = "requires an interactive Windows desktop and a hardware HEVC encoder"]
    fn repeated_live_capture_shutdown() {
        for i in 0..30 {
            let pipeline =
                WinCapturePipeline::start(0, VideoCodec::Hevc, 3840, 2400, 60, 14_000).unwrap();
            let first = pipeline
                .video_rx
                .recv_timeout(Duration::from_secs(4))
                .unwrap();
            assert!(!first.payload.is_empty());
            let deadline = Instant::now() + Duration::from_millis(350 + 11 * i);
            while Instant::now() < deadline {
                let _ = pipeline.video_rx.recv_timeout(Duration::from_millis(8));
            }
            drop(pipeline);
        }
    }
}
