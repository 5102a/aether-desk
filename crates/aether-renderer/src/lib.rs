//! Unified cross-platform `wgpu 30` renderer for AetherDesk (Route A2).
//!
//! Renders hardware-decoded video frames (`MacCvPixelBuffer` zero-copy `IOSurface -> MTLTexture`,
//! `BGRA8`, 8-bit `NV12`, and 10-bit `P010` with hardware bilinear `R16Unorm`/`Rg16Unorm`
//! when supported) with GPU BT.709 color conversion and composites pixel-exact lossless RGB/QOI
//! `StillRefinementTile` dirty rectangles over static regions for razor-sharp remote coding text.

use aether_media::traits::NativeFrameHandle;
use aether_protocol::media::{StillPatchCodec, StillRefinementFrame};
use thiserror::Error;
use tracing::{debug, info, warn};

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("no compatible GPU adapter found")]
    NoAdapter,
    #[error("failed to request GPU device: {0}")]
    DeviceRequest(String),
    #[error("surface creation failed: {0}")]
    Surface(String),
    #[error("unsupported frame handle for wgpu upload: {0}")]
    UnsupportedFrame(&'static str),
    #[error("invalid still refinement tile: {0}")]
    InvalidStillTile(String),
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct ShaderUniforms {
    pixel_mode: u32,
    overlay_active: u32,
    video_width: u32,
    video_height: u32,
    uv_scale_x: f32,
    uv_scale_y: f32,
    _pad0: f32,
    _pad1: f32,
}

impl ShaderUniforms {
    fn as_bytes(&self) -> &[u8] {
        // SAFETY: `ShaderUniforms` is `#[repr(C)]` POD composed exclusively of u32/f32.
        unsafe {
            std::slice::from_raw_parts(
                (self as *const Self).cast::<u8>(),
                std::mem::size_of::<Self>(),
            )
        }
    }
}

/// Shared 1×1 placeholder textures so we only allocate full-resolution GPU textures
/// for the active video format (eliminating ~75–88% redundant VRAM at 4K).
struct DummyTextures {
    bgra_view: wgpu::TextureView,
    y8_view: wgpu::TextureView,
    uv8_view: wgpu::TextureView,
    y16_view: wgpu::TextureView,
    uv16_view: wgpu::TextureView,
    overlay_view: wgpu::TextureView,
    // Keep backing textures alive for the lifetime of the renderer.
    _textures: [wgpu::Texture; 6],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum ActiveSlotKind {
    Empty,
    Bgra,
    Nv12,
    P010Unorm,
    P010Uint,
    ImportedFilterableYuv,
    ImportedUintYuv,
}

struct ActiveVideoState {
    width: u32,
    height: u32,
    kind: ActiveSlotKind,
    bgra: Option<wgpu::Texture>,
    bgra_view: Option<wgpu::TextureView>,
    y_filterable: Option<wgpu::Texture>,
    y_filterable_view: Option<wgpu::TextureView>,
    uv_filterable: Option<wgpu::Texture>,
    uv_filterable_view: Option<wgpu::TextureView>,
    y_uint: Option<wgpu::Texture>,
    y_uint_view: Option<wgpu::TextureView>,
    uv_uint: Option<wgpu::Texture>,
    uv_uint_view: Option<wgpu::TextureView>,
    overlay: Option<wgpu::Texture>,
    overlay_view: Option<wgpu::TextureView>,
    bind_group: wgpu::BindGroup,
}

/// Viewport scaling mode for remote desktop video rendering (UU Remote style).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplayScaleMode {
    /// Aspect-preserving letterbox fit within the window.
    #[default]
    Fit,
    /// Native 1:1 pixel mapping centered in the viewport.
    Actual1to1,
    /// Stretch to fill the entire viewport.
    Stretch,
}

impl DisplayScaleMode {
    pub fn from_str_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "actual" | "1:1" | "native" => Self::Actual1to1,
            "stretch" | "fill" => Self::Stretch,
            _ => Self::Fit,
        }
    }

    pub fn as_str_key(self) -> &'static str {
        match self {
            Self::Fit => "fit",
            Self::Actual1to1 => "actual",
            Self::Stretch => "stretch",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Fit => "自适应",
            Self::Actual1to1 => "1:1 原尺寸",
            Self::Stretch => "全屏拉伸",
        }
    }
}

/// Core `wgpu` rendering engine usable both on live OS windows and headless offscreen targets.
pub struct AetherWgpuRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target_format: wgpu::TextureFormat,
    supports_16bit_norm: bool,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform_buf: wgpu::Buffer,
    dummies: DummyTextures,
    active: ActiveVideoState,
    pixel_mode: u32,
    overlay_active: bool,
    overlay_dirty_cleared: bool,
    scale_mode: DisplayScaleMode,
    top_inset_px: u32,
    still_scratch: Vec<u8>,
    adapter_name: String,
}

