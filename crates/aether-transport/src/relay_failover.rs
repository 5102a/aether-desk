//! Priority-ordered multi-relay failover and zero-drop automatic failback supervisor.
//!
//! When two or more private `iroh-relay` servers are configured in priority order (index `0` =
//! highest priority, e.g. GCP SG; index `1+` = backups, e.g. SG VPS):
//! - Startup probes all relays concurrently and binds to the highest-priority reachable server.
//! - If the active relay degrades or disconnects, the supervisor performs a Make-Before-Break
//!   switch to the highest-priority healthy backup relay.
//! - While running on a backup relay, the supervisor periodically probes higher-priority relays.
//!   Once a higher-priority relay passes consecutive health checks (with anti-flapping cooldown),
//!   it inserts the recovered primary relay, verifies authentication via `iroh::home_relay_status`,
//!   notifies live sessions (`RelaySwitchEvent`) while keeping BOTH relays open during a grace
//!   handover window, and finally removes the lower-priority relay.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use iroh::address_lookup::MemoryLookup;
use iroh::endpoint_info::EndpointInfo;
use iroh::{Endpoint, EndpointId, RelayConfig, RelayUrl, Watcher};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tracing::{debug, info, warn};
use url::Url;

use crate::iroh_backend::parse_embedded_ipv4_hostname;
use crate::session::{RelayFailoverPolicy, RelayServerConfig};
use crate::TransportError;

/// Why the endpoint selected or switched its active home relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaySwitchReason {
    InitialSelection,
    Failover,
    Failback,
}

/// Snapshot of the currently active home relay and failover state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRelayStatus {
    pub active_index: usize,
    pub total_relays: usize,
    pub active_url: String,
    pub is_primary: bool,
    pub switch_count: u64,
    pub last_switch_reason: RelaySwitchReason,
}

/// Broadcast notification emitted whenever the priority supervisor makes a new relay ready for
/// live Make-Before-Break handover (before the previous relay is removed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaySwitchEvent {
    pub from_url: String,
    pub to_url: String,
    pub to_index: usize,
    pub is_primary: bool,
    pub reason: RelaySwitchReason,
}

/// Build an `iroh` `(RelayUrl, Arc<RelayConfig>)` pair with optional per-relay auth token.
pub(crate) fn build_relay_config(
    server: &RelayServerConfig,
) -> Result<(RelayUrl, Arc<RelayConfig>), TransportError> {
    let url: RelayUrl = server.url.trim().parse().map_err(|e| {
        TransportError::InvalidConfig(format!("invalid relay URL '{}': {e}", server.url))
    })?;
    let mut cfg = RelayConfig::from(url.clone());
    if let Some(tok) = server
        .auth_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        cfg = cfg.with_auth_token(tok.to_string());
    }
    Ok((url, Arc::new(cfg)))
}

/// Resolve a relay URL into candidate socket addresses, respecting embedded `*.sslip.io` /
/// `*.nip.io` IPv4 hints so local proxy Fake-IP DNS cannot hijack relay probes.
async fn resolve_relay_addrs(raw_url: &str) -> Option<(String, u16, bool, Vec<SocketAddr>)> {
    let parsed = Url::parse(raw_url.trim()).ok()?;
    let is_https = parsed.scheme().eq_ignore_ascii_case("https");
    let host = parsed.host_str()?.trim_matches(['[', ']']).to_string();
    let port = parsed.port_or_known_default()?;

    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some((host, port, is_https, vec![SocketAddr::new(ip, port)]));
    }
    if let Some(v4) = parse_embedded_ipv4_hostname(&host) {
        return Some((
            host,
            port,
            is_https,
            vec![SocketAddr::new(IpAddr::V4(v4), port)],
        ));
    }

    let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .ok()?
        .collect();
    if resolved.is_empty() {
        return None;
    }
    Some((host, port, is_https, resolved))
}

/// Lightweight reachability probe for a relay URL.
///
/// - For `http://`: connects TCP and checks that an HTTP response returns status `< 500` (catches
///   crashed backends behind reverse proxies returning `502`/`503`/`504`).
/// - For `https://`: verifies TCP connectivity within `timeout`; full TLS + WebSocket + bearer
///   token verification is performed natively by `iroh` during Make-Before-Break before committing
///   any switch.
pub async fn probe_relay_reachable(raw_url: &str, timeout: Duration) -> bool {
    probe_relay_reachable_with_proxy(raw_url, timeout, None).await
}

