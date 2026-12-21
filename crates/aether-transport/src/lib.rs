//! QUIC / Iroh P2P-first dual-track transport layer (Route A2) with transparent relay fallback,
//! SIMD Reed-Solomon FEC, MoQ-style per-frame cancellable relay streams, and Ed25519 ACL.

pub mod direct_p2p;
pub mod fec;
pub mod identity;
pub mod iroh_backend;
pub mod p2p_boost;
pub mod relay_dialer;
pub mod relay_failover;
pub mod route_failover;
pub mod session;
pub mod stun;

pub use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("endpoint configuration invalid: {0}")]
    InvalidConfig(String),
    #[error("identity key error: {0}")]
    Identity(String),
    #[error("peer not authorized by Ed25519 allowlist: {0}")]
    UnauthorizedPeer(String),
    #[error("fec error: {0}")]
    Fec(String),
    #[error("protocol error: {0}")]
    Protocol(#[from] aether_protocol::wire::ProtocolError),
    #[error("connection error: {0}")]
    Connection(String),
    #[error("stream I/O error: {0}")]
    Stream(String),
    #[error("datagram error: {0}")]
    Datagram(String),
    #[error("endpoint closed")]
    EndpointClosed,
}
