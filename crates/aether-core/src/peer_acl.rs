//! Atomic per-peer authorization snapshot shared by tunnel dispatch, accept loops, and desktop
//! session expiry ticks. Keeping permissions and legacy expiry timestamps in
//! one lock prevents torn reads (for example reading new permissions with stale expiries).

use aether_transport::iroh_backend::AetherConnection;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use aether_protocol::tunnel::PeerPermissions;

use crate::app_config::PeerEntry;

#[derive(Debug, Clone, Default)]
pub struct PeerAcl {
    permissions: HashMap<String, PeerPermissions>,
    expiries: HashMap<String, Option<u64>>,
    // Weak references do not prolong a tunnel's lifetime.
    tunnels: Vec<Weak<AetherConnection>>,
}

impl PeerAcl {
    pub fn from_entries(entries: &[PeerEntry]) -> Self {
        let mut acl = Self::default();
        acl.replace_entries(entries);
        acl
    }

    pub fn replace_entries(&mut self, entries: &[PeerEntry]) {
        self.permissions.clear();
        self.expiries.clear();
        for entry in entries {
            let key = entry.id.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            self.permissions.insert(key.clone(), entry.permissions);
            self.expiries.insert(key, entry.expires_at_unix);
        }
        self.close_revoked_tunnels(crate::app_config::now_unix_secs());
    }