/// Reachability probe that routes through `proxy_url` (HTTP CONNECT) when the endpoint uses a
/// relay proxy or scoped VPN interface bridge, falling back to direct TCP/HTTP otherwise.
pub(crate) async fn probe_relay_reachable_with_proxy(
    raw_url: &str,
    timeout: Duration,
    proxy_url: Option<&Url>,
) -> bool {
    if let Some(proxy) = proxy_url {
        let Ok(parsed) = Url::parse(raw_url.trim()) else {
            return false;
        };
        let Some(host) = parsed.host_str().map(|h| h.trim_matches(['[', ']'])) else {
            return false;
        };
        let Some(port) = parsed.port_or_known_default() else {
            return false;
        };
        return tokio::time::timeout(
            timeout,
            crate::relay_dialer::probe_http_connect_proxy(proxy, host, port),
        )
        .await
        .unwrap_or(false);
    }

    let Some((host, _port, is_https, addrs)) =
        tokio::time::timeout(timeout, resolve_relay_addrs(raw_url))
            .await
            .ok()
            .flatten()
    else {
        return false;
    };

    for addr in addrs {
        let Ok(Ok(mut stream)) = tokio::time::timeout(timeout, TcpStream::connect(addr)).await
        else {
            continue;
        };

        if is_https {
            return true;
        }

        // Plain HTTP (common in local/reverse-proxy tests): verify non-5xx HTTP status line.
        let req =
            format!("GET /generate_204 HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        let http_ok = tokio::time::timeout(timeout, async {
            stream.write_all(req.as_bytes()).await.ok()?;
            let mut buf = [0u8; 64];
            let n = stream.read(&mut buf).await.ok()?;
            if n == 0 {
                return Some(false);
            }
            let head = std::str::from_utf8(&buf[..n]).ok()?;
            let status_code = head
                .lines()
                .next()?
                .split_whitespace()
                .nth(1)?
                .parse::<u16>()
                .ok()?;
            Some(status_code < 500)
        })
        .await
        .ok()
        .flatten()
        .unwrap_or(false);

        if http_ok {
            return true;
        }
    }
    false
}

/// Concurrently probe all configured relays and pick the lowest-index (highest-priority) healthy
/// relay for initial binding. Falls back to index `0` if none respond within `timeout`.
pub async fn select_initial_relay_index(servers: &[RelayServerConfig], timeout: Duration) -> usize {
    if servers.len() <= 1 {
        return 0;
    }

    let mut handles = tokio::task::JoinSet::new();
    for (idx, server) in servers.iter().enumerate() {
        let url = server.url.clone();
        handles.spawn(async move { (idx, probe_relay_reachable(&url, timeout).await) });
    }

    let mut results = vec![false; servers.len()];
    while let Some(h) = handles.join_next().await {
        if let Ok((idx, ok)) = h {
            if idx < results.len() {
                results[idx] = ok;
            }
        }
    }

    results.iter().position(|&ok| ok).unwrap_or(0)
}

/// Decision emitted by the deterministic [`RelayPriorityTracker`] state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwitchDecision {
    Stay,
    Switch {
        target_index: usize,
        reason: RelaySwitchReason,
    },
}

/// Pure, deterministic state machine governing priority failover & failback with hysteresis and
/// anti-flapping cooldown.
#[derive(Debug, Clone)]
pub(crate) struct RelayPriorityTracker {
    relay_count: usize,
    active_index: usize,
    policy: RelayFailoverPolicy,
    active_failures: u8,
    recovery_hits: Vec<u8>,
    // A reachable TCP port can still reject authentication. Try other healthy candidates first.
    rejected: Vec<bool>,
    last_switch_at: Option<Instant>,
}

impl RelayPriorityTracker {
    pub(crate) fn new(
        relay_count: usize,
        initial_index: usize,
        policy: RelayFailoverPolicy,
    ) -> Self {
        let clamped = if relay_count == 0 {
            0
        } else {
            initial_index.min(relay_count - 1)
        };
        Self {
            relay_count,
            active_index: clamped,
            policy,
            active_failures: 0,
            recovery_hits: vec![0; relay_count],
            rejected: vec![false; relay_count],
            last_switch_at: None,
        }
    }

