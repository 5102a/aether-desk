//! NET-03 / NET-05 route recovery client: direct-first path selection, relay fallback, failback,
//! bounded/cancellable reconnect, and query-before-retry idempotent operation recovery.
//!
//! The state machine lives in [`aether_transport::route_failover`]. This module wires it to real
//! `aether-transport` connections (`AetherEndpoint` / `AetherConnection`) and `TunnelClient`,
//! preserving the client endpoint identity, target host identity, and operation journal across
//! path switches and reconnects.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use aether_protocol::tunnel::{
    is_valid_operation_id, OperationAction, OperationRecord, OperationResponse, OperationStatus,
    OperationSubmitRequest,
};
use aether_transport::iroh_backend::{AetherConnection, AetherEndpoint};
use aether_transport::route_failover::{
    ActivePath, RouteAction, RoutePhase, RoutePolicy, RouteStateMachine, RouteStatus,
};
use aether_transport::{EndpointAddr, EndpointId};
use tokio::sync::{watch, Notify};
use tracing::debug;

use crate::tunnel::TunnelClient;
use crate::CoreError;

const MAX_CACHED_OPERATIONS: usize = 256;

/// Bounded backoff for polling a Running operation's terminal state. Replaces a fixed 10 ms poll
/// loop; over a 60 s wait this cuts OperationQuery RPCs from roughly 6000 to about 240.
const OPERATION_POLL_BACKOFF_MS: [u64; 4] = [20, 50, 100, 250];

#[derive(Clone)]
struct CurrentSession {
    client: TunnelClient,
    conn: AetherConnection,
    generation: u64,
}

/// Background supervisor that periodically refreshes route health, promotes direct P2P when it
/// recovers, and re-establishes a lost connection with the state machine's bounded backoff.
pub struct RouteSupervisor {
    stop: Arc<Notify>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl RouteSupervisor {
    /// Request shutdown and wait briefly for the supervisor task to finish; aborts it if it does
    /// not stop within 2 seconds so no background task is leaked.
    pub async fn stop(mut self) {
        self.stop.notify_one();
        if let Some(mut handle) = self.handle.take() {
            if tokio::time::timeout(Duration::from_secs(2), &mut handle)
                .await
                .is_err()
            {
                handle.abort();
                let _ = handle.await;
            }
        }
    }
}

impl Drop for RouteSupervisor {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

pub struct RouteRecoveryClient {
    endpoint: RwLock<Option<AetherEndpoint>>,
    target: RwLock<EndpointAddr>,
    policy: RoutePolicy,
    state: Mutex<RouteStateMachine>,
    session: Mutex<Option<CurrentSession>>,
    generation: AtomicU64,
    allow_direct: AtomicBool,
    cancelled: AtomicBool,
    cancel_tx: watch::Sender<bool>,
    started_at: Instant,
    known_operations: Mutex<HashMap<String, OperationRecord>>,
}

enum OperationWaitOutcome {
    Done(OperationRecord),
    Retry(CoreError),
    Fatal(CoreError),
}

impl RouteRecoveryClient {
    /// Dial the target with bounded timeout, optionally promote direct P2P, and initialize the
    /// route state machine.
    pub async fn connect(
        endpoint: AetherEndpoint,
        target: EndpointAddr,
        policy: RoutePolicy,
    ) -> Result<Self, CoreError> {
        Self::connect_with_direct(endpoint, target, policy, true).await
    }

    /// Constructor variant that starts with direct P2P upgrades policy-enabled or policy-blocked
    /// (e.g. relay-only startup before direct recovery is allowed).
    pub async fn connect_with_direct(
        endpoint: AetherEndpoint,
        target: EndpointAddr,
        policy: RoutePolicy,
        allow_direct: bool,
    ) -> Result<Self, CoreError> {
        let policy = policy.sanitized();
        let (cancel_tx, _cancel_rx) = watch::channel(false);
        let client = Self {
            endpoint: RwLock::new(Some(endpoint)),
            target: RwLock::new(target),
            state: Mutex::new(RouteStateMachine::new(policy.clone())),
            policy,
            session: Mutex::new(None),
            generation: AtomicU64::new(0),
            allow_direct: AtomicBool::new(allow_direct),
            cancelled: AtomicBool::new(false),
            cancel_tx,
            started_at: Instant::now(),
            known_operations: Mutex::new(HashMap::new()),
        };
        if let Err(err) = client.dial_once_and_install().await {
            client.shutdown().await;
            return Err(err);
        }
        Ok(client)
    }

