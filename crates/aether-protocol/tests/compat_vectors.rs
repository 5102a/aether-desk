//! Golden-vector and forward/backward wire compatibility regression tests for `aether-protocol`.
//!
//! These tests freeze legacy `v1` discriminants, 16-byte datagram headers, tunnel stream tags,
//! and `ALPN_AETHER_V2` skippable control envelope semantics so future upgrades never silently
//! break interoperability with older clients or Hosts.

use aether_protocol::control::{
    features, ClientCapabilities, ControlMessage, DisplayDescriptor, OsKind, SessionPreference,
};
use aether_protocol::input::ModifierMapMode;
use aether_protocol::media::{BitDepth, ChromaSubsampling, QualityPreset, VideoCodec};
use aether_protocol::tunnel::TunnelStreamKind;
use aether_protocol::wire::{
    decode_control_frame, decode_payload, encode_control_envelope_framed, encode_payload,
    encode_raw_control_envelope_framed, DatagramHeader, DatagramKind, DecodedControlFrame,
    ProtocolError, CONTROL_ENVELOPE_MAGIC, ENVELOPE_FLAG_CRITICAL,
};
use aether_protocol::{PROTOCOL_VERSION_MAX, PROTOCOL_VERSION_MIN, PROTOCOL_VERSION_V1};
use bytes::{Bytes, BytesMut};

fn sample_caps(proto: u16) -> ClientCapabilities {
    ClientCapabilities {
        protocol_version: proto,
        os: OsKind::MacOs,
        app_version: "0.4.0".to_string(),
        supported_codecs: vec![VideoCodec::Hevc, VideoCodec::H264],
        supported_chroma: vec![ChromaSubsampling::Yuv420],
        supported_bit_depths: vec![BitDepth::Bit10, BitDepth::Bit8],
        supports_still_rgb_refinement: true,
        max_width: 3840,
        max_height: 2160,
        max_fps: 60,
    }
}

fn sample_pref() -> SessionPreference {
    SessionPreference {
        quality_preset: QualityPreset::CodingSharp,
        target_fps: 60,
        prefer_444: false,
        match_viewer_resolution: false,
        modifier_map: ModifierMapMode::OfficeProductivity,
        invert_scroll: true,
        enable_clipboard_sync: true,
        enable_audio: true,
    }
}

#[test]
fn legacy_v1_control_message_discriminants_never_drift() {
    // Postcard encodes the first 128 enum variants as a single byte (0x00..=0x7F).
    // Any reordering or mid-enum insertion would shift these bytes and break v0.4.0 clients.
    let hello = encode_payload(&ControlMessage::Hello {
        device_name: "mac".into(),
        capabilities: sample_caps(PROTOCOL_VERSION_V1),
        auth_proof: None,
    })
    .unwrap();
    assert_eq!(
        hello[0], 0,
        "ControlMessage::Hello discriminant must stay 0"
    );

    let welcome = encode_payload(&ControlMessage::Welcome {
        host_name: "win".into(),
        host_os: OsKind::Windows,
        displays: vec![],
        negotiated_codec: VideoCodec::Hevc,
        negotiated_chroma: ChromaSubsampling::Yuv420,
        negotiated_bit_depth: BitDepth::Bit8,
        still_rgb_refinement_enabled: true,
    })
    .unwrap();
    assert_eq!(
        welcome[0], 1,
        "ControlMessage::Welcome discriminant must stay 1"
    );

    let hb = encode_payload(&ControlMessage::Heartbeat { unix_ms: 12345 }).unwrap();
    assert_eq!(
        hb[0], 8,
        "ControlMessage::Heartbeat discriminant must stay 8"
    );

    let reject = encode_payload(&ControlMessage::Reject {
        reason: "denied".into(),
    })
    .unwrap();
    assert_eq!(
        reject[0], 9,
        "ControlMessage::Reject discriminant must stay 9"
    );

    let hello_v2 = encode_payload(&ControlMessage::HelloV2 {
        device_name: "mac".into(),
        capabilities: sample_caps(PROTOCOL_VERSION_V1),
        auth_proof: None,
        initial_preference: sample_pref(),
    })
    .unwrap();
    assert_eq!(
        hello_v2[0], 10,
        "ControlMessage::HelloV2 discriminant must stay 10"
    );

    let notice = encode_payload(&ControlMessage::HostNotice {
        level: 1,
        message: "waiting".into(),
    })
    .unwrap();
    assert_eq!(
        notice[0], 20,
        "ControlMessage::HostNotice discriminant must stay 20"
    );

    // Envelope magic first byte MUST keep MSB set (>= 0x80) so it never collides with v1 frames.
    assert!(CONTROL_ENVELOPE_MAGIC[0] >= 0x80);
    // Legacy raw Heartbeat bytes decode cleanly through the unified control decoder.
    assert_eq!(
        decode_control_frame(&hb).unwrap(),
        DecodedControlFrame::Message(ControlMessage::Heartbeat { unix_ms: 12345 })
    );
}