    pub(crate) fn active_index(&self) -> usize {
        self.active_index
    }

    fn pick_candidate(&mut self, candidates: impl Iterator<Item = usize> + Clone) -> Option<usize> {
        let mut available = candidates;
        let target = available.clone().find(|&i| !self.rejected[i]);
        if target.is_some() {
            return target;
        }
        let first = available.next()?;
        self.rejected.fill(false);
        Some(first)
    }

    /// Evaluate one health-check round.
    ///
    /// `probe_results[i]` is `Some(true)` if relay `i` passed health check, `Some(false)` if it
    /// failed, or `None` if relay `i` was not probed in this tick.
    /// `active_connected` reflects `iroh::home_relay_status()` for the active relay.
    pub(crate) fn evaluate(
        &mut self,
        now: Instant,
        active_connected: bool,
        probe_results: &[Option<bool>],
    ) -> SwitchDecision {
        if self.relay_count <= 1 {
            return SwitchDecision::Stay;
        }

        // 1. Track health of the currently active relay.
        let active_probe_ok = probe_results
            .get(self.active_index)
            .copied()
            .flatten()
            .unwrap_or(active_connected);
        if active_connected && active_probe_ok {
            self.active_failures = 0;
        } else {
            self.active_failures = self.active_failures.saturating_add(1);
        }

        // 2. Track recovery streaks for every higher-priority relay (`idx < active_index`).
        for idx in 0..self.active_index {
            match probe_results.get(idx).copied().flatten() {
                Some(true) => {
                    self.recovery_hits[idx] = self.recovery_hits[idx].saturating_add(1);
                }
                Some(false) => {
                    self.recovery_hits[idx] = 0;
                }
                None => {}
            }
        }

        // 3. Failover takes immediate priority when active relay crosses failure threshold
        //    (bypasses failback cooldown so dead relays recover immediately).
        let fail_thresh = self.policy.failover_threshold.max(1);
        if self.active_failures >= fail_thresh {
            // Pick highest-priority healthy alternative (prefer higher priority first, then backups).
            let active = self.active_index;
            let target =
                self.pick_candidate((0..self.relay_count).filter(|&i| {
                    i != active && probe_results.get(i).copied().flatten() == Some(true)
                }));
            if let Some(target_index) = target {
                let reason = if target_index < self.active_index {
                    RelaySwitchReason::Failback
                } else {
                    RelaySwitchReason::Failover
                };
                return SwitchDecision::Switch {
                    target_index,
                    reason,
                };
            }
        }

        // 4. Auto-failback to a recovered higher-priority relay once hysteresis & cooldown pass.
        if self.active_index > 0 {
            let cooldown = Duration::from_millis(self.policy.min_switch_cooldown_ms);
            let cooldown_ready = self
                .last_switch_at
                .is_none_or(|prev| now.saturating_duration_since(prev) >= cooldown);
            if cooldown_ready {
                let rec_thresh = self.policy.failback_threshold.max(1);
                let ready: Vec<_> = (0..self.active_index)
                    .filter(|&i| {
                        self.recovery_hits[i] >= rec_thresh
                            && probe_results.get(i) == Some(&Some(true))
                    })
                    .collect();
                if let Some(target_index) = self.pick_candidate(ready.into_iter()) {
                    return SwitchDecision::Switch {
                        target_index,
                        reason: RelaySwitchReason::Failback,
                    };
                }
            }
        }

        SwitchDecision::Stay
    }

    /// Record that a switch to `new_index` actually succeeded (after Make-Before-Break auth check).
    pub(crate) fn commit_switch(&mut self, new_index: usize, now: Instant) {
        if new_index < self.relay_count {
            self.active_index = new_index;
            self.active_failures = 0;
            self.recovery_hits.fill(0);
            self.rejected.fill(false);
            self.last_switch_at = Some(now);
        }
    }

    /// Record that an attempted switch to `target_index` failed (e.g., TLS/auth rejected by `iroh`),
    /// resetting its recovery streak and starting the cooldown window to prevent tight retry loops.
    pub(crate) fn abort_switch(&mut self, target_index: usize, now: Instant) {
        if target_index < self.recovery_hits.len() {
            self.recovery_hits[target_index] = 0;
            self.rejected[target_index] = true;
        }
        self.last_switch_at = Some(now);
    }
}