    pub(crate) fn register_tunnel(
        &mut self,
        conn: &Arc<AetherConnection>,
    ) -> Result<(), &'static str> {
        self.resolve(
            &conn.remote_id().to_string(),
            crate::app_config::now_unix_secs(),
        )?;
        self.tunnels.retain(|t| t.strong_count() > 0);
        self.tunnels.push(Arc::downgrade(conn));
        Ok(())
    }

    pub fn close_revoked_tunnels(&mut self, now: u64) {
        let mut tunnels = std::mem::take(&mut self.tunnels);
        tunnels.retain(|t| {
            let Some(conn) = t.upgrade() else {
                return false;
            };
            if self.resolve(&conn.remote_id().to_string(), now).is_err() {
                conn.close(403, b"peer_access_revoked");
                return false;
            }
            true
        });
        self.tunnels = tunnels;
    }

    /// Insert or update an explicit peer grant.
    pub fn insert(
        &mut self,
        peer_id: &str,
        permissions: PeerPermissions,
        expires_at_unix: Option<u64>,
    ) {
        let key = peer_id.trim().to_ascii_lowercase();
        if key.is_empty() {
            return;
        }
        self.permissions.insert(key.clone(), permissions);
        self.expiries.insert(key, expires_at_unix);
    }

    /// Update permissions for an existing peer without touching its expiry.
    pub fn update_permissions(&mut self, peer_id: &str, permissions: PeerPermissions) -> bool {
        let key = peer_id.trim().to_ascii_lowercase();
        if let Some(entry) = self.permissions.get_mut(&key) {
            *entry = permissions;
            true
        } else {
            false
        }
    }

    /// Update the expiry for an existing peer without touching its permissions.
    pub fn update_expiry(&mut self, peer_id: &str, expires_at_unix: Option<u64>) -> bool {
        let key = peer_id.trim().to_ascii_lowercase();
        if self.permissions.contains_key(&key) {
            self.expiries.insert(key, expires_at_unix);
            true
        } else {
            false
        }
    }

    pub fn remove(&mut self, peer_id: &str) -> bool {
        let key = peer_id.trim().to_ascii_lowercase();
        let removed_perm = self.permissions.remove(&key).is_some();
        let removed_exp = self.expiries.remove(&key).is_some();
        self.close_revoked_tunnels(crate::app_config::now_unix_secs());
        removed_perm || removed_exp
    }

    pub fn get(&self, peer_id: &str) -> Option<(PeerPermissions, Option<u64>)> {
        let key = peer_id.trim().to_ascii_lowercase();
        let perms = self.permissions.get(&key).copied()?;
        let expires = self.expiries.get(&key).copied().flatten();
        Some((perms, expires))
    }

    pub fn contains(&self, peer_id: &str) -> bool {
        self.permissions
            .contains_key(&peer_id.trim().to_ascii_lowercase())
    }

    pub fn resolve(&self, peer_id: &str, now_unix: u64) -> Result<PeerPermissions, &'static str> {
        let key = peer_id.trim().to_ascii_lowercase();
        let perms = self
            .permissions
            .get(&key)
            .copied()
            .ok_or("peer is not in the authorized peer list")?;
        if self
            .expiries
            .get(&key)
            .copied()
            .flatten()
            .is_some_and(|exp| now_unix >= exp)
        {
            return Err("peer authorization has expired");
        }
        Ok(perms)
    }

    pub fn is_expired(&self, peer_id: &str, now_unix: u64) -> bool {
        let key = peer_id.trim().to_ascii_lowercase();
        self.expiries
            .get(&key)
            .copied()
            .flatten()
            .is_some_and(|exp| now_unix >= exp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(id: &str) -> PeerEntry {
        PeerEntry {
            id: id.to_string(),
            label: id.to_string(),
            permissions: PeerPermissions::default(),
            expires_at_unix: None,
            bound_nic_mac: None,
            granted_at_unix: None,
            extra_fields: Default::default(),
            permissions_extra_fields: Default::default(),
        }
    }

    #[test]
    fn unknown_peer_is_denied_and_expiry_boundary_is_inclusive() {
        let acl = PeerAcl::default();
        assert_eq!(
            acl.resolve("unknown", 1),
            Err("peer is not in the authorized peer list")
        );

        let mut acl = PeerAcl::default();
        acl.insert("peer-a", PeerPermissions::default(), Some(100));
        assert!(acl.resolve("peer-a", 99).is_ok());
        assert_eq!(
            acl.resolve("peer-a", 100),
            Err("peer authorization has expired")
        );
    }

    #[test]
    fn legacy_snapshot_stays_restricted_until_local_confirmation_then_revokes_by_id() {
        let mut cfg = crate::app_config::DeskAppConfig::default();
        let id = aether_transport::SecretKey::generate().public().to_string();
        let mut old = peer(&id);
        old.permissions = PeerPermissions::view_only();
        old.permissions.power_control = true;
        old.permissions.audit_read = true;
        old.expires_at_unix = Some(100);
        cfg.allowed_peers = vec![old.clone(), peer("other")];
        let mut acl = PeerAcl::from_entries(&cfg.allowed_peers);
        assert_eq!(acl.resolve(&id, 99), Ok(old.permissions));
        assert!(acl.resolve(&id, 100).is_err());
        assert!(!cfg.add_allowed_peer(&id, "auto"));
        acl.replace_entries(&cfg.allowed_peers);
        assert!(acl.is_expired(&id, 101));

        cfg.confirm_pairing(&id, "verified").unwrap();
        acl.replace_entries(&cfg.allowed_peers);
        let permissions = acl.resolve(&id, u64::MAX).unwrap();
        assert!(permissions.has_all_connections());
        assert!(!permissions.power_control);
        assert!(!permissions.audit_read);
        assert!(cfg.remove_allowed_peer(&id.to_uppercase()));
        acl.replace_entries(&cfg.allowed_peers);
        assert!(acl.resolve(&id, 102).is_err());
        assert_eq!(acl.resolve("other", 102), Ok(PeerPermissions::default()));
    }

    #[test]
    fn replace_entries_clears_removed_peers_and_their_expiries() {
        let mut acl = PeerAcl::from_entries(&[peer("peer-a")]);
        assert!(acl.contains("peer-a"));
        acl.replace_entries(&[peer("peer-b")]);
        assert!(!acl.contains("peer-a"));
        assert!(acl.contains("peer-b"));
    }
}