    pub fn route_status(&self) -> RouteStatus {
        self.with_state(|machine| machine.status())
    }

    pub fn active_path(&self) -> Option<ActivePath> {
        self.route_status().active_path
    }

    /// Stable target host identity (survives path switches and client endpoint rebinds).
    pub fn remote_id(&self) -> EndpointId {
        if let Some(session) = self.current_session() {
            session.conn.remote_id()
        } else {
            self.target.read().unwrap_or_else(|e| e.into_inner()).id
        }
    }

    /// Monotonic counter of installed tunnel sessions (unchanged across direct/relay switches on
    /// the same connection; incremented on every reconnect).
    pub fn session_generation(&self) -> u64 {
        self.current_session().map(|s| s.generation).unwrap_or(0)
    }

    pub fn client(&self) -> Option<TunnelClient> {
        self.current_session().map(|s| s.client)
    }

    pub fn has_direct_link(&self) -> bool {
        self.current_session()
            .map(|s| s.conn.has_direct_link())
            .unwrap_or(false)
    }

    pub fn allow_direct(&self) -> bool {
        self.allow_direct.load(Ordering::Acquire)
    }

    /// Enable or disable direct P2P upgrades (models a policy block / direct path unavailable).
    pub fn set_allow_direct(&self, allow: bool) {
        self.allow_direct.store(allow, Ordering::Release);
    }

    pub fn target_addr(&self) -> EndpointAddr {
        self.target
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Update the dial target (e.g. host endpoint restarted on a new loopback port).
    pub fn update_target_addr(&self, target: EndpointAddr) {
        *self.target.write().unwrap_or_else(|e| e.into_inner()) = target;
    }

    /// Swap the local network endpoint while keeping the same identity/journal (simulates a
    /// Wi-Fi <-> cellular interface change). Closes the old endpoint and current session.
    pub async fn replace_endpoint(&self, endpoint: AetherEndpoint) {
        self.disconnect();
        let old = self
            .endpoint
            .write()
            .ok()
            .and_then(|mut guard| guard.replace(endpoint));
        if let Some(old) = old {
            old.close().await;
        }
    }

    /// Close and detach the active direct link only, keeping the baseline (relay/fallback)
    /// connection alive to exercise failover.
    pub fn detach_direct_link(&self, reason: &[u8]) -> bool {
        match self.current_session() {
            Some(session) => session.conn.detach_direct_link(reason),
            None => false,
        }
    }

    /// Close the current connection and move the route machine into Reconnecting.
    pub fn disconnect(&self) {
        let session = self.take_session();
        if let Some(session) = session {
            session.conn.close(0, b"disconnected");
        }
        let now = self.now_ms();
        let _ = self.with_state(|machine| machine.connection_dropped(now));
    }

    /// Cancel any in-flight reconnect/operation recovery, close the session, and enter the
    /// explicit cancelled `Unavailable` state. Reversible with [`Self::resume`].
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.cancel_tx.send_replace(true);
        let _ = self.with_state(|machine| machine.cancel());
        let session = self.take_session();
        if let Some(session) = session {
            session.conn.close(0, b"route cancelled");
        }
    }

    /// Resume from a cancelled or reconnect-exhausted `Unavailable` state (back to Probing).
    pub fn resume(&self) -> Result<(), CoreError> {
        self.with_state(|machine| machine.resume())
            .map_err(|e| CoreError::Tunnel(format!("cannot resume route recovery: {e}")))?;
        self.cancelled.store(false, Ordering::Release);
        self.cancel_tx.send_replace(false);
        Ok(())
    }

