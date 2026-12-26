use aether_platform::current_os;
use aether_protocol::control::{
    features, ClientCapabilities, ControlMessage, DesktopAccess, DisplayDescriptor, OsKind,
    SessionPreference,
};
use aether_protocol::{PROTOCOL_VERSION_MAX, PROTOCOL_VERSION_MIN, PROTOCOL_VERSION_V1};
use aether_transport::iroh_backend::{AetherConnection, ControlChannel};
use aether_transport::EndpointId;

use crate::config::{HostConfig, ViewerConfig};
use crate::negotiation::{negotiate_media_for_range, HostMediaCapabilities, NegotiatedMedia};
use crate::version::APP_VERSION;
use crate::CoreError;

/// Established Host-side session state after completing Control Stream handshake (`Hello`/`HelloV2`/`HelloV3`).
pub struct HostSession {
    pub peer_id: EndpointId,
    pub client_device_name: String,
    pub client_os: OsKind,
    pub client_max_width: u32,
    pub client_max_height: u32,
    pub negotiated_protocol_version: u16,
    pub negotiated_features: u64,
    pub negotiated: NegotiatedMedia,
    pub preference: SessionPreference,
    pub control: ControlChannel,
}

/// Established Viewer-side session state after completing Control Stream handshake.
pub struct ViewerSession {
    pub host_id: EndpointId,
    pub host_name: String,
    pub host_os: OsKind,
    pub host_app_version: Option<String>,
    pub desktop_access: Option<DesktopAccess>,
    pub negotiated_protocol_version: u16,
    pub negotiated_features: u64,
    pub displays: Vec<DisplayDescriptor>,
    pub negotiated: NegotiatedMedia,
    pub control: ControlChannel,
}

/// Host-side control handshake: validates version range (supporting both legacy `ALPN_AETHER_V1`
/// `Hello`/`HelloV2` and extensible `ALPN_AETHER_V2` `HelloV3`), optional secondary auth proof,
/// intersects capability feature bits, negotiates Route A2 media profile, and replies with
/// `WelcomeV2` (or legacy `Welcome` for v1 peers).
pub async fn host_perform_handshake(
    conn: &AetherConnection,
    host_cfg: &HostConfig,
    host_caps: &HostMediaCapabilities,
    displays: Vec<DisplayDescriptor>,
    expected_auth_proof: Option<&[u8]>,
) -> Result<HostSession, CoreError> {
    host_perform_handshake_with_access(
        conn,
        host_cfg,
        host_caps,
        displays,
        expected_auth_proof,
        None,
    )
    .await
}