impl AetherWgpuRenderer {
    /// Create a headless renderer (used for offscreen GPU verification and tests).
    /// Automatically falls back to a software adapter (WARP/Lavapipe) on headless CI runners.
    pub async fn new_headless(target_format: wgpu::TextureFormat) -> Result<Self, RenderError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = match instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
        {
            Ok(a) => a,
            Err(_) => instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: None,
                    force_fallback_adapter: true,
                    apply_limit_buckets: false,
                })
                .await
                .map_err(|_| RenderError::NoAdapter)?,
        };
        Self::from_adapter(&adapter, target_format).await
    }

    /// Initialize from an already-selected adapter (shared by window and headless constructors).
    pub async fn from_adapter(
        adapter: &wgpu::Adapter,
        target_format: wgpu::TextureFormat,
    ) -> Result<Self, RenderError> {
        let adapter_info = adapter.get_info();
        let adapter_features = adapter.features();
        let supports_16bit_norm =
            adapter_features.contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
        let required_features = if supports_16bit_norm {
            wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
        } else {
            wgpu::Features::empty()
        };

        info!(
            adapter = %adapter_info.name,
            backend = ?adapter_info.backend,
            device_type = ?adapter_info.device_type,
            supports_16bit_norm,
            "initialized wgpu adapter"
        );

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("aether-wgpu-device"),
                required_features,
                required_limits: wgpu::Limits::default(),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints: wgpu::MemoryHints::Performance,
                trace: wgpu::Trace::Off,
            })
            .await
            .map_err(|e| RenderError::DeviceRequest(e.to_string()))?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("aether-video-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("aether-video-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture_entry(2, wgpu::TextureSampleType::Float { filterable: true }),
                texture_entry(3, wgpu::TextureSampleType::Float { filterable: true }),
                texture_entry(4, wgpu::TextureSampleType::Float { filterable: true }),
                texture_entry(5, wgpu::TextureSampleType::Uint),
                texture_entry(6, wgpu::TextureSampleType::Uint),
                texture_entry(7, wgpu::TextureSampleType::Float { filterable: true }),
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("aether-video-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("aether-video-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("aether-linear-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("aether-uniforms"),
            size: std::mem::size_of::<ShaderUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let dummies = create_dummy_textures(&device);
        let bind_group = build_bind_group(
            &device,
            &bind_group_layout,
            &uniform_buf,
            &sampler,
            &dummies.bgra_view,
            &dummies.y8_view,
            &dummies.uv8_view,
            &dummies.y16_view,
            &dummies.uv16_view,
            &dummies.overlay_view,
        );

        let active = ActiveVideoState {
            width: 2,
            height: 2,
            kind: ActiveSlotKind::Empty,
            bgra: None,
            bgra_view: None,
            y_filterable: None,
            y_filterable_view: None,
            uv_filterable: None,
            uv_filterable_view: None,
            y_uint: None,
            y_uint_view: None,
            uv_uint: None,
            uv_uint_view: None,
            overlay: None,
            overlay_view: None,
            bind_group,
        };

        Ok(Self {
            device,
            queue,
            target_format,
            supports_16bit_norm,
            pipeline,
            bind_group_layout,
            sampler,
            uniform_buf,
            dummies,
            active,
            pixel_mode: 0,
            overlay_active: false,
            overlay_dirty_cleared: false,
            scale_mode: DisplayScaleMode::Fit,
            top_inset_px: 0,
            still_scratch: Vec::new(),
            adapter_name: adapter_info.name,
        })
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn target_format(&self) -> wgpu::TextureFormat {
        self.target_format
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn video_dimensions(&self) -> (u32, u32) {
        (self.active.width, self.active.height)
    }

    pub fn is_still_overlay_active(&self) -> bool {
        self.overlay_active
    }

    /// Upload or zero-copy import a decoded video frame to GPU textures.
    /// Automatically deactivates any previous still-RGB overlay as motion resumes.
    pub fn upload_video_frame(&mut self, frame: &NativeFrameHandle) -> Result<(), RenderError> {
        match frame {
            NativeFrameHandle::CpuBgra {
                width,
                height,
                stride,
                data,
            } => {
                self.ensure_cpu_slot(*width, *height, ActiveSlotKind::Bgra);
                let tex = self.active.bgra.as_ref().expect("bgra slot allocated");
                write_2d_texture(&self.queue, tex, data, *stride, *width, *height);
                self.pixel_mode = 0;
            }
            NativeFrameHandle::CpuNv12 {
                width,
                height,
                y_stride,
                uv_stride,
                y_plane,
                uv_plane,
            } => {
                self.ensure_cpu_slot(*width, *height, ActiveSlotKind::Nv12);
                let y_tex = self.active.y_filterable.as_ref().expect("nv12 y allocated");
                let uv_tex = self
                    .active
                    .uv_filterable
                    .as_ref()
                    .expect("nv12 uv allocated");
                write_2d_texture(&self.queue, y_tex, y_plane, *y_stride, *width, *height);
                write_2d_texture(
                    &self.queue,
                    uv_tex,
                    uv_plane,
                    *uv_stride,
                    (*width / 2).max(1),
                    (*height / 2).max(1),
                );
                self.pixel_mode = 1;
            }
            NativeFrameHandle::CpuP010 {
                width,
                height,
                y_stride,
                uv_stride,
                y_plane,
                uv_plane,
            } => {
                if self.supports_16bit_norm {
                    self.ensure_cpu_slot(*width, *height, ActiveSlotKind::P010Unorm);
                    let y_tex = self
                        .active
                        .y_filterable
                        .as_ref()
                        .expect("p010 unorm y allocated");
                    let uv_tex = self
                        .active
                        .uv_filterable
                        .as_ref()
                        .expect("p010 unorm uv allocated");
                    write_2d_texture(&self.queue, y_tex, y_plane, *y_stride, *width, *height);
                    write_2d_texture(
                        &self.queue,
                        uv_tex,
                        uv_plane,
                        *uv_stride,
                        (*width / 2).max(1),
                        (*height / 2).max(1),
                    );
                    self.pixel_mode = 3;
                } else {
                    self.ensure_cpu_slot(*width, *height, ActiveSlotKind::P010Uint);
                    let y_tex = self.active.y_uint.as_ref().expect("p010 uint y allocated");
                    let uv_tex = self
                        .active
                        .uv_uint
                        .as_ref()
                        .expect("p010 uint uv allocated");
                    write_2d_texture(&self.queue, y_tex, y_plane, *y_stride, *width, *height);
                    write_2d_texture(
                        &self.queue,
                        uv_tex,
                        uv_plane,
                        *uv_stride,
                        (*width / 2).max(1),
                        (*height / 2).max(1),
                    );
                    self.pixel_mode = 2;
                }
            }
            NativeFrameHandle::MacCvPixelBuffer {
                frame,
                width,
                height,
                is_p010,
            } => {
                #[cfg(target_os = "macos")]
                {
                    self.import_macos_cvpixelbuffer(frame, *width, *height, *is_p010)?;
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = (frame, width, height, is_p010);
                    return Err(RenderError::UnsupportedFrame(
                        "direct MacCvPixelBuffer import is only available on macOS Metal",
                    ));
                }
            }
            NativeFrameHandle::WinD3d11Texture { .. } => {
                return Err(RenderError::UnsupportedFrame(
                    "direct WinD3d11Texture import requires staging or shared DX12 handle",
                ));
            }
            NativeFrameHandle::LinuxDmaBuf { .. } => {
                return Err(RenderError::UnsupportedFrame(
                    "direct LinuxDmaBuf import not yet wired on this OS",
                ));
            }
        }

        // Motion resumed: deactivate static overlay so next StillRefinement starts clean.
        self.overlay_active = false;
        self.overlay_dirty_cleared = false;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn import_macos_cvpixelbuffer(
        &mut self,
        gpu_frame: &aether_media::traits::OpaqueGpuFrame,
        width: u32,
        height: u32,
        is_p010: bool,
    ) -> Result<(), RenderError> {
        use objc2_io_surface::IOSurfaceRef;
        use objc2_metal::{
            MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor, MTLTextureType,
            MTLTextureUsage,
        };

        #[link(name = "CoreVideo", kind = "framework")]
        unsafe extern "C" {
            fn CVPixelBufferGetIOSurface(
                pixel_buffer: *mut std::ffi::c_void,
            ) -> *mut std::ffi::c_void;
        }

        let w = width.max(2);
        let h = height.max(2);
        let half_w = (w / 2).max(1);
        let half_h = (h / 2).max(1);

        let iosurface_ptr = unsafe { CVPixelBufferGetIOSurface(gpu_frame.as_ptr()) };
        if iosurface_ptr.is_null() {
            return Err(RenderError::UnsupportedFrame(
                "CVPixelBuffer has no backing IOSurface for zero-copy Metal import",
            ));
        }

        let (p0_mtl, p0_wgpu, p1_mtl, p1_wgpu, use_uint_slot, pixel_mode) = if is_p010 {
            if self.supports_16bit_norm {
                (
                    MTLPixelFormat::R16Unorm,
                    wgpu::TextureFormat::R16Unorm,
                    MTLPixelFormat::RG16Unorm,
                    wgpu::TextureFormat::Rg16Unorm,
                    false,
                    3u32,
                )
            } else {
                (
                    MTLPixelFormat::R16Uint,
                    wgpu::TextureFormat::R16Uint,
                    MTLPixelFormat::RG16Uint,
                    wgpu::TextureFormat::Rg16Uint,
                    true,
                    2u32,
                )
            }
        } else {
            (
                MTLPixelFormat::R8Unorm,
                wgpu::TextureFormat::R8Unorm,
                MTLPixelFormat::RG8Unorm,
                wgpu::TextureFormat::Rg8Unorm,
                false,
                1u32,
            )
        };

        let (y_tex, uv_tex) = {
            let hal_dev = unsafe { self.device.as_hal::<wgpu::hal::api::Metal>() }.ok_or(
                RenderError::UnsupportedFrame("active wgpu backend is not Metal"),
            )?;
            let raw_dev = hal_dev.raw_device();
            let iosurface: &IOSurfaceRef = unsafe { &*(iosurface_ptr as *const IOSurfaceRef) };

            let make_plane = |label: &str,
                              pw: u32,
                              ph: u32,
                              mtl_fmt: MTLPixelFormat,
                              wgpu_fmt: wgpu::TextureFormat,
                              plane: usize|
             -> Result<wgpu::Texture, RenderError> {
                let desc = unsafe {
                    MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                        mtl_fmt,
                        pw as usize,
                        ph as usize,
                        false,
                    )
                };
                desc.setUsage(MTLTextureUsage::ShaderRead);
                desc.setStorageMode(MTLStorageMode::Shared);

                let mtl_tex = raw_dev
                    .newTextureWithDescriptor_iosurface_plane(&desc, iosurface, plane)
                    .ok_or(RenderError::UnsupportedFrame(
                        "MTLDevice newTextureWithDescriptor:iosurface:plane failed",
                    ))?;

                // Retain the CVPixelBuffer until Metal/wgpu completes all GPU work referencing this plane.
                let frame_guard = gpu_frame.clone();
                let hal_tex = unsafe {
                    wgpu::hal::metal::Device::texture_from_raw(
                        mtl_tex,
                        wgpu_fmt,
                        MTLTextureType::Type2D,
                        1,
                        1,
                        wgpu::hal::CopyExtent {
                            width: pw,
                            height: ph,
                            depth: 1,
                        },
                        Some(Box::new(move || drop(frame_guard))),
                    )
                };
                let wgpu_desc = wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: pw,
                        height: ph,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu_fmt,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                };
                Ok(unsafe {
                    self.device
                        .create_texture_from_hal::<wgpu::hal::api::Metal>(
                            hal_tex,
                            &wgpu_desc,
                            wgpu::TextureUses::RESOURCE,
                        )
                })
            };

            let y = make_plane("aether-iosurface-y", w, h, p0_mtl, p0_wgpu, 0)?;
            let uv = make_plane("aether-iosurface-uv", half_w, half_h, p1_mtl, p1_wgpu, 1)?;
            (y, uv)
        };

        let dims_changed = self.active.width != w || self.active.height != h;
        self.active.width = w;
        self.active.height = h;
        if dims_changed {
            self.active.overlay = None;
            self.active.overlay_view = None;
        }
        // Release any stale CPU upload textures so VRAM stays minimal.
        self.active.bgra = None;
        self.active.bgra_view = None;
        if use_uint_slot {
            self.active.y_filterable = None;
            self.active.y_filterable_view = None;
            self.active.uv_filterable = None;
            self.active.uv_filterable_view = None;
            self.active.y_uint_view =
                Some(y_tex.create_view(&wgpu::TextureViewDescriptor::default()));
            self.active.uv_uint_view =
                Some(uv_tex.create_view(&wgpu::TextureViewDescriptor::default()));
            self.active.y_uint = Some(y_tex);
            self.active.uv_uint = Some(uv_tex);
            self.active.kind = ActiveSlotKind::ImportedUintYuv;
        } else {
            self.active.y_uint = None;
            self.active.y_uint_view = None;
            self.active.uv_uint = None;
            self.active.uv_uint_view = None;
            self.active.y_filterable_view =
                Some(y_tex.create_view(&wgpu::TextureViewDescriptor::default()));
            self.active.uv_filterable_view =
                Some(uv_tex.create_view(&wgpu::TextureViewDescriptor::default()));
            self.active.y_filterable = Some(y_tex);
            self.active.uv_filterable = Some(uv_tex);
            self.active.kind = ActiveSlotKind::ImportedFilterableYuv;
        }

        self.rebuild_bind_group();
        self.pixel_mode = pixel_mode;
        Ok(())
    }

    /// Composite lossless RGB/QOI dirty-rect tiles on top of the current video frame (Route A2).
    pub fn apply_still_refinement(
        &mut self,
        still: &StillRefinementFrame,
    ) -> Result<(), RenderError> {
        let (vw, vh) = (self.active.width, self.active.height);
        if still.tiles.is_empty() {
            self.overlay_active = false;
            return Ok(());
        }

        self.ensure_overlay_texture(vw, vh);

        if !self.overlay_dirty_cleared {
            // Zero-allocation GPU-side clear of the overlay alpha/color to transparent.
            let overlay_view = self
                .active
                .overlay_view
                .as_ref()
                .expect("overlay view allocated");
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("aether-overlay-clear-encoder"),
                });
            {
                let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("aether-overlay-clear-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: overlay_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            self.queue.submit(Some(encoder.finish()));
            self.overlay_dirty_cleared = true;
        }

        let overlay_tex = self.active.overlay.as_ref().expect("overlay allocated");
        for tile in &still.tiles {
            if tile.width == 0 || tile.height == 0 {
                continue;
            }
            if tile.x + tile.width > vw || tile.y + tile.height > vh {
                return Err(RenderError::InvalidStillTile(format!(
                    "tile ({},{}) {}x{} exceeds video canvas {}x{}",
                    tile.x, tile.y, tile.width, tile.height, vw, vh
                )));
            }
            match tile.codec {
                StillPatchCodec::RawRgb24 => {
                    let expected = (tile.width as usize) * (tile.height as usize) * 3;
                    if tile.data.len() != expected {
                        return Err(RenderError::InvalidStillTile(format!(
                            "RawRgb24 tile len mismatch: expected {expected}, got {}",
                            tile.data.len()
                        )));
                    }
                    let rgba_len = (tile.width as usize) * (tile.height as usize) * 4;
                    self.still_scratch.clear();
                    self.still_scratch.reserve(rgba_len);
                    for rgb in tile.data.as_chunks::<3>().0 {
                        self.still_scratch
                            .extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                    }
                }
                StillPatchCodec::QoiRgb => {
                    let (dw, dh) = aether_media::qoi::decode_to_rgba8_into(
                        &tile.data,
                        &mut self.still_scratch,
                    )
                    .map_err(|e| {
                        RenderError::InvalidStillTile(format!("corrupt QoiRgb tile payload: {e}"))
                    })?;
                    if dw != tile.width || dh != tile.height {
                        return Err(RenderError::InvalidStillTile(format!(
                            "QoiRgb tile dims {dw}x{dh} do not match header {}x{}",
                            tile.width, tile.height
                        )));
                    }
                }
                StillPatchCodec::ZstdRgb24 => {
                    return Err(RenderError::InvalidStillTile(format!(
                        "still patch codec {:?} not enabled",
                        tile.codec
                    )));
                }
            }

            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: overlay_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: tile.x,
                        y: tile.y,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &self.still_scratch,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(tile.width * 4),
                    rows_per_image: Some(tile.height),
                },
                wgpu::Extent3d {
                    width: tile.width,
                    height: tile.height,
                    depth_or_array_layers: 1,
                },
            );
        }

        self.overlay_active = true;
        Ok(())
    }

    pub fn set_scale_mode(&mut self, mode: DisplayScaleMode) {
        self.scale_mode = mode;
    }

    pub fn scale_mode(&self) -> DisplayScaleMode {
        self.scale_mode
    }

    /// Reserve `px` physical pixels at the top of the swapchain for a docked remote control bar
    /// so the remote desktop video is rendered strictly below it without obscuring remote menus.
    pub fn set_top_inset_px(&mut self, px: u32) {
        self.top_inset_px = px;
    }

    pub fn top_inset_px(&self) -> u32 {
        self.top_inset_px
    }

    /// Capture the current composited video frame + RGB still overlay as straight RGBA8 pixels
    /// at the frame's native resolution (used for 1-click HUD PNG screenshots).
    pub fn capture_screenshot_rgba8(&self) -> Option<(u32, u32, Vec<u8>)> {
        let (w, h) = (self.active.width, self.active.height);
        if w <= 2 || h <= 2 || self.active.kind == ActiveSlotKind::Empty {
            return None;
        }
        let mut pixels = self.render_offscreen_rgba8(w, h);
        if matches!(
            self.target_format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        ) {
            for px in pixels.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
        }
        Some((w, h, pixels))
    }

    /// Record a render pass drawing the video + optional RGB overlay into an existing command encoder.
    pub fn encode_render_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        viewport_width: u32,
        viewport_height: u32,
    ) {
        self.encode_render_pass_with_inset(
            encoder,
            target_view,
            viewport_width,
            viewport_height,
            self.top_inset_px,
        );
    }

    fn encode_render_pass_with_inset(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        viewport_width: u32,
        viewport_height: u32,
        top_inset_px: u32,
    ) {
        let inset = top_inset_px.min(viewport_height.saturating_sub(1));
        let avail_h = viewport_height.saturating_sub(inset).max(1);
        let (uv_scale_x, uv_scale_y) = compute_uv_scale(
            self.active.width,
            self.active.height,
            viewport_width,
            avail_h,
            self.scale_mode,
        );
        let uniforms = ShaderUniforms {
            pixel_mode: self.pixel_mode,
            overlay_active: u32::from(self.overlay_active),
            video_width: self.active.width,
            video_height: self.active.height,
            uv_scale_x,
            uv_scale_y,
            _pad0: 0.0,
            _pad1: 0.0,
        };
        self.queue
            .write_buffer(&self.uniform_buf, 0, uniforms.as_bytes());

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("aether-video-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if inset > 0 && viewport_width > 0 {
            pass.set_viewport(
                0.0,
                inset as f32,
                viewport_width as f32,
                avail_h as f32,
                0.0,
                1.0,
            );
            pass.set_scissor_rect(0, inset, viewport_width, avail_h);
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.active.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Encode and submit a render pass drawing the video + optional RGB overlay to `target_view`.
    pub fn render_to_view(
        &self,
        target_view: &wgpu::TextureView,
        viewport_width: u32,
        viewport_height: u32,
    ) {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("aether-render-encoder"),
            });
        self.encode_render_pass(&mut encoder, target_view, viewport_width, viewport_height);
        self.queue.submit(Some(encoder.finish()));
    }

    /// Render the current video frame + overlay into an offscreen `Rgba8Unorm` texture and read back pixels.
    pub fn render_offscreen_rgba8(&self, width: u32, height: u32) -> Vec<u8> {
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("aether-offscreen-target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut render_encoder =
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("aether-offscreen-render-encoder"),
                });
        self.encode_render_pass_with_inset(&mut render_encoder, &view, width, height, 0);
        self.queue.submit(Some(render_encoder.finish()));

        let unpadded_row = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row = unpadded_row.div_ceil(align) * align;

        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("aether-offscreen-readback"),
            size: (padded_row as u64) * (height as u64),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("aether-readback-encoder"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .expect("map callback dropped")
            .expect("buffer map failed");

        let mapped = slice.get_mapped_range().expect("mapped range unavailable");
        let mut out = Vec::with_capacity((unpadded_row * height) as usize);
        for row in 0..height as usize {
            let start = row * (padded_row as usize);
            out.extend_from_slice(&mapped[start..start + (unpadded_row as usize)]);
        }
        drop(mapped);
        readback.unmap();
        out
    }

    fn ensure_cpu_slot(&mut self, width: u32, height: u32, kind: ActiveSlotKind) {
        let w = width.max(2);
        let h = height.max(2);
        if self.active.width == w && self.active.height == h && self.active.kind == kind {
            return;
        }
        let dims_changed = self.active.width != w || self.active.height != h;
        debug!(
            width = w,
            height = h,
            ?kind,
            "allocating active wgpu video slot"
        );

        self.active.width = w;
        self.active.height = h;
        self.active.kind = kind;
        self.active.bgra = None;
        self.active.bgra_view = None;
        self.active.y_filterable = None;
        self.active.y_filterable_view = None;
        self.active.uv_filterable = None;
        self.active.uv_filterable_view = None;
        self.active.y_uint = None;
        self.active.y_uint_view = None;
        self.active.uv_uint = None;
        self.active.uv_uint_view = None;
        if dims_changed {
            self.active.overlay = None;
            self.active.overlay_view = None;
            self.overlay_dirty_cleared = false;
        }

        let half_w = (w / 2).max(1);
        let half_h = (h / 2).max(1);
        match kind {
            ActiveSlotKind::Bgra => {
                let tex = create_upload_texture(
                    &self.device,
                    "aether-bgra",
                    w,
                    h,
                    wgpu::TextureFormat::Bgra8Unorm,
                );
                self.active.bgra_view =
                    Some(tex.create_view(&wgpu::TextureViewDescriptor::default()));
                self.active.bgra = Some(tex);
            }
            ActiveSlotKind::Nv12 => {
                let y = create_upload_texture(
                    &self.device,
                    "aether-nv12-y",
                    w,
                    h,
                    wgpu::TextureFormat::R8Unorm,
                );
                let uv = create_upload_texture(
                    &self.device,
                    "aether-nv12-uv",
                    half_w,
                    half_h,
                    wgpu::TextureFormat::Rg8Unorm,
                );
                self.active.y_filterable_view =
                    Some(y.create_view(&wgpu::TextureViewDescriptor::default()));
                self.active.uv_filterable_view =
                    Some(uv.create_view(&wgpu::TextureViewDescriptor::default()));
                self.active.y_filterable = Some(y);
                self.active.uv_filterable = Some(uv);
            }
            ActiveSlotKind::P010Unorm => {
                let y = create_upload_texture(
                    &self.device,
                    "aether-p010-y-unorm",
                    w,
                    h,
                    wgpu::TextureFormat::R16Unorm,
                );
                let uv = create_upload_texture(
                    &self.device,
                    "aether-p010-uv-unorm",
                    half_w,
                    half_h,
                    wgpu::TextureFormat::Rg16Unorm,
                );
                self.active.y_filterable_view =
                    Some(y.create_view(&wgpu::TextureViewDescriptor::default()));
                self.active.uv_filterable_view =
                    Some(uv.create_view(&wgpu::TextureViewDescriptor::default()));
                self.active.y_filterable = Some(y);
                self.active.uv_filterable = Some(uv);
            }
            ActiveSlotKind::P010Uint => {
                let y = create_upload_texture(
                    &self.device,
                    "aether-p010-y-uint",
                    w,
                    h,
                    wgpu::TextureFormat::R16Uint,
                );
                let uv = create_upload_texture(
                    &self.device,
                    "aether-p010-uv-uint",
                    half_w,
                    half_h,
                    wgpu::TextureFormat::Rg16Uint,
                );
                self.active.y_uint_view =
                    Some(y.create_view(&wgpu::TextureViewDescriptor::default()));
                self.active.uv_uint_view =
                    Some(uv.create_view(&wgpu::TextureViewDescriptor::default()));
                self.active.y_uint = Some(y);
                self.active.uv_uint = Some(uv);
            }
            ActiveSlotKind::Empty
            | ActiveSlotKind::ImportedFilterableYuv
            | ActiveSlotKind::ImportedUintYuv => {}
        }

        self.rebuild_bind_group();
    }

    fn ensure_overlay_texture(&mut self, width: u32, height: u32) {
        if self.active.overlay.is_some() {
            return;
        }
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("aether-still-rgb"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        self.active.overlay_view = Some(tex.create_view(&wgpu::TextureViewDescriptor::default()));
        self.active.overlay = Some(tex);
        self.overlay_dirty_cleared = false;
        self.rebuild_bind_group();
    }

    fn rebuild_bind_group(&mut self) {
        let bgra_view = self
            .active
            .bgra_view
            .as_ref()
            .unwrap_or(&self.dummies.bgra_view);
        let y8_view = self
            .active
            .y_filterable_view
            .as_ref()
            .unwrap_or(&self.dummies.y8_view);
        let uv8_view = self
            .active
            .uv_filterable_view
            .as_ref()
            .unwrap_or(&self.dummies.uv8_view);
        let y16_view = self
            .active
            .y_uint_view
            .as_ref()
            .unwrap_or(&self.dummies.y16_view);
        let uv16_view = self
            .active
            .uv_uint_view
            .as_ref()
            .unwrap_or(&self.dummies.uv16_view);
        let overlay_view = self
            .active
            .overlay_view
            .as_ref()
            .unwrap_or(&self.dummies.overlay_view);

        self.active.bind_group = build_bind_group(
            &self.device,
            &self.bind_group_layout,
            &self.uniform_buf,
            &self.sampler,
            bgra_view,
            y8_view,
            uv8_view,
            y16_view,
            uv16_view,
            overlay_view,
        );
    }
}