/// Wait up to `timeout` for `target_url` to become connected in `endpoint.home_relay_status()`,
/// aborting immediately if the relay denies authentication.
async fn wait_relay_authenticated(
    endpoint: &Endpoint,
    target_url: &RelayUrl,
    timeout: Duration,
) -> Result<(), String> {
    let mut watcher = endpoint.home_relay_status();
    let fut = async {
        loop {
            let statuses = watcher.get();
            if let Some(st) = statuses.iter().find(|s| s.url() == target_url) {
                if st.is_connected() {
                    return Ok(());
                }
                if let Some(reason) = st.auth_denied_reason() {
                    return Err(format!("relay auth denied: {reason}"));
                }
            }
            if watcher.updated().await.is_err() {
                return Err("endpoint closed while waiting for relay".to_string());
            }
        }
    };
    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| format!("timed out waiting for relay {target_url} to authenticate"))?
}

/// Refresh `MemoryLookup` for all active peers so `iroh` knows they can be reached over `relay_url`.
fn advertise_relay_to_memory_lookup(
    memory_lookup: &MemoryLookup,
    active_peers: &Arc<RwLock<HashMap<EndpointId, usize>>>,
    relay_url: &RelayUrl,
) {
    // Serialize with last-connection cleanup so a switch cannot recreate a stale entry.
    if let Ok(peers) = active_peers.read() {
        for &peer_id in peers.keys() {
            memory_lookup
                .add_endpoint_info(EndpointInfo::new(peer_id).with_relay_url(relay_url.clone()));
        }
    }
}

/// Shared only by application endpoint handles. The background task itself owns no guard.
pub(crate) struct RelaySupervisor(tokio::task::AbortHandle);