/// A desktop host may describe its already approved limits using the optional
/// WelcomeV2 extensions. Older peers and v1 sessions retain their original wire format.
pub async fn host_perform_handshake_with_access(
    conn: &AetherConnection,
    host_cfg: &HostConfig,
    host_caps: &HostMediaCapabilities,
    displays: Vec<DisplayDescriptor>,
    expected_auth_proof: Option<&[u8]>,
    desktop_access: Option<DesktopAccess>,
) -> Result<HostSession, CoreError> {
    let mut control = conn.accept_control_stream().await?;

    let hello = control.recv().await?.ok_or_else(|| {
        CoreError::Handshake("peer closed control stream before Hello".to_string())
    })?;

    let (
        is_v3,
        client_device_name,
        peer_min_proto,
        peer_max_proto,
        peer_features,
        capabilities,
        auth_proof,
        inline_preference,
    ) = match hello {
        ControlMessage::HelloV3 {
            device_name,
            min_protocol_version,
            max_protocol_version,
            feature_bits,
            capabilities,
            auth_proof,
            initial_preference,
            extensions: _,
        } => (
            true,
            device_name,
            min_protocol_version,
            max_protocol_version,
            feature_bits,
            capabilities,
            auth_proof,
            Some(initial_preference),
        ),
        ControlMessage::Hello {
            device_name,
            capabilities,
            auth_proof,
        } => {
            let v = capabilities.protocol_version;
            (
                false,
                device_name,
                v,
                v,
                features::LEGACY_V1_SAFE_MASK,
                capabilities,
                auth_proof,
                None,
            )
        }
        ControlMessage::HelloV2 {
            device_name,
            capabilities,
            auth_proof,
            initial_preference,
        } => {
            let v = capabilities.protocol_version;
            (
                false,
                device_name,
                v,
                v,
                features::LEGACY_V1_SAFE_MASK,
                capabilities,
                auth_proof,
                Some(initial_preference),
            )
        }
        other => {
            let reason =
                format!("expected Hello/HelloV2/HelloV3 as first control message, got {other:?}");
            let _ = control
                .send(&ControlMessage::Reject {
                    reason: reason.clone(),
                })
                .await;
            return Err(CoreError::Handshake(reason));
        }
    };

    if let Some(expected) = expected_auth_proof {
        if auth_proof.as_deref() != Some(expected) {
            let reason = "invalid secondary auth proof".to_string();
            let _ = if is_v3 {
                control
                    .send(&ControlMessage::RejectV2 {
                        reason: reason.clone(),
                        min_protocol_version: PROTOCOL_VERSION_MIN,
                        max_protocol_version: PROTOCOL_VERSION_MAX,
                        host_app_version: APP_VERSION.to_string(),
                    })
                    .await
            } else {
                control
                    .send(&ControlMessage::Reject {
                        reason: reason.clone(),
                    })
                    .await
            };
            let _ = control.sender.finish();
            return Err(CoreError::Rejected(reason));
        }
    }

    let (negotiated_protocol_version, negotiated) =
        match negotiate_media_for_range(host_caps, &capabilities, peer_min_proto, peer_max_proto) {
            Ok(pair) => pair,
            Err(err) => {
                let _ = if is_v3 {
                    control
                        .send(&ControlMessage::RejectV2 {
                            reason: err.to_string(),
                            min_protocol_version: PROTOCOL_VERSION_MIN,
                            max_protocol_version: PROTOCOL_VERSION_MAX,
                            host_app_version: APP_VERSION.to_string(),
                        })
                        .await
                } else {
                    control
                        .send(&ControlMessage::Reject {
                            reason: err.to_string(),
                        })
                        .await
                };
                let _ = control.sender.finish();
                return Err(err);
            }
        };

    let negotiated_features = if is_v3 {
        peer_features & features::CURRENT_SUPPORTED
    } else {
        features::LEGACY_V1_SAFE_MASK
    };

    if is_v3 {
        control
            .send(&ControlMessage::WelcomeV2 {
                negotiated_protocol_version,
                host_min_protocol_version: PROTOCOL_VERSION_MIN,
                host_max_protocol_version: PROTOCOL_VERSION_MAX,
                negotiated_features,
                host_app_version: APP_VERSION.to_string(),
                host_name: host_cfg.device_name.clone(),
                host_os: current_os(),
                displays,
                negotiated_codec: negotiated.codec,
                negotiated_chroma: negotiated.chroma,
                negotiated_bit_depth: negotiated.bit_depth,
                still_rgb_refinement_enabled: negotiated.still_rgb_refinement_enabled,
                extensions: desktop_access
                    .into_iter()
                    .map(DesktopAccess::extension)
                    .collect(),
            })
            .await?;
    } else {
        control
            .send(&ControlMessage::Welcome {
                host_name: host_cfg.device_name.clone(),
                host_os: current_os(),
                displays,
                negotiated_codec: negotiated.codec,
                negotiated_chroma: negotiated.chroma,
                negotiated_bit_depth: negotiated.bit_depth,
                still_rgb_refinement_enabled: negotiated.still_rgb_refinement_enabled,
            })
            .await?;
    }

    let preference = match inline_preference {
        Some(pref) => pref,
        None => {
            let pref_msg = control.recv().await?.ok_or_else(|| {
                CoreError::Handshake(
                    "peer closed control stream before UpdatePreference".to_string(),
                )
            })?;
            match pref_msg {
                ControlMessage::UpdatePreference(pref) => pref,
                other => {
                    return Err(CoreError::Handshake(format!(
                        "expected UpdatePreference after Welcome, got {other:?}"
                    )));
                }
            }
        }
    };

    Ok(HostSession {
        peer_id: conn.remote_id(),
        client_device_name,
        client_os: capabilities.os,
        client_max_width: capabilities.max_width,
        client_max_height: capabilities.max_height,
        negotiated_protocol_version,
        negotiated_features,
        negotiated,
        preference,
        control,
    })
}