    /// Close the active session and local endpoint; safe to call multiple times.
    pub async fn shutdown(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.cancel_tx.send_replace(true);
        let _ = self.with_state(|machine| machine.cancel());
        let session = self.take_session();
        if let Some(session) = session {
            session.conn.close(0, b"recovery client closed");
        }
        let endpoint = self
            .endpoint
            .write()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some(endpoint) = endpoint {
            endpoint.close().await;
        }
    }

    /// Probe the live session once and feed the result into the route state machine. Dead
    /// sessions are closed and moved into Reconnecting; direct loss with a live baseline falls
    /// back to Relay; consecutive healthy direct observations during Relay fail back to Direct.
    pub async fn refresh_route(&self) -> Result<RouteStatus, CoreError> {
        if self.cancelled.load(Ordering::Acquire) {
            return Ok(self.route_status());
        }
        let now = self.now_ms();
        let Some(session) = self.current_session() else {
            let _ = self.with_state(|machine| machine.connection_dropped(now));
            return Ok(self.route_status());
        };
        let probe_ok = {
            let ping = session.client.ping();
            tokio::pin!(ping);
            tokio::select! {
                _ = self.wait_cancelled() => false,
                res = tokio::time::timeout(self.policy.probe_timeout(), ping.as_mut()) => {
                    matches!(res, Ok(Ok(_)))
                }
            }
        };
        let relay_ok = probe_ok && !session.conn.is_closed();
        if !relay_ok {
            let dead = self.take_session();
            if let Some(dead) = dead {
                dead.conn.close(0, b"probe failed");
            }
            let _ = self.with_state(|machine| machine.connection_dropped(now));
            return Ok(self.route_status());
        }
        let direct_ok = session.conn.has_direct_link();
        self.with_state(|machine| machine.observe(now, direct_ok, true))
            .map_err(|e| CoreError::Tunnel(format!("route state rejected observation: {e}")))?;
        Ok(self.route_status())
    }

    /// Attempt (or reuse) a direct P2P link on the active session and feed the observation into
    /// the state machine. Never fakes success: a failed/timed-out upgrade leaves Relay active.
    pub async fn promote_direct(&self) -> Result<RouteStatus, CoreError> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(CoreError::Tunnel("route recovery is cancelled".into()));
        }
        let session = self
            .current_session()
            .ok_or_else(|| CoreError::Tunnel("not connected".into()))?;
        let allow = self.allow_direct.load(Ordering::Acquire);
        if allow && !session.conn.has_direct_link() {
            let upgrade = session.client.try_upgrade_direct();
            tokio::pin!(upgrade);
            tokio::select! {
                _ = self.wait_cancelled() => {
                    return Err(CoreError::Tunnel("route recovery is cancelled".into()));
                }
                res = tokio::time::timeout(self.policy.direct_timeout(), upgrade.as_mut()) => {
                    match res {
                        Ok(Ok(_addr)) => {}
                        Ok(Err(e)) => debug!(error = %e, "direct P2P promotion failed; staying on relay"),
                        Err(_) => debug!("direct P2P promotion timed out; staying on relay"),
                    }
                }
            }
        }
        let direct_ok = allow && session.conn.has_direct_link();
        let relay_ok = !session.conn.is_closed();
        let now = self.now_ms();
        self.with_state(|machine| machine.observe(now, direct_ok, relay_ok))
            .map_err(|e| CoreError::Tunnel(format!("route state rejected observation: {e}")))?;
        Ok(self.route_status())
    }

