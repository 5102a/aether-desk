pub use aether_core::app_config::{short_id, DeskAppConfig as AppConfig, PeerEntry};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_config_roundtrip_and_peer_management() {
        let mut cfg = AppConfig::default();
        assert!(cfg.add_allowed_peer(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "MacBook"
        ));
        cfg.upsert_saved_host(
            "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
            "Win4090",
            "192.168.1.10:4433",
        );
        let json = serde_json::to_string(&cfg).unwrap();
        let back: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.allowed_peers.len(), 1);
        assert_eq!(back.saved_hosts.len(), 1);
        assert_eq!(back.saved_hosts[0].direct_addr, "192.168.1.10:4433");
    }
}
