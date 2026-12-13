use aether_protocol::control::ClientCapabilities;
use aether_protocol::media::{BitDepth, ChromaSubsampling, VideoCodec};
use aether_protocol::{PROTOCOL_VERSION_MAX, PROTOCOL_VERSION_MIN};

use crate::CoreError;

/// Hardware encoding capabilities advertised by the Host machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostMediaCapabilities {
    pub supported_codecs: Vec<VideoCodec>,
    pub supported_chroma: Vec<ChromaSubsampling>,
    pub supported_bit_depths: Vec<BitDepth>,
    /// Whether this Host supports capturing & sending lossless RGB dirty-rect still refinement overlays.
    pub supports_still_rgb_refinement: bool,
}

impl HostMediaCapabilities {
    /// Apple Silicon (M2 Pro / M-series) VideoToolbox real hardware profile:
    /// hardware HEVC 10-bit/8-bit 4:2:0 + H.264 + lossless RGB still refinement (no HW HEVC 4:4:4).
    pub fn macos_apple_silicon() -> Self {
        Self {
            supported_codecs: vec![VideoCodec::Hevc, VideoCodec::H264],
            supported_chroma: vec![ChromaSubsampling::Yuv420],
            supported_bit_depths: vec![BitDepth::Bit10, BitDepth::Bit8],
            supports_still_rgb_refinement: true,
        }
    }

    /// Windows NVIDIA Ada Lovelace (RTX 4090) NVENC profile:
    /// native hardware HEVC 8/10-bit 4:4:4 & 4:2:0, H.264 4:4:4/4:2:0, AV1 4:2:0.
    pub fn windows_nvenc_ada() -> Self {
        Self {
            supported_codecs: vec![VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::H264],
            supported_chroma: vec![ChromaSubsampling::Yuv444, ChromaSubsampling::Yuv420],
            supported_bit_depths: vec![BitDepth::Bit10, BitDepth::Bit8],
            supports_still_rgb_refinement: true,
        }
    }

    /// Conservative cross-platform fallback profile (H.264 8-bit 4:2:0 + RGB still refinement).
    pub fn generic_fallback() -> Self {
        Self {
            supported_codecs: vec![VideoCodec::H264],
            supported_chroma: vec![ChromaSubsampling::Yuv420],
            supported_bit_depths: vec![BitDepth::Bit8],
            supports_still_rgb_refinement: true,
        }
    }

    /// Select the default compile-time hardware profile for the current host OS.
    pub fn for_current_os() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::macos_apple_silicon()
        }
        #[cfg(all(target_os = "windows", feature = "host-platform"))]
        {
            let codecs = aether_platform::windows::probe_windows_hardware_encoders();
            Self {
                supported_codecs: codecs,
                supported_chroma: vec![ChromaSubsampling::Yuv420],
                supported_bit_depths: vec![BitDepth::Bit8],
                supports_still_rgb_refinement: true,
            }
        }
        #[cfg(not(any(
            target_os = "macos",
            all(target_os = "windows", feature = "host-platform")
        )))]
        {
            Self::generic_fallback()
        }
    }
}

/// Agreed media encoding parameters negotiated during `Hello` / `Welcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NegotiatedMedia {
    pub codec: VideoCodec,
    pub chroma: ChromaSubsampling,
    pub bit_depth: BitDepth,
    pub still_rgb_refinement_enabled: bool,
}

/// Compute the highest mutually supported wire protocol version from two inclusive ranges.
///
/// Succeeds whenever `[host_min, host_max]` and `[peer_min, peer_max]` overlap, allowing
/// newer and older clients within the compatibility window to interoperate seamlessly.
pub fn negotiate_protocol_range(
    host_min: u16,
    host_max: u16,
    peer_min: u16,
    peer_max: u16,
) -> Result<u16, CoreError> {
    if host_min > host_max || peer_min > peer_max {
        return Err(CoreError::IncompatibleProtocolRange {
            host_min,
            host_max,
            peer_min,
            peer_max,
        });
    }
    let low = host_min.max(peer_min);
    let high = host_max.min(peer_max);
    if low <= high {
        Ok(high)
    } else {
        Err(CoreError::IncompatibleProtocolRange {
            host_min,
            host_max,
            peer_min,
            peer_max,
        })
    }
}