/// Live OS window swapchain wrapper backed by [`AetherWgpuRenderer`].
pub struct WindowPresenter {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pub renderer: AetherWgpuRenderer,
}

/// Lightweight secondary OS window swapchain sharing the main GPU device & queue
/// (used for independent pop-out terminal windows without extra adapter/VRAM overhead).
pub struct SecondarySurface {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

impl SecondarySurface {
    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(device, &self.config);
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    pub fn present_overlay<F>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        draw_overlay: F,
    ) where
        F: FnOnce(
            &wgpu::Device,
            &wgpu::Queue,
            &mut wgpu::CommandEncoder,
            &wgpu::TextureView,
            u32,
            u32,
        ) -> Vec<wgpu::CommandBuffer>,
    {
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("aether-secondary-window-encoder"),
                });
                let mut extra_cmds = draw_overlay(
                    device,
                    queue,
                    &mut encoder,
                    &view,
                    self.config.width,
                    self.config.height,
                );
                extra_cmds.push(encoder.finish());
                queue.submit(extra_cmds);
                queue.present(frame);
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(device, &self.config);
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {}
            wgpu::CurrentSurfaceTexture::Validation => {
                warn!("wgpu secondary surface validation error while acquiring frame");
            }
        }
    }
}

impl WindowPresenter {
    pub async fn new(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(target)
            .map_err(|e| RenderError::Surface(e.to_string()))?;

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|_| RenderError::NoAdapter)?;

