//! macOS Apple Silicon (M2 Pro) native Host backend (Route A2).
//!
//! Bridges `crates/aether-platform/macos/AetherMacBridge.swift` via C-ABI:
//! - Screen capture: `ScreenCaptureKit` (`SCStream` -> `CVPixelBuffer`, `showsCursor = false`)
//! - Hardware encode: `VideoToolbox` (HEVC Main10 4:2:0 / H.264 High, `RealTime = true`, 0 B-frames)
//! - Lossless static refinement: on-demand RGB24 snapshot for pixel-accurate remote coding text
//! - Input injection: `CGEvent` normalized mouse + USB HID -> `CGKeyCode` keyboard + anti-stuck-key guard
//! - Clamshell & resolution match: `IOPMAssertion` keep-awake + dynamic `CGVirtualDisplay`

pub const BACKEND_NAME: &str = "macos-screencapturekit-videotoolbox-10bit";

/// macOS TCC privacy permissions required for unattended Host operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacPermissionStatus {
    pub screen_capture_granted: bool,
    pub accessibility_granted: bool,
}

impl MacPermissionStatus {
    pub fn all_granted(&self) -> bool {
        self.screen_capture_granted && self.accessibility_granted
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;
    use std::sync::{mpsc, Mutex};

    use aether_media::qoi::{diff_dirty_rects_4bpp, encode_subrect_4bpp};
    use aether_media::traits::{
        EncodedFrame, MediaError, NativeFrameHandle, OpaqueGpuFrame, VideoDecoder,
    };
    use aether_protocol::control::DisplayDescriptor;
    use aether_protocol::input::{KeyState, MouseButton, PointerMoveDatagram, ReliableInputEvent};
    use aether_protocol::media::{
        BitDepth, ChromaSubsampling, CursorShapeUpdate, StillPatchCodec, StillRefinementFrame,
        StillRefinementTile, VideoCodec,
    };
    use bytes::Bytes;
    use tracing::info;

    use super::MacPermissionStatus;
    use crate::input_map::hid_to_macos_cgkeycode;
    use crate::{InputInjector, PlatformError};

    type VideoCallback = extern "C" fn(*mut c_void, *const u8, usize, u32, u8, u64, u32);
    type StillRgbCallback = extern "C" fn(*mut c_void, *const u8, usize, u32, u32, u32, u64);
    type AudioPcmCallback = extern "C" fn(*mut c_void, *const f32, usize, u32, u8);
    type DecodedFrameCallback =
        extern "C" fn(*mut c_void, u8, u32, u32, u32, *const u8, usize, u32, *const u8, usize);

    unsafe extern "C" {
        fn aether_mac_install_window_chrome(window: *mut c_void);
        fn aether_mac_preflight_permissions(
            out_screen_capture: *mut u8,
            out_accessibility: *mut u8,
        );
        fn aether_mac_check_permissions(out_screen_capture: *mut u8, out_accessibility: *mut u8);
        fn aether_mac_request_permissions(kind: u8);
        fn aether_mac_start_keep_awake() -> u32;
        fn aether_mac_stop_keep_awake(assertion_id: u32);
        fn aether_mac_list_displays(
            out_display_ids: *mut u32,
            out_widths: *mut u32,
            out_heights: *mut u32,
            out_scales: *mut u32,
            out_refresh_hz: *mut u16,
            out_is_primary: *mut u8,
            max_count: u32,
        ) -> u32;
        fn aether_mac_create_virtual_display(
            width: u32,
            height: u32,
            refresh_hz: u16,
            hidpi: u8,
            out_display_id: *mut u32,
        ) -> *mut c_void;
        fn aether_mac_destroy_virtual_display(handle: *mut c_void);

        fn aether_mac_pipeline_start(
            display_id: u32,
            codec_is_hevc: u8,
            bit_depth: u8,
            width: u32,
            height: u32,
            target_fps: u16,
            bitrate_kbps: u32,
            user_ctx: *mut c_void,
            video_callback: VideoCallback,
            still_callback: Option<StillRgbCallback>,
        ) -> *mut c_void;
        fn aether_mac_pipeline_set_bitrate(handle: *mut c_void, bitrate_kbps: u32);
        fn aether_mac_pipeline_force_keyframe(handle: *mut c_void);
        fn aether_mac_pipeline_request_still_rgb(handle: *mut c_void);
        fn aether_mac_pipeline_set_audio_callback(
            handle: *mut c_void,
            audio_callback: Option<AudioPcmCallback>,
        );
        fn aether_mac_pipeline_stop(handle: *mut c_void);

        fn aether_mac_inject_pointer(display_id: u32, nx: f32, ny: f32);
        fn aether_mac_inject_mouse_button(
            display_id: u32,
            nx: f32,
            ny: f32,
            button_code: u8,
            pressed: u8,
        );
        fn aether_mac_inject_mouse_wheel(delta_x: f32, delta_y: f32, pixel_precise: u8);
        fn aether_mac_inject_key(cg_key_code: u16, pressed: u8);
        fn aether_mac_release_all_keys();

        fn aether_mac_cvpb_release(ptr: *mut c_void);
        fn aether_mac_decoder_create(codec_is_hevc: u8, bit_depth: u8) -> *mut c_void;
        fn aether_mac_decoder_decode(
            handle: *mut c_void,
            data: *const u8,
            len: usize,
            timestamp_us: u64,
            user_ctx: *mut c_void,
            callback: DecodedFrameCallback,
        ) -> i32;
        fn aether_mac_decoder_decode_zero_copy(
            handle: *mut c_void,
            data: *const u8,
            len: usize,
            timestamp_us: u64,
            user_ctx: *mut c_void,
            fallback_callback: DecodedFrameCallback,
            out_cvpb: *mut *mut c_void,
            out_width: *mut u32,
            out_height: *mut u32,
            out_is_p010: *mut u8,
        ) -> i32;
        fn aether_mac_decoder_destroy(handle: *mut c_void);

        fn aether_mac_get_cursor_shape(
            out_buf: *mut u8,
            buf_cap: usize,
            out_width: *mut u16,
            out_height: *mut u16,
            out_hotspot_x: *mut u16,
            out_hotspot_y: *mut u16,
            out_hash: *mut u64,
        ) -> i32;

        fn aether_mac_privacy_show_color(r: u8, g: u8, b: u8, block_input: u8) -> i32;
        fn aether_mac_privacy_show_text(
            title_ptr: *const u8,
            title_len: usize,
            sub_ptr: *const u8,
            sub_len: usize,
            bg_r: u8,
            bg_g: u8,
            bg_b: u8,
            fg_r: u8,
            fg_g: u8,
            fg_b: u8,
            block_input: u8,
        ) -> i32;
        fn aether_mac_privacy_show_image(
            width: u32,
            height: u32,
            rgba_ptr: *const u8,
            rgba_len: usize,
            fit_code: u8,
            block_input: u8,
        ) -> i32;
        fn aether_mac_privacy_hide();
        fn aether_mac_privacy_is_active() -> u8;
    }

    pub fn privacy_curtain_show_color(
        r: u8,
        g: u8,
        b: u8,
        block_input: bool,
    ) -> Result<(), String> {
        let rc = unsafe { aether_mac_privacy_show_color(r, g, b, u8::from(block_input)) };
        if rc == 1 {
            Ok(())
        } else {
            Err("macOS privacy curtain requires active GUI AppKit session".into())
        }
    }

    pub fn privacy_curtain_show_text(
        title: &str,
        subtitle: &str,
        bg_rgb: [u8; 3],
        fg_rgb: [u8; 3],
        block_input: bool,
    ) -> Result<(), String> {
        let rc = unsafe {
            aether_mac_privacy_show_text(
                title.as_ptr(),
                title.len(),
                subtitle.as_ptr(),
                subtitle.len(),
                bg_rgb[0],
                bg_rgb[1],
                bg_rgb[2],
                fg_rgb[0],
                fg_rgb[1],
                fg_rgb[2],
                u8::from(block_input),
            )
        };
        if rc == 1 {
            Ok(())
        } else {
            Err("macOS privacy curtain requires active GUI AppKit session".into())
        }
    }

    pub fn privacy_curtain_show_image(
        width: u32,
        height: u32,
        rgba: &[u8],
        fit_code: u8,
        block_input: bool,
    ) -> Result<(), String> {
        let rc = unsafe {
            aether_mac_privacy_show_image(
                width,
                height,
                rgba.as_ptr(),
                rgba.len(),
                fit_code,
                u8::from(block_input),
            )
        };
        if rc == 1 {
            Ok(())
        } else {
            Err("macOS privacy curtain image render failed or requires GUI AppKit session".into())
        }
    }

    pub fn privacy_curtain_hide() {
        unsafe { aether_mac_privacy_hide() };
    }

    pub fn privacy_curtain_is_active() -> bool {
        unsafe { aether_mac_privacy_is_active() != 0 }
    }

    /// Keep the desktop shell's overlay controls aligned across AppKit layout passes.
    ///
    /// # Safety
    /// Call on the main thread with a live NSWindow. Swift keeps only a weak reference.
    pub unsafe fn install_window_chrome(window: *mut c_void) {
        unsafe { aether_mac_install_window_chrome(window) };
    }

    /// Non-interactive hint only. Actual capture startup is authoritative.
    pub fn preflight_permissions() -> MacPermissionStatus {
        let mut sc = 0u8;
        let mut ax = 0u8;
        unsafe { aether_mac_preflight_permissions(&mut sc, &mut ax) };
        MacPermissionStatus {
            screen_capture_granted: sc != 0,
            accessibility_granted: ax != 0,
        }
    }

    pub fn check_permissions() -> MacPermissionStatus {
        let mut sc = 0u8;
        let mut ax = 0u8;
        unsafe { aether_mac_check_permissions(&mut sc, &mut ax) };
        MacPermissionStatus {
            screen_capture_granted: sc != 0,
            accessibility_granted: ax != 0,
        }
    }

    pub fn request_screen_capture_permission() {
        unsafe { aether_mac_request_permissions(0) };
    }

    pub fn request_accessibility_permission() {
        unsafe { aether_mac_request_permissions(1) };
    }

    /// Capture the current global macOS system cursor shape, hotspot, and Retina physical pixel
    /// bitmap (straight RGBA8) for zero-latency hardware cursor sync on remote Viewers.
    pub fn capture_system_cursor() -> Option<CursorShapeUpdate> {
        const MAX_CAP: usize = 128 * 128 * 4;
        let mut buf = vec![0u8; MAX_CAP];
        let mut width = 0u16;
        let mut height = 0u16;
        let mut hotspot_x = 0u16;
        let mut hotspot_y = 0u16;
        let mut cursor_hash = 0u64;
        let ok = unsafe {
            aether_mac_get_cursor_shape(
                buf.as_mut_ptr(),
                buf.len(),
                &mut width,
                &mut height,
                &mut hotspot_x,
                &mut hotspot_y,
                &mut cursor_hash,
            )
        };
        if ok != 1 || width == 0 || height == 0 {
            return None;
        }
        let needed = (width as usize) * (height as usize) * 4;
        if needed > buf.len() {
            return None;
        }
        buf.truncate(needed);
        Some(CursorShapeUpdate {
            cursor_hash,
            visible: true,
            width,
            height,
            hotspot_x,
            hotspot_y,
            rgba: buf,
        })
    }

    pub fn list_displays() -> Vec<DisplayDescriptor> {
        const MAX: usize = 8;
        let mut ids = [0u32; MAX];
        let mut widths = [0u32; MAX];
        let mut heights = [0u32; MAX];
        let mut scales = [0u32; MAX];
        let mut refresh = [0u16; MAX];
        let mut primary = [0u8; MAX];

        let count = unsafe {
            aether_mac_list_displays(
                ids.as_mut_ptr(),
                widths.as_mut_ptr(),
                heights.as_mut_ptr(),
                scales.as_mut_ptr(),
                refresh.as_mut_ptr(),
                primary.as_mut_ptr(),
                MAX as u32,
            )
        };
        (0..count as usize)
            .map(|i| DisplayDescriptor {
                display_id: ids[i],
                name: if primary[i] != 0 {
                    format!("macOS Display {} (Primary)", ids[i])
                } else {
                    format!("macOS Display {}", ids[i])
                },
                width: widths[i],
                height: heights[i],
                scale_factor_milli: scales[i],
                refresh_hz: refresh[i],
                is_virtual: false,
                is_primary: primary[i] != 0,
            })
            .collect()
    }

    /// RAII guard preventing macOS display sleep while Host daemon serves a remote session.
    pub struct MacKeepAwakeGuard {
        assertion_id: u32,
    }

    impl MacKeepAwakeGuard {
        pub fn acquire() -> Self {
            let assertion_id = unsafe { aether_mac_start_keep_awake() };
            info!(assertion_id, "acquired macOS IOPMAssertion keep-awake");
            Self { assertion_id }
        }
    }

    impl Drop for MacKeepAwakeGuard {
        fn drop(&mut self) {
            unsafe { aether_mac_stop_keep_awake(self.assertion_id) };
        }
    }

    /// RAII handle for a dynamically created `CGVirtualDisplay` (clamshell / resolution match).
    pub struct MacVirtualDisplay {
        handle: *mut c_void,
        pub display_id: u32,
    }

    unsafe impl Send for MacVirtualDisplay {}

    impl MacVirtualDisplay {
        pub fn create(
            width: u32,
            height: u32,
            refresh_hz: u16,
            hidpi: bool,
        ) -> Result<Self, PlatformError> {
            let mut display_id = 0u32;
            let handle = unsafe {
                aether_mac_create_virtual_display(
                    width,
                    height,
                    refresh_hz,
                    u8::from(hidpi),
                    &mut display_id,
                )
            };
            if handle.is_null() {
                return Err(PlatformError::VirtualDisplay(
                    "failed to instantiate CGVirtualDisplay via CoreGraphics runtime".to_string(),
                ));
            }
            info!(
                display_id,
                width, height, refresh_hz, "created macOS virtual display"
            );
            Ok(Self { handle, display_id })
        }
    }

    impl Drop for MacVirtualDisplay {
        fn drop(&mut self) {
            unsafe { aether_mac_destroy_virtual_display(self.handle) };
        }
    }

    struct StillDiffState {
        width: u32,
        height: u32,
        prev_rgba: Vec<u8>,
    }

    struct CallbackContext {
        display_id: u32,
        codec: VideoCodec,
        bit_depth: BitDepth,
        video_tx: mpsc::SyncSender<EncodedFrame>,
        still_tx: mpsc::SyncSender<StillRefinementFrame>,
        audio_tx: mpsc::SyncSender<Vec<f32>>,
        still_diff: Mutex<Option<StillDiffState>>,
    }

    extern "C" fn on_audio_pcm(
        ctx_ptr: *mut c_void,
        data: *const f32,
        sample_count: usize,
        _sample_rate: u32,
        _channels: u8,
    ) {
        if ctx_ptr.is_null() || data.is_null() || sample_count == 0 {
            return;
        }
        let ctx = unsafe { &*(ctx_ptr as *const CallbackContext) };
        let samples = unsafe { std::slice::from_raw_parts(data, sample_count).to_vec() };
        let _ = ctx.audio_tx.try_send(samples);
    }

    extern "C" fn on_encoded_video(
        ctx_ptr: *mut c_void,
        data: *const u8,
        len: usize,
        frame_id: u32,
        is_keyframe: u8,
        timestamp_us: u64,
        encode_us: u32,
    ) {
        if ctx_ptr.is_null() || data.is_null() || len == 0 {
            return;
        }
        let ctx = unsafe { &*(ctx_ptr as *const CallbackContext) };
        let payload = unsafe { Bytes::copy_from_slice(std::slice::from_raw_parts(data, len)) };
        let _ = ctx.video_tx.try_send(EncodedFrame {
            frame_id,
            display_id: ctx.display_id,
            codec: ctx.codec,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: ctx.bit_depth,
            is_keyframe: is_keyframe != 0,
            timestamp_us,
            encode_us,
            payload,
        });
    }

    extern "C" fn on_still_rgb(
        ctx_ptr: *mut c_void,
        data: *const u8,
        len: usize,
        width: u32,
        height: u32,
        base_frame_id: u32,
        timestamp_us: u64,
    ) {
        if ctx_ptr.is_null() || data.is_null() || len == 0 || width == 0 || height == 0 {
            return;
        }
        let ctx = unsafe { &*(ctx_ptr as *const CallbackContext) };
        let stride = (width as usize) * 4;
        let expected_rgba = stride * (height as usize);
        if len < expected_rgba {
            return;
        }
        let rgba = unsafe { std::slice::from_raw_parts(data, expected_rgba) };

        let mut guard = match ctx.still_diff.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        let prev_slice = guard
            .as_ref()
            .filter(|prev| prev.width == width && prev.height == height)
            .map(|prev| prev.prev_rgba.as_slice());
        let rects = diff_dirty_rects_4bpp(prev_slice, rgba, stride, width, height);
        if rects.is_empty() {
            return;
        }

        let mut tiles = Vec::with_capacity(rects.len());
        for rect in rects {
            let Ok(encoded) =
                encode_subrect_4bpp(rgba, stride, rect.x, rect.y, rect.width, rect.height, false)
            else {
                continue;
            };
            tiles.push(StillRefinementTile {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                codec: StillPatchCodec::QoiRgb,
                data: encoded,
            });
        }

        match guard.as_mut() {
            Some(prev) if prev.width == width && prev.height == height => {
                prev.prev_rgba.copy_from_slice(rgba);
            }
            _ => {
                *guard = Some(StillDiffState {
                    width,
                    height,
                    prev_rgba: rgba.to_vec(),
                });
            }
        }
        drop(guard);

        let _ = ctx.still_tx.try_send(StillRefinementFrame {
            base_frame_id,
            display_id: ctx.display_id,
            timestamp_us,
            tiles,
        });
    }

    struct MacPipelineInner {
        handle: *mut c_void,
        ctx_raw: *mut CallbackContext,
    }

    // SAFETY: All Swift bridge control calls (`setBitrate`, `forceKeyframe`, `requestStillRgb`)
    // are internally synchronized by `NSLock` / VideoToolbox thread-safe APIs; `Drop` runs once
    // when the final `Arc<MacPipelineInner>` reference drops.
    unsafe impl Send for MacPipelineInner {}
    unsafe impl Sync for MacPipelineInner {}

    impl Drop for MacPipelineInner {
        fn drop(&mut self) {
            unsafe {
                aether_mac_pipeline_set_audio_callback(self.handle, None);
                aether_mac_pipeline_stop(self.handle);
                drop(Box::from_raw(self.ctx_raw));
            }
        }
    }

    /// Thread-safe cloneable control handle for live bitrate, PLI keyframe, and still-RGB triggers.
    #[derive(Clone)]
    pub struct MacCaptureControl {
        inner: std::sync::Arc<MacPipelineInner>,
    }

    impl MacCaptureControl {
        pub fn set_bitrate_kbps(&self, bitrate_kbps: u32) {
            unsafe { aether_mac_pipeline_set_bitrate(self.inner.handle, bitrate_kbps) };
        }

        pub fn force_keyframe(&self) {
            unsafe { aether_mac_pipeline_force_keyframe(self.inner.handle) };
        }

        pub fn request_still_rgb(&self) {
            unsafe { aether_mac_pipeline_request_still_rgb(self.inner.handle) };
        }
    }

    /// Active macOS zero-copy `ScreenCaptureKit -> VideoToolbox` streaming pipeline.
    pub struct MacCapturePipeline {
        inner: std::sync::Arc<MacPipelineInner>,
        pub video_rx: mpsc::Receiver<EncodedFrame>,
        pub still_rx: mpsc::Receiver<StillRefinementFrame>,
        pub audio_rx: mpsc::Receiver<Vec<f32>>,
    }

    impl MacCapturePipeline {
        pub fn start(
            display_id: u32,
            codec: VideoCodec,
            bit_depth: BitDepth,
            width: u32,
            height: u32,
            target_fps: u16,
            bitrate_kbps: u32,
        ) -> Result<Self, MediaError> {
            // Do not hard-block on `CGPreflightScreenCaptureAccess()`; let ScreenCaptureKit's
            // live `SCShareableContent` + `SCStream.startCapture` be the authoritative check.
            let (video_tx, video_rx) = mpsc::sync_channel(4);
            let (still_tx, still_rx) = mpsc::sync_channel(2);
            let (audio_tx, audio_rx) = mpsc::sync_channel(16);
            let ctx = Box::new(CallbackContext {
                display_id,
                codec,
                bit_depth,
                video_tx,
                still_tx,
                audio_tx,
                still_diff: Mutex::new(None),
            });
            let ctx_raw = Box::into_raw(ctx);

            let codec_is_hevc = u8::from(matches!(codec, VideoCodec::Hevc));
            let depth_u8 = match bit_depth {
                BitDepth::Bit10 => 10,
                BitDepth::Bit8 => 8,
            };

            let handle = unsafe {
                aether_mac_pipeline_start(
                    display_id,
                    codec_is_hevc,
                    depth_u8,
                    width,
                    height,
                    target_fps,
                    bitrate_kbps,
                    ctx_raw.cast(),
                    on_encoded_video,
                    Some(on_still_rgb),
                )
            };
            if handle.is_null() {
                unsafe { drop(Box::from_raw(ctx_raw)) };
                return Err(MediaError::Pipeline(
                    "failed to start macOS ScreenCaptureKit + VideoToolbox pipeline".to_string(),
                ));
            }
            unsafe {
                aether_mac_pipeline_set_audio_callback(handle, Some(on_audio_pcm));
            }
            Ok(Self {
                inner: std::sync::Arc::new(MacPipelineInner { handle, ctx_raw }),
                video_rx,
                still_rx,
                audio_rx,
            })
        }

        pub fn control_handle(&self) -> MacCaptureControl {
            MacCaptureControl {
                inner: std::sync::Arc::clone(&self.inner),
            }
        }

        pub fn set_bitrate_kbps(&self, bitrate_kbps: u32) {
            unsafe { aether_mac_pipeline_set_bitrate(self.inner.handle, bitrate_kbps) };
        }

        pub fn force_keyframe(&self) {
            unsafe { aether_mac_pipeline_force_keyframe(self.inner.handle) };
        }

        pub fn request_still_rgb(&self) {
            unsafe { aether_mac_pipeline_request_still_rgb(self.inner.handle) };
        }
    }

    /// Native macOS `CGEvent` mouse & keyboard injector implementing [`InputInjector`].
    #[derive(Debug, Default)]
    pub struct MacInputInjector;

    impl InputInjector for MacInputInjector {
        fn inject_pointer(&mut self, event: PointerMoveDatagram) -> Result<(), PlatformError> {
            unsafe {
                aether_mac_inject_pointer(event.point.display_id, event.point.x, event.point.y);
            }
            Ok(())
        }

        fn inject_reliable(&mut self, event: ReliableInputEvent) -> Result<(), PlatformError> {
            match event {
                ReliableInputEvent::MouseButton {
                    point,
                    button,
                    state,
                } => {
                    let btn_code = match button {
                        MouseButton::Left => 0,
                        MouseButton::Right => 1,
                        MouseButton::Middle => 2,
                        MouseButton::Back => 3,
                        MouseButton::Forward => 4,
                    };
                    let pressed = u8::from(state == KeyState::Pressed);
                    unsafe {
                        aether_mac_inject_mouse_button(
                            point.display_id,
                            point.x,
                            point.y,
                            btn_code,
                            pressed,
                        );
                    }
                }
                ReliableInputEvent::MouseWheel {
                    delta_x,
                    delta_y,
                    pixel_precise,
                    ..
                } => unsafe {
                    aether_mac_inject_mouse_wheel(delta_x, delta_y, u8::from(pixel_precise));
                },
                ReliableInputEvent::Key { hid_usage, state } => {
                    if let Some(cg_code) = hid_to_macos_cgkeycode(hid_usage) {
                        let pressed = u8::from(state == KeyState::Pressed);
                        unsafe {
                            aether_mac_inject_key(cg_code, pressed);
                        }
                    }
                }
                ReliableInputEvent::ReleaseAllKeys => {
                    self.release_all_keys()?;
                }
            }
            Ok(())
        }

        fn release_all_keys(&mut self) -> Result<(), PlatformError> {
            unsafe { aether_mac_release_all_keys() };
            Ok(())
        }
    }

    extern "C" fn on_decoded_frame(
        user_ctx: *mut c_void,
        pixel_format: u8,
        width: u32,
        height: u32,
        plane0_stride: u32,
        plane0_ptr: *const u8,
        plane0_len: usize,
        plane1_stride: u32,
        plane1_ptr: *const u8,
        plane1_len: usize,
    ) {
        if user_ctx.is_null() || plane0_ptr.is_null() || plane0_len == 0 {
            return;
        }
        let slot = unsafe { &mut *(user_ctx as *mut Option<NativeFrameHandle>) };
        let p0 =
            unsafe { Bytes::copy_from_slice(std::slice::from_raw_parts(plane0_ptr, plane0_len)) };
        let handle = match pixel_format {
            0 if !plane1_ptr.is_null() && plane1_len > 0 => {
                let p1 = unsafe {
                    Bytes::copy_from_slice(std::slice::from_raw_parts(plane1_ptr, plane1_len))
                };
                NativeFrameHandle::CpuNv12 {
                    width,
                    height,
                    y_stride: plane0_stride,
                    uv_stride: plane1_stride,
                    y_plane: p0,
                    uv_plane: p1,
                }
            }
            1 if !plane1_ptr.is_null() && plane1_len > 0 => {
                let p1 = unsafe {
                    Bytes::copy_from_slice(std::slice::from_raw_parts(plane1_ptr, plane1_len))
                };
                NativeFrameHandle::CpuP010 {
                    width,
                    height,
                    y_stride: plane0_stride,
                    uv_stride: plane1_stride,
                    y_plane: p0,
                    uv_plane: p1,
                }
            }
            _ => NativeFrameHandle::CpuBgra {
                width,
                height,
                stride: plane0_stride,
                data: p0,
            },
        };
        *slot = Some(handle);
    }

    /// Native Apple Silicon `VideoToolbox` (`VTDecompressionSession`) hardware video decoder.
    ///
    /// Accepts Annex-B H.264 / HEVC (8-bit and 10-bit) frames and returns zero-copy
    /// `MacCvPixelBuffer` (`IOSurface`-backed `CVPixelBuffer`) handles by default for direct
    /// Metal / `wgpu` texture import (0-byte CPU readback), or `CpuNv12`/`CpuP010`/`CpuBgra`
    /// when configured for CPU readback or when IOSurface is unavailable.
    pub struct MacVideoDecoder {
        handle: *mut c_void,
        codec: VideoCodec,
        prefer_zero_copy: bool,
    }

    // SAFETY: `MacVideoDecoder` owns its `VTDecompressionSession` handle exclusively and only
    // accesses it through `&mut self` on the dedicated decoder thread.
    unsafe impl Send for MacVideoDecoder {}

    impl MacVideoDecoder {
        pub fn new(codec: VideoCodec, preferred_bit_depth: BitDepth) -> Result<Self, MediaError> {
            Self::create_inner(codec, preferred_bit_depth, true)
        }

        pub fn new_cpu_readback(
            codec: VideoCodec,
            preferred_bit_depth: BitDepth,
        ) -> Result<Self, MediaError> {
            Self::create_inner(codec, preferred_bit_depth, false)
        }

        fn create_inner(
            codec: VideoCodec,
            preferred_bit_depth: BitDepth,
            prefer_zero_copy: bool,
        ) -> Result<Self, MediaError> {
            let codec_is_hevc = match codec {
                VideoCodec::Hevc => 1u8,
                VideoCodec::H264 => 0u8,
                VideoCodec::Av1 => {
                    return Err(MediaError::BackendUnavailable(
                        "AV1 hardware decoding is not yet wired in MacVideoDecoder (use HEVC or H.264)"
                            .to_string(),
                    ));
                }
            };
            let bit_depth = match preferred_bit_depth {
                BitDepth::Bit10 => 10u8,
                BitDepth::Bit8 => 8u8,
            };
            let handle = unsafe { aether_mac_decoder_create(codec_is_hevc, bit_depth) };
            if handle.is_null() {
                return Err(MediaError::BackendUnavailable(
                    "aether_mac_decoder_create returned null".to_string(),
                ));
            }
            info!(
                codec = ?codec,
                bit_depth,
                zero_copy = prefer_zero_copy,
                "initialized macOS VideoToolbox hardware decoder"
            );
            Ok(Self {
                handle,
                codec,
                prefer_zero_copy,
            })
        }

        pub fn codec(&self) -> VideoCodec {
            self.codec
        }
    }

    impl VideoDecoder for MacVideoDecoder {
        fn decode(
            &mut self,
            frame: &EncodedFrame,
        ) -> Result<Option<NativeFrameHandle>, MediaError> {
            if frame.payload.is_empty() {
                return Ok(None);
            }
            let mut decoded: Option<NativeFrameHandle> = None;
            let rc = if self.prefer_zero_copy {
                let mut cvpb: *mut c_void = std::ptr::null_mut();
                let mut width = 0u32;
                let mut height = 0u32;
                let mut is_p010 = 0u8;
                let rc = unsafe {
                    aether_mac_decoder_decode_zero_copy(
                        self.handle,
                        frame.payload.as_ptr(),
                        frame.payload.len(),
                        frame.timestamp_us,
                        (&mut decoded as *mut Option<NativeFrameHandle>).cast(),
                        on_decoded_frame,
                        &mut cvpb,
                        &mut width,
                        &mut height,
                        &mut is_p010,
                    )
                };
                if rc == 2 && !cvpb.is_null() {
                    let gpu_frame =
                        unsafe { OpaqueGpuFrame::from_raw(cvpb as usize, aether_mac_cvpb_release) };
                    decoded = Some(NativeFrameHandle::MacCvPixelBuffer {
                        frame: gpu_frame,
                        width,
                        height,
                        is_p010: is_p010 != 0,
                    });
                }
                rc
            } else {
                unsafe {
                    aether_mac_decoder_decode(
                        self.handle,
                        frame.payload.as_ptr(),
                        frame.payload.len(),
                        frame.timestamp_us,
                        (&mut decoded as *mut Option<NativeFrameHandle>).cast(),
                        on_decoded_frame,
                    )
                }
            };
            if rc < 0 {
                return Err(MediaError::Pipeline(format!(
                    "VideoToolbox decode failed (OSStatus={rc})"
                )));
            }
            Ok(decoded)
        }
    }

    impl Drop for MacVideoDecoder {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe { aether_mac_decoder_destroy(self.handle) };
                self.handle = std::ptr::null_mut();
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::process::Command;

        use super::*;

        fn generate_annexb_idr_via_ffmpeg(
            codec_arg: &str,
            pix_fmt: &str,
            format: &str,
        ) -> Option<Vec<u8>> {
            let out = Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=128x128:rate=30:duration=0.1",
                    "-frames:v",
                    "1",
                    "-c:v",
                    codec_arg,
                    "-pix_fmt",
                    pix_fmt,
                    "-g",
                    "1",
                    "-bf",
                    "0",
                    "-f",
                    format,
                    "pipe:1",
                ])
                .output()
                .ok()?;
            if out.status.success() && !out.stdout.is_empty() {
                Some(out.stdout)
            } else {
                None
            }
        }