impl Drop for RelaySupervisor {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Spawn the background priority relay supervisor for an `AetherEndpoint`.
/// Exits automatically when `endpoint.closed()` completes.
// reason: internal supervisor wiring explicit endpoint state handles
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_relay_failover_supervisor(
    endpoint: Endpoint,
    servers: Vec<RelayServerConfig>,
    initial_index: usize,
    policy: RelayFailoverPolicy,
    active_status: Arc<RwLock<Option<ActiveRelayStatus>>>,
    switch_tx: broadcast::Sender<RelaySwitchEvent>,
    memory_lookup: MemoryLookup,
    active_peers: Arc<RwLock<HashMap<EndpointId, usize>>>,
    proxy_url: Option<Url>,
) -> Option<Arc<RelaySupervisor>> {
    if servers.len() <= 1 {
        return None;
    }

    let parsed_relays: Vec<(RelayUrl, Arc<RelayConfig>)> = servers
        .iter()
        .filter_map(|s| build_relay_config(s).ok())
        .collect();
    if parsed_relays.len() <= 1 {
        return None;
    }

    let supervisor = tokio::spawn(async move {
        let probe_interval = Duration::from_millis(policy.probe_interval_ms.max(1_000));
        let probe_timeout = Duration::from_millis(policy.probe_timeout_ms.max(500));
        let handover_grace = Duration::from_millis(policy.handover_grace_ms);
        let mut tracker = RelayPriorityTracker::new(
            parsed_relays.len(),
            initial_index.min(parsed_relays.len() - 1),
            policy,
        );
        let mut ticker = tokio::time::interval(probe_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Skip immediate first tick so initial handshake settles.
        ticker.tick().await;

        let mut status_watcher = endpoint.home_relay_status();
        let mut prev_active_connected = false;
        let mut last_eval_at = Instant::now() - probe_interval;

        loop {
            tokio::select! {
                _ = endpoint.closed() => {
                    debug!("priority relay supervisor stopped: endpoint closed");
                    break;
                }
                _ = ticker.tick() => {}
                res = status_watcher.updated() => {
                    if res.is_err() {
                        break;
                    }
                    // Only wake early on a falling edge (connected -> disconnected) with debounce,
                    // so transient startup/reconnect events cannot exhaust failover_threshold.
                    let active_url = &parsed_relays[tracker.active_index()].0;
                    let still_up = status_watcher
                        .get()
                        .iter()
                        .any(|s| s.url() == active_url && s.is_connected());
                    if still_up {
                        prev_active_connected = true;
                        continue;
                    }
                    if !prev_active_connected
                        || last_eval_at.elapsed() < Duration::from_millis(500)
                    {
                        continue;
                    }
                }
            }

            let active_idx = tracker.active_index();
            let active_url = &parsed_relays[active_idx].0;
            let active_connected = status_watcher
                .get()
                .iter()
                .any(|s| s.url() == active_url && s.is_connected());
            prev_active_connected = active_connected;
            last_eval_at = Instant::now();

            // Probe active relay + all higher-priority relays (plus backups when active is down).
            let mut probe_results: Vec<Option<bool>> = vec![None; parsed_relays.len()];
            let mut indices_to_probe: Vec<usize> = (0..=active_idx).collect();
            if !active_connected {
                indices_to_probe.extend((active_idx + 1)..parsed_relays.len());
            }

            let mut handles = tokio::task::JoinSet::new();
            for idx in indices_to_probe {
                let url_str = parsed_relays[idx].0.to_string();
                let proxy_c = proxy_url.clone();
                handles.spawn(async move {
                    (
                        idx,
                        probe_relay_reachable_with_proxy(&url_str, probe_timeout, proxy_c.as_ref())
                            .await,
                    )
                });
            }
            while let Some(h) = handles.join_next().await {
                if let Ok((idx, ok)) = h {
                    probe_results[idx] = Some(ok);
                }
            }

            // If active probe failed and backups weren't probed yet, probe backups now so failover
            // can choose a healthy backup in the same round.
            if probe_results[active_idx] == Some(false)
                && ((active_idx + 1)..parsed_relays.len()).any(|i| probe_results[i].is_none())
            {
                let mut backup_handles = tokio::task::JoinSet::new();
                for (idx, (relay_url, _)) in parsed_relays.iter().enumerate().skip(active_idx + 1) {
                    let url_str = relay_url.to_string();
                    let proxy_c = proxy_url.clone();
                    backup_handles.spawn(async move {
                        (
                            idx,
                            probe_relay_reachable_with_proxy(
                                &url_str,
                                probe_timeout,
                                proxy_c.as_ref(),
                            )
                            .await,
                        )
                    });
                }
                while let Some(h) = backup_handles.join_next().await {
                    if let Ok((idx, ok)) = h {
                        probe_results[idx] = Some(ok);
                    }
                }
            }

            let decision = tracker.evaluate(Instant::now(), active_connected, &probe_results);
            let SwitchDecision::Switch {
                target_index,
                reason,
            } = decision
            else {
                continue;
            };

            let (old_url, old_cfg) = parsed_relays[active_idx].clone();
            let (new_url, new_cfg) = parsed_relays[target_index].clone();
            info!(
                from = %old_url,
                to = %new_url,
                to_index = target_index,
                ?reason,
                "initiating Make-Before-Break priority relay switch"
            );

            // Step 1 (MAKE + PROMOTE): Insert target relay and remove old relay from RelayMap so
            // iroh immediately selects target_url as preferred home relay instead of staying stuck
            // on old_url due to net_report's 2/3 RTT hysteresis. Existing active relay traffic
            // stays alive during iroh's inactive cleanup window while we verify and hand over.
            endpoint.insert_relay(new_url.clone(), new_cfg).await;
            let removed_old = endpoint.remove_relay(&old_url).await;

            // Step 2 (VERIFY): Confirm target relay authenticates and comes online via iroh.
            let verify_timeout = Duration::from_secs(5).max(probe_timeout);
            if let Err(err) = wait_relay_authenticated(&endpoint, &new_url, verify_timeout).await {
                warn!(
                    target = %new_url,
                    error = %err,
                    "aborting relay switch; target relay did not authenticate, rolling back to previous relay"
                );
                endpoint
                    .insert_relay(old_url.clone(), removed_old.unwrap_or(old_cfg))
                    .await;
                endpoint.remove_relay(&new_url).await;
                tracker.abort_switch(target_index, Instant::now());
                continue;
            }

            // Step 3 (BRIDGE): Advertise target relay to MemoryLookup & notify live sessions.
            advertise_relay_to_memory_lookup(&memory_lookup, &active_peers, &new_url);
            tracker.commit_switch(target_index, Instant::now());
            prev_active_connected = true;

            if let Ok(mut guard) = active_status.write() {
                let prev_count = guard.as_ref().map(|s| s.switch_count).unwrap_or(0);
                *guard = Some(ActiveRelayStatus {
                    active_index: target_index,
                    total_relays: parsed_relays.len(),
                    active_url: new_url.to_string(),
                    is_primary: target_index == 0,
                    switch_count: prev_count.saturating_add(1),
                    last_switch_reason: reason,
                });
            }

            let _ = switch_tx.send(RelaySwitchEvent {
                from_url: old_url.to_string(),
                to_url: new_url.to_string(),
                to_index: target_index,
                is_primary: target_index == 0,
                reason,
            });

            // Step 4 (GRACE OVERLAP): Give Host & Viewer time to complete seamless handover before
            // the next supervisor evaluation cycle begins.
            if matches!(reason, RelaySwitchReason::Failback) && !handover_grace.is_zero() {
                tokio::select! {
                    _ = endpoint.closed() => break,
                    _ = tokio::time::sleep(handover_grace) => {}
                }
            }

            info!(
                active = %new_url,
                removed = %old_url,
                is_primary = (target_index == 0),
                ?reason,
                "completed priority relay switch"
            );
        }
    });
    Some(Arc::new(RelaySupervisor(supervisor.abort_handle())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn spawn_mock_http_relay(
        status_line: &'static str,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 256];
                    let _ = sock.read(&mut buf).await;
                    let resp =
                        format!("{status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    #[tokio::test]
    async fn last_owner_cancels_the_supervisor() {
        let task = tokio::spawn(std::future::pending::<()>());
        let owner = Arc::new(RelaySupervisor(task.abort_handle()));
        let other = owner.clone();
        drop(owner);
        assert!(!task.is_finished());
        drop(other);
        let result = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap();
        assert!(result.unwrap_err().is_cancelled());
    }

    #[test]
    fn tracker_fails_over_to_backup_then_auto_fails_back_with_hysteresis_and_cooldown() {
        let policy = RelayFailoverPolicy {
            failover_threshold: 2,
            failback_threshold: 2,
            min_switch_cooldown_ms: 10_000,
            ..Default::default()
        };
        let mut tracker = RelayPriorityTracker::new(2, 0, policy);
        let t0 = Instant::now();

        // Single failure does not prematurely flap.
        assert_eq!(
            tracker.evaluate(t0, false, &[Some(false), Some(true)]),
            SwitchDecision::Stay
        );
        // Second consecutive failure triggers immediate failover to backup #1.
        assert_eq!(
            tracker.evaluate(
                t0 + Duration::from_secs(1),
                false,
                &[Some(false), Some(true)]
            ),
            SwitchDecision::Switch {
                target_index: 1,
                reason: RelaySwitchReason::Failover,
            }
        );
        tracker.commit_switch(1, t0 + Duration::from_secs(1));
        assert_eq!(tracker.active_index(), 1);

        // Primary recovers once during cooldown: still Stay.
        assert_eq!(
            tracker.evaluate(t0 + Duration::from_secs(3), true, &[Some(true), Some(true)]),
            SwitchDecision::Stay
        );
        // Primary healthy twice, but cooldown (10s) has not elapsed yet: Stay.
        assert_eq!(
            tracker.evaluate(t0 + Duration::from_secs(5), true, &[Some(true), Some(true)]),
            SwitchDecision::Stay
        );
        // Primary blips down once: recovery streak resets!
        assert_eq!(
            tracker.evaluate(
                t0 + Duration::from_secs(12),
                true,
                &[Some(false), Some(true)]
            ),
            SwitchDecision::Stay
        );
        // After cooldown, needs 2 fresh consecutive healthy probes before failback.
        assert_eq!(
            tracker.evaluate(
                t0 + Duration::from_secs(15),
                true,
                &[Some(true), Some(true)]
            ),
            SwitchDecision::Stay
        );
        assert_eq!(
            tracker.evaluate(
                t0 + Duration::from_secs(20),
                true,
                &[Some(true), Some(true)]
            ),
            SwitchDecision::Switch {
                target_index: 0,
                reason: RelaySwitchReason::Failback,
            }
        );
        tracker.commit_switch(0, t0 + Duration::from_secs(20));
        assert_eq!(tracker.active_index(), 0);
    }

    #[test]
    fn failed_authentication_does_not_starve_the_next_backup() {
        let policy = RelayFailoverPolicy {
            failover_threshold: 1,
            ..Default::default()
        };
        let mut tracker = RelayPriorityTracker::new(3, 0, policy);
        let now = Instant::now();
        let probes = [Some(false), Some(true), Some(true)];
        for expected in [1, 2, 1] {
            assert_eq!(
                tracker.evaluate(now, false, &probes),
                SwitchDecision::Switch {
                    target_index: expected,
                    reason: RelaySwitchReason::Failover,
                }
            );
            tracker.abort_switch(expected, now);
        }
        tracker.commit_switch(2, now);
        assert_eq!(tracker.active_index(), 2);
    }

    #[test]
    fn failback_rotates_past_a_reachable_rejected_primary() {
        let policy = RelayFailoverPolicy {
            min_switch_cooldown_ms: 1000,
            failback_threshold: 2,
            ..Default::default()
        };
        let mut tracker = RelayPriorityTracker::new(3, 2, policy);
        let now = Instant::now();
        let probes = [Some(true); 3];
        assert_eq!(tracker.evaluate(now, true, &probes), SwitchDecision::Stay);
        assert_eq!(
            tracker.evaluate(now, true, &probes),
            SwitchDecision::Switch {
                target_index: 0,
                reason: RelaySwitchReason::Failback,
            }
        );
        tracker.abort_switch(0, now);
        assert_eq!(tracker.evaluate(now, true, &probes), SwitchDecision::Stay);
        let later = now + Duration::from_secs(2);
        assert_eq!(
            tracker.evaluate(later, true, &probes),
            SwitchDecision::Switch {
                target_index: 1,
                reason: RelaySwitchReason::Failback,
            }
        );
        tracker.commit_switch(1, later);
        assert_eq!(tracker.active_index(), 1);
    }

    #[test]
    fn abort_switch_enforces_cooldown_before_retrying_failback() {
        let policy = RelayFailoverPolicy {
            failover_threshold: 1,
            failback_threshold: 2,
            min_switch_cooldown_ms: 15_000,
            ..Default::default()
        };
        let mut tracker = RelayPriorityTracker::new(2, 1, policy);
        let t0 = Instant::now();

        assert_eq!(
            tracker.evaluate(t0, true, &[Some(true), Some(true)]),
            SwitchDecision::Stay
        );
        assert_eq!(
            tracker.evaluate(t0 + Duration::from_secs(2), true, &[Some(true), Some(true)]),
            SwitchDecision::Switch {
                target_index: 0,
                reason: RelaySwitchReason::Failback,
            }
        );

        // Simulated auth failure must reset recovery hits AND start cooldown.
        tracker.abort_switch(0, t0 + Duration::from_secs(2));
        assert_eq!(
            tracker.evaluate(t0 + Duration::from_secs(4), true, &[Some(true), Some(true)]),
            SwitchDecision::Stay
        );
        assert_eq!(
            tracker.evaluate(t0 + Duration::from_secs(6), true, &[Some(true), Some(true)]),
            SwitchDecision::Stay,
            "failback must remain suppressed inside cooldown after abort_switch"
        );
        assert_eq!(
            tracker.evaluate(
                t0 + Duration::from_secs(18),
                true,
                &[Some(true), Some(true)]
            ),
            SwitchDecision::Switch {
                target_index: 0,
                reason: RelaySwitchReason::Failback,
            }
        );
    }

    #[tokio::test]
    async fn initial_selection_prefers_highest_priority_healthy_relay_and_rejects_502() {
        let (bad_primary, h1) = spawn_mock_http_relay("HTTP/1.1 502 Bad Gateway").await;
        let (good_backup, h2) = spawn_mock_http_relay("HTTP/1.1 204 No Content").await;

        let servers = vec![
            RelayServerConfig::new(bad_primary, None),
            RelayServerConfig::new(good_backup.clone(), None),
        ];
        let picked = select_initial_relay_index(&servers, Duration::from_millis(800)).await;
        assert_eq!(picked, 1, "502 primary must fall back to healthy backup #1");

        // When primary is healthy, primary index 0 always wins even if backup is also healthy.
        let (good_primary, h3) = spawn_mock_http_relay("HTTP/1.1 200 OK").await;
        let servers2 = vec![
            RelayServerConfig::new(good_primary, None),
            RelayServerConfig::new(good_backup, None),
        ];
        let picked2 = select_initial_relay_index(&servers2, Duration::from_millis(800)).await;
        assert_eq!(picked2, 0, "healthy primary #0 must always be preferred");

        h1.abort();
        h2.abort();
        h3.abort();
    }
}