#[test]
fn golden_v1_heartbeat_and_datagram_header_bytes_decode_identically() {
    // Frozen v1 postcard bytes for `ControlMessage::Heartbeat { unix_ms: 12345 }`:
    // variant=8 (0x08), varint(12345 = 0x3039 -> [0xB9, 0x60]).
    let golden_hb: &[u8] = &[0x08, 0xB9, 0x60];
    let decoded: ControlMessage = decode_payload(golden_hb).unwrap();
    assert_eq!(decoded, ControlMessage::Heartbeat { unix_ms: 12345 });

    // Frozen 16-byte DatagramHeader (`AE` + kind=VideoShard(1) + flags=0x03 + seq=42 + ts=1000).
    let golden_dgram: &[u8] = &[
        b'A', b'E', 0x01, 0x03, 0x00, 0x00, 0x00, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03,
        0xE8, b'o', b'k',
    ];
    let (hdr, rest) = DatagramHeader::decode(Bytes::copy_from_slice(golden_dgram)).unwrap();
    assert_eq!(hdr.kind, DatagramKind::VideoShard);
    assert_eq!(hdr.flags, 0x03);
    assert_eq!(hdr.sequence, 42);
    assert_eq!(hdr.timestamp_us, 1000);
    assert_eq!(&rest[..], b"ok");

    let mut reencoded = BytesMut::new();
    hdr.encode(&mut reencoded);
    assert_eq!(&reencoded[..], &golden_dgram[..16]);
}

#[test]
fn v2_skippable_envelope_roundtrips_and_handles_unknown_future_kinds() {
    let hello_v3 = ControlMessage::HelloV3 {
        device_name: "mac-m2".into(),
        min_protocol_version: PROTOCOL_VERSION_MIN,
        max_protocol_version: PROTOCOL_VERSION_MAX,
        feature_bits: features::CURRENT_SUPPORTED,
        capabilities: sample_caps(PROTOCOL_VERSION_MAX),
        auth_proof: None,
        initial_preference: sample_pref(),
        extensions: vec![(1, b"ext-tlv".to_vec())],
    };
    let framed = encode_control_envelope_framed(&hello_v3).unwrap();
    let payload = &framed[4..]; // strip 4-byte length prefix
    assert_eq!(&payload[0..2], &CONTROL_ENVELOPE_MAGIC);
    assert_eq!(
        decode_control_frame(payload).unwrap(),
        DecodedControlFrame::Message(hello_v3)
    );

    let welcome_v2 = ControlMessage::WelcomeV2 {
        negotiated_protocol_version: 2,
        host_min_protocol_version: 1,
        host_max_protocol_version: 2,
        negotiated_features: features::CURRENT_SUPPORTED,
        host_app_version: "0.4.0".into(),
        host_name: "Windows-4090".into(),
        host_os: OsKind::Windows,
        displays: vec![DisplayDescriptor {
            display_id: 0,
            name: "DISPLAY1".into(),
            width: 3840,
            height: 2160,
            scale_factor_milli: 1500,
            refresh_hz: 60,
            is_virtual: false,
            is_primary: true,
        }],
        negotiated_codec: VideoCodec::Hevc,
        negotiated_chroma: ChromaSubsampling::Yuv420,
        negotiated_bit_depth: BitDepth::Bit8,
        still_rgb_refinement_enabled: true,
        extensions: vec![],
    };
    let w_framed = encode_control_envelope_framed(&welcome_v2).unwrap();
    assert_eq!(
        decode_control_frame(&w_framed[4..]).unwrap(),
        DecodedControlFrame::Message(welcome_v2)
    );

    // Unknown future non-critical message kind (e.g. kind=999 from a v3.0 peer) MUST skip cleanly.
    let future_optional = encode_raw_control_envelope_framed(999, 0, b"future-telemetry").unwrap();
    assert_eq!(
        decode_control_frame(&future_optional[4..]).unwrap(),
        DecodedControlFrame::SkippedUnknown {
            msg_kind: 999,
            payload_len: b"future-telemetry".len(),
        }
    );

    // Unknown future CRITICAL message kind MUST return a structured error instead of silent drop.
    let future_critical =
        encode_raw_control_envelope_framed(999, ENVELOPE_FLAG_CRITICAL, b"must-understand")
            .unwrap();
    assert!(matches!(
        decode_control_frame(&future_critical[4..]),
        Err(ProtocolError::UnsupportedCriticalControlMessage(999))
    ));
}

#[test]
fn tunnel_stream_kind_tags_remain_frozen() {
    let frozen: &[(u8, TunnelStreamKind)] = &[
        (0x01, TunnelStreamKind::Info),
        (0x02, TunnelStreamKind::TcpForward),
        (0x05, TunnelStreamKind::Exec),
        (0x06, TunnelStreamKind::PtyShell),
        (0x09, TunnelStreamKind::FilePushRaw),
        (0x0A, TunnelStreamKind::FilePullRaw),
        (0x0C, TunnelStreamKind::DirectUpgrade),
        (0x0D, TunnelStreamKind::Version),
        (0x12, TunnelStreamKind::Ping),
        (0x16, TunnelStreamKind::AssistPair),
        (0x17, TunnelStreamKind::AgentCatalog),
        (0x18, TunnelStreamKind::AgentRpc),
        (0x19, TunnelStreamKind::AgentRpcStream),
        (0x1A, TunnelStreamKind::AgentArtifactFetch),
        (0x1B, TunnelStreamKind::ApprovalRequest),
        (0x1C, TunnelStreamKind::ApprovalDecision),
        (0x1D, TunnelStreamKind::ApprovalStatus),
        (0x1E, TunnelStreamKind::OperationSubmit),
        (0x1F, TunnelStreamKind::OperationQuery),
    ];
    for &(byte, expected) in frozen {
        assert_eq!(TunnelStreamKind::try_from(byte).unwrap(), expected);
    }
    assert!(TunnelStreamKind::try_from(0xFE).is_err());
}