/// Viewer-side control handshake: automatically uses `HelloV3` (version-range + feature bits +
/// skippable envelopes) on `ALPN_AETHER_V2`, and transparently falls back to legacy `HelloV2`
/// (`protocol_version = 1`) when connected to an older `ALPN_AETHER_V1` Host.
pub async fn viewer_perform_handshake(
    conn: &AetherConnection,
    viewer_cfg: &ViewerConfig,
    mut capabilities: ClientCapabilities,
    auth_proof: Option<Vec<u8>>,
) -> Result<ViewerSession, CoreError> {
    let mut control = conn.open_control_stream().await?;

    if conn.uses_control_envelope() {
        control
            .send(&ControlMessage::HelloV3 {
                device_name: viewer_cfg.device_name.clone(),
                min_protocol_version: PROTOCOL_VERSION_MIN,
                max_protocol_version: PROTOCOL_VERSION_MAX,
                feature_bits: features::CURRENT_SUPPORTED,
                capabilities,
                auth_proof,
                initial_preference: viewer_cfg.default_preference.clone(),
                extensions: Vec::new(),
            })
            .await?;
    } else {
        // Legacy `ALPN_AETHER_V1` fallback for pre-v2 Hosts that require `protocol_version == 1`.
        capabilities.protocol_version = PROTOCOL_VERSION_V1;
        control
            .send(&ControlMessage::HelloV2 {
                device_name: viewer_cfg.device_name.clone(),
                capabilities,
                auth_proof,
                initial_preference: viewer_cfg.default_preference.clone(),
            })
            .await?;
    }

    let reply = control.recv().await?.ok_or_else(|| {
        CoreError::Handshake("host closed control stream before Welcome".to_string())
    })?;

    let desktop_access = match &reply {
        ControlMessage::WelcomeV2 { extensions, .. } => DesktopAccess::from_extensions(extensions),
        _ => None,
    };
    let (
        host_name,
        host_os,
        host_app_version,
        negotiated_protocol_version,
        negotiated_features,
        displays,
        negotiated,
    ) = match reply {
        ControlMessage::WelcomeV2 {
            negotiated_protocol_version,
            negotiated_features,
            host_app_version,
            host_name,
            host_os,
            displays,
            negotiated_codec,
            negotiated_chroma,
            negotiated_bit_depth,
            still_rgb_refinement_enabled,
            ..
        } => (
            host_name,
            host_os,
            Some(host_app_version),
            negotiated_protocol_version,
            negotiated_features,
            displays,
            NegotiatedMedia {
                codec: negotiated_codec,
                chroma: negotiated_chroma,
                bit_depth: negotiated_bit_depth,
                still_rgb_refinement_enabled,
            },
        ),
        ControlMessage::Welcome {
            host_name,
            host_os,
            displays,
            negotiated_codec,
            negotiated_chroma,
            negotiated_bit_depth,
            still_rgb_refinement_enabled,
        } => (
            host_name,
            host_os,
            None,
            PROTOCOL_VERSION_V1,
            features::LEGACY_V1_SAFE_MASK,
            displays,
            NegotiatedMedia {
                codec: negotiated_codec,
                chroma: negotiated_chroma,
                bit_depth: negotiated_bit_depth,
                still_rgb_refinement_enabled,
            },
        ),
        ControlMessage::RejectV2 {
            reason,
            min_protocol_version,
            max_protocol_version,
            host_app_version,
        } => {
            return Err(CoreError::Rejected(format!(
                "{reason} (被控端 v{host_app_version} 支持协议区间 v{min_protocol_version}..=v{max_protocol_version})"
            )));
        }
        ControlMessage::Reject { reason } => return Err(CoreError::Rejected(reason)),
        other => {
            return Err(CoreError::Handshake(format!(
                "expected Welcome/WelcomeV2 or Reject, got {other:?}"
            )));
        }
    };

    Ok(ViewerSession {
        host_id: conn.remote_id(),
        desktop_access,
        host_name,
        host_os,
        host_app_version,
        negotiated_protocol_version,
        negotiated_features,
        displays,
        negotiated,
        control,
    })
}

#[cfg(test)]
mod tests {
    use aether_protocol::media::{BitDepth, ChromaSubsampling, VideoCodec};
    use aether_protocol::PROTOCOL_VERSION;
    use aether_transport::iroh_backend::AetherEndpoint;
    use aether_transport::session::TransportConfig;
    use aether_transport::SecretKey;

    use super::*;