/// Negotiate both protocol version (within `[PROTOCOL_VERSION_MIN, PROTOCOL_VERSION_MAX]`) and
/// the best hardware-accelerated Route A2 media profile shared by Host and Viewer.
pub fn negotiate_media_for_range(
    host: &HostMediaCapabilities,
    client: &ClientCapabilities,
    peer_min_proto: u16,
    peer_max_proto: u16,
) -> Result<(u16, NegotiatedMedia), CoreError> {
    let agreed_proto = negotiate_protocol_range(
        PROTOCOL_VERSION_MIN,
        PROTOCOL_VERSION_MAX,
        peer_min_proto,
        peer_max_proto,
    )?;
    let media = negotiate_media_inner(host, client)?;
    Ok((agreed_proto, media))
}

/// Negotiate the best hardware-accelerated Route A2 media profile shared by Host and Viewer,
/// accepting any client protocol version inside `PROTOCOL_VERSION_MIN..=PROTOCOL_VERSION_MAX`.
pub fn negotiate_media(
    host: &HostMediaCapabilities,
    client: &ClientCapabilities,
) -> Result<NegotiatedMedia, CoreError> {
    if !(PROTOCOL_VERSION_MIN..=PROTOCOL_VERSION_MAX).contains(&client.protocol_version) {
        return Err(CoreError::UnsupportedProtocolVersion {
            expected: PROTOCOL_VERSION_MAX,
            actual: client.protocol_version,
        });
    }
    negotiate_media_inner(host, client)
}