        #[test]
        fn videotoolbox_decodes_real_h264_and_hevc_10bit_annex_b_frames() {
            if let Some(h264) = generate_annexb_idr_via_ffmpeg("libx264", "yuv420p", "h264") {
                let frame = EncodedFrame {
                    frame_id: 1,
                    display_id: 0,
                    codec: VideoCodec::H264,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit8,
                    is_keyframe: true,
                    timestamp_us: 1000,
                    encode_us: 500,
                    payload: Bytes::from(h264),
                };

                let mut dec_zc = MacVideoDecoder::new(VideoCodec::H264, BitDepth::Bit8).unwrap();
                match dec_zc
                    .decode(&frame)
                    .unwrap()
                    .expect("decoded zero-copy H.264 frame")
                {
                    NativeFrameHandle::MacCvPixelBuffer {
                        width,
                        height,
                        is_p010,
                        frame: gpu,
                    } => {
                        assert_eq!((width, height), (128, 128));
                        assert!(!is_p010);
                        assert!(!gpu.as_ptr().is_null());
                    }
                    other => panic!(
                        "expected MacCvPixelBuffer from zero-copy H.264 decoder, got {other:?}"
                    ),
                }

                let mut dec =
                    MacVideoDecoder::new_cpu_readback(VideoCodec::H264, BitDepth::Bit8).unwrap();
                match dec
                    .decode(&frame)
                    .unwrap()
                    .expect("decoded CPU H.264 frame")
                {
                    NativeFrameHandle::CpuNv12 {
                        width,
                        height,
                        y_plane,
                        uv_plane,
                        ..
                    } => {
                        assert_eq!((width, height), (128, 128));
                        assert!(!y_plane.is_empty() && !uv_plane.is_empty());
                    }
                    other => panic!(
                        "expected CpuNv12 from CPU H.264 VideoToolbox decoder, got {other:?}"
                    ),
                }
            }

            if let Some(hevc10) = generate_annexb_idr_via_ffmpeg("libx265", "yuv420p10le", "hevc") {
                let frame = EncodedFrame {
                    frame_id: 2,
                    display_id: 0,
                    codec: VideoCodec::Hevc,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit10,
                    is_keyframe: true,
                    timestamp_us: 2000,
                    encode_us: 500,
                    payload: Bytes::from(hevc10),
                };

                let mut dec_zc = MacVideoDecoder::new(VideoCodec::Hevc, BitDepth::Bit10).unwrap();
                match dec_zc
                    .decode(&frame)
                    .unwrap()
                    .expect("decoded zero-copy HEVC 10-bit frame")
                {
                    NativeFrameHandle::MacCvPixelBuffer {
                        width,
                        height,
                        frame: gpu,
                        ..
                    } => {
                        assert_eq!((width, height), (128, 128));
                        assert!(!gpu.as_ptr().is_null());
                    }
                    other => panic!(
                        "expected MacCvPixelBuffer from zero-copy HEVC decoder, got {other:?}"
                    ),
                }

                let mut dec =
                    MacVideoDecoder::new_cpu_readback(VideoCodec::Hevc, BitDepth::Bit10).unwrap();
                match dec.decode(&frame).unwrap().expect("decoded CPU HEVC 10-bit frame") {
                    NativeFrameHandle::CpuP010 {
                        width,
                        height,
                        y_plane,
                        uv_plane,
                        ..
                    }
                    | NativeFrameHandle::CpuNv12 {
                        width,
                        height,
                        y_plane,
                        uv_plane,
                        ..
                    } => {
                        assert_eq!((width, height), (128, 128));
                        assert!(!y_plane.is_empty() && !uv_plane.is_empty());
                    }
                    other => panic!("expected CpuP010/CpuNv12 from CPU HEVC VideoToolbox decoder, got {other:?}"),
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    capture_system_cursor, check_permissions, install_window_chrome, list_displays,
    preflight_permissions, privacy_curtain_hide, privacy_curtain_is_active,
    privacy_curtain_show_color, privacy_curtain_show_image, privacy_curtain_show_text,
    request_accessibility_permission, request_screen_capture_permission, MacCaptureControl,
    MacCapturePipeline, MacInputInjector, MacKeepAwakeGuard, MacVideoDecoder, MacVirtualDisplay,
};
