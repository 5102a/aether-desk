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
use aether_transport::iroh_backend::{AetherConnection, DesktopSessionState};
use tokio::sync::watch;

use crate::audit::{AssistCodeManager, AuditLogger};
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
            guard.replace(new_session)
        };
        let replaced_id = replaced.as_ref().map(|old| old.session_id);
        if let Some(old) = replaced {
            let _ = old
                .stop_tx
                .send_if_modified(DesktopSessionState::replace_if_running);
            old.conn.close(409, b"desktop_session_replaced");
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
        let taken = self.lock_active().take();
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
        assist_codes: Option<&AssistCodeManager>,
        audit_logger: Option<&AuditLogger>,
    ) -> Option<DesktopRevocation> {
        let mut revocation: Option<DesktopRevocation> = None;
        {
            let mut guard = self.lock_active();
            let active = guard.as_ref()?;
            let resolved = acl.resolve_at(&active.peer_id, now_unix, assist_codes);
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