    fn sample_viewer_caps() -> ClientCapabilities {
        ClientCapabilities {
            protocol_version: PROTOCOL_VERSION,
            os: OsKind::Windows,
            app_version: "0.1.0".to_string(),
            supported_codecs: vec![VideoCodec::Hevc, VideoCodec::H264],
            supported_chroma: vec![ChromaSubsampling::Yuv444, ChromaSubsampling::Yuv420],
            supported_bit_depths: vec![BitDepth::Bit10, BitDepth::Bit8],
            supports_still_rgb_refinement: true,
            max_width: 3840,
            max_height: 2160,
            max_fps: 120,
        }
    }

    #[tokio::test]
    async fn full_handshake_succeeds_and_rejects_bad_auth_proof() {
        let viewer_key = SecretKey::generate();
        let viewer_id = viewer_key.public();

        let mut host_transport = TransportConfig::loopback();
        host_transport.allowed_peer_ids.push(viewer_id.to_string());

        let host_ep = AetherEndpoint::bind(host_transport.clone(), None)
            .await
            .unwrap();
        let viewer_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key))
            .await
            .unwrap();

        let host_cfg = HostConfig {
            device_name: "mac-m2-pro".to_string(),
            transport: host_transport,
            ..Default::default()
        };
        let viewer_cfg = ViewerConfig {
            device_name: "win-4090".to_string(),
            transport: TransportConfig::loopback(),
            ..Default::default()
        };
        let displays = vec![DisplayDescriptor {
            display_id: 0,
            name: "Virtual 2560x1440".to_string(),
            width: 2560,
            height: 1440,
            scale_factor_milli: 1000,
            refresh_hz: 60,
            is_virtual: true,
            is_primary: true,
        }];

        let mac_caps = HostMediaCapabilities::macos_apple_silicon();

        // 1. Valid auth proof succeeds with Mac M2 Pro -> Win 4090 Route A2 negotiation.
        let (host_conn, viewer_conn) = tokio::try_join!(
            host_ep.accept_once(),
            viewer_ep.connect(host_ep.endpoint_addr())
        )
        .unwrap();

        let (host_sess, viewer_sess) = tokio::try_join!(
            host_perform_handshake(
                &host_conn,
                &host_cfg,
                &mac_caps,
                displays.clone(),
                Some(b"secret-pin"),
            ),
            viewer_perform_handshake(
                &viewer_conn,
                &viewer_cfg,
                sample_viewer_caps(),
                Some(b"secret-pin".to_vec()),
            )
        )
        .unwrap();

        assert_eq!(host_sess.negotiated, viewer_sess.negotiated);
        assert_eq!(viewer_sess.negotiated.codec, VideoCodec::Hevc);
        assert_eq!(viewer_sess.negotiated.chroma, ChromaSubsampling::Yuv420);
        assert_eq!(viewer_sess.negotiated.bit_depth, BitDepth::Bit10);
        assert!(viewer_sess.negotiated.still_rgb_refinement_enabled);
        assert_eq!(viewer_sess.displays.len(), 1);

        host_conn.close(0, b"done");

        // 2. Wrong auth proof is cleanly rejected via ControlMessage::Reject.
        let (host_conn2, viewer_conn2) = tokio::try_join!(
            host_ep.accept_once(),
            viewer_ep.connect(host_ep.endpoint_addr())
        )
        .unwrap();

        let (h2, v2) = tokio::join!(
            host_perform_handshake(
                &host_conn2,
                &host_cfg,
                &mac_caps,
                displays,
                Some(b"secret-pin"),
            ),
            viewer_perform_handshake(
                &viewer_conn2,
                &viewer_cfg,
                sample_viewer_caps(),
                Some(b"wrong-pin".to_vec()),
            )
        );
        assert!(matches!(h2, Err(CoreError::Rejected(_))));
        assert!(matches!(v2, Err(CoreError::Rejected(_))));

        host_ep.close().await;
        viewer_ep.close().await;
    }

    #[tokio::test]
    async fn cross_version_v2_negotiates_range_features_and_skips_unknown_future_control_frames() {
        use aether_protocol::wire::encode_raw_control_envelope_framed;
        use aether_protocol::{ALPN_AETHER_V2, PROTOCOL_VERSION_MAX};

        let host_key = SecretKey::generate();
        let viewer_key = SecretKey::generate();

        let mut host_transport = TransportConfig::loopback();
        host_transport.allowed_peer_ids = vec![viewer_key.public().to_string()];

        let host_ep = AetherEndpoint::bind(host_transport, Some(host_key))
            .await
            .unwrap();
        let viewer_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key))
            .await
            .unwrap();

        let host_cfg = HostConfig::default();
        let viewer_cfg = ViewerConfig::default();
        let mac_caps = HostMediaCapabilities::macos_apple_silicon();

        let (host_conn, viewer_conn) = tokio::try_join!(
            host_ep.accept_once(),
            viewer_ep.connect(host_ep.endpoint_addr())
        )
        .unwrap();
        assert_eq!(host_conn.alpn(), ALPN_AETHER_V2);
        assert_eq!(viewer_conn.alpn(), ALPN_AETHER_V2);

        let access = DesktopAccess {
            input_control: false,
            audio: true,
            clipboard: false,
            privacy_screen: true,
        };
        let (mut host_sess, mut viewer_sess) = tokio::try_join!(
            host_perform_handshake_with_access(
                &host_conn,
                &host_cfg,
                &mac_caps,
                vec![],
                None,
                Some(access)
            ),
            viewer_perform_handshake(&viewer_conn, &viewer_cfg, sample_viewer_caps(), None)
        )
        .unwrap();

        assert_eq!(host_sess.negotiated_protocol_version, PROTOCOL_VERSION_MAX);
        assert_eq!(
            viewer_sess.negotiated_protocol_version,
            PROTOCOL_VERSION_MAX
        );
        assert_eq!(host_sess.negotiated_features, features::CURRENT_SUPPORTED);
        assert_eq!(viewer_sess.negotiated_features, features::CURRENT_SUPPORTED);
        assert!(viewer_sess.host_app_version.is_some());
        assert_eq!(viewer_sess.desktop_access, Some(access));

        // Inject an unknown future non-critical control frame (kind=999) before a real Heartbeat.
        // Receiver MUST skip kind=999 transparently without dropping the session.
        let unknown_future = encode_raw_control_envelope_framed(999, 0, b"future-v9-ext").unwrap();
        host_sess
            .control
            .sender
            .send_raw_framed(&unknown_future)
            .await
            .unwrap();
        host_sess
            .control
            .send(&ControlMessage::Heartbeat { unix_ms: 98765 })
            .await
            .unwrap();

        let received = viewer_sess.control.recv().await.unwrap().unwrap();
        assert_eq!(received, ControlMessage::Heartbeat { unix_ms: 98765 });

        host_ep.close().await;
        viewer_ep.close().await;
    }

    #[tokio::test]
    async fn cross_version_new_viewer_and_legacy_v1_host_and_vice_versa_interoperate_seamlessly() {
        use aether_protocol::{ALPN_AETHER_V1, PROTOCOL_VERSION_V1};

        let host_key = SecretKey::generate();
        let viewer_key = SecretKey::generate();
        let mac_caps = HostMediaCapabilities::macos_apple_silicon();
        let host_cfg = HostConfig::default();
        let viewer_cfg = ViewerConfig::default();

        // Case A: NEW Viewer (ALPN_AETHER_V2 + V1 fallback) -> LEGACY V1-only Host (e.g. v0.4.0).
        let mut legacy_host_t = TransportConfig::loopback();
        legacy_host_t.allowed_peer_ids = vec![viewer_key.public().to_string()];
        legacy_host_t.legacy_v1_alpn_only = true;

        let legacy_host_ep = AetherEndpoint::bind(legacy_host_t, Some(host_key.clone()))
            .await
            .unwrap();
        let new_viewer_ep =
            AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key.clone()))
                .await
                .unwrap();

        let (h_conn, v_conn) = tokio::try_join!(
            legacy_host_ep.accept_once(),
            new_viewer_ep.connect(legacy_host_ep.endpoint_addr())
        )
        .unwrap();
        assert_eq!(h_conn.alpn(), ALPN_AETHER_V1);
        assert_eq!(v_conn.alpn(), ALPN_AETHER_V1);

        let (h_sess, v_sess) = tokio::try_join!(
            host_perform_handshake(&h_conn, &host_cfg, &mac_caps, vec![], None),
            viewer_perform_handshake(&v_conn, &viewer_cfg, sample_viewer_caps(), None)
        )
        .unwrap();
        assert!(v_sess.desktop_access.is_none());
        assert_eq!(h_sess.negotiated_protocol_version, PROTOCOL_VERSION_V1);
        assert_eq!(v_sess.negotiated_protocol_version, PROTOCOL_VERSION_V1);
        assert_eq!(h_sess.negotiated_features, features::LEGACY_V1_SAFE_MASK);
        assert_eq!(v_sess.negotiated_features, features::LEGACY_V1_SAFE_MASK);
        assert_eq!(h_sess.negotiated_features & features::HOST_NOTICE, 0);

        legacy_host_ep.close().await;
        new_viewer_ep.close().await;

        // Case B: LEGACY V1-only Viewer (e.g. v0.4.0) -> NEW V2+V1 Host.
        let mut new_host_t = TransportConfig::loopback();
        new_host_t.allowed_peer_ids = vec![viewer_key.public().to_string()];
        let mut legacy_viewer_t = TransportConfig::loopback();
        legacy_viewer_t.legacy_v1_alpn_only = true;

        let new_host_ep = AetherEndpoint::bind(new_host_t, Some(host_key))
            .await
            .unwrap();
        let legacy_viewer_ep = AetherEndpoint::bind(legacy_viewer_t, Some(viewer_key))
            .await
            .unwrap();

        let (h_conn2, v_conn2) = tokio::try_join!(
            new_host_ep.accept_once(),
            legacy_viewer_ep.connect(new_host_ep.endpoint_addr())
        )
        .unwrap();
        assert_eq!(h_conn2.alpn(), ALPN_AETHER_V1);
        assert_eq!(v_conn2.alpn(), ALPN_AETHER_V1);

        let mut v1_caps = sample_viewer_caps();
        v1_caps.protocol_version = PROTOCOL_VERSION_V1;
        let (h_sess2, v_sess2) = tokio::try_join!(
            host_perform_handshake(&h_conn2, &host_cfg, &mac_caps, vec![], None),
            viewer_perform_handshake(&v_conn2, &viewer_cfg, v1_caps, None)
        )
        .unwrap();
        assert_eq!(h_sess2.negotiated_protocol_version, PROTOCOL_VERSION_V1);
        assert_eq!(v_sess2.negotiated_protocol_version, PROTOCOL_VERSION_V1);
        assert_eq!(h_sess2.negotiated_features, features::LEGACY_V1_SAFE_MASK);

        new_host_ep.close().await;
        legacy_viewer_ep.close().await;
    }

    #[tokio::test]
    async fn cross_version_disjoint_protocol_range_returns_structured_reject_v2() {
        let host_key = SecretKey::generate();
        let viewer_key = SecretKey::generate();

        let mut host_t = TransportConfig::loopback();
        host_t.allowed_peer_ids = vec![viewer_key.public().to_string()];

        let host_ep = AetherEndpoint::bind(host_t, Some(host_key)).await.unwrap();
        let viewer_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key))
            .await
            .unwrap();

        let (h_conn, v_conn) = tokio::try_join!(
            host_ep.accept_once(),
            viewer_ep.connect(host_ep.endpoint_addr())
        )
        .unwrap();

        let host_cfg = HostConfig::default();
        let mac_caps = HostMediaCapabilities::macos_apple_silicon();
        let mut v_ctrl = v_conn.open_control_stream().await.unwrap();

        let (host_res, reply_res) = tokio::join!(
            host_perform_handshake(&h_conn, &host_cfg, &mac_caps, vec![], None),
            async {
                v_ctrl
                    .send(&ControlMessage::HelloV3 {
                        device_name: "future-v5-client".into(),
                        min_protocol_version: 5,
                        max_protocol_version: 6,
                        feature_bits: features::CURRENT_SUPPORTED,
                        capabilities: sample_viewer_caps(),
                        auth_proof: None,
                        initial_preference: ViewerConfig::default().default_preference,
                        extensions: vec![],
                    })
                    .await
                    .unwrap();
                v_ctrl.recv().await.unwrap().unwrap()
            }
        );

        assert!(matches!(
            reply_res,
            ControlMessage::RejectV2 {
                min_protocol_version: 1,
                max_protocol_version: 2,
                ..
            }
        ));
        assert!(matches!(
            host_res,
            Err(CoreError::IncompatibleProtocolRange {
                host_min: 1,
                host_max: 2,
                peer_min: 5,
                peer_max: 6,
            })
        ));

        host_ep.close().await;
        viewer_ep.close().await;
    }
}
