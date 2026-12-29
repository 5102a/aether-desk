//! Atomic per-peer authorization snapshot shared by tunnel dispatch, accept loops, and desktop
//! session expiry ticks. Keeping permissions and legacy expiry timestamps in
//! one lock prevents torn reads (for example reading new permissions with stale expiries).

use aether_transport::iroh_backend::AetherConnection;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use aether_protocol::tunnel::PeerPermissions;

use crate::app_config::{
    deny_all_permissions, has_capability, narrow_with_viewer_override, PeerCapability, PeerEntry,
};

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
        let mut seen = std::collections::HashSet::new();
        for entry in entries {
            let key = entry.id.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            // Duplicate records are ambiguous; fail closed instead of letting a later
            // (possibly wider) duplicate shadow the earlier grant.
            if !seen.insert(key.clone()) {
                self.permissions.remove(&key);
                self.expiries.remove(&key);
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
        let perms = self.resolve(
            &conn.remote_id().to_string(),
            crate::app_config::now_unix_secs(),
        )?;
        if !PeerCapability::ALL
            .iter()
            .any(|cap| has_capability(&perms, *cap))
        {
            return Err("peer has no granted capabilities");
        }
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
            let still_granted =
                self.resolve(&conn.remote_id().to_string(), now)
                    .is_ok_and(|perms| {
                        PeerCapability::ALL
                            .iter()
                            .any(|cap| has_capability(&perms, *cap))
                    });
            if !still_granted {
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
        self.close_revoked_tunnels(crate::app_config::now_unix_secs());
    }

    /// Update permissions for an existing peer without touching its expiry.
    /// Revoking every capability closes live tunnels for that identity immediately.
    pub fn update_permissions(&mut self, peer_id: &str, permissions: PeerPermissions) -> bool {
        let key = peer_id.trim().to_ascii_lowercase();
        if let Some(entry) = self.permissions.get_mut(&key) {
            *entry = permissions;
            self.close_revoked_tunnels(crate::app_config::now_unix_secs());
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
            self.close_revoked_tunnels(crate::app_config::now_unix_secs());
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

    /// True when a live, unexpired grant exists for the identity at `now_unix`.
    pub fn has_any_grant(&self, peer_id: &str, now_unix: u64) -> bool {
        self.resolve(peer_id, now_unix).is_ok_and(|perms| {
            PeerCapability::ALL
                .iter()
                .any(|cap| has_capability(&perms, *cap))
        })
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

    /// Effective scope for a peer: unknown or expired peers deny all capabilities.
    pub fn effective_permissions(&self, peer_id: &str, now_unix: u64) -> PeerPermissions {
        self.resolve(peer_id, now_unix)
            .unwrap_or_else(|_| deny_all_permissions())
    }

    /// Single-capability authorization read for dispatch and runtime (`W1-03`).
    /// Unknown, expired and ungranted capabilities all return `false`.
    pub fn has_capability(&self, peer_id: &str, capability: PeerCapability, now_unix: u64) -> bool {
        has_capability(&self.effective_permissions(peer_id, now_unix), capability)
    }

    /// Resolve a peer only if it holds `capability`; otherwise fail closed with a
    /// stable reason suitable for permission denials and audit entries.
    pub fn resolve_capability(
        &self,
        peer_id: &str,
        capability: PeerCapability,
        now_unix: u64,
    ) -> Result<PeerPermissions, &'static str> {
        let perms = self.resolve(peer_id, now_unix)?;
        if !has_capability(&perms, capability) {
            return Err(match capability {
                PeerCapability::DesktopView => "peer lacks desktop_view permission",
                PeerCapability::InputControl => "peer lacks input_control permission",
                PeerCapability::Clipboard => "peer lacks clipboard permission",
                PeerCapability::Audio => "peer lacks audio permission",
                PeerCapability::FileTransfer => "peer lacks file_transfer permission",
                PeerCapability::PortForward => "peer lacks port_forward permission",
                PeerCapability::RemoteTerminal => "peer lacks remote_terminal permission",
                PeerCapability::PrivacyScreen => "peer lacks privacy_screen permission",
                PeerCapability::PowerControl => "peer lacks power_control permission",
                PeerCapability::AgentHub => "peer lacks agent_hub permission",
                PeerCapability::AuditRead => "peer lacks audit_read permission",
            });
        }
        Ok(perms)
    }

    /// Intersect the stored grant with a Viewer-side override scope. Only narrows;
    /// the stored permissions are never widened by this call. Narrowing to zero
    /// capabilities closes that identity's live tunnels immediately.
    pub fn narrow_with_viewer_override(
        &mut self,
        peer_id: &str,
        viewer_scope: PeerPermissions,
    ) -> bool {
        let key = peer_id.trim().to_ascii_lowercase();
        if let Some(entry) = self.permissions.get_mut(&key) {
            *entry = narrow_with_viewer_override(*entry, viewer_scope);
            self.close_revoked_tunnels(crate::app_config::now_unix_secs());
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_config::{
        deny_all_permissions, pairing_default_permissions, DeskAppConfig, PeerCapability,
        PerHostViewerOverrides,
    };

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

    fn set_capability(perms: &mut PeerPermissions, capability: PeerCapability, value: bool) {
        match capability {
            PeerCapability::DesktopView => perms.desktop_view = value,
            PeerCapability::InputControl => perms.input_control = value,
            PeerCapability::Clipboard => perms.clipboard = value,
            PeerCapability::Audio => perms.audio = value,
            PeerCapability::FileTransfer => perms.file_transfer = value,
            PeerCapability::PortForward => perms.port_forward = value,
            PeerCapability::RemoteTerminal => perms.remote_terminal = value,
            PeerCapability::PrivacyScreen => perms.privacy_screen = value,
            PeerCapability::PowerControl => perms.power_control = value,
            PeerCapability::AgentHub => perms.agent_hub = value,
            PeerCapability::AuditRead => perms.audit_read = value,
        }
    }

    #[test]
    fn unknown_peer_is_denied_and_expiry_boundary_is_inclusive() {
        let acl = PeerAcl::default();
        assert_eq!(
            acl.resolve("unknown", 1),
            Err("peer is not in the authorized peer list")
        );
        assert_eq!(
            acl.effective_permissions("unknown", 1),
            deny_all_permissions()
        );

        let mut acl = PeerAcl::default();
        acl.insert("peer-a", pairing_default_permissions(), Some(100));
        assert!(acl.resolve("peer-a", 99).is_ok());
        assert_eq!(
            acl.resolve("peer-a", 100),
            Err("peer authorization has expired")
        );
        // At the exact expiry boundary no capability remains granted.
        for capability in PeerCapability::ALL {
            assert!(!acl.has_capability("peer-a", capability, 100));
        }
        assert!(acl.has_capability("peer-a", PeerCapability::DesktopView, 99));
        assert!(!acl.has_capability("peer-a", PeerCapability::InputControl, 99));
    }

    #[test]
    fn each_capability_is_independent_across_all_eleven_fields() {
        // Single-on matrix: granting exactly one capability never leaks into others.
        for capability in PeerCapability::ALL {
            let mut scope = deny_all_permissions();
            set_capability(&mut scope, capability, true);
            let mut acl = PeerAcl::default();
            acl.insert("peer-a", scope, None);
            assert_eq!(acl.resolve("peer-a", 1), Ok(scope));
            for other in PeerCapability::ALL {
                assert_eq!(
                    acl.has_capability("peer-a", other, 1),
                    other == capability,
                    "single-on {} leaked into {}",
                    capability.field_name(),
                    other.field_name()
                );
            }
        }

        // Single-off matrix: revoking one capability never affects the remaining ten.
        let mut all_on = deny_all_permissions();
        for capability in PeerCapability::ALL {
            set_capability(&mut all_on, capability, true);
        }
        for capability in PeerCapability::ALL {
            let mut scope = all_on;
            set_capability(&mut scope, capability, false);
            let mut acl = PeerAcl::default();
            acl.insert("peer-a", scope, None);
            for other in PeerCapability::ALL {
                assert_eq!(
                    acl.has_capability("peer-a", other, 1),
                    other != capability,
                    "single-off {} affected {}",
                    capability.field_name(),
                    other.field_name()
                );
            }
        }

        // Default and deny-all matrices.
        assert_eq!(PeerCapability::ALL.len(), 11);
        for capability in PeerCapability::ALL {
            assert!(!has_capability(&deny_all_permissions(), capability));
            assert_eq!(
                has_capability(&pairing_default_permissions(), capability),
                capability == PeerCapability::DesktopView,
                "pairing default mismatch for {}",
                capability.field_name()
            );
        }
    }

    #[test]
    fn resolve_capability_reports_missing_capability_without_widening() {
        let mut acl = PeerAcl::default();
        acl.insert("peer-a", pairing_default_permissions(), None);
        assert!(acl
            .resolve_capability("peer-a", PeerCapability::DesktopView, 1)
            .is_ok());
        for capability in PeerCapability::ALL {
            if capability == PeerCapability::DesktopView {
                continue;
            }
            let err = acl.resolve_capability("peer-a", capability, 1).unwrap_err();
            assert!(err.contains(capability.field_name()), "unexpected: {err}");
        }
        assert_eq!(
            acl.resolve_capability("unknown", PeerCapability::DesktopView, 1),
            Err("peer is not in the authorized peer list")
        );
    }

    #[test]
    fn legacy_snapshot_stays_restricted_until_local_confirmation_then_revokes_by_id() {
        let mut cfg = DeskAppConfig::default();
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
        // Replaying AddPeer on an existing (expired) record must not renew or widen it.
        assert!(!cfg.add_allowed_peer(&id, "auto"));
        acl.replace_entries(&cfg.allowed_peers);
        assert!(acl.is_expired(&id, 101));

        // Fresh consent uses the minimal Host default (screen view only), never the full preset.
        cfg.confirm_pairing(&id, "verified").unwrap();
        acl.replace_entries(&cfg.allowed_peers);
        let permissions = acl.resolve(&id, u64::MAX).unwrap();
        assert_eq!(permissions, pairing_default_permissions());
        assert!(!permissions.has_all_connections());
        assert!(!permissions.input_control);
        assert!(!permissions.audio);
        assert!(!permissions.agent_hub);
        assert!(!permissions.remote_terminal);
        assert!(!permissions.file_transfer);
        assert!(!permissions.port_forward);
        assert!(!permissions.power_control);
        assert!(!permissions.audit_read);
        assert!(cfg.remove_allowed_peer(&id.to_uppercase()));
        acl.replace_entries(&cfg.allowed_peers);
        assert!(acl.resolve(&id, 102).is_err());
        // The unrelated peer record is unchanged.
        assert_eq!(acl.resolve("other", 102), Ok(PeerPermissions::default()));
    }

    #[test]
    fn viewer_override_only_narrows_and_never_widens_host_grant() {
        let mut acl = PeerAcl::default();
        acl.insert("peer-a", pairing_default_permissions(), None);
        // A Viewer scope requesting every capability cannot widen the Host grant.
        assert!(acl.narrow_with_viewer_override("peer-a", PeerPermissions::paired()));
        assert_eq!(
            acl.resolve("peer-a", 1).unwrap(),
            pairing_default_permissions()
        );
        // A false override narrows the single granted capability.
        let mut deny_view = PeerPermissions::paired();
        deny_view.desktop_view = false;
        assert!(acl.narrow_with_viewer_override("peer-a", deny_view));
        assert_eq!(acl.resolve("peer-a", 1).unwrap(), deny_all_permissions());
        assert!(!acl.narrow_with_viewer_override("unknown", PeerPermissions::paired()));

        // Per-host override records follow the same intersection rule.
        let mut host_scope = PeerPermissions::paired();
        host_scope.agent_hub = false;
        let overrides = PerHostViewerOverrides {
            view_only: Some(true),
            enable_audio: Some(false),
            enable_clipboard_sync: Some(false),
            privacy_screen: Some(false),
            ..Default::default()
        };
        let narrowed = overrides.narrow_permissions(host_scope);
        assert!(!narrowed.input_control);
        assert!(!narrowed.audio);
        assert!(!narrowed.clipboard);
        assert!(!narrowed.privacy_screen);
        assert!(!narrowed.agent_hub);
        assert!(narrowed.desktop_view);
        assert!(narrowed.remote_terminal);
        // Overrides set to `false` in host are never enabled by a Viewer `true`.
        let viewer_enable = PerHostViewerOverrides {
            enable_audio: Some(true),
            view_only: Some(false),
            ..Default::default()
        };
        let denied_host = deny_all_permissions();
        assert_eq!(viewer_enable.narrow_permissions(denied_host), denied_host);
    }

    #[test]
    fn stale_save_cannot_resurrect_or_widen_revoked_grant() {
        let dir = std::env::temp_dir().join(format!(
            "aether-peer-acl-stale-{}-{}",
            std::process::id(),
            crate::app_config::now_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app-config.json");
        let id = aether_transport::SecretKey::generate().public().to_string();

        let mut cfg = DeskAppConfig::default();
        assert!(cfg.add_allowed_peer(&id, "peer"));
        cfg.save_settings_only(&path).unwrap();
        let stale = cfg.clone();

        // Owner narrows and then revokes while an old editor still holds the wider snapshot.
        let mut narrowed = DeskAppConfig::load_or_default(&path);
        narrowed
            .confirm_pairing_with_permissions(&id, "", deny_all_permissions())
            .unwrap();
        narrowed.save_settings_only(&path).unwrap();
        let after_narrow = DeskAppConfig::load_or_default(&path);
        assert_eq!(
            after_narrow.permissions_for_peer(&id),
            deny_all_permissions()
        );
        assert!(after_narrow.active_allowed_peer_ids_at(1).is_empty());

        assert!(stale.save_without_pairing_changes(&path).is_err());
        let still_narrowed = DeskAppConfig::load_or_default(&path);
        assert_eq!(
            still_narrowed.permissions_for_peer(&id),
            deny_all_permissions()
        );

        let mut revoked = after_narrow.clone();
        assert!(revoked.remove_allowed_peer(&id));
        revoked.save_settings_only(&path).unwrap();
        assert!(stale.save_without_pairing_changes(&path).is_err());
        let acl = PeerAcl::from_entries(&DeskAppConfig::load_or_default(&path).allowed_peers);
        assert!(acl.resolve(&id, 1).is_err());
        assert_eq!(acl.effective_permissions(&id, 1), deny_all_permissions());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_entries_clears_removed_peers_and_their_expiries() {
        let mut acl = PeerAcl::from_entries(&[peer("peer-a")]);
        assert!(acl.contains("peer-a"));
        acl.replace_entries(&[peer("peer-b")]);
        assert!(!acl.contains("peer-a"));
        assert!(acl.contains("peer-b"));
    }

    #[tokio::test]
    async fn narrowing_to_zero_capability_closes_live_tunnel() {
        use aether_transport::iroh_backend::AetherEndpoint;
        use aether_transport::session::TransportConfig;

        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let client_id = client_ep.endpoint_id().to_string();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.clone());
        let host_ep = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let (host_res, client_res) = tokio::join!(
            host_ep.accept_once(),
            client_ep.connect_tunnel(host_ep.endpoint_addr())
        );
        let host_conn = Arc::new(host_res.unwrap());
        let client_conn = client_res.unwrap();

        let mut acl = PeerAcl::default();
        acl.insert(&client_id, PeerPermissions::paired(), None);
        acl.register_tunnel(&host_conn).unwrap();
        assert!(!client_conn.is_closed());

        // Narrowing to zero capabilities must immediately close the registered tunnel.
        let mut deny_view = PeerPermissions::paired();
        deny_view.desktop_view = false;
        deny_view.input_control = false;
        deny_view.clipboard = false;
        deny_view.audio = false;
        deny_view.file_transfer = false;
        deny_view.port_forward = false;
        deny_view.remote_terminal = false;
        deny_view.privacy_screen = false;
        deny_view.power_control = false;
        deny_view.agent_hub = false;
        deny_view.audit_read = false;
        assert!(acl.narrow_with_viewer_override(&client_id, deny_view));
        tokio::time::timeout(std::time::Duration::from_secs(5), client_conn.closed())
            .await
            .expect("narrowed tunnel must close");
        assert_eq!(
            client_conn.application_close_reason(),
            Some((403, "peer_access_revoked".into()))
        );
        assert_eq!(acl.resolve(&client_id, 1).unwrap(), deny_all_permissions());
        // Re-registering the zero-capability identity is refused.
        assert!(acl.register_tunnel(&host_conn).is_err());

        client_ep.close().await;
        host_ep.close().await;
    }

    #[tokio::test]
    async fn expiry_update_to_past_closes_live_tunnel() {
        use aether_transport::iroh_backend::AetherEndpoint;
        use aether_transport::session::TransportConfig;

        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let client_id = client_ep.endpoint_id().to_string();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.clone());
        let host_ep = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let (host_res, client_res) = tokio::join!(
            host_ep.accept_once(),
            client_ep.connect_tunnel(host_ep.endpoint_addr())
        );
        let host_conn = Arc::new(host_res.unwrap());
        let client_conn = client_res.unwrap();

        let mut acl = PeerAcl::default();
        acl.insert(&client_id, pairing_default_permissions(), None);
        acl.register_tunnel(&host_conn).unwrap();
        // A future expiry keeps the live tunnel open.
        assert!(acl.update_expiry(&client_id, Some(u64::MAX)));
        assert!(!client_conn.is_closed());
        // Moving the expiry into the past must close the registered tunnel immediately.
        assert!(acl.update_expiry(&client_id, Some(1)));
        tokio::time::timeout(std::time::Duration::from_secs(5), client_conn.closed())
            .await
            .expect("expired tunnel must close");
        assert_eq!(
            client_conn.application_close_reason(),
            Some((403, "peer_access_revoked".into()))
        );

        client_ep.close().await;
        host_ep.close().await;
    }

    #[test]
    fn replace_entries_fails_closed_on_duplicate_identity() {
        let mut wide = peer("dup");
        wide.permissions = PeerPermissions::paired();
        let mut narrow = peer("dup");
        narrow.permissions = pairing_default_permissions();
        let acl = PeerAcl::from_entries(&[narrow, wide]);
        assert!(acl.resolve("dup", 1).is_err());
        assert!(!acl.contains("dup"));
    }
}