    /// Bounded, cancellable reconnect loop using the state machine's exponential backoff. Returns
    /// an error and leaves the route explicitly `Unavailable` once attempts are exhausted.
    pub async fn reconnect(&self) -> Result<RouteStatus, CoreError> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(CoreError::Tunnel("route recovery is cancelled".into()));
        }
        let stale = self.take_session();
        if let Some(stale) = stale {
            stale.conn.close(0, b"reconnecting");
        }
        let now = self.now_ms();
        let transition = self.with_state(|machine| match machine.status().phase {
            RoutePhase::Unavailable => {
                machine.resume()?;
                machine.connection_dropped(now)
            }
            RoutePhase::Probing | RoutePhase::DirectActive | RoutePhase::RelayActive => {
                machine.connection_dropped(now)
            }
            RoutePhase::Reconnecting => Ok(RouteAction::Keep),
        });
        if let Err(e) = transition {
            return Err(CoreError::Tunnel(format!(
                "route cannot start reconnect: {e}"
            )));
        }

        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return Err(CoreError::Tunnel("route recovery is cancelled".into()));
            }
            let delay_ms = self.route_status().next_retry_delay_ms;
            let sleep = tokio::time::sleep(Duration::from_millis(delay_ms.max(1)));
            tokio::pin!(sleep);
            tokio::select! {
                _ = self.wait_cancelled() => {
                    return Err(CoreError::Tunnel("route recovery is cancelled".into()));
                }
                _ = sleep.as_mut() => {}
            }
            if self.cancelled.load(Ordering::Acquire) {
                return Err(CoreError::Tunnel("route recovery is cancelled".into()));
            }

            let dial = self.dial_once_and_install();
            tokio::pin!(dial);
            let dial_result = tokio::select! {
                _ = self.wait_cancelled() => {
                    return Err(CoreError::Tunnel("route recovery is cancelled".into()));
                }
                res = dial.as_mut() => res,
            };
            match dial_result {
                Ok(status) => return Ok(status),
                Err(err) => {
                    debug!(error = %err, "route reconnect attempt failed");
                    let now = self.now_ms();
                    let action = self.with_state(|machine| machine.observe(now, false, false));
                    match action {
                        Ok(RouteAction::Reconnect { .. }) => continue,
                        Ok(RouteAction::Unavailable { reason }) => {
                            return Err(CoreError::Tunnel(format!(
                                "network unavailable ({reason:?}): {err}"
                            )));
                        }
                        Ok(_) => {
                            return Err(CoreError::Tunnel(format!(
                                "unexpected route action after failed dial: {err}"
                            )));
                        }
                        Err(e) => {
                            return Err(CoreError::Tunnel(format!("route state error: {e}")));
                        }
                    }
                }
            }
        }
    }

    /// Single recovery attempt for an `Unavailable`/`Probing` route (used by the background
    /// supervisor to notice that a path has returned without a tight retry loop).
    pub async fn recover_once(&self) -> Result<RouteStatus, CoreError> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(CoreError::Tunnel("route recovery is cancelled".into()));
        }
        if self.current_session().is_some() {
            return self.refresh_route().await;
        }
        let dial = self.dial_once_and_install();
        tokio::pin!(dial);
        let result = tokio::select! {
            _ = self.wait_cancelled() => {
                return Err(CoreError::Tunnel("route recovery is cancelled".into()));
            }
            res = dial.as_mut() => res,
        };
        match result {
            Ok(status) => Ok(status),
            Err(err) => {
                if self.route_status().phase != RoutePhase::Unavailable {
                    let now = self.now_ms();
                    let _ = self.with_state(|machine| machine.observe(now, false, false));
                }
                Err(err)
            }
        }
    }

    /// Start the background route supervisor. Stop it with [`RouteSupervisor::stop`]; dropping
    /// the handle aborts the task.
    pub fn spawn_supervisor(self: &Arc<Self>) -> RouteSupervisor {
        let client = Arc::clone(self);
        let policy = client.policy.clone();
        let stop = Arc::new(Notify::new());
        let stop_bg = Arc::clone(&stop);
        let handle = tokio::spawn(async move {
            let interval = policy.probe_interval();
            loop {
                tokio::select! {
                    _ = stop_bg.notified() => break,
                    _ = tokio::time::sleep(interval) => {}
                }
                if client.cancelled.load(Ordering::Acquire) {
                    continue;
                }
                let status = match client.refresh_route().await {
                    Ok(status) => status,
                    Err(_) => continue,
                };
                match status.phase {
                    RoutePhase::RelayActive => {
                        if client.allow_direct.load(Ordering::Acquire) {
                            let _ = client.promote_direct().await;
                        }
                    }
                    RoutePhase::Reconnecting | RoutePhase::Unavailable => {
                        if client.current_session().is_none() {
                            if status.phase == RoutePhase::Unavailable {
                                let _ = client.recover_once().await;
                            } else {
                                let reconnect = client.reconnect();
                                tokio::pin!(reconnect);
                                tokio::select! {
                                    _ = stop_bg.notified() => break,
                                    _ = reconnect.as_mut() => {}
                                }
                            }
                        }
                    }
                    RoutePhase::DirectActive | RoutePhase::Probing => {}
                }
            }
        });
        RouteSupervisor {
            stop,
            handle: Some(handle),
        }
    }

    /// Execute (or recover) an operation exactly once. Before any submission/retry the client
    /// always queries the Host ledger for `operation_id`; only a definitive `found = false`
    /// allows a first submission, and a lost receipt results in a query-driven recovery rather
    /// than a blind resend. Terminal records are cached locally as well.
    pub async fn run_operation(
        &self,
        operation_id: &str,
        action: OperationAction,
    ) -> Result<OperationRecord, CoreError> {
        if !is_valid_operation_id(operation_id) {
            return Err(CoreError::Tunnel("invalid operation_id".into()));
        }
        if let Some(record) = self.cached_operation(operation_id) {
            return Ok(record);
        }
        let rounds = self.policy.max_operation_recovery_rounds;
        let mut last_err: Option<CoreError> = None;
        for _ in 0..rounds {
            if self.cancelled.load(Ordering::Acquire) {
                return Err(CoreError::Tunnel("route recovery is cancelled".into()));
            }
            let client = match self.ensure_connected_client().await {
                Ok(client) => client,
                Err(err) => return Err(err),
            };

            match self
                .query_operation_bounded(&client, operation_id, self.policy.probe_timeout())
                .await
            {
                Ok(resp) if resp.ok => {
                    if let Some(record) = resp.record {
                        match self.wait_for_terminal(&client, operation_id, record).await {
                            OperationWaitOutcome::Done(done) => {
                                self.cache_operation(done.clone());
                                return Ok(done);
                            }
                            OperationWaitOutcome::Retry(err) => {
                                last_err = Some(err);
                                self.drop_session_for_retry();
                                continue;
                            }
                            OperationWaitOutcome::Fatal(err) => return Err(err),
                        }
                    }
                    // Host ledger definitively reports the operation does not exist: safe to
                    // submit it for the first time (or after a submit that never arrived).
                    match self
                        .submit_operation_bounded(
                            &client,
                            OperationSubmitRequest {
                                operation_id: operation_id.to_string(),
                                action: action.clone(),
                            },
                            self.policy.operation_timeout(),
                        )
                        .await
                    {
                        Ok(resp) if resp.ok => match resp.record {
                            Some(record) => {
                                match self.wait_for_terminal(&client, operation_id, record).await {
                                    OperationWaitOutcome::Done(done) => {
                                        self.cache_operation(done.clone());
                                        return Ok(done);
                                    }
                                    OperationWaitOutcome::Retry(err) => {
                                        last_err = Some(err);
                                        self.drop_session_for_retry();
                                        continue;
                                    }
                                    OperationWaitOutcome::Fatal(err) => return Err(err),
                                }
                            }
                            None => {
                                return Err(CoreError::Tunnel(
                                    "operation submit response missing record".into(),
                                ));
                            }
                        },
                        Ok(resp) => {
                            return Err(operation_error_to_core(
                                resp.error,
                                "operation rejected by host",
                            ));
                        }
                        Err(err) => {
                            if self.cancelled.load(Ordering::Acquire) {
                                return Err(CoreError::Tunnel(
                                    "route recovery is cancelled".into(),
                                ));
                            }
                            last_err = Some(err);
                            self.drop_session_for_retry();
                            continue;
                        }
                    }
                }
                Ok(resp) => {
                    return Err(operation_error_to_core(
                        resp.error,
                        "operation query rejected by host",
                    ));
                }
                Err(err) => {
                    if self.cancelled.load(Ordering::Acquire) {
                        return Err(CoreError::Tunnel("route recovery is cancelled".into()));
                    }
                    last_err = Some(err);
                    self.drop_session_for_retry();
                    continue;
                }
            }
        }
        Err(last_err
            .unwrap_or_else(|| CoreError::Tunnel("operation recovery rounds exhausted".into())))
    }

    async fn ensure_connected_client(&self) -> Result<TunnelClient, CoreError> {
        if let Some(session) = self.current_session() {
            if !session.conn.is_closed() {
                return Ok(session.client);
            }
            self.drop_session_for_retry();
        }
        self.reconnect().await?;
        self.current_session()
            .map(|session| session.client)
            .ok_or_else(|| CoreError::Tunnel("reconnect installed no session".into()))
    }

    fn drop_session_for_retry(&self) {
        let session = self.take_session();
        if let Some(session) = session {
            session.conn.close(0, b"operation retry");
        }
        let now = self.now_ms();
        let _ = self.with_state(|machine| machine.connection_dropped(now));
    }

    async fn query_operation_bounded(
        &self,
        client: &TunnelClient,
        operation_id: &str,
        timeout: Duration,
    ) -> Result<OperationResponse, CoreError> {
        tokio::select! {
            _ = self.wait_cancelled() => Err(CoreError::Tunnel(
                "route recovery is cancelled".into(),
            )),
            result = tokio::time::timeout(timeout, client.query_operation(operation_id)) => {
                match result {
                    Ok(result) => result,
                    Err(_) => Err(CoreError::Tunnel(format!(
                        "operation query timed out after {} ms",
                        timeout.as_millis()
                    ))),
                }
            }
        }
    }

    async fn submit_operation_bounded(
        &self,
        client: &TunnelClient,
        request: OperationSubmitRequest,
        timeout: Duration,
    ) -> Result<OperationResponse, CoreError> {
        tokio::select! {
            _ = self.wait_cancelled() => Err(CoreError::Tunnel(
                "route recovery is cancelled".into(),
            )),
            result = tokio::time::timeout(timeout, client.submit_operation(request)) => {
                match result {
                    Ok(result) => result,
                    Err(_) => Err(CoreError::Tunnel(format!(
                        "operation submit timed out after {} ms",
                        timeout.as_millis()
                    ))),
                }
            }
        }
    }

    async fn wait_for_terminal(
        &self,
        client: &TunnelClient,
        operation_id: &str,
        initial: OperationRecord,
    ) -> OperationWaitOutcome {
        if initial.status != OperationStatus::Running {
            return OperationWaitOutcome::Done(initial);
        }
        let deadline = tokio::time::Instant::now() + self.policy.operation_timeout();
        let mut poll_step = 0usize;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return OperationWaitOutcome::Fatal(CoreError::Tunnel(format!(
                    "operation {operation_id} still running after timeout"
                )));
            }
            let poll_delay_ms =
                OPERATION_POLL_BACKOFF_MS[poll_step.min(OPERATION_POLL_BACKOFF_MS.len() - 1)];
            poll_step = poll_step.saturating_add(1);
            let sleep = tokio::time::sleep(Duration::from_millis(poll_delay_ms).min(remaining));
            tokio::pin!(sleep);
            tokio::select! {
                _ = self.wait_cancelled() => {
                    return OperationWaitOutcome::Fatal(CoreError::Tunnel(
                        "route recovery is cancelled".into(),
                    ));
                }
                _ = sleep.as_mut() => {}
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return OperationWaitOutcome::Fatal(CoreError::Tunnel(format!(
                    "operation {operation_id} still running after timeout"
                )));
            }
            let rpc_timeout = remaining.min(self.policy.probe_timeout());
            match self
                .query_operation_bounded(client, operation_id, rpc_timeout)
                .await
            {
                Ok(resp) if resp.ok => match resp.record {
                    Some(record) if record.status != OperationStatus::Running => {
                        return OperationWaitOutcome::Done(record);
                    }
                    Some(_) => {}
                    None => {
                        return OperationWaitOutcome::Fatal(CoreError::Tunnel(format!(
                            "operation {operation_id} disappeared from host ledger"
                        )));
                    }
                },
                Ok(resp) => {
                    return OperationWaitOutcome::Fatal(operation_error_to_core(
                        resp.error,
                        "operation query rejected by host",
                    ));
                }
                Err(err) => {
                    if self.cancelled.load(Ordering::Acquire) {
                        return OperationWaitOutcome::Fatal(CoreError::Tunnel(
                            "route recovery is cancelled".into(),
                        ));
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return OperationWaitOutcome::Fatal(CoreError::Tunnel(format!(
                            "operation {operation_id} still running after timeout"
                        )));
                    }
                    return OperationWaitOutcome::Retry(err);
                }
            }
        }
    }

    fn cached_operation(&self, operation_id: &str) -> Option<OperationRecord> {
        self.known_operations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(operation_id)
            .cloned()
    }

    fn cache_operation(&self, record: OperationRecord) {
        let mut cache = self
            .known_operations
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_CACHED_OPERATIONS && !cache.contains_key(&record.operation_id) {
            if let Some(key) = cache.keys().next().cloned() {
                cache.remove(&key);
            }
        }
        cache.insert(record.operation_id.clone(), record);
    }

    async fn dial_once_and_install(&self) -> Result<RouteStatus, CoreError> {
        let endpoint = self
            .endpoint
            .read()
            .ok()
            .and_then(|guard| guard.clone())
            .ok_or_else(|| CoreError::Tunnel("client endpoint is closed".into()))?;
        let target = self
            .target
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let conn = match tokio::time::timeout(
            self.policy.connect_timeout(),
            endpoint.connect_tunnel(target),
        )
        .await
        {
            Ok(Ok(conn)) => conn,
            Ok(Err(e)) => return Err(CoreError::Transport(e)),
            Err(_) => return Err(CoreError::Tunnel("connect timed out".into())),
        };
        let client = TunnelClient::new(conn.clone());
        let mut direct_ok = false;
        if self.allow_direct.load(Ordering::Acquire) {
            match tokio::time::timeout(self.policy.direct_timeout(), client.try_upgrade_direct())
                .await
            {
                Ok(Ok(_addr)) => direct_ok = true,
                Ok(Err(e)) => {
                    debug!(error = %e, "direct P2P upgrade failed; staying on relay fallback");
                }
                Err(_) => {
                    debug!("direct P2P upgrade timed out; staying on relay fallback");
                }
            }
        }
        direct_ok = direct_ok && conn.has_direct_link();
        let relay_ok = !conn.is_closed();
        let generation = self
            .generation
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        {
            let previous = self
                .session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replace(CurrentSession {
                    client,
                    conn,
                    generation,
                });
            if let Some(previous) = previous {
                previous.conn.close(0, b"replaced session");
            }
        }
        let now = self.now_ms();
        self.with_state(|machine| machine.observe(now, direct_ok, relay_ok))
            .map_err(|e| CoreError::Tunnel(format!("route state rejected observation: {e}")))?;
        Ok(self.route_status())
    }

    async fn wait_cancelled(&self) {
        let mut rx = self.cancel_tx.subscribe();
        let _ = rx.wait_for(|value| *value).await;
    }

    fn with_state<T>(&self, f: impl FnOnce(&mut RouteStateMachine) -> T) -> T {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    fn current_session(&self) -> Option<CurrentSession> {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn take_session(&self) -> Option<CurrentSession> {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

fn operation_error_to_core(error: Option<String>, default: &str) -> CoreError {
    let message = error.unwrap_or_else(|| default.to_string());
    if message.contains("权限") {
        CoreError::PermissionDenied(message)
    } else {
        CoreError::Tunnel(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_poll_backoff_is_bounded() {
        let delays: Vec<u64> = (0..6)
            .map(|step| OPERATION_POLL_BACKOFF_MS[step.min(OPERATION_POLL_BACKOFF_MS.len() - 1)])
            .collect();
        assert_eq!(delays, vec![20, 50, 100, 250, 250, 250]);
    }
}
