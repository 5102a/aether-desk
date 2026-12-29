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

/// Explicit single-slot ownership token: the installed session id plus the registry slot
/// generation (`epoch`) that produced it. Cleanup and re-validation paths must present the exact
/// pair, so a task or timer left over from an older slot can never clear, revive or claim a newer
/// slot — including a same-peer reconnect that reuses the peer id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DesktopSessionToken {
    pub session_id: u64,
    pub epoch: u64,
}

/// Host hook invoked for a retiring session *after* its input is blocked and *before* its stop
/// signal and connection close, so keyboard/mouse state is released before control stops.
///
/// Returns whether a registered input handle for that token was actually released; only then does
/// the registry count the retirement.
pub type DesktopInputReleaseHook = Arc<dyn Fn(DesktopSessionToken) -> bool + Send + Sync>;

/// Slot identity counters. Generated under the slot lock so ids stay ordered with installation.
#[derive(Debug, Clone, Copy)]
struct SlotCounters {
    next_session_id: u64,
    epoch: u64,
}

impl Default for SlotCounters {
    fn default() -> Self {
        Self {
            next_session_id: 0,
            epoch: 1,
        }
    }
}

impl SlotCounters {
    /// Next ownership token. `epoch` advances **only** when `session_id` wraps from `u64::MAX`
    /// back to `1`, so the two ids never wrap in lockstep: two consecutive tokens — including the
    /// pair straddling the `u64::MAX` boundary — are always distinct, and a post-wrap token can
    /// never equal a pre-wrap token with the same session id.
    fn next_token(&mut self) -> DesktopSessionToken {
        if self.next_session_id == u64::MAX {
            self.next_session_id = 1;
            self.epoch = self.epoch.saturating_add(1);
        } else {
            self.next_session_id += 1;
        }
        DesktopSessionToken {
            session_id: self.next_session_id,
            epoch: self.epoch,
        }
    }
}

pub struct ActiveDesktopSession {
    pub session_id: u64,
    /// Registry slot generation that installed this session.
    pub epoch: u64,
    pub peer_id: String,
    pub conn: AetherConnection,
    pub stop_tx: watch::Sender<DesktopSessionState>,
    pub view_only_flag: Arc<AtomicBool>,
    pub live_permissions: Arc<RwLock<PeerPermissions>>,
    pub applied_permissions: PeerPermissions,
}

impl ActiveDesktopSession {
    /// Ownership token of this installed session.
    pub fn token(&self) -> DesktopSessionToken {
        DesktopSessionToken {
            session_id: self.session_id,
            epoch: self.epoch,
        }
    }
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
    /// Ownership token of the installed session (session id + slot generation).
    pub token: DesktopSessionToken,
    pub stop_rx: watch::Receiver<DesktopSessionState>,
    pub replaced_session_id: Option<u64>,
    pub permissions: PeerPermissions,
    pub view_only_flag: Arc<AtomicBool>,
    pub live_permissions: Arc<RwLock<PeerPermissions>>,
}

#[derive(Default)]
pub struct DesktopSessionRegistry {
    active: Mutex<Option<ActiveDesktopSession>>,
    counters: Mutex<SlotCounters>,
    release_hook: Mutex<Option<DesktopInputReleaseHook>>,
    release_count: AtomicU64,
}

