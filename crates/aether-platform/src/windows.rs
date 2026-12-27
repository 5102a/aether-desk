//! Windows native backend (Milestone 1-B primary Viewer target: RTX 4090 NVDEC/DXVA + WH_KEYBOARD_LL).
//!
//! - Hardware video decoding: Windows Media Foundation (`IMFTransform`) backed by `ID3D11Device`
//!   and `IMFDXGIDeviceManager` with `MF_LOW_LATENCY = 1`, supporting H.264 (`NV12`),
//!   HEVC 8-bit (`NV12`) & 10-bit (`P010`), and AV1 (`NV12`/`P010`).
//! - Global system hotkey capture: Win32 `WH_KEYBOARD_LL` hook forwarding `Alt+Tab` / `Win`
//!   combinations to the remote Host only while the Viewer window is focused.

pub const BACKEND_NAME: &str = "windows-mf-d3d11-wgpu";

#[cfg(target_os = "windows")]
mod imp {
    use std::mem::ManuallyDrop;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, Once, OnceLock};
    use std::thread::{self, JoinHandle};

    use aether_media::traits::{EncodedFrame, MediaError, NativeFrameHandle, VideoDecoder};
    use aether_protocol::input::{KeyState, ModifierMapMode, ReliableInputEvent};
    use aether_protocol::media::{BitDepth, VideoCodec};
    use bytes::{Bytes, BytesMut};
    use tokio::sync::mpsc;
    use tracing::{debug, info, warn};
    use windows::core::{Interface, GUID};
    use windows::Win32::Foundation::{HMODULE, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
        D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_FORMAT_P010};
    use windows::Win32::Media::MediaFoundation::{
        IMF2DBuffer, IMFActivate, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer,
        IMFMediaType, IMFSample, IMFTransform, MFCreateDXGIDeviceManager, MFCreateMediaType,
        MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFStartup, MFTEnumEx,
        MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
        MFVideoFormat_P010, MFSTARTUP_NOSOCKET, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_HARDWARE,
        MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
        MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        MFT_REGISTER_TYPE_INFO, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
        MF_LOW_LATENCY, MF_MT_FRAME_SIZE, MF_MT_GEOMETRIC_APERTURE, MF_MT_MAJOR_TYPE,
        MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_SA_D3D11_AWARE, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
        TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, MSG,
        WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    use crate::input_map::{translate_modifier_hid, windows_scancode_to_hid};
    use crate::PlatformError;

    static MF_INIT: Once = Once::new();

    fn ensure_mf_initialized() -> Result<(), MediaError> {
        let mut init_err: Option<String> = None;
        MF_INIT.call_once(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) {
                init_err = Some(format!("MFStartup failed: {e}"));
            }
        });
        if let Some(err) = init_err {
            return Err(MediaError::BackendUnavailable(err));
        }
        Ok(())
    }

    fn codec_to_mf_subtype(codec: VideoCodec) -> GUID {
        match codec {
            VideoCodec::H264 => MFVideoFormat_H264,
            VideoCodec::Hevc => MFVideoFormat_HEVC,
            VideoCodec::Av1 => MFVideoFormat_AV1,
        }
    }

    fn pack_u64(hi: u32, lo: u32) -> u64 {
        ((hi as u64) << 32) | (lo as u64)
    }

    fn unpack_u64(v: u64) -> (u32, u32) {
        ((v >> 32) as u32, (v & 0xFFFF_FFFF) as u32)
    }

    /// Probe which hardware/DXVA video decoder codecs are installed and available via Media Foundation.
    pub fn probe_windows_hardware_decoders() -> Vec<VideoCodec> {
        if ensure_mf_initialized().is_err() {
            return Vec::new();
        }
        let mut found = Vec::new();
        for codec in [VideoCodec::Hevc, VideoCodec::H264, VideoCodec::Av1] {
            if has_decoder_mft(codec) {
                found.push(codec);
            }
        }
        found
    }

    fn has_decoder_mft(codec: VideoCodec) -> bool {
        let input_type = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: codec_to_mf_subtype(codec),
        };
        let flags = MFT_ENUM_FLAG_SYNCMFT
            | MFT_ENUM_FLAG_LOCALMFT
            | MFT_ENUM_FLAG_HARDWARE
            | MFT_ENUM_FLAG_SORTANDFILTER;
        unsafe {
            let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            let res = MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                flags,
                Some(&input_type),
                None,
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

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum OutputPixelFormat {
        Nv12,
        P010,
    }

    /// Windows Media Foundation + D3D11 DXVA/NVDEC low-latency hardware video decoder.
    pub struct MfD3d11VideoDecoder {
        codec: VideoCodec,
        preferred_bit_depth: BitDepth,
        d3d_device: ID3D11Device,
        d3d_context: ID3D11DeviceContext,
        _dxgi_manager: IMFDXGIDeviceManager,
        mft: IMFTransform,
        d3d11_accelerated: bool,
        output_format: OutputPixelFormat,
        width: u32,
        height: u32,
        // Width/height describe storage. The visible picture may exclude
        // right/bottom codec padding, e.g. 3840x2160 inside 3840x2176.
        visible: (u32, u32),
        staging_tex: Option<(u32, u32, OutputPixelFormat, ID3D11Texture2D)>,
        /// Reusable grow-only input COM sample + buffer (eliminates 2 COM allocations/frame).
        input_sample_cache: Option<(IMFSample, IMFMediaBuffer, u32)>,
    }

    // SAFETY: `ID3D11Device` is configured with `ID3D11Multithread::SetMultithreadProtected(true)`
    // and `MfD3d11VideoDecoder` is used exclusively by one owning decoder thread at a time (`&mut self`).
    unsafe impl Send for MfD3d11VideoDecoder {}

    impl MfD3d11VideoDecoder {
        /// Create a low-latency D3D11-backed Media Foundation decoder for `codec`.
        pub fn new(
            codec: VideoCodec,
            preferred_bit_depth: BitDepth,
            initial_width: u32,
            initial_height: u32,
        ) -> Result<Self, MediaError> {
            ensure_mf_initialized()?;

            unsafe {
                let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
                let mut d3d_device: Option<ID3D11Device> = None;
                let mut d3d_context: Option<ID3D11DeviceContext> = None;
                let mut actual_level = D3D_FEATURE_LEVEL::default();

                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    Some(&mut actual_level),
                    Some(&mut d3d_context),
                )
                .map_err(|e| {
                    MediaError::BackendUnavailable(format!("D3D11CreateDevice failed: {e}"))
                })?;

                let d3d_device = d3d_device.ok_or_else(|| {
                    MediaError::BackendUnavailable("D3D11CreateDevice returned null device".into())
                })?;
                let d3d_context = d3d_context.ok_or_else(|| {
                    MediaError::BackendUnavailable("D3D11CreateDevice returned null context".into())
                })?;

                if let Ok(mt) = d3d_device.cast::<ID3D11Multithread>() {
                    let _ = mt.SetMultithreadProtected(true);
                }

                let mut reset_token = 0u32;
                let mut dxgi_manager: Option<IMFDXGIDeviceManager> = None;
                MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_manager).map_err(|e| {
                    MediaError::BackendUnavailable(format!("MFCreateDXGIDeviceManager failed: {e}"))
                })?;
                let dxgi_manager = dxgi_manager.ok_or_else(|| {
                    MediaError::BackendUnavailable("null IMFDXGIDeviceManager".into())
                })?;
                dxgi_manager
                    .ResetDevice(&d3d_device, reset_token)
                    .map_err(|e| MediaError::Pipeline(format!("ResetDevice failed: {e}")))?;

                let mft = activate_sync_decoder_mft(codec)?;

                // Enable D3D11 DXVA/NVDEC acceleration + low-latency zero-reordering mode.
                let mut d3d11_accelerated = false;
                if let Ok(attrs) = mft.GetAttributes() {
                    let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                    if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0 {
                        let raw_mgr = dxgi_manager.as_raw() as usize;
                        if mft
                            .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, raw_mgr)
                            .is_ok()
                        {
                            d3d11_accelerated = true;
                        }
                    }
                }

                // Configure input compressed media type.
                let in_type = MFCreateMediaType()
                    .map_err(|e| MediaError::Pipeline(format!("MFCreateMediaType failed: {e}")))?;
                in_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|e| MediaError::Pipeline(e.to_string()))?;
                in_type
                    .SetGUID(&MF_MT_SUBTYPE, &codec_to_mf_subtype(codec))
                    .map_err(|e| MediaError::Pipeline(e.to_string()))?;
                in_type
                    .SetUINT64(
                        &MF_MT_FRAME_SIZE,
                        pack_u64(initial_width.max(16), initial_height.max(16)),
                    )
                    .map_err(|e| MediaError::Pipeline(e.to_string()))?;
                mft.SetInputType(0, &in_type, 0).map_err(|e| {
                    MediaError::Pipeline(format!("SetInputType({codec:?}) failed: {e}"))
                })?;

                let (output_format, width, height, visible) =
                    negotiate_output_type(&mft, preferred_bit_depth)?;

                let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
                let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

                info!(
                    codec = ?codec,
                    d3d11_accelerated,
                    output_format = ?output_format,
                    width,
                    height,
                    "initialized Windows Media Foundation hardware decoder"
                );

                Ok(Self {
                    codec,
                    preferred_bit_depth,
                    d3d_device,
                    d3d_context,
                    _dxgi_manager: dxgi_manager,
                    mft,
                    d3d11_accelerated,
                    output_format,
                    width,
                    height,
                    visible,
                    staging_tex: None,
                    input_sample_cache: None,
                })
            }
        }

        pub fn is_d3d11_accelerated(&self) -> bool {
            self.d3d11_accelerated
        }

        pub fn codec(&self) -> VideoCodec {
            self.codec
        }

        /// Flush buffered reference frames (e.g., on IDR or stream reset).
        pub fn drain_next_frame(&mut self) -> Result<Option<NativeFrameHandle>, MediaError> {
            unsafe { self.poll_output_sample() }
        }

        /// Flush the MFT's internal DPB reference chain cleanly when switching remote displays
        /// or recovering from a stream discontinuity so the next IDR decodes on frame 1.
        pub fn flush(&mut self) {
            unsafe {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                let _ = self
                    .mft
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            }
            self.staging_tex = None;
        }

        unsafe fn poll_output_sample(&mut self) -> Result<Option<NativeFrameHandle>, MediaError> {
            for _attempt in 0..4 {
                let info = self.mft.GetOutputStreamInfo(0).map_err(|e| {
                    MediaError::Pipeline(format!("GetOutputStreamInfo failed: {e}"))
                })?;
                let mft_provides = (info.dwFlags
                    & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                        | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
                    != 0;

                let sample_opt = if mft_provides {
                    None
                } else {
                    let s = MFCreateSample()
                        .map_err(|e| MediaError::Pipeline(format!("MFCreateSample failed: {e}")))?;
                    let buf = MFCreateMemoryBuffer(info.cbSize.max(4096)).map_err(|e| {
                        MediaError::Pipeline(format!("MFCreateMemoryBuffer failed: {e}"))
                    })?;
                    s.AddBuffer(&buf)
                        .map_err(|e| MediaError::Pipeline(format!("AddBuffer failed: {e}")))?;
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
                // Transfer ownership out of ManuallyDrop WITHOUT cloning so COM `Release()` runs
                // and returns hardware D3D11 DXVA surfaces to the MFT pool (cloning leaked every
                // surface and deadlocked NVDEC after ~12 frames!).
                let out_sample = ManuallyDrop::into_inner(out_entry.pSample);
                let _ = ManuallyDrop::into_inner(out_entry.pEvents);

                match res {
                    Ok(()) => {
                        if let Some(sample) = out_sample {
                            return self.extract_frame(&sample).map(Some);
                        }
                        return Ok(None);
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                        return Ok(None);
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        let (fmt, w, h, visible) =
                            negotiate_output_type(&self.mft, self.preferred_bit_depth)?;
                        debug!(format = ?fmt, width = w, height = h, ?visible, "MF decoder stream change");
                        self.output_format = fmt;
                        self.width = w;
                        self.height = h;
                        self.visible = visible;
                        self.staging_tex = None;
                        continue;
                    }
                    Err(e) => {
                        return Err(MediaError::Pipeline(format!("ProcessOutput failed: {e}")));
                    }
                }
            }
            Ok(None)
        }

        unsafe fn extract_frame(
            &mut self,
            sample: &IMFSample,
        ) -> Result<NativeFrameHandle, MediaError> {
            let buffer = sample.ConvertToContiguousBuffer().map_err(|e| {
                MediaError::Pipeline(format!("ConvertToContiguousBuffer failed: {e}"))
            })?;

            // Path 1: Hardware DXVA / D3D11 GPU surface (`IMFDXGIBuffer` -> staging readback).
            if let Ok(dxgi_buf) = buffer.cast::<IMFDXGIBuffer>() {
                let mut gpu_tex: Option<ID3D11Texture2D> = None;
                if dxgi_buf
                    .GetResource(
                        &ID3D11Texture2D::IID,
                        (&mut gpu_tex as *mut Option<ID3D11Texture2D>).cast(),
                    )
                    .is_ok()
                {
                    if let Some(gpu_tex) = gpu_tex {
                        let subresource = dxgi_buf.GetSubresourceIndex().unwrap_or(0);
                        return self.readback_d3d11_texture(&gpu_tex, subresource);
                    }
                }
            }

            // Path 2: Software / 2D-locked Media Foundation buffer (`IMF2DBuffer`).
            if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
                let mut scanline0 = std::ptr::null_mut();
                let mut pitch = 0i32;
                if buf2d.Lock2D(&mut scanline0, &mut pitch).is_ok() {
                    if pitch <= 0 || scanline0.is_null() {
                        let _ = buf2d.Unlock2D();
                    } else {
                        let stride = pitch as u32;
                        let w = self.width;
                        let h = self.height;
                        let y_len = (stride as usize) * (h as usize);
                        let uv_len = (stride as usize) * ((h / 2) as usize);
                        let total = std::slice::from_raw_parts(scanline0, y_len + uv_len);
                        let mut slab = BytesMut::with_capacity(y_len + uv_len);
                        slab.extend_from_slice(total);
                        let y_plane = slab.split_to(y_len).freeze();
                        let uv_plane = slab.freeze();
                        let _ = buf2d.Unlock2D();
                        return Ok(self.wrap_planar_frame(w, h, stride, stride, y_plane, uv_plane));
                    }
                }
            }

            // Path 3: Linear memory buffer lock fallback.
            let mut ptr = std::ptr::null_mut();
            let mut cur_len = 0u32;
            buffer
                .Lock(&mut ptr, None, Some(&mut cur_len))
                .map_err(|e| MediaError::Pipeline(format!("IMFMediaBuffer::Lock failed: {e}")))?;
            if ptr.is_null() {
                let _ = buffer.Unlock();
                return Err(MediaError::Pipeline(
                    "decoder returned a null buffer".into(),
                ));
            }
            let bytes = std::slice::from_raw_parts(ptr, cur_len as usize);
            let bpp = match self.output_format {
                OutputPixelFormat::Nv12 => 1usize,
                OutputPixelFormat::P010 => 2usize,
            };
            let stride = (self.width as usize) * bpp;
            let y_len = stride * (self.height as usize);
            let uv_len = stride * ((self.height / 2) as usize);
            if bytes.len() < y_len + uv_len {
                let _ = buffer.Unlock();
                return Err(MediaError::Pipeline(format!(
                    "decoded buffer too small: {} < {}",
                    bytes.len(),
                    y_len + uv_len
                )));
            }
            let mut slab = BytesMut::with_capacity(y_len + uv_len);
            slab.extend_from_slice(&bytes[..y_len + uv_len]);
            let y_plane = slab.split_to(y_len).freeze();
            let uv_plane = slab.freeze();
            let _ = buffer.Unlock();
            Ok(self.wrap_planar_frame(
                self.width,
                self.height,
                stride as u32,
                stride as u32,
                y_plane,
                uv_plane,
            ))
        }

        unsafe fn readback_d3d11_texture(
            &mut self,
            gpu_tex: &ID3D11Texture2D,
            subresource: u32,
        ) -> Result<NativeFrameHandle, MediaError> {
            let mut src_desc = D3D11_TEXTURE2D_DESC::default();
            gpu_tex.GetDesc(&mut src_desc);

            let fmt = if src_desc.Format == DXGI_FORMAT_P010 {
                OutputPixelFormat::P010
            } else {
                OutputPixelFormat::Nv12
            };
            let copy_w = self.width.min(src_desc.Width).max(2);
            let copy_h = self.height.min(src_desc.Height).max(2);

            let need_new_staging = match &self.staging_tex {
                Some((sw, sh, sf, _)) => *sw != copy_w || *sh != copy_h || *sf != fmt,
                None => true,
            };
            if need_new_staging {
                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: copy_w,
                    Height: copy_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: match fmt {
                        OutputPixelFormat::P010 => DXGI_FORMAT_P010,
                        OutputPixelFormat::Nv12 => DXGI_FORMAT_NV12,
                    },
                    SampleDesc: src_desc.SampleDesc,
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut tex: Option<ID3D11Texture2D> = None;
                self.d3d_device
                    .CreateTexture2D(&staging_desc, None, Some(&mut tex))
                    .map_err(|e| {
                        MediaError::Pipeline(format!("CreateTexture2D staging failed: {e}"))
                    })?;
                let tex = tex.ok_or_else(|| MediaError::Pipeline("null staging texture".into()))?;
                self.staging_tex = Some((copy_w, copy_h, fmt, tex));
            }

            let (_, _, _, staging) = self
                .staging_tex
                .as_ref()
                .expect("staging texture initialized");
            let src_box = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: copy_w,
                bottom: copy_h,
                back: 1,
            };
            self.d3d_context.CopySubresourceRegion(
                staging,
                0,
                0,
                0,
                0,
                gpu_tex,
                subresource,
                Some(&src_box),
            );

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.d3d_context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| MediaError::Pipeline(format!("D3D11 staging Map failed: {e}")))?;

            let stride = mapped.RowPitch;
            let y_bytes = (stride as usize) * (copy_h as usize);
            let uv_bytes = (stride as usize) * ((copy_h / 2) as usize);
            let slice = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), y_bytes + uv_bytes);
            // Single contiguous BytesMut slab split into Y and UV planes cuts 4K/P010 heap
            // allocations & OS page faults in half (1 allocation instead of 2 per frame).
            let mut slab = BytesMut::with_capacity(y_bytes + uv_bytes);
            slab.extend_from_slice(slice);
            let y_plane = slab.split_to(y_bytes).freeze();
            let uv_plane = slab.freeze();
            self.d3d_context.Unmap(staging, 0);

            self.output_format = fmt;
            Ok(self.wrap_planar_frame(copy_w, copy_h, stride, stride, y_plane, uv_plane))
        }

        fn wrap_planar_frame(
            &self,
            width: u32,
            height: u32,
            y_stride: u32,
            uv_stride: u32,
            y_plane: Bytes,
            uv_plane: Bytes,
        ) -> NativeFrameHandle {
            // Crop *after* locating the UV plane at the storage height.
            let width = width.min(self.visible.0);
            let height = height.min(self.visible.1);
            let y_plane = y_plane.slice(..y_stride as usize * height as usize);
            let uv_plane = uv_plane.slice(..uv_stride as usize * (height / 2) as usize);
            match self.output_format {
                OutputPixelFormat::P010 => NativeFrameHandle::CpuP010 {
                    width,
                    height,
                    y_stride,
                    uv_stride,
                    y_plane,
                    uv_plane,
                },
                OutputPixelFormat::Nv12 => NativeFrameHandle::CpuNv12 {
                    width,
                    height,
                    y_stride,
                    uv_stride,
                    y_plane,
                    uv_plane,
                },
            }
        }
    }

    impl VideoDecoder for MfD3d11VideoDecoder {
        fn decode(
            &mut self,
            frame: &EncodedFrame,
        ) -> Result<Option<NativeFrameHandle>, MediaError> {
            if frame.payload.is_empty() {
                return Ok(None);
            }
            unsafe {
                let len = u32::try_from(frame.payload.len())
                    .map_err(|_| MediaError::Pipeline("encoded frame exceeds u32".into()))?;
                let need_realloc = match &self.input_sample_cache {
                    Some((_, _, cap)) => *cap < len,
                    None => true,
                };
                if need_realloc {
                    let cap = len.next_power_of_two().max(64 * 1024);
                    let sample = MFCreateSample()
                        .map_err(|e| MediaError::Pipeline(format!("MFCreateSample failed: {e}")))?;
                    let buf = MFCreateMemoryBuffer(cap).map_err(|e| {
                        MediaError::Pipeline(format!("MFCreateMemoryBuffer failed: {e}"))
                    })?;
                    sample
                        .AddBuffer(&buf)
                        .map_err(|e| MediaError::Pipeline(format!("AddBuffer failed: {e}")))?;
                    self.input_sample_cache = Some((sample, buf, cap));
                }
                let (sample, buf, _) = self
                    .input_sample_cache
                    .as_ref()
                    .expect("input sample cached");
                let mut dst = std::ptr::null_mut();
                buf.Lock(&mut dst, None, None)
                    .map_err(|e| MediaError::Pipeline(format!("input Lock failed: {e}")))?;
                std::ptr::copy_nonoverlapping(frame.payload.as_ptr(), dst, frame.payload.len());
                buf.Unlock()
                    .map_err(|e| MediaError::Pipeline(format!("input Unlock failed: {e}")))?;
                buf.SetCurrentLength(len)
                    .map_err(|e| MediaError::Pipeline(format!("SetCurrentLength failed: {e}")))?;
                let _ = sample.SetSampleTime((frame.timestamp_us as i64).saturating_mul(10));
                let sample_clone = sample.clone();

                if let Err(e) = self.mft.ProcessInput(0, &sample_clone, 0) {
                    // If MFT output buffer is full, drain once and retry ProcessInput.
                    let drained = self.poll_output_sample()?;
                    self.mft.ProcessInput(0, &sample_clone, 0).map_err(|e2| {
                        MediaError::Pipeline(format!("ProcessInput failed: {e} / {e2}"))
                    })?;
                    if drained.is_some() {
                        return Ok(drained);
                    }
                }

                self.poll_output_sample()
            }
        }
    }

    unsafe fn activate_sync_decoder_mft(codec: VideoCodec) -> Result<IMFTransform, MediaError> {
        let input_type = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: codec_to_mf_subtype(codec),
        };
        let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER;

        let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(&input_type),
            None,
            &mut activates,
            &mut count,
        )
        .map_err(|e| MediaError::BackendUnavailable(format!("MFTEnumEx({codec:?}) failed: {e}")))?;

        if count == 0 || activates.is_null() {
            return Err(MediaError::BackendUnavailable(format!(
                "no Media Foundation sync/DXVA decoder registered for {codec:?}"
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
            match act.ActivateObject::<IMFTransform>() {
                Ok(mft) => return Ok(mft),
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(MediaError::BackendUnavailable(format!(
            "failed activating {codec:?} decoder MFT: {last_err}"
        )))
    }

    // MFVideoArea stores two fixed-point MFOffsets followed by a signed SIZE.
    // Accept only origin-aligned 4:2:0 apertures completely inside the buffer.
    fn origin_aperture(bytes: &[u8; 16], w: u32, h: u32) -> Option<(u32, u32)> {
        if bytes[..8] != [0; 8] {
            return None;
        }
        let width = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
        let height = u32::from_le_bytes(bytes[12..].try_into().ok()?);
        ((2..=w).contains(&width) && (2..=h).contains(&height) && width & 1 == 0 && height & 1 == 0)
            .then_some((width, height))
    }

    unsafe fn display_area(mt: &IMFMediaType, w: u32, h: u32) -> (u32, u32) {
        for key in [MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_GEOMETRIC_APERTURE] {
            let mut raw = [0u8; 16];
            let mut written = 0;
            if mt.GetBlob(&key, &mut raw, Some(&mut written)).is_ok() && written == 16 {
                if let Some(area) = origin_aperture(&raw, w, h) {
                    return area;
                }
            }
        }
        (w, h)
    }

    #[test]
    fn decoder_aperture_excludes_padding_without_accepting_invalid_rects() {
        let mut bytes = [0; 16];
        bytes[8..12].copy_from_slice(&3840u32.to_le_bytes());
        bytes[12..].copy_from_slice(&2160u32.to_le_bytes());
        assert_eq!(origin_aperture(&bytes, 3840, 2176), Some((3840, 2160)));
        assert_eq!(origin_aperture(&bytes, 3840, 1080), None);
        bytes[12] |= 1;
        assert_eq!(origin_aperture(&bytes, 3840, 2176), None);
        bytes[12] &= !1;
        bytes[0] = 1;
        assert_eq!(origin_aperture(&bytes, 3840, 2176), None);
    }

    unsafe fn negotiate_output_type(
        mft: &IMFTransform,
        preferred_bit_depth: BitDepth,
    ) -> Result<(OutputPixelFormat, u32, u32, (u32, u32)), MediaError> {
        let preferred_order = match preferred_bit_depth {
            BitDepth::Bit10 => [
                (MFVideoFormat_P010, OutputPixelFormat::P010),
                (MFVideoFormat_NV12, OutputPixelFormat::Nv12),
            ],
            BitDepth::Bit8 => [
                (MFVideoFormat_NV12, OutputPixelFormat::Nv12),
                (MFVideoFormat_P010, OutputPixelFormat::P010),
            ],
        };

        let mut available: Vec<IMFMediaType> = Vec::new();
        for idx in 0..64u32 {
            match mft.GetOutputAvailableType(0, idx) {
                Ok(mt) => available.push(mt),
                Err(_) => break,
            }
        }

        for (target_guid, fmt) in preferred_order {
            for mt in &available {
                if let Ok(sub) = mt.GetGUID(&MF_MT_SUBTYPE) {
                    if sub == target_guid && mft.SetOutputType(0, mt, 0).is_ok() {
                        let (w, h) = mt
                            .GetUINT64(&MF_MT_FRAME_SIZE)
                            .map(unpack_u64)
                            .unwrap_or((1920, 1080));
                        let (w, h) = (w.max(2), h.max(2));
                        return Ok((fmt, w, h, display_area(mt, w, h)));
                    }
                }
            }
        }

        Err(MediaError::BackendUnavailable(
            "decoder MFT offered neither P010 nor NV12 output format".to_string(),
        ))
    }

    // =========================================================================
    // Low-level Windows keyboard hook (`WH_KEYBOARD_LL`) for Alt+Tab / Win capture
    // =========================================================================

    struct HookSharedState {
        active: Arc<AtomicBool>,
        modifier_mode: Mutex<ModifierMapMode>,
        tx: mpsc::UnboundedSender<ReliableInputEvent>,
    }

    static HOOK_STATE: OnceLock<Mutex<Option<Arc<HookSharedState>>>> = OnceLock::new();

    unsafe extern "system" fn ll_keyboard_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 {
            let guard = HOOK_STATE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .ok()
                .and_then(|g| g.clone());
            if let Some(state) = guard {
                if state.active.load(Ordering::Relaxed) {
                    let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
                    let extended = (kb.flags.0 & LLKHF_EXTENDED.0) != 0;
                    let key_state = match wparam.0 as u32 {
                        WM_KEYDOWN | WM_SYSKEYDOWN => Some(KeyState::Pressed),
                        WM_KEYUP | WM_SYSKEYUP => Some(KeyState::Released),
                        _ => None,
                    };
                    if let Some(ks) = key_state {
                        if let Some(raw_hid) = windows_scancode_to_hid(kb.scanCode as u16, extended)
                        {
                            // Intercept Windows/GUI keys and Alt+Tab so they control the remote Mac
                            // instead of opening the local Windows Start Menu or Task Switcher.
                            let is_sys_hotkey = matches!(raw_hid, 0xE3 | 0xE7)
                                || (raw_hid == 0x2B
                                    && matches!(wparam.0 as u32, WM_SYSKEYDOWN | WM_SYSKEYUP));
                            if is_sys_hotkey {
                                let mode = state
                                    .modifier_mode
                                    .lock()
                                    .map(|m| *m)
                                    .unwrap_or(ModifierMapMode::OfficeProductivity);
                                let mapped = translate_modifier_hid(raw_hid, mode);
                                let _ = state.tx.send(ReliableInputEvent::Key {
                                    hid_usage: mapped,
                                    state: ks,
                                });
                                return LRESULT(1);
                            }
                        }
                    }
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    /// RAII handle for the Win32 `WH_KEYBOARD_LL` hook capturing system hotkeys while focused.
    pub struct LowLevelKeyboardHook {
        active: Arc<AtomicBool>,
        thread_id: u32,
        join: Option<JoinHandle<()>>,
    }

    impl LowLevelKeyboardHook {
        pub fn install(
            modifier_mode: ModifierMapMode,
            tx: mpsc::UnboundedSender<ReliableInputEvent>,
        ) -> Result<Self, PlatformError> {
            let active = Arc::new(AtomicBool::new(false));
            let shared = Arc::new(HookSharedState {
                active: active.clone(),
                modifier_mode: Mutex::new(modifier_mode),
                tx,
            });
            *HOOK_STATE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .expect("hook lock poisoned") = Some(shared);

            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
            let join = thread::Builder::new()
                .name("aether-win-ll-kbd-hook".to_string())
                .spawn(move || unsafe {
                    let tid = GetCurrentThreadId();
                    let hook: HHOOK =
                        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) {
                            Ok(h) => h,
                            Err(e) => {
                                let _ = ready_tx.send(Err(e.to_string()));
                                return;
                            }
                        };
                    let _ = ready_tx.send(Ok(tid));
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = UnhookWindowsHookEx(hook);
                })
                .map_err(|e| {
                    PlatformError::InputInjection(format!("spawn hook thread failed: {e}"))
                })?;

            let thread_id = ready_rx
                .recv()
                .map_err(|e| PlatformError::InputInjection(e.to_string()))?
                .map_err(PlatformError::InputInjection)?;

            Ok(Self {
                active,
                thread_id,
                join: Some(join),
            })
        }

        pub fn set_focused(&self, focused: bool) {
            self.active.store(focused, Ordering::Relaxed);
        }
    }

    impl Drop for LowLevelKeyboardHook {
        fn drop(&mut self) {
            self.active.store(false, Ordering::Relaxed);
            if let Ok(mut g) = HOOK_STATE.get_or_init(|| Mutex::new(None)).lock() {
                *g = None;
            }
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
            warn!("uninstalled Windows WH_KEYBOARD_LL hotkey hook");
        }
    }

    #[cfg(test)]
    mod tests {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        use aether_protocol::media::ChromaSubsampling;

        use super::*;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        fn generate_annexb_idr_via_ffmpeg(
            codec_arg: &str,
            pix_fmt: &str,
            format: &str,
        ) -> Option<Vec<u8>> {
            let out = Command::new("ffmpeg")
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=128x128:rate=30:duration=0.1",
                    "-frames:v",
                    "3",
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
        fn probes_h264_and_hevc_hardware_decoders_on_windows() {
            let codecs = probe_windows_hardware_decoders();
            let is_ci = std::env::var_os("CI").is_some();
            if is_ci && codecs.is_empty() {
                // Minimal Windows Server CI images may omit desktop Media Foundation codecs.
                return;
            }
            assert!(
                codecs.contains(&VideoCodec::H264),
                "expected H.264 Media Foundation decoder, found: {codecs:?}"
            );
            if !is_ci {
                assert!(
                    codecs.contains(&VideoCodec::Hevc),
                    "expected HEVC Media Foundation decoder on workstation, found: {codecs:?}"
                );
            }
        }

        #[test]
        fn mf_d3d11_decodes_real_h264_and_hevc_10bit_bitstreams_on_gpu() {
            let is_ci = std::env::var_os("CI").is_some();

            // 1. Real H.264 8-bit Annex-B decode -> NV12
            if let Some(h264_stream) = generate_annexb_idr_via_ffmpeg("libx264", "yuv420p", "h264")
            {
                let mut dec =
                    match MfD3d11VideoDecoder::new(VideoCodec::H264, BitDepth::Bit8, 128, 128) {
                        Ok(d) => d,
                        Err(e) if is_ci => {
                            eprintln!("skipping H.264 GPU decode on headless CI: {e}");
                            return;
                        }
                        Err(e) => panic!("H.264 MF D3D11 decoder must initialize: {e}"),
                    };
                if !is_ci {
                    assert!(
                        dec.is_d3d11_accelerated(),
                        "H.264 decoder should bind D3D11 DXVA"
                    );
                }

                let frame = EncodedFrame {
                    frame_id: 1,
                    display_id: 0,
                    codec: VideoCodec::H264,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit8,
                    is_keyframe: true,
                    timestamp_us: 1000,
                    encode_us: 1000,
                    payload: Bytes::from(h264_stream),
                };
                let mut decoded = dec.decode(&frame).unwrap();
                if decoded.is_none() {
                    decoded = dec.drain_next_frame().unwrap();
                }
                match decoded.expect("must decode at least one H.264 frame") {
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
                    other => panic!("expected CpuNv12 from H.264 decoder, got {other:?}"),
                }
            }

            // 2. Real HEVC 10-bit Annex-B decode (same bitstream format Mac M2 Pro VideoToolbox emits!) -> P010
            if let Some(hevc10_stream) =
                generate_annexb_idr_via_ffmpeg("libx265", "yuv420p10le", "hevc")
            {
                let mut dec =
                    match MfD3d11VideoDecoder::new(VideoCodec::Hevc, BitDepth::Bit10, 128, 128) {
                        Ok(d) => d,
                        Err(e) if is_ci => {
                            eprintln!("skipping HEVC 10-bit GPU decode on headless CI: {e}");
                            return;
                        }
                        Err(e) => panic!("HEVC 10-bit MF D3D11 decoder must initialize: {e}"),
                    };
                if !is_ci {
                    assert!(
                        dec.is_d3d11_accelerated(),
                        "HEVC decoder should bind D3D11 DXVA"
                    );
                }

                let frame = EncodedFrame {
                    frame_id: 1,
                    display_id: 0,
                    codec: VideoCodec::Hevc,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit10,
                    is_keyframe: true,
                    timestamp_us: 2000,
                    encode_us: 1000,
                    payload: Bytes::from(hevc10_stream),
                };
                let mut decoded = dec.decode(&frame).unwrap();
                if decoded.is_none() {
                    decoded = dec.drain_next_frame().unwrap();
                }
                match decoded.expect("must decode at least one HEVC 10-bit frame") {
                    NativeFrameHandle::CpuP010 {
                        width,
                        height,
                        y_plane,
                        uv_plane,
                        ..
                    } => {
                        assert_eq!((width, height), (128, 128));
                        assert!(!y_plane.is_empty() && !uv_plane.is_empty());
                    }
                    NativeFrameHandle::CpuNv12 { width, height, .. } => {
                        // Acceptable fallback if system MFT outputs NV12 on certain drivers.
                        assert_eq!((width, height), (128, 128));
                    }
                    other => {
                        panic!("expected CpuP010/CpuNv12 from HEVC 10-bit decoder, got {other:?}")
                    }
                }
            }
        }

        #[test]
        fn mf_d3d11_decodes_35_consecutive_3456x2160_hevc10_frames() {
            let is_ci = std::env::var_os("CI").is_some();
            if is_ci {
                return;
            }
            let out = Command::new("ffmpeg")
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=3456x2160:rate=30:duration=1.2",
                    "-frames:v",
                    "35",
                    "-c:v",
                    "libx265",
                    "-preset",
                    "ultrafast",
                    "-pix_fmt",
                    "yuv420p10le",
                    "-x265-params",
                    "bframes=0:keyint=30:min-keyint=30:repeat-headers=1:log-level=error",
                    "-f",
                    "hevc",
                    "pipe:1",
                ])
                .output()
                .expect("ffmpeg must run");
            assert!(out.status.success() && !out.stdout.is_empty());

            // Split Annex-B HEVC stream into per-frame Access Units (each starts at VPS/IDR or slice NAL).
            let raw = out.stdout;
            let mut starts = Vec::new();
            let mut i = 0;
            while i + 4 < raw.len() {
                let sc_len = if raw[i..].starts_with(&[0, 0, 0, 1]) {
                    4
                } else if raw[i..].starts_with(&[0, 0, 1]) {
                    3
                } else {
                    i += 1;
                    continue;
                };
                let nal_type = (raw[i + sc_len] >> 1) & 0x3F;
                starts.push((i, nal_type));
                i += sc_len + 1;
            }
            // Group NALs into access units: new AU starts at VPS(32) or a non-parameter VCL slice (<=31)
            // when the previous NAL was already a VCL slice.
            let mut frames: Vec<(bool, Vec<u8>)> = Vec::new();
            let mut au_start = 0usize;
            let mut has_vcl = false;
            let mut is_idr = false;
            for (idx, &(pos, nal_type)) in starts.iter().enumerate() {
                let is_param = matches!(nal_type, 32..=34);
                let is_vcl = nal_type <= 31;
                if idx > 0 && has_vcl && (is_param || is_vcl) {
                    frames.push((is_idr, raw[au_start..pos].to_vec()));
                    au_start = pos;
                    has_vcl = false;
                    is_idr = false;
                }
                if is_vcl {
                    has_vcl = true;
                    if matches!(nal_type, 19 | 20) {
                        is_idr = true;
                    }
                }
            }
            if has_vcl && au_start < raw.len() {
                frames.push((is_idr, raw[au_start..].to_vec()));
            }
            eprintln!("SPLIT_FRAMES={}", frames.len());
            assert!(
                frames.len() >= 30,
                "expected >=30 HEVC AUs, got {}",
                frames.len()
            );

            // Match exact live log geometry: initial 3456x2234 -> stream 3456x2160!
            let mut dec =
                MfD3d11VideoDecoder::new(VideoCodec::Hevc, BitDepth::Bit10, 3456, 2234).unwrap();
            let mut decoded_ok = 0usize;
            let mut none_count = 0usize;
            for (idx, (key, bytes)) in frames.iter().enumerate() {
                let frame = EncodedFrame {
                    frame_id: (idx + 1) as u32,
                    display_id: 0,
                    codec: VideoCodec::Hevc,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit10,
                    is_keyframe: *key,
                    timestamp_us: ((idx + 1) as u64) * 33_333,
                    encode_us: 1000,
                    payload: Bytes::from(bytes.clone()),
                };
                match dec.decode(&frame) {
                    Ok(Some(h)) => {
                        decoded_ok += 1;
                        if decoded_ok <= 5 || decoded_ok.is_multiple_of(10) {
                            eprintln!(
                                "DECODED #{decoded_ok} from frame_id={} (key={key}): {:?}",
                                frame.frame_id,
                                std::mem::discriminant(&h)
                            );
                        }
                        while let Ok(Some(_)) = dec.drain_next_frame() {
                            decoded_ok += 1;
                        }
                    }
                    Ok(None) => {
                        none_count += 1;
                        eprintln!(
                            "OK_NONE at frame_id={} (key={key}, bytes={})",
                            frame.frame_id,
                            bytes.len()
                        );
                    }
                    Err(e) => {
                        panic!(
                            "DECODE_ERR at frame_id={} (decoded_ok={decoded_ok}): {e}",
                            frame.frame_id
                        );
                    }
                }
            }
            eprintln!("FINAL decoded_ok={decoded_ok} none_count={none_count}");
            assert!(
                decoded_ok >= 30,
                "expected >=30 decoded frames, got {decoded_ok} (none={none_count})"
            );

            // Also verify packet-loss + out-of-order recovery (frames 7..12 before keyframe 1,
            // then drop frame 15, then recover at IDR frame 31 + P-frames 32..35).
            let mut dec2 =
                MfD3d11VideoDecoder::new(VideoCodec::Hevc, BitDepth::Bit10, 3456, 2234).unwrap();
            let seq: Vec<usize> = (6..12)
                .chain(std::iter::once(0))
                .chain(12..14)
                .chain(15..35)
                .collect();
            let mut recovered_after_idr = 0usize;
            for &idx in &seq {
                let (key, bytes) = &frames[idx];
                let frame = EncodedFrame {
                    frame_id: (idx + 1) as u32,
                    display_id: 0,
                    codec: VideoCodec::Hevc,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit10,
                    is_keyframe: *key,
                    timestamp_us: ((idx + 1) as u64) * 33_333,
                    encode_us: 1000,
                    payload: Bytes::from(bytes.clone()),
                };
                match dec2.decode(&frame) {
                    Ok(Some(_)) => {
                        if idx >= 30 {
                            recovered_after_idr += 1;
                        }
                        while let Ok(Some(_)) = dec2.drain_next_frame() {
                            if idx >= 30 {
                                recovered_after_idr += 1;
                            }
                        }
                    }
                    Ok(None) => {
                        eprintln!("LOSS_TEST OK_NONE at frame_id={} (key={key})", idx + 1);
                    }
                    Err(e) => {
                        eprintln!("LOSS_TEST ERR at frame_id={} (key={key}): {e}", idx + 1);
                    }
                }
            }
            eprintln!("LOSS_TEST recovered_after_idr={recovered_after_idr}");
            assert!(
                recovered_after_idr >= 4,
                "decoder must recover cleanly after loss + IDR, got {recovered_after_idr}"
            );
        }

        #[test]
        fn windows_capture_system_cursor_returns_valid_rgba_or_hidden() {
            if let Some(cur) = crate::windows_host::capture_system_cursor() {
                if cur.visible {
                    assert!(cur.width > 0 && cur.width <= 128);
                    assert!(cur.height > 0 && cur.height <= 128);
                    assert!(cur.hotspot_x < cur.width);
                    assert!(cur.hotspot_y < cur.height);
                    assert_eq!(
                        cur.rgba.len(),
                        (cur.width as usize) * (cur.height as usize) * 4
                    );
                } else {
                    assert!(cur.rgba.is_empty());
                }
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use crate::windows_host::{
    capture_system_cursor, list_displays, probe_windows_hardware_encoders, WinAudioCapturer,
    WinCaptureControl, WinCapturePipeline, WinInputInjector, WinKeepAwakeGuard,
    WinSingleInstanceGuard,
};
#[cfg(target_os = "windows")]
pub use crate::windows_service::{
    enable_software_sas_policy, install_system_service, is_running_as_system, is_running_elevated,
    query_system_service_status, restart_system_service, run_windows_service_broker,
    send_sas_ctrl_alt_del, sync_thread_to_input_desktop, uninstall_system_service,
    DesktopSyncOutcome, WinSystemServiceStatus, WINDOWS_SERVICE_DISPLAY_NAME, WINDOWS_SERVICE_NAME,
};
#[cfg(target_os = "windows")]
pub use imp::{probe_windows_hardware_decoders, LowLevelKeyboardHook, MfD3d11VideoDecoder};