        let caps = surface.get_capabilities(&adapter);
        // Prefer non-sRGB BGRA/RGBA format since BT.709 video shader outputs display-referred sRGB.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
                )
            })
            .unwrap_or(caps.formats[0]);

        // Lowest-latency presentation order: Immediate (AllowTearing) -> Mailbox -> Fifo.
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Immediate) {
            wgpu::PresentMode::Immediate
        } else if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };

        let renderer = AetherWgpuRenderer::from_adapter(&adapter, format).await?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: width.max(1),
            height: height.max(1),
            present_mode,
            desired_maximum_frame_latency: 1,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(renderer.device(), &config);

        info!(
            format = ?config.format,
            present_mode = ?config.present_mode,
            width = config.width,
            height = config.height,
            "configured low-latency wgpu swapchain"
        );

        Ok(Self {
            instance,
            adapter,
            surface,
            config,
            renderer,
        })
    }

    /// Create a secondary OS window swapchain reusing the same GPU adapter, device, and queue.
    pub fn create_secondary_surface(
        &self,
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> Result<SecondarySurface, RenderError> {
        let surface = self
            .instance
            .create_surface(target)
            .map_err(|e| RenderError::Surface(e.to_string()))?;
        let caps = surface.get_capabilities(&self.adapter);
        let format = if caps.formats.contains(&self.config.format) {
            self.config.format
        } else {
            caps.formats
                .iter()
                .copied()
                .find(|f| {
                    matches!(
                        f,
                        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
                    )
                })
                .unwrap_or(caps.formats[0])
        };
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else {
            caps.present_modes[0]
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: width.max(1),
            height: height.max(1),
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(self.renderer.device(), &config);
        Ok(SecondarySurface { surface, config })
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(self.renderer.device(), &self.config);
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    pub fn present(&mut self) {
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                self.renderer
                    .render_to_view(&view, self.config.width, self.config.height);
                self.renderer.queue().present(frame);
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(self.renderer.device(), &self.config);
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {}
            wgpu::CurrentSurfaceTexture::Validation => {
                warn!("wgpu surface validation error while acquiring frame");
            }
        }
    }

    /// Acquire the swapchain frame, optionally render the video frame first, then invoke `draw_overlay`
    /// with the same `CommandEncoder` and target `TextureView` so an `egui-wgpu` UI or HUD composites
    /// in a single GPU submission with zero extra copy or latency.
    pub fn present_with_overlay<F>(&mut self, draw_video: bool, draw_overlay: F)
    where
        F: FnOnce(
            &wgpu::Device,
            &wgpu::Queue,
            &mut wgpu::CommandEncoder,
            &wgpu::TextureView,
            u32,
            u32,
        ) -> Vec<wgpu::CommandBuffer>,
    {
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                let mut encoder = self.renderer.device().create_command_encoder(
                    &wgpu::CommandEncoderDescriptor {
                        label: Some("aether-composite-encoder"),
                    },
                );
                if draw_video {
                    self.renderer.encode_render_pass(
                        &mut encoder,
                        &view,
                        self.config.width,
                        self.config.height,
                    );
                }
                let mut extra_cmds = draw_overlay(
                    self.renderer.device(),
                    self.renderer.queue(),
                    &mut encoder,
                    &view,
                    self.config.width,
                    self.config.height,
                );
                extra_cmds.push(encoder.finish());
                self.renderer.queue().submit(extra_cmds);
                self.renderer.queue().present(frame);
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(self.renderer.device(), &self.config);
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {}
            wgpu::CurrentSurfaceTexture::Validation => {
                warn!("wgpu surface validation error while acquiring frame");
            }
        }
    }
}