fn negotiate_media_inner(
    host: &HostMediaCapabilities,
    client: &ClientCapabilities,
) -> Result<NegotiatedMedia, CoreError> {
    let both_codec =
        |c: VideoCodec| host.supported_codecs.contains(&c) && client.supported_codecs.contains(&c);
    let both_chroma = |ch: ChromaSubsampling| {
        host.supported_chroma.contains(&ch) && client.supported_chroma.contains(&ch)
    };
    let both_depth = |d: BitDepth| {
        host.supported_bit_depths.contains(&d) && client.supported_bit_depths.contains(&d)
    };

    let still_rgb = host.supports_still_rgb_refinement && client.supports_still_rgb_refinement;
    let preferred_hevc_depth = if both_depth(BitDepth::Bit10) {
        BitDepth::Bit10
    } else {
        BitDepth::Bit8
    };

    // 1. Native hardware HEVC 4:4:4 (e.g. RTX 4090 Host <-> RTX 4090 Viewer).
    if both_codec(VideoCodec::Hevc) && both_chroma(ChromaSubsampling::Yuv444) {
        return Ok(NegotiatedMedia {
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv444,
            bit_depth: preferred_hevc_depth,
            still_rgb_refinement_enabled: still_rgb,
        });
    }

    // 2. Route A2 primary Mac M2 Pro Host <-> Win 4090 Viewer path:
    //    HEVC 10-bit 4:2:0 hardware stream + lossless RGB dirty-rect still refinement.
    if both_codec(VideoCodec::Hevc) && both_chroma(ChromaSubsampling::Yuv420) {
        return Ok(NegotiatedMedia {
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: preferred_hevc_depth,
            still_rgb_refinement_enabled: still_rgb,
        });
    }

    // 3. Hardware H.264 4:4:4 or 4:2:0 fallback.
    if both_codec(VideoCodec::H264) {
        let chroma = if both_chroma(ChromaSubsampling::Yuv444) {
            ChromaSubsampling::Yuv444
        } else {
            ChromaSubsampling::Yuv420
        };
        return Ok(NegotiatedMedia {
            codec: VideoCodec::H264,
            chroma,
            bit_depth: BitDepth::Bit8,
            still_rgb_refinement_enabled: still_rgb,
        });
    }

    // 4. AV1 4:2:0 fallback (e.g. future AV1-only mobile decoder).
    if both_codec(VideoCodec::Av1) && both_chroma(ChromaSubsampling::Yuv420) {
        return Ok(NegotiatedMedia {
            codec: VideoCodec::Av1,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: preferred_hevc_depth,
            still_rgb_refinement_enabled: still_rgb,
        });
    }

    Err(CoreError::IncompatibleCapabilities(
        "no overlapping video codec / chroma profile between host and viewer".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use aether_protocol::control::OsKind;
    use aether_protocol::PROTOCOL_VERSION;

    use super::*;

    fn win_4090_viewer() -> ClientCapabilities {
        ClientCapabilities {
            protocol_version: PROTOCOL_VERSION,
            os: OsKind::Windows,
            app_version: "0.1.0".to_string(),
            supported_codecs: vec![VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::H264],
            supported_chroma: vec![ChromaSubsampling::Yuv444, ChromaSubsampling::Yuv420],
            supported_bit_depths: vec![BitDepth::Bit10, BitDepth::Bit8],
            supports_still_rgb_refinement: true,
            max_width: 3840,
            max_height: 2160,
            max_fps: 120,
        }
    }

    #[test]
    fn mac_m2_pro_to_win_4090_negotiates_hevc_10bit_420_plus_still_rgb() {
        let negotiated = negotiate_media(
            &HostMediaCapabilities::macos_apple_silicon(),
            &win_4090_viewer(),
        )
        .unwrap();
        assert_eq!(negotiated.codec, VideoCodec::Hevc);
        assert_eq!(negotiated.chroma, ChromaSubsampling::Yuv420);
        assert_eq!(negotiated.bit_depth, BitDepth::Bit10);
        assert!(negotiated.still_rgb_refinement_enabled);
    }

    #[test]
    fn win_4090_to_win_4090_negotiates_native_hevc_444_10bit() {
        let negotiated = negotiate_media(
            &HostMediaCapabilities::windows_nvenc_ada(),
            &win_4090_viewer(),
        )
        .unwrap();
        assert_eq!(negotiated.codec, VideoCodec::Hevc);
        assert_eq!(negotiated.chroma, ChromaSubsampling::Yuv444);
        assert_eq!(negotiated.bit_depth, BitDepth::Bit10);
    }

    #[test]
    fn legacy_viewer_falls_back_to_h264_8bit_420() {
        let legacy = ClientCapabilities {
            protocol_version: PROTOCOL_VERSION,
            os: OsKind::Android,
            app_version: "0.1.0".to_string(),
            supported_codecs: vec![VideoCodec::H264],
            supported_chroma: vec![ChromaSubsampling::Yuv420],
            supported_bit_depths: vec![BitDepth::Bit8],
            supports_still_rgb_refinement: false,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
        };
        let negotiated =
            negotiate_media(&HostMediaCapabilities::macos_apple_silicon(), &legacy).unwrap();
        assert_eq!(negotiated.codec, VideoCodec::H264);
        assert_eq!(negotiated.chroma, ChromaSubsampling::Yuv420);
        assert_eq!(negotiated.bit_depth, BitDepth::Bit8);
        assert!(!negotiated.still_rgb_refinement_enabled);
    }

    #[test]
    fn mismatched_protocol_version_is_rejected() {
        let mut client = win_4090_viewer();
        client.protocol_version = PROTOCOL_VERSION + 99;
        let err =
            negotiate_media(&HostMediaCapabilities::macos_apple_silicon(), &client).unwrap_err();
        assert!(matches!(err, CoreError::UnsupportedProtocolVersion { .. }));
    }

    #[test]
    fn protocol_version_range_negotiation_handles_overlap_downgrade_and_disjoint_ranges() {
        // Legacy v1-only peer with v1..=v2 host -> negotiates v1.
        assert_eq!(negotiate_protocol_range(1, 2, 1, 1).unwrap(), 1);
        // Future v3 peer supporting v2..=v3 with v1..=v2 host -> negotiates v2.
        assert_eq!(negotiate_protocol_range(1, 2, 2, 3).unwrap(), 2);
        // Future v3 host supporting v1..=v3 with v1..=v2 peer -> negotiates v2.
        assert_eq!(negotiate_protocol_range(1, 3, 1, 2).unwrap(), 2);
        // Same range -> picks max.
        assert_eq!(negotiate_protocol_range(1, 2, 1, 2).unwrap(), 2);
        // Disjoint ranges -> structured error.
        assert!(matches!(
            negotiate_protocol_range(1, 2, 3, 4),
            Err(CoreError::IncompatibleProtocolRange {
                host_min: 1,
                host_max: 2,
                peer_min: 3,
                peer_max: 4,
            })
        ));
        assert!(matches!(
            negotiate_protocol_range(3, 5, 1, 2),
            Err(CoreError::IncompatibleProtocolRange { .. })
        ));
    }
}
