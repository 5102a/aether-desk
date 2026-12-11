// AetherDesk Route A2 unified GPU shader:
// - Fullscreen triangle (no vertex buffer)
// - Supports BGRA8, 8-bit NV12 (BT.709), and 10-bit P010 (BT.709, via R16Uint/Rg16Uint)
// - Composites pixel-accurate lossless RGB dirty-rect StillRefinement overlays

struct Uniforms {
    // pixel_mode:
    //   0 = BGRA8
    //   1 = NV12 (8-bit 4:2:0 via R8Unorm/Rg8Unorm)
    //   2 = P010 (10-bit 4:2:0 fallback via R16Uint/Rg16Uint)
    //   3 = P010 (10-bit 4:2:0 hardware bilinear via R16Unorm/Rg16Unorm)
    pixel_mode: u32,
    overlay_active: u32,
    video_width: u32,
    video_height: u32,
    // Viewport-to-video aspect-fit scaling factors in NDC
    uv_scale_x: f32,
    uv_scale_y: f32,
    _pad0: f32,
    _pad1: f32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var s_linear: sampler;
@group(0) @binding(2) var t_bgra: texture_2d<f32>;
@group(0) @binding(3) var t_y8: texture_2d<f32>;
@group(0) @binding(4) var t_uv8: texture_2d<f32>;
@group(0) @binding(5) var t_y16: texture_2d<u32>;
@group(0) @binding(6) var t_uv16: texture_2d<u32>;
@group(0) @binding(7) var t_overlay: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    // Fullscreen triangle covering [-1, 1] NDC cleanly.
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(3.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 2.0),
        vec2<f32>(2.0, 0.0),
        vec2<f32>(0.0, 0.0),
    );
    var out: VsOut;
    out.pos = vec4<f32>(positions[idx], 0.0, 1.0);
    out.uv = uvs[idx];
    return out;
}

fn bt709_limited_to_rgb(y_norm: f32, u_norm: f32, v_norm: f32) -> vec3<f32> {
    let y = (y_norm - 16.0 / 255.0) * (255.0 / 219.0);
    let cb = (u_norm - 128.0 / 255.0) * (255.0 / 224.0);
    let cr = (v_norm - 128.0 / 255.0) * (255.0 / 224.0);
    let r = clamp(y + 1.5748 * cr, 0.0, 1.0);
    let g = clamp(y - 0.187324 * cb - 0.468124 * cr, 0.0, 1.0);
    let b = clamp(y + 1.8556 * cb, 0.0, 1.0);
    return vec3<f32>(r, g, b);
}

fn bt709_p010_unorm_to_rgb(y_unorm: f32, u_unorm: f32, v_unorm: f32) -> vec3<f32> {
    // 10-bit video range [64..940] / [64..960] shifted << 6 into u16 -> [4096..60160] / [4096..61440].
    let y = (y_unorm - 4096.0 / 65535.0) * (65535.0 / 56064.0);
    let cb = (u_unorm - 32768.0 / 65535.0) * (65535.0 / 57344.0);
    let cr = (v_unorm - 32768.0 / 65535.0) * (65535.0 / 57344.0);
    let r = clamp(y + 1.5748 * cr, 0.0, 1.0);
    let g = clamp(y - 0.187324 * cb - 0.468124 * cr, 0.0, 1.0);
    let b = clamp(y + 1.8556 * cb, 0.0, 1.0);
    return vec3<f32>(r, g, b);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Aspect-preserving letterbox transform around center (0.5, 0.5).
    let centered = in.uv - vec2<f32>(0.5, 0.5);
    let uv = centered * vec2<f32>(u.uv_scale_x, u.uv_scale_y) + vec2<f32>(0.5, 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return vec4<f32>(0.03, 0.03, 0.04, 1.0);
    }

    var rgb: vec3<f32>;
    if (u.pixel_mode == 1u) {
        // 8-bit NV12 (hardware bilinear)
        let y_val = textureSampleLevel(t_y8, s_linear, uv, 0.0).r;
        let uv_val = textureSampleLevel(t_uv8, s_linear, uv, 0.0).rg;
        rgb = bt709_limited_to_rgb(y_val, uv_val.x, uv_val.y);
    } else if (u.pixel_mode == 3u) {
        // 10-bit P010 via R16Unorm / Rg16Unorm (hardware bilinear + zero-copy IOSurface Metal path)
        let y_val = textureSampleLevel(t_y8, s_linear, uv, 0.0).r;
        let uv_val = textureSampleLevel(t_uv8, s_linear, uv, 0.0).rg;
        rgb = bt709_p010_unorm_to_rgb(y_val, uv_val.x, uv_val.y);
    } else if (u.pixel_mode == 2u) {
        // 10-bit P010 (top 10 bits in little-endian u16 -> shift right by 6)
        let max_x = max(u.video_width, 1u) - 1u;
        let max_y = max(u.video_height, 1u) - 1u;
        let px = clamp(u32(uv.x * f32(u.video_width)), 0u, max_x);
        let py = clamp(u32(uv.y * f32(u.video_height)), 0u, max_y);
        let y_u16 = textureLoad(t_y16, vec2<i32>(i32(px), i32(py)), 0).r;
        let uv_w = max(u.video_width / 2u, 1u);
        let uv_h = max(u.video_height / 2u, 1u);
        let uv_px = min(px / 2u, uv_w - 1u);
        let uv_py = min(py / 2u, uv_h - 1u);
        let uv_u16 = textureLoad(t_uv16, vec2<i32>(i32(uv_px), i32(uv_py)), 0).rg;
        let y_norm = f32(y_u16 >> 6u) / 1023.0;
        let u_norm = f32(uv_u16.x >> 6u) / 1023.0;
        let v_norm = f32(uv_u16.y >> 6u) / 1023.0;
        rgb = bt709_limited_to_rgb(y_norm, u_norm, v_norm);
    } else {
        // BGRA8 / RGBA8 direct
        rgb = textureSampleLevel(t_bgra, s_linear, uv, 0.0).rgb;
    }

    if (u.overlay_active != 0u) {
        let overlay = textureSampleLevel(t_overlay, s_linear, uv, 0.0);
        rgb = mix(rgb, overlay.rgb, overlay.a);
    }

    return vec4<f32>(rgb, 1.0);
}