fn texture_entry(binding: u32, sample_type: wgpu::TextureSampleType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn create_upload_texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn create_dummy_textures(device: &wgpu::Device) -> DummyTextures {
    let bgra = create_upload_texture(
        device,
        "aether-dummy-bgra",
        1,
        1,
        wgpu::TextureFormat::Bgra8Unorm,
    );
    let y8 = create_upload_texture(
        device,
        "aether-dummy-y8",
        1,
        1,
        wgpu::TextureFormat::R8Unorm,
    );
    let uv8 = create_upload_texture(
        device,
        "aether-dummy-uv8",
        1,
        1,
        wgpu::TextureFormat::Rg8Unorm,
    );
    let y16 = create_upload_texture(
        device,
        "aether-dummy-y16",
        1,
        1,
        wgpu::TextureFormat::R16Uint,
    );
    let uv16 = create_upload_texture(
        device,
        "aether-dummy-uv16",
        1,
        1,
        wgpu::TextureFormat::Rg16Uint,
    );
    let overlay = create_upload_texture(
        device,
        "aether-dummy-overlay",
        1,
        1,
        wgpu::TextureFormat::Rgba8Unorm,
    );

    let bgra_view = bgra.create_view(&wgpu::TextureViewDescriptor::default());
    let y8_view = y8.create_view(&wgpu::TextureViewDescriptor::default());
    let uv8_view = uv8.create_view(&wgpu::TextureViewDescriptor::default());
    let y16_view = y16.create_view(&wgpu::TextureViewDescriptor::default());
    let uv16_view = uv16.create_view(&wgpu::TextureViewDescriptor::default());
    let overlay_view = overlay.create_view(&wgpu::TextureViewDescriptor::default());

    DummyTextures {
        bgra_view,
        y8_view,
        uv8_view,
        y16_view,
        uv16_view,
        overlay_view,
        _textures: [bgra, y8, uv8, y16, uv16, overlay],
    }
}

#[allow(clippy::too_many_arguments)]
fn build_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    bgra_view: &wgpu::TextureView,
    y8_view: &wgpu::TextureView,
    uv8_view: &wgpu::TextureView,
    y16_view: &wgpu::TextureView,
    uv16_view: &wgpu::TextureView,
    overlay_view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("aether-video-bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(bgra_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(y8_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(uv8_view),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(y16_view),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::TextureView(uv16_view),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(overlay_view),
            },
        ],
    })
}

