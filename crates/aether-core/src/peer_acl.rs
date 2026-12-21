//! Atomic per-peer authorization snapshot shared by tunnel dispatch, accept loops, and desktop
//! session expiry ticks. Keeping permissions, expiry timestamps, and assist-code grant markers in
//! one lock prevents torn reads (for example reading new permissions with stale expiries).

use std::collections::{HashMap, HashSet};

use aether_protocol::tunnel::PeerPermissions;

use crate::app_config::PeerEntry;
use crate::audit::AssistCodeManager;

#[derive(Debug, Clone, Default)]
pub struct PeerAcl {
    permissions: HashMap<String, PeerPermissions>,
    expiries: HashMap<String, Option<u64>>,
    assist_grants: HashSet<String>,
}

impl PeerAcl {
    pub fn from_entries(entries: &[PeerEntry]) -> Self {
        let mut acl = Self::default();
        acl.replace_entries(entries);
        acl
    }

    /// Replace the complete ACL from configuration entries. Assist-code grant markers are cleared
    /// because configuration entries are explicit grants.
    pub fn replace_entries(&mut self, entries: &[PeerEntry]) {
        self.permissions.clear();
        self.expiries.clear();
        self.assist_grants.clear();
        for entry in entries {
            let key = entry.id.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            self.permissions.insert(key.clone(), entry.permissions);
            self.expiries.insert(key, entry.expires_at_unix);
        }
    }

    /// Insert or update an explicit (non-assist) peer grant.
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
        self.assist_grants.remove(&key);
        self.permissions.insert(key.clone(), permissions);
        self.expiries.insert(key, expires_at_unix);
    }

    /// Insert a grant redeemed from a one-time assist code. The expiry is mandatory (TTL) and the
    /// grant remains tied to the assist-code manager's ephemeral authorization state so revoking
    /// the code revokes the grant.
    pub fn insert_assist_grant(
        &mut self,
        peer_id: &str,
        permissions: PeerPermissions,
        expires_at_unix: u64,
    ) {
        let key = peer_id.trim().to_ascii_lowercase();
        if key.is_empty() {
            return;
        }
        self.permissions.insert(key.clone(), permissions);
        self.expiries.insert(key.clone(), Some(expires_at_unix));
        self.assist_grants.insert(key);
    }

    /// Update permissions for an existing peer without touching its expiry or assist marker.
    pub fn update_permissions(&mut self, peer_id: &str, permissions: PeerPermissions) -> bool {
        let key = peer_id.trim().to_ascii_lowercase();
        if let Some(entry) = self.permissions.get_mut(&key) {
            *entry = permissions;
            true
        } else {
            false
        }
    }

    /// Update the expiry for an existing peer without touching its permissions or assist marker.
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
        self.assist_grants.remove(&key);
        let removed_perm = self.permissions.remove(&key).is_some();
        let removed_exp = self.expiries.remove(&key).is_some();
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

    pub fn resolve_at(
        &self,
        peer_id: &str,
        now_unix: u64,
        assist_codes: Option<&AssistCodeManager>,
    ) -> Result<PeerPermissions, &'static str> {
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
        if self.assist_grants.contains(&key)
            && assist_codes.is_some_and(|mgr| !mgr.is_ephemerally_authorized(&key))
        {
            return Err("assist authorization has been revoked");
        }
        Ok(perms)
    }

    pub fn resolve(&self, peer_id: &str, now_unix: u64) -> Result<PeerPermissions, &'static str> {
        self.resolve_at(peer_id, now_unix, None)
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
    fn assist_grant_writes_ttl_and_revocation_is_enforced() {
        let mgr = AssistCodeManager::default();
        let code = mgr.generate(600, true).code;
        let (view_only, expires_at) = mgr
            .redeem_at(&code, "peer-a", std::time::Duration::from_secs(3600), 1_000)
            .expect("redeem");
        assert!(view_only);
        assert_eq!(expires_at, 4_600);

        let mut acl = PeerAcl::default();
        acl.insert_assist_grant("peer-a", PeerPermissions::view_only(), expires_at);
        assert!(acl.resolve_at("peer-a", 1_000, Some(&mgr)).is_ok());
        assert!(acl.resolve_at("peer-a", 4_599, Some(&mgr)).is_ok());
        assert_eq!(
            acl.resolve_at("peer-a", 4_600, Some(&mgr)),
            Err("peer authorization has expired")
        );

        let mgr2 = AssistCodeManager::default();
        let code = mgr2.generate(600, false).code;
        let (_, expires_at) = mgr2
            .redeem_at(&code, "peer-b", std::time::Duration::from_secs(3600), 2_000)
            .expect("redeem");
        acl.insert_assist_grant("peer-b", PeerPermissions::default(), expires_at);
        assert!(acl.resolve_at("peer-b", 2_001, Some(&mgr2)).is_ok());
        mgr2.revoke();
        assert_eq!(
            acl.resolve_at("peer-b", 2_001, Some(&mgr2)),
            Err("assist authorization has been revoked")
        );
    }

    #[test]
    fn replace_entries_clears_removed_peers_and_assist_markers() {
        let mut acl = PeerAcl::from_entries(&[peer("peer-a")]);
        assert!(acl.contains("peer-a"));
        acl.replace_entries(&[peer("peer-b")]);
        assert!(!acl.contains("peer-a"));
        assert!(acl.contains("peer-b"));
    }
}