impl DesktopSessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install the host hook that releases held keyboard/mouse state for a retiring session.
    /// The hook runs after the session's input is blocked and before its stop signal and
    /// connection close, and it receives the exact retiring ownership token so it can never
    /// release a newer session's input.
    pub fn set_input_release_hook(&self, hook: DesktopInputReleaseHook) {
        *self
            .release_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(hook);
    }

    /// Number of retirements that actually released a registered input handle.
    pub fn input_release_count(&self) -> u64 {
        self.release_count.load(Ordering::Relaxed)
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
        let (token, stop_rx, replaced) = self.install_slot(
            peer_id,
            conn,
            Arc::clone(&view_only_flag),
            Arc::clone(&live_permissions),
            permissions,
        );
        let replaced_session_id = replaced.as_ref().map(|old| old.session_id);
        // The external release hook (and connection close) must never run while this ACL read
        // lock is held: a concurrent ACL writer must not be blocked by a foreign callback.
        drop(acl_guard);
        if let Some(old) = replaced {
            self.retire_session(
                old,
                DesktopSessionState::Replaced,
                CLOSE_CODE_SESSION_CONFLICT,
                b"desktop_session_replaced",
            );
        }
        Ok(AuthorizedDesktopSession {
            session_id: token.session_id,
            token,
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
        let (token, stop_rx, replaced) = self.install_slot(
            peer_id,
            conn,
            view_only_flag,
            live_permissions,
            applied_permissions,
        );
        let replaced_id = replaced.as_ref().map(|old| old.session_id);
        if let Some(old) = replaced {
            self.retire_session(
                old,
                DesktopSessionState::Replaced,
                CLOSE_CODE_SESSION_CONFLICT,
                b"desktop_session_replaced",
            );
        }
        (token.session_id, stop_rx, replaced_id)
    }

    /// Swap a new session into the single slot under the slot lock and return the replaced session
    /// (if any) **unretired**: the caller retires it after dropping every other lock it holds, so
    /// an external release hook never runs under the ACL read lock.
    fn install_slot(
        &self,
        peer_id: &str,
        conn: AetherConnection,
        view_only_flag: Arc<AtomicBool>,
        live_permissions: Arc<RwLock<PeerPermissions>>,
        applied_permissions: PeerPermissions,
    ) -> (
        DesktopSessionToken,
        watch::Receiver<DesktopSessionState>,
        Option<ActiveDesktopSession>,
    ) {
        let (stop_tx, stop_rx) = watch::channel(DesktopSessionState::Running);
        let mut guard = self.lock_active();
        let token = {
            let mut counters = self
                .counters
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            counters.next_token()
        };
        // Explicit takeover: the outgoing Viewer loses input authority in the same critical
        // section that installs the new slot, before any release/stop/close work runs.
        if let Some(old) = guard.as_ref() {
            old.view_only_flag.store(true, Ordering::Release);
        }
        let new_session = ActiveDesktopSession {
            session_id: token.session_id,
            epoch: token.epoch,
            peer_id: peer_id.trim().to_ascii_lowercase(),
            conn,
            stop_tx,
            view_only_flag,
            live_permissions,
            applied_permissions,
        };
        let replaced = guard.replace(new_session);
        drop(guard);
        (token, stop_rx, replaced)
    }

    /// Retire one session in the only safe order: block input, release held keyboard/mouse state
    /// through the host hook, then signal stop and close the connection.
    fn retire_session(
        &self,
        session: ActiveDesktopSession,
        stop_state: DesktopSessionState,
        close_code: u32,
        reason: &[u8],
    ) {
        session.view_only_flag.store(true, Ordering::Release);
        self.release_input(session.token());
        if stop_state == DesktopSessionState::Replaced {
            let _ = session
                .stop_tx
                .send_if_modified(DesktopSessionState::replace_if_running);
        } else {
            let _ = session.stop_tx.send(stop_state);
        }
        session.conn.close(close_code, reason);
    }

    /// Release held input for `token` through the host hook. Returns whether a registered handle
    /// was actually released; `release_count` advances only on a real hit.
    fn release_input(&self, token: DesktopSessionToken) -> bool {
        let hook = self
            .release_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match hook {
            Some(hook) => {
                let released = hook(token);
                if released {
                    self.release_count.fetch_add(1, Ordering::Relaxed);
                }
                released
            }
            None => false,
        }
    }

    /// Clear the slot only if it still belongs to `session_id` (compare-and-clear). An old task
    /// finishing after a same-peer reconnect must not clear the new session.
    ///
    /// New call sites should use [`Self::finish_session_token`], which also pins the slot
    /// generation.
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

    /// Compare-and-clear on the full ownership token. An async cleanup task, reconnect timer or
    /// release hook left over from an older slot can never clear a newer slot.
    pub fn finish_session_token(&self, token: DesktopSessionToken) -> bool {
        let mut guard = self.lock_active();
        if guard
            .as_ref()
            .is_some_and(|session| session.token() == token)
        {
            *guard = None;
            true
        } else {
            false
        }
    }

    /// Ownership token of the currently installed slot, if any.
    pub fn active_token(&self) -> Option<DesktopSessionToken> {
        self.lock_active().as_ref().map(|session| session.token())
    }

    /// Whether `token` still owns the single slot.
    pub fn is_token_active(&self, token: DesktopSessionToken) -> bool {
        self.lock_active()
            .as_ref()
            .is_some_and(|session| session.token() == token)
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
            let retired = (session.session_id, session.peer_id.clone());
            self.retire_session(session, DesktopSessionState::Stopped, 0, reason.as_bytes());
            retired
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
            let retired = (session.session_id, session.peer_id.clone());
            self.retire_session(
                session,
                DesktopSessionState::Stopped,
                403,
                reason.as_bytes(),
            );
            retired
        })
    }

    /// Terminate exactly the slot owned by `token`. A stale token (older session id or older slot
    /// generation) can never terminate a newer session.
    pub fn terminate_session_token(
        &self,
        token: DesktopSessionToken,
        reason: &str,
    ) -> Option<(u64, String)> {
        let taken = {
            let mut guard = self.lock_active();
            if guard
                .as_ref()
                .is_some_and(|session| session.token() == token)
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
            let retired = (session.session_id, session.peer_id.clone());
            self.retire_session(
                session,
                DesktopSessionState::Stopped,
                403,
                reason.as_bytes(),
            );
            retired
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
                drop(guard);
                // Revocation/narrowing: input is already blocked, held keys are released by the
                // host hook, and only then does control stop.
                self.retire_session(active, DesktopSessionState::Stopped, 403, reason.as_bytes());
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

    /// Bookkeeping shared by the synthetic race replays below: which token was retired, and
    /// whether the retire hook observed the pre-stop invariants (input already blocked, stop not
    /// yet signalled, connection not yet closed).
    struct SessionProbe {
        token: DesktopSessionToken,
        stop_rx: watch::Receiver<DesktopSessionState>,
        view_only: Arc<AtomicBool>,
        conn: Option<AetherConnection>,
    }

    #[derive(Default)]
    struct RetireLog {
        released: Mutex<Vec<DesktopSessionToken>>,
        violations: AtomicU64,
        sessions: Mutex<Vec<SessionProbe>>,
    }

    impl RetireLog {
        fn hook(self: &Arc<Self>) -> DesktopInputReleaseHook {
            let log = Arc::clone(self);
            Arc::new(move |token: DesktopSessionToken| {
                let mut guard = log.sessions.lock().unwrap_or_else(|e| e.into_inner());
                let mut violations = 0u64;
                for probe in guard.iter().filter(|probe| probe.token == token) {
                    if *probe.stop_rx.borrow() != DesktopSessionState::Running {
                        violations += 1;
                    }
                    if !probe.view_only.load(Ordering::Acquire) {
                        violations += 1;
                    }
                    if probe.conn.as_ref().is_some_and(AetherConnection::is_closed) {
                        violations += 1;
                    }
                }
                guard.retain(|probe| probe.token != token);
                drop(guard);
                log.released
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(token);
                if violations > 0 {
                    log.violations.fetch_add(violations, Ordering::Relaxed);
                }
                true
            })
        }

        fn remember(
            &self,
            token: DesktopSessionToken,
            stop_rx: watch::Receiver<DesktopSessionState>,
            view_only: Arc<AtomicBool>,
        ) {
            self.remember_with_conn(token, stop_rx, view_only, None);
        }

        fn remember_with_conn(
            &self,
            token: DesktopSessionToken,
            stop_rx: watch::Receiver<DesktopSessionState>,
            view_only: Arc<AtomicBool>,
            conn: Option<AetherConnection>,
        ) {
            self.sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(SessionProbe {
                    token,
                    stop_rx,
                    view_only,
                    conn,
                });
        }

        fn released(&self) -> Vec<DesktopSessionToken> {
            self.released
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }

        fn count(&self, token: DesktopSessionToken) -> usize {
            self.released().iter().filter(|t| **t == token).count()
        }
    }

    /// ≥100-round synthetic takeover replay: after every explicit takeover, *all* stale cleanup
    /// tasks and stale terminations from older slots run against the registry. None of them may
    /// clear, terminate or release the newer slot.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stress_128_takeovers_never_clear_terminate_or_release_a_newer_slot() {
        const ROUNDS: usize = 128;
        let (host_ep, client_ep, host_conn, _client_conn, client_id) = loopback_pair().await;
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        acl.write()
            .unwrap()
            .insert(&client_id, PeerPermissions::default(), None);
        let registry = Arc::new(DesktopSessionRegistry::new());
        let log = Arc::new(RetireLog::default());
        registry.set_input_release_hook(log.hook());

        let mut retired: Vec<DesktopSessionToken> = Vec::new();
        let mut stale_clears = 0usize;
        let mut stale_terminations = 0usize;
        for round in 0..ROUNDS {
            let installed = registry
                .install_session_authorized(&acl, 0, &client_id, host_conn.clone())
                .expect("authorized peer installs a desktop session");
            log.remember(
                installed.token,
                installed.stop_rx.clone(),
                Arc::clone(&installed.view_only_flag),
            );
            assert!(
                installed.token.session_id > retired.last().map_or(0, |t| t.session_id),
                "session ids stay monotonic"
            );
            assert!(
                installed.token.epoch >= retired.last().map_or(1, |t| t.epoch),
                "slot generations never regress"
            );

            // Stale cleanup from every older slot races the takeover from another thread.
            let registry_c = Arc::clone(&registry);
            let stale = retired.clone();
            let (clears, terminations) = tokio::task::spawn_blocking(move || {
                let mut clears = 0usize;
                let mut terminations = 0usize;
                for token in stale {
                    if registry_c.finish_session_token(token) {
                        clears += 1;
                    }
                    if registry_c.terminate_session_token(token, "stale").is_some() {
                        terminations += 1;
                    }
                    assert!(!registry_c.is_token_active(token));
                }
                (clears, terminations)
            })
            .await
            .unwrap();
            stale_clears += clears;
            stale_terminations += terminations;

            assert_eq!(
                registry.active_token(),
                Some(installed.token),
                "round {round}: takeover must own the slot"
            );
            assert!(registry.is_token_active(installed.token));
            retired.push(installed.token);
        }

        assert_eq!(
            stale_clears, 0,
            "a stale task must never clear a newer slot"
        );
        assert_eq!(
            stale_terminations, 0,
            "a stale token must never terminate a newer slot"
        );
        let released = log.released();
        assert_eq!(released.len(), ROUNDS - 1, "one release per retired slot");
        for token in &retired[..ROUNDS - 1] {
            assert_eq!(
                log.count(*token),
                1,
                "each retired slot releases exactly once"
            );
        }
        assert_eq!(
            log.count(retired[ROUNDS - 1]),
            0,
            "the newest slot is never released by stale work"
        );
        assert_eq!(log.violations.load(Ordering::Relaxed), 0);
        assert_eq!(registry.input_release_count() as usize, ROUNDS - 1);

        registry.disconnect_active("done");
        host_ep.close().await;
        client_ep.close().await;
    }

    /// ≥100-round synthetic revocation/narrowing replay: capability narrowing and full revocation
    /// must stop control immediately, release input before the stop signal, never deliver a
    /// release to another slot, and never touch an unrelated authorized peer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stress_128_revocations_stop_control_before_release_and_never_misdeliver() {
        const ROUNDS: usize = 128;
        let (host_ep, client_ep, host_conn, _client_conn, client_id) = loopback_pair().await;
        let bystander = "bystander-peer";
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        {
            let mut guard = acl.write().unwrap();
            guard.insert(&client_id, PeerPermissions::default(), None);
            guard.insert(bystander, PeerPermissions::default(), None);
        }
        let registry = DesktopSessionRegistry::new();
        let log = Arc::new(RetireLog::default());
        registry.set_input_release_hook(log.hook());

        for round in 0..ROUNDS {
            let installed = registry
                .install_session_authorized(&acl, 0, &client_id, host_conn.clone())
                .expect("authorized peer installs a desktop session");
            log.remember(
                installed.token,
                installed.stop_rx.clone(),
                Arc::clone(&installed.view_only_flag),
            );
            let token = installed.token;
            let mut stop_rx = installed.stop_rx;

            let snapshot = {
                let mut guard = acl.write().unwrap();
                if round % 2 == 0 {
                    // Capability narrowing: desktop stays, input control is revoked.
                    let narrowed = PeerPermissions {
                        input_control: false,
                        ..Default::default()
                    };
                    assert!(guard.update_permissions(&client_id, narrowed));
                } else {
                    // Full revocation.
                    assert!(guard.remove(&client_id));
                }
                guard.clone()
            };

            let rev = registry
                .enforce_authorization(&snapshot, 0, None)
                .expect("narrowing/revocation must terminate the desktop session");
            assert_eq!(rev.session_id, token.session_id);
            assert_eq!(rev.peer_id, client_id.to_ascii_lowercase());
            assert!(registry.active_token().is_none());
            assert!(!registry.is_token_active(token));
            assert_eq!(log.count(token), 1, "round {round}: released exactly once");
            assert!(
                installed.view_only_flag.load(Ordering::Acquire),
                "input must be blocked before control stops"
            );
            stop_rx.changed().await.unwrap();
            assert_eq!(*stop_rx.borrow(), DesktopSessionState::Stopped);

            // An unrelated authorized peer is never harmed by another peer's revocation.
            assert!(snapshot.resolve(bystander, 0).is_ok());
            assert!(!registry.active_peer_id().is_some_and(|p| p == bystander));

            // Restore the grant for the next round.
            acl.write()
                .unwrap()
                .insert(&client_id, PeerPermissions::default(), None);
        }

        assert_eq!(log.violations.load(Ordering::Relaxed), 0);
        assert_eq!(registry.input_release_count() as usize, ROUNDS);
        let released = log.released();
        for pair in released.windows(2) {
            assert_ne!(pair[0], pair[1], "retired tokens stay distinct");
            assert!(
                pair[1].session_id > pair[0].session_id,
                "retired tokens stay ordered"
            );
        }
        host_ep.close().await;
        client_ep.close().await;
    }

    /// ≥100-round synthetic disconnect race replay: three threads race **on the currently active
    /// token** — plain cleanup, token-scoped termination and a host-side disconnect. Whichever
    /// wins, the slot ends empty, the token is released at most once, and the release hook runs
    /// before the stop signal and before the connection close.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stress_128_disconnect_races_leave_no_slot_and_release_at_most_once() {
        const ROUNDS: usize = 128;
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
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        acl.write()
            .unwrap()
            .insert(&client_id, PeerPermissions::default(), None);
        let registry = Arc::new(DesktopSessionRegistry::new());
        let log = Arc::new(RetireLog::default());
        registry.set_input_release_hook(log.hook());

        let mut double_release = 0usize;
        let mut retire_rounds = 0usize;
        for round in 0..ROUNDS {
            // A fresh connection per round: the retiring path closes it, and the release hook must
            // still observe it open.
            let (host_res, client_res) = tokio::join!(
                host_ep.accept_once(),
                client_ep.connect(host_ep.endpoint_addr())
            );
            let host_conn = host_res.unwrap();
            let _client_conn = client_res.unwrap();

            let installed = registry
                .install_session_authorized(&acl, 0, &client_id, host_conn.clone())
                .expect("authorized peer installs a desktop session");
            log.remember_with_conn(
                installed.token,
                installed.stop_rx.clone(),
                Arc::clone(&installed.view_only_flag),
                Some(host_conn.clone()),
            );
            let token = installed.token;

            let registry_a = Arc::clone(&registry);
            let cleanup =
                tokio::task::spawn_blocking(move || registry_a.finish_session_token(token));
            let registry_b = Arc::clone(&registry);
            let terminate = tokio::task::spawn_blocking(move || {
                registry_b.terminate_session_token(token, "race").is_some()
            });
            let registry_c = Arc::clone(&registry);
            let disconnect =
                tokio::task::spawn_blocking(move || registry_c.disconnect_active("race").is_some());
            let cleared = cleanup.await.unwrap();
            let terminated = terminate.await.unwrap();
            let disconnected = disconnect.await.unwrap();

            assert!(
                registry.active_token().is_none(),
                "round {round}: no slot may survive the race"
            );
            let count = log.count(token);
            if count > 1 {
                double_release += 1;
            }
            if terminated || disconnected {
                retire_rounds += 1;
                assert_eq!(
                    count, 1,
                    "round {round}: a retiring path releases exactly once"
                );
            } else {
                assert!(
                    cleared,
                    "round {round}: only plain cleanup may win silently"
                );
                assert_eq!(count, 0, "round {round}: plain cleanup does not retire");
            }
        }

        assert_eq!(double_release, 0, "no token is released twice");
        assert_eq!(
            log.violations.load(Ordering::Relaxed),
            0,
            "release must precede the stop signal and the connection close"
        );
        assert_eq!(registry.input_release_count() as usize, retire_rounds);
        host_ep.close().await;
        client_ep.close().await;
    }

    #[test]
    fn slot_tokens_stay_distinct_across_the_u64_max_boundary() {
        let mut counters = SlotCounters {
            next_session_id: u64::MAX - 2,
            epoch: 1,
        };
        let before = counters.next_token();
        let at_max = counters.next_token();
        let after = counters.next_token();
        assert_eq!(
            before,
            DesktopSessionToken {
                session_id: u64::MAX - 1,
                epoch: 1
            }
        );
        assert_eq!(
            at_max,
            DesktopSessionToken {
                session_id: u64::MAX,
                epoch: 1
            }
        );
        assert_eq!(
            after,
            DesktopSessionToken {
                session_id: 1,
                epoch: 2
            }
        );
        assert_ne!(at_max, after, "the wrapping pair must never collide");

        let mut fresh = SlotCounters::default();
        let first_ever = fresh.next_token();
        assert_eq!(
            first_ever,
            DesktopSessionToken {
                session_id: 1,
                epoch: 1
            }
        );
        assert_ne!(
            first_ever, after,
            "a post-wrap token must differ from a pre-wrap token with the same session id"
        );
    }

    #[tokio::test]
    async fn registry_tokens_never_collide_after_session_id_wraparound() {
        let (host_ep, client_ep, host_conn, _client_conn, client_id) = loopback_pair().await;
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        acl.write()
            .unwrap()
            .insert(&client_id, PeerPermissions::default(), None);
        let registry = DesktopSessionRegistry {
            active: Mutex::new(None),
            counters: Mutex::new(SlotCounters {
                next_session_id: u64::MAX - 1,
                epoch: 1,
            }),
            release_hook: Mutex::new(None),
            release_count: AtomicU64::new(0),
        };

        let first = registry
            .install_session_authorized(&acl, 0, &client_id, host_conn.clone())
            .unwrap();
        assert_eq!(
            first.token,
            DesktopSessionToken {
                session_id: u64::MAX,
                epoch: 1
            }
        );
        let second = registry
            .install_session_authorized(&acl, 0, &client_id, host_conn.clone())
            .unwrap();
        assert_eq!(
            second.token,
            DesktopSessionToken {
                session_id: 1,
                epoch: 2
            }
        );
        assert_ne!(first.token, second.token);
        assert!(
            !registry.finish_session_token(first.token),
            "a wrapped token must not clear the newer slot"
        );
        assert_eq!(registry.active_token(), Some(second.token));
        registry.disconnect_active("done");
        host_ep.close().await;
        client_ep.close().await;
    }
}