fn write_2d_texture(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    data: &[u8],
    bytes_per_row: u32,
    width: u32,
    height: u32,
) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes_per_row),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

pub fn compute_uv_scale(
    video_w: u32,
    video_h: u32,
    view_w: u32,
    view_h: u32,
    mode: DisplayScaleMode,
) -> (f32, f32) {
    if video_w == 0 || video_h == 0 || view_w == 0 || view_h == 0 {
        return (1.0, 1.0);
    }
    match mode {
        DisplayScaleMode::Stretch => (1.0, 1.0),
        DisplayScaleMode::Actual1to1 => (
            (view_w as f32) / (video_w as f32),
            (view_h as f32) / (video_h as f32),
        ),
        DisplayScaleMode::Fit => {
            let video_ar = (video_w as f32) / (video_h as f32);
            let view_ar = (view_w as f32) / (view_h as f32);
            if view_ar > video_ar {
                (view_ar / video_ar, 1.0)
            } else {
                (1.0, video_ar / view_ar)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use aether_media::qoi::encode_subrect_4bpp;
    use aether_protocol::media::StillRefinementTile;
    use bytes::Bytes;

    use super::*;

    #[test]
    fn gpu_renders_p010_10bit_and_composites_pixel_exact_still_rgb_and_qoi_dirty_rect() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut renderer = AetherWgpuRenderer::new_headless(wgpu::TextureFormat::Rgba8Unorm)
                .await
                .expect("GPU adapter must initialize");

            let w = 64u32;
            let h = 64u32;

            // Construct a BT.709 10-bit P010 solid mid-gray frame:
            // Y = 512 << 6 = 32768, U = 512 << 6, V = 512 << 6 (neutral chroma).
            let y_sample: u16 = 512u16 << 6;
            let uv_sample: u16 = 512u16 << 6;
            let mut y_plane = Vec::with_capacity((w * h * 2) as usize);
            for _ in 0..(w * h) {
                y_plane.extend_from_slice(&y_sample.to_le_bytes());
            }
            let mut uv_plane = Vec::with_capacity(((w / 2) * (h / 2) * 4) as usize);
            for _ in 0..((w / 2) * (h / 2)) {
                uv_plane.extend_from_slice(&uv_sample.to_le_bytes());
                uv_plane.extend_from_slice(&uv_sample.to_le_bytes());
            }

            let p010_frame = NativeFrameHandle::CpuP010 {
                width: w,
                height: h,
                y_stride: w * 2,
                uv_stride: w * 2,
                y_plane: Bytes::from(y_plane),
                uv_plane: Bytes::from(uv_plane),
            };
            renderer.upload_video_frame(&p010_frame).unwrap();
            let base_pixels = renderer.render_offscreen_rgba8(w, h);
            let p0 = &base_pixels[((4 * w + 4) * 4) as usize..((4 * w + 4) * 4 + 4) as usize];
            assert!(
                (110..=150).contains(&p0[0])
                    && (110..=150).contains(&p0[1])
                    && (110..=150).contains(&p0[2]),
                "unexpected P010 mid-gray pixel: {p0:?}"
            );

            // Apply a lossless QOI RGB dirty-rect tile at (16, 16, 16x16) with vivid syntax-green (20, 230, 90).
            let mut tile_rgba = Vec::with_capacity(16 * 16 * 4);
            for _ in 0..(16 * 16) {
                tile_rgba.extend_from_slice(&[20, 230, 90, 255]);
            }
            let qoi_bytes = encode_subrect_4bpp(&tile_rgba, 16 * 4, 0, 0, 16, 16, false).unwrap();
            assert!(
                qoi_bytes.len() < 64,
                "QOI solid tile must compress dramatically (got {} B)",
                qoi_bytes.len()
            );

            let still = StillRefinementFrame {
                base_frame_id: 1,
                display_id: 0,
                timestamp_us: 1000,
                tiles: vec![StillRefinementTile {
                    x: 16,
                    y: 16,
                    width: 16,
                    height: 16,
                    codec: StillPatchCodec::QoiRgb,
                    data: qoi_bytes,
                }],
            };
            renderer.apply_still_refinement(&still).unwrap();
            assert!(renderer.is_still_overlay_active());

            let composited = renderer.render_offscreen_rgba8(w, h);
            let inside =
                &composited[((24 * w + 24) * 4) as usize..((24 * w + 24) * 4 + 4) as usize];
            let outside = &composited[((4 * w + 4) * 4) as usize..((4 * w + 4) * 4 + 4) as usize];
            assert_eq!(
                inside,
                &[20, 230, 90, 255],
                "QOI dirty-rect RGB must be pixel-exact"
            );
            assert_eq!(
                outside, p0,
                "pixels outside dirty rect must keep P010 video"
            );

            // Uploading next motion frame must automatically clear the overlay.
            renderer.upload_video_frame(&p010_frame).unwrap();
            assert!(!renderer.is_still_overlay_active());
            let resumed = renderer.render_offscreen_rgba8(w, h);
            let after_resume =
                &resumed[((24 * w + 24) * 4) as usize..((24 * w + 24) * 4 + 4) as usize];
            assert_eq!(after_resume, p0);
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_zero_copy_iosurface_metal_render_matches_cpu_readback() {
        use std::process::Command;

        use aether_media::traits::{EncodedFrame, VideoDecoder};
        use aether_platform::macos::MacVideoDecoder;
        use aether_protocol::media::{BitDepth, ChromaSubsampling, VideoCodec};

        let Ok(out) = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=256x144:rate=30:duration=0.1",
                "-frames:v",
                "1",
                "-c:v",
                "libx265",
                "-pix_fmt",
                "yuv420p10le",
                "-g",
                "1",
                "-bf",
                "0",
                "-f",
                "hevc",
                "pipe:1",
            ])
            .output()
        else {
            return;
        };
        if !out.status.success() || out.stdout.is_empty() {
            return;
        }

        let enc = EncodedFrame {
            frame_id: 1,
            display_id: 0,
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: BitDepth::Bit10,
            is_keyframe: true,
            timestamp_us: 1000,
            encode_us: 500,
            payload: Bytes::from(out.stdout),
        };

        let mut zc_dec = MacVideoDecoder::new(VideoCodec::Hevc, BitDepth::Bit10).unwrap();
        let zc_frame = zc_dec
            .decode(&enc)
            .unwrap()
            .expect("zero-copy HEVC 10-bit frame");
        assert!(matches!(
            zc_frame,
            NativeFrameHandle::MacCvPixelBuffer {
                width: 256,
                height: 144,
                ..
            }
        ));

        let mut cpu_dec =
            MacVideoDecoder::new_cpu_readback(VideoCodec::Hevc, BitDepth::Bit10).unwrap();
        let cpu_frame = cpu_dec
            .decode(&enc)
            .unwrap()
            .expect("CPU readback HEVC 10-bit frame");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut renderer = AetherWgpuRenderer::new_headless(wgpu::TextureFormat::Rgba8Unorm)
                .await
                .expect("Metal adapter must initialize");

            renderer.upload_video_frame(&zc_frame).unwrap();
            let zc_rgba = renderer.render_offscreen_rgba8(256, 144);

            renderer.upload_video_frame(&cpu_frame).unwrap();
            let cpu_rgba = renderer.render_offscreen_rgba8(256, 144);

            assert_eq!(zc_rgba.len(), cpu_rgba.len());
            let mut max_diff = 0u8;
            let mut non_black = 0usize;
            for (a, b) in zc_rgba.iter().zip(cpu_rgba.iter()) {
                max_diff = max_diff.max(a.abs_diff(*b));
                if *a > 16 {
                    non_black += 1;
                }
            }
            assert!(
                non_black > 1000,
                "rendered zero-copy Metal image must contain real video content"
            );
            assert!(
                max_diff <= 2,
                "zero-copy IOSurface Metal render diverged from CPU readback (max channel diff={max_diff})"
            );
        });
    }
}
