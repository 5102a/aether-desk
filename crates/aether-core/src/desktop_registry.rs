//! Shared active desktop-session registry used by the GUI runtime host loop and the headless
//! standalone/daemon host accept loops.
//!
//! It provides:
//! - single-slot semantics with a monotonically increasing session id so an old session task can
//!   never clear a newer slot (including same-peer reconnects);
//! - explicit termination on replacement/revocation/expiry with connection close + stop signal;
//! - live authorization enforcement against the atomic [`PeerAcl`] snapshot.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use aether_protocol::tunnel::PeerPermissions;
use aether_transport::iroh_backend::{
    AetherConnection, DesktopSessionState, CLOSE_CODE_SESSION_CONFLICT,
};
use tokio::sync::watch;

use crate::audit::AuditLogger;
use crate::peer_acl::PeerAcl;

pub struct ActiveDesktopSession {
    pub session_id: u64,
    pub peer_id: String,
    pub conn: AetherConnection,
    pub stop_tx: watch::Sender<DesktopSessionState>,
    pub view_only_flag: Arc<AtomicBool>,
    pub live_permissions: Arc<RwLock<PeerPermissions>>,
    pub applied_permissions: PeerPermissions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopRevocation {
    pub session_id: u64,
    pub peer_id: String,
    pub action: &'static str,
    pub reason: String,
}

/// Result of atomically re-validating a peer against the live ACL and installing its desktop
/// session. The permission snapshot, view-only flag, and live policy handle all come from the same
/// ACL read lock, so an accept-time authorization cannot race an ACL update.
pub struct AuthorizedDesktopSession {
    pub session_id: u64,
    pub stop_rx: watch::Receiver<DesktopSessionState>,
    pub replaced_session_id: Option<u64>,
    pub permissions: PeerPermissions,
    pub view_only_flag: Arc<AtomicBool>,
    pub live_permissions: Arc<RwLock<PeerPermissions>>,
}

#[derive(Default)]
pub struct DesktopSessionRegistry {
    active: Mutex<Option<ActiveDesktopSession>>,
    next_id: AtomicU64,
}

impl DesktopSessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_active(&self) -> std::sync::MutexGuard<'_, Option<ActiveDesktopSession>> {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Resolve the peer against the live ACL while holding the ACL read lock, then install the
    /// desktop session before releasing that lock. A concurrent ACL writer either blocks until the
    /// session is installed (and then `enforce_authorization` sees and revokes it) or completes
    /// first (so this call resolves the updated/revoked ACL and refuses to install).
    pub fn install_session_authorized(
        &self,
        acl: &Arc<RwLock<PeerAcl>>,
        now_unix: u64,
        peer_id: &str,
        conn: AetherConnection,
    ) -> Result<AuthorizedDesktopSession, &'static str> {
        self.install_session_authorized_with_hook(acl, now_unix, peer_id, conn, || {})
    }

    fn install_session_authorized_with_hook<F: FnOnce()>(
        &self,
        acl: &Arc<RwLock<PeerAcl>>,
        now_unix: u64,
        peer_id: &str,
        conn: AetherConnection,
        after_resolve: F,
    ) -> Result<AuthorizedDesktopSession, &'static str> {
        let acl_guard = acl
            .read()
            .map_err(|_| "peer authorization state unavailable")?;
        let permissions = acl_guard.resolve(peer_id, now_unix)?;
        if !permissions.desktop_view {
            return Err("peer lacks desktop_view permission");
        }
        after_resolve();
        let view_only_flag = Arc::new(AtomicBool::new(!permissions.input_control));
        let live_permissions = Arc::new(RwLock::new(permissions));
        let (session_id, stop_rx, replaced_session_id) = self.install_session(
            peer_id,
            conn,
            Arc::clone(&view_only_flag),
            Arc::clone(&live_permissions),
            permissions,
        );
        drop(acl_guard);
        Ok(AuthorizedDesktopSession {
            session_id,
            stop_rx,
            replaced_session_id,
            permissions,
            view_only_flag,
            live_permissions,
        })
    }

    /// Install a new active desktop session, replacing and terminating any previous session.
    /// Returns `(session_id, stop_rx, replaced_session_id)`.
    pub fn install_session(
        &self,
        peer_id: &str,
        conn: AetherConnection,
        view_only_flag: Arc<AtomicBool>,
        live_permissions: Arc<RwLock<PeerPermissions>>,
        applied_permissions: PeerPermissions,
    ) -> (u64, watch::Receiver<DesktopSessionState>, Option<u64>) {
        let session_id = self
            .next_id
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let (stop_tx, stop_rx) = watch::channel(DesktopSessionState::Running);
        let new_session = ActiveDesktopSession {
            session_id,
            peer_id: peer_id.trim().to_ascii_lowercase(),
            conn,
            stop_tx,
            view_only_flag,
            live_permissions,
            applied_permissions,
        };
        let replaced = {
            let mut guard = self.lock_active();
            if let Some(old) = guard.as_ref() {
                old.view_only_flag.store(true, Ordering::Release);
            }
            guard.replace(new_session)
        };
        let replaced_id = replaced.as_ref().map(|old| old.session_id);
        if let Some(old) = replaced {
            let _ = old
                .stop_tx
                .send_if_modified(DesktopSessionState::replace_if_running);
            old.conn
                .close(CLOSE_CODE_SESSION_CONFLICT, b"desktop_session_replaced");
        }
        (session_id, stop_rx, replaced_id)
    }

    /// Clear the slot only if it still belongs to `session_id` (compare-and-clear). An old task
    /// finishing after a same-peer reconnect must not clear the new session.
    pub fn finish_session(&self, session_id: u64) -> bool {
        let mut guard = self.lock_active();
        if guard
            .as_ref()
            .is_some_and(|session| session.session_id == session_id)
        {
            *guard = None;
            true
        } else {
            false
        }
    }

    pub fn active_session_id(&self) -> Option<u64> {
        self.lock_active()
            .as_ref()
            .map(|session| session.session_id)
    }

    pub fn active_peer_id(&self) -> Option<String> {
        self.lock_active()
            .as_ref()
            .map(|session| session.peer_id.clone())
    }

    pub fn active_connection(&self) -> Option<(u64, String, AetherConnection)> {
        self.lock_active().as_ref().map(|session| {
            (
                session.session_id,
                session.peer_id.clone(),
                session.conn.clone(),
            )
        })
    }

    pub fn active_view_only_flag(&self) -> Option<Arc<AtomicBool>> {
        self.lock_active()
            .as_ref()
            .map(|session| Arc::clone(&session.view_only_flag))
    }

    pub fn set_active_input_allowed(&self, allowed: bool) -> bool {
        let guard = self.lock_active();
        if let Some(session) = guard.as_ref() {
            if allowed && !session.applied_permissions.input_control {
                return false;
            }
            session.view_only_flag.store(!allowed, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub fn is_active_input_allowed(&self) -> bool {
        self.lock_active()
            .as_ref()
            .map(|session| !session.view_only_flag.load(Ordering::Relaxed))
            .unwrap_or(true)
    }

    /// Terminate and clear the active session (local user disconnect / host stop).
    pub fn disconnect_active(&self, reason: &str) -> Option<(u64, String)> {
        let taken = {
            let mut guard = self.lock_active();
            guard
                .as_ref()?
                .view_only_flag
                .store(true, Ordering::Release);
            guard.take()
        };
        taken.map(|session| {
            let _ = session.stop_tx.send(DesktopSessionState::Stopped);
            session.conn.close(0, reason.as_bytes());
            (session.session_id, session.peer_id)
        })
    }

    /// Terminate a specific session id (compare-and-clear) with a 403-style close reason.
    pub fn terminate_session(&self, session_id: u64, reason: &str) -> Option<(u64, String)> {
        let taken = {
            let mut guard = self.lock_active();
            if guard
                .as_ref()
                .is_some_and(|session| session.session_id == session_id)
            {
                guard
                    .as_ref()?
                    .view_only_flag
                    .store(true, Ordering::Release);
                guard.take()
            } else {
                None
            }
        };
        taken.map(|session| {
            let _ = session.stop_tx.send(DesktopSessionState::Stopped);
            session.conn.close(403, reason.as_bytes());
            (session.session_id, session.peer_id)
        })
    }

    /// Enforce live ACL membership, expiry, `desktop_view`, and permission narrowing on the active
    /// session. Widening updates the live policy snapshot without interrupting the session.
    /// Returns the revocation details when the active session was closed.
    pub fn enforce_authorization(
        &self,
        acl: &PeerAcl,
        now_unix: u64,
        audit_logger: Option<&AuditLogger>,
    ) -> Option<DesktopRevocation> {
        let mut revocation: Option<DesktopRevocation> = None;
        {
            let mut guard = self.lock_active();
            let active = guard.as_ref()?;
            let resolved = acl.resolve(&active.peer_id, now_unix);
            let (effective, violation) = match resolved {
                Err(reason) => {
                    let action = if reason.contains("expired") {
                        "desktop_access_expired"
                    } else {
                        "desktop_access_revoked"
                    };
                    (None, Some((action, reason.to_string())))
                }
                Ok(perms) if !perms.desktop_view => (
                    Some(perms),
                    Some((
                        "desktop_access_revoked",
                        "peer lacks desktop_view permission".to_string(),
                    )),
                ),
                Ok(perms) => {
                    if let Some(permission) =
                        first_narrowed_permission(&active.applied_permissions, &perms)
                    {
                        (
                            Some(perms),
                            Some((
                                "desktop_access_revoked",
                                format!("permission revoked: {permission}"),
                            )),
                        )
                    } else {
                        (Some(perms), None)
                    }
                }
            };

            if let Some((action, reason)) = violation {
                active.view_only_flag.store(true, Ordering::Release);
                let active = guard.take().expect("active session present");
                let session_id = active.session_id;
                let peer_id = active.peer_id.clone();
                let _ = active.stop_tx.send(DesktopSessionState::Stopped);
                active.conn.close(403, reason.as_bytes());
                revocation = Some(DesktopRevocation {
                    session_id,
                    peer_id,
                    action,
                    reason,
                });
            } else if let Some(perms) = effective {
                if let Some(active) = guard.as_mut() {
                    if perms != active.applied_permissions {
                        // Widening input_control lifts the session-wide view-only flag once; an
                        // explicit local toggle made while permissions are unchanged is preserved
                        // on subsequent ticks.
                        if !active.applied_permissions.input_control && perms.input_control {
                            active.view_only_flag.store(false, Ordering::Relaxed);
                        }
                        if let Ok(mut live) = active.live_permissions.write() {
                            *live = perms;
                        }
                        active.applied_permissions = perms;
                    }
                }
            }
        }
        if let Some(rev) = &revocation {
            if let Some(logger) = audit_logger {
                logger.record(
                    &crate::tunnel::audit_peer_tag(&rev.peer_id),
                    rev.action,
                    &rev.reason,
                    false,
                );
            }
        }
        revocation
    }
}

/// Return the first permission bit that was revoked (`true -> false`) between two snapshots.
pub fn first_narrowed_permission(
    old: &PeerPermissions,
    new: &PeerPermissions,
) -> Option<&'static str> {
    macro_rules! check {
        ($($field:ident),* $(,)?) => {
            $(
                if old.$field && !new.$field {
                    return Some(stringify!($field));
                }
            )*
        };
    }
    check!(
        desktop_view,
        input_control,
        clipboard,
        audio,
        file_transfer,
        port_forward,
        remote_terminal,
        privacy_screen,
        power_control,
        agent_hub,
        audit_read,
    );
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::iroh_backend::AetherEndpoint;
    use crate::transport::session::TransportConfig;
    use crate::transport::SecretKey;
    use std::time::Duration;

    async fn loopback_pair() -> (
        AetherEndpoint,
        AetherEndpoint,
        AetherConnection,
        AetherConnection,
        String,
    ) {
        let host_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let client_id = client_key.public().to_string();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.clone());
        let host_ep = AetherEndpoint::bind(host_cfg, Some(host_key))
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();
        let (host_res, client_res) = tokio::join!(
            host_ep.accept_once(),
            client_ep.connect(host_ep.endpoint_addr())
        );
        (
            host_ep,
            client_ep,
            host_res.unwrap(),
            client_res.unwrap(),
            client_id,
        )
    }

    #[tokio::test]
    async fn a_local_session_toggle_cannot_elevate_a_view_only_grant() {
        let (host, viewer, connection, _client, id) = loopback_pair().await;
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        acl.write()
            .unwrap()
            .insert(&id, PeerPermissions::view_only(), None);
        let registry = DesktopSessionRegistry::new();
        registry
            .install_session_authorized(&acl, 0, &id, connection)
            .unwrap();
        assert!(!registry.set_active_input_allowed(true));
        assert!(!registry.is_active_input_allowed());
        registry.disconnect_active("done");
        host.close().await;
        viewer.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn install_session_authorized_rechecks_acl_and_never_installs_revoked_peer() {
        let (host_ep, client_ep, host_conn, _client_conn, client_id) = loopback_pair().await;
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        {
            let mut guard = acl.write().unwrap();
            guard.insert(&client_id, PeerPermissions::default(), Some(1_000));
        }
        let registry = DesktopSessionRegistry::new();

        // Expired at the exact boundary must be refused before any session is installed.
        let err = registry
            .install_session_authorized(&acl, 1_000, &client_id, host_conn.clone())
            .err()
            .expect("expired peer must not install");
        assert_eq!(err, "peer authorization has expired");
        assert!(registry.active_session_id().is_none());

        // Unknown peer is fail-closed.
        let err = registry
            .install_session_authorized(&acl, 999, "unknown-peer", host_conn.clone())
            .err()
            .expect("unknown peer must not install");
        assert_eq!(err, "peer is not in the authorized peer list");
        assert!(registry.active_session_id().is_none());

        // desktop_view=false is refused too.
        {
            let mut guard = acl.write().unwrap();
            guard.insert(
                &client_id,
                PeerPermissions {
                    desktop_view: false,
                    ..Default::default()
                },
                None,
            );
        }
        let err = registry
            .install_session_authorized(&acl, 999, &client_id, host_conn.clone())
            .err()
            .expect("desktop_view=false must not install");
        assert_eq!(err, "peer lacks desktop_view permission");
        assert!(registry.active_session_id().is_none());

        // A writer that acquires the ACL write lock first wins; the installer blocks on the read
        // lock and then resolves the revoked ACL (never the stale pre-revocation snapshot).
        {
            let mut guard = acl.write().unwrap();
            guard.insert(&client_id, PeerPermissions::default(), None);
        }
        let (locked_tx, locked_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let acl_w = Arc::clone(&acl);
        let client_w = client_id.clone();
        let writer = std::thread::spawn(move || {
            let mut guard = acl_w.write().unwrap();
            guard.remove(&client_w);
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        locked_rx.recv().unwrap();
        let acl_c = Arc::clone(&acl);
        let registry_c = Arc::new(DesktopSessionRegistry::new());
        let registry_ref = Arc::clone(&registry_c);
        let client_c = client_id.clone();
        let conn_c = host_conn.clone();
        let installer = tokio::spawn(async move {
            registry_ref.install_session_authorized(&acl_c, 999, &client_c, conn_c)
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!installer.is_finished());
        release_tx.send(()).unwrap();
        writer.join().unwrap();
        let result = installer.await.unwrap();
        assert_eq!(
            result.err(),
            Some("peer is not in the authorized peer list")
        );
        assert!(registry_c.active_session_id().is_none());
        client_ep.close().await;
        host_ep.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn install_session_authorized_holds_acl_read_lock_until_installed_and_writer_revokes() {
        let (host_ep, client_ep, host_conn, _client_conn, client_id) = loopback_pair().await;
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        {
            let mut guard = acl.write().unwrap();
            guard.insert(&client_id, PeerPermissions::default(), None);
        }
        let registry = Arc::new(DesktopSessionRegistry::new());
        let writer_done = Arc::new(AtomicBool::new(false));
        let (hook_tx, hook_rx) = std::sync::mpsc::channel::<()>();

        let acl_w = Arc::clone(&acl);
        let registry_w = Arc::clone(&registry);
        let writer_done_w = Arc::clone(&writer_done);
        let client_w = client_id.clone();
        let writer = std::thread::spawn(move || {
            hook_rx.recv().unwrap();
            {
                let mut guard = acl_w.write().unwrap();
                guard.remove(&client_w);
            }
            let snapshot = acl_w.read().unwrap().clone();
            registry_w.enforce_authorization(&snapshot, 1_000, None);
            writer_done_w.store(true, Ordering::SeqCst);
        });

        let acl_i = Arc::clone(&acl);
        let registry_i = Arc::clone(&registry);
        let client_i = client_id.clone();
        let conn_i = host_conn.clone();
        let hook_done = Arc::clone(&writer_done);
        let installer = tokio::spawn(async move {
            registry_i.install_session_authorized_with_hook(
                &acl_i,
                999,
                &client_i,
                conn_i,
                move || {
                    hook_tx.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(80));
                    // The writer must still be blocked on our held ACL read lock.
                    assert!(!hook_done.load(Ordering::SeqCst));
                },
            )
        });
        let installed = installer
            .await
            .unwrap()
            .expect("authorized install succeeds");
        assert_eq!(installed.session_id, 1);
        writer.join().unwrap();
        assert!(writer_done.load(Ordering::SeqCst));
        // The writer's post-update enforce_authorization saw the newly installed session and closed it.
        assert!(registry.active_session_id().is_none());
        client_ep.close().await;
        host_ep.close().await;
    }

    #[test]
    fn narrowing_detection_reports_each_sensitive_permission() {
        let full = PeerPermissions::default();
        for (name, mutate) in [
            (
                "input_control",
                (|p: &mut PeerPermissions| p.input_control = false) as fn(&mut PeerPermissions),
            ),
            ("clipboard", |p| p.clipboard = false),
            ("audio", |p| p.audio = false),
            ("desktop_view", |p| p.desktop_view = false),
        ] {
            let mut next = full;
            mutate(&mut next);
            assert_eq!(first_narrowed_permission(&full, &next), Some(name));
        }
        assert_eq!(first_narrowed_permission(&full, &full), None);
    }
}
