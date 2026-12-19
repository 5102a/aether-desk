//! AetherDesk shared binary wire protocol.
//!
//! Shared across Windows, macOS, Linux, Android, and iOS clients to guarantee
//! strict wire compatibility across all endpoints.

pub mod agent;
pub mod approval;
pub mod control;
pub mod input;
pub mod media;
pub mod tunnel;
pub mod wire;

/// QUIC Application-Layer Protocol Negotiation (ALPN) identifier for legacy v1 desktop sessions.
pub const ALPN_AETHER_V1: &[u8] = b"aether-desk/1";

/// QUIC ALPN identifier for extensible v2+ desktop sessions supporting version-range negotiation
/// (`min_protocol_version..=max_protocol_version`), `feature_bits` capability gating, skippable
/// unknown control envelopes (`[0xAE, 0x01]`), and TLV handshake extensions.
pub const ALPN_AETHER_V2: &[u8] = b"aether-desk/2";

/// QUIC ALPN identifier for headless non-GUI tunnel multiplexing (port forward, exec, PTY, files).
pub const ALPN_AETHER_TUNNEL_V1: &[u8] = b"aether-tunnel/1";

/// Minimum desktop wire protocol version supported by this build (inclusive).
pub const PROTOCOL_VERSION_MIN: u16 = 1;

/// Maximum desktop wire protocol version supported by this build (inclusive).
pub const PROTOCOL_VERSION_MAX: u16 = 2;

/// Preferred desktop wire protocol version advertised by this build.
pub const PROTOCOL_VERSION: u16 = PROTOCOL_VERSION_MAX;

/// Legacy v1 wire protocol version constant (used when interoperating over `ALPN_AETHER_V1`).
pub const PROTOCOL_VERSION_V1: u16 = 1;
