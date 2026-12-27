//! Separate, opt-in QUIC protocol. The applicant sends no payload. Its only
//! identity is the authenticated remote ID. No desktop or tunnel is returned.
use super::{AetherEndpoint, Connection, EndpointAddr, EndpointId, TransportError};
use aether_protocol::{ALPN_AETHER_TUNNEL_V1, ALPN_AETHER_V1, ALPN_AETHER_V2};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Notify, Semaphore};
use tokio::time::timeout;

pub(super) const ALPN: &[u8] = b"aether-pair/1";
const TTL: Duration = Duration::from_secs(600);
const MAX_PENDING: usize = 16;
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    Accepted,
    Declined,
    Busy,
    Expired,
}

#[derive(Clone, serde::Serialize)]
pub struct Request {
    pub ticket: u64,
    pub peer: String,
}

struct Pending {
    request: Request,
    since: Instant,
    reply: oneshot::Sender<Verdict>,
}

impl Pending {
    fn live(&self) -> bool {
        !self.reply.is_closed() && self.since.elapsed() < TTL
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Interactive,
    AllowlistOnly,
}

pub struct Inbox {
    mode: Mode,
    already_paired: Box<dyn Fn(&str) -> bool + Send + Sync>,
    pending: Mutex<Vec<Pending>>,
    slots: Arc<Semaphore>,
    changed: Arc<Notify>,
}

impl Inbox {
    fn new(mode: Mode) -> Self {
        Self {
            mode,
            already_paired: Box::new(|_| true),
            pending: Mutex::default(),
            slots: Arc::new(Semaphore::new(MAX_PENDING + 4)),
            changed: Arc::new(Notify::new()),
        }
    }

    /// Single host event loop. Multiple changes can be coalesced, so consumers
    /// always re-read the live requests, never authorize from an event payload.
    pub async fn changed(&self) {
        self.changed.notified().await;
    }

    pub fn requests(&self) -> Vec<Request> {
        let Ok(mut items) = self.pending.lock() else {
            return vec![];
        };
        items.retain(Pending::live);
        items.iter().map(|p| p.request.clone()).collect()
    }

    // Only the local operator may call this. Remove before persistence, report
    // acceptance only after the caller has saved and installed the scoped ACL.
    pub fn decide(
        &self,
        ticket: u64,
        allow: bool,
        grant: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        let item = {
            let mut items = self.pending.lock().map_err(|_| "配对暂不可用")?;
            items.retain(Pending::live);
            let i = items
                .iter()
                .position(|p| p.request.ticket == ticket)
                .ok_or("申请已失效")?;
            items.remove(i)
        };
        self.changed.notify_one();
        if allow {
            grant(&item.request.peer)?;
        }
        let _ = item.reply.send(if allow {
            Verdict::Accepted
        } else {
            Verdict::Declined
        });
        Ok(())
    }

    fn enqueue(&self, peer: EndpointId) -> Option<oneshot::Receiver<Verdict>> {
        let mut items = self.pending.lock().ok()?;
        items.retain(Pending::live);
        let peer = peer.to_string();
        if items.len() >= MAX_PENDING || items.iter().any(|p| p.request.peer == peer) {
            return None;
        }
        let (reply, rx) = oneshot::channel();
        let request = Request {
            ticket: NEXT.fetch_add(1, Ordering::Relaxed),
            peer,
        };
        items.push(Pending {
            request,
            since: Instant::now(),
            reply,
        });
        self.changed.notify_one();
        Some(rx)
    }

    pub(super) fn receive(&self, conn: Connection, known: bool) {
        let Ok(slot) = self.slots.clone().try_acquire_owned() else {
            conn.close(0u32.into(), b"busy");
            return;
        };
        let known = known && (self.already_paired)(&conn.remote_id().to_string());
        let allowlist_only = self.mode == Mode::AllowlistOnly;
        let response = if known || allowlist_only {
            None
        } else {
            self.enqueue(conn.remote_id())
        };
        let changed = response.is_some().then(|| self.changed.clone());
        let respond = async move {
            let _slot = slot;
            let Ok(Ok(mut stream)) = timeout(Duration::from_secs(4), conn.open_uni()).await else {
                return;
            };
            let verdict = if known {
                Verdict::Accepted
            } else if allowlist_only {
                Verdict::Declined
            } else if let Some(wait) = response {
                if stream.write_all(b"P").await.is_err() {
                    return;
                }
                tokio::select! {
                    _ = conn.closed() => return,
                    v = timeout(TTL, wait) => match v {
                        Ok(Ok(answer)) => answer,
                        _ => Verdict::Expired,
                    }
                }
            } else {
                Verdict::Busy
            };
            let code = match verdict {
                Verdict::Accepted => b'Y',
                Verdict::Declined => b'N',
                Verdict::Expired => b'X',
                Verdict::Busy => b'B',
            };
            if stream.write_all(&[code]).await.is_ok() && stream.finish().is_ok() {
                let _ = timeout(Duration::from_secs(3), stream.stopped()).await;
            }
        };
        tokio::spawn(async move {
            respond.await;
            // The receiver has dropped even on cancellation, timeout or a failed
            // first write. Notify after that so requests() can prune it.
            if let Some(changed) = changed {
                changed.notify_one();
            }
        });
    }
}

impl AetherEndpoint {
    /// Only interactive desktop hosts may offer new grants.
    pub fn enable_pairing(&self) {
        self.enable_pairing_with_check(|_| true);
    }

    /// A legacy, limited allowlist entry must still reach the consent inbox.
    pub fn enable_pairing_with_check(&self, check: impl Fn(&str) -> bool + Send + Sync + 'static) {
        self.enable_pairing_mode(Mode::Interactive, check);
    }

    /// A visible standalone host can report an existing allowlist entry.
    /// No dialog exists on that host, so decline unknown peers immediately.
    pub fn enable_allowlist_pairing(&self) {
        self.enable_allowlist_pairing_with_check(|_| true);
    }

    pub fn enable_allowlist_pairing_with_check(
        &self,
        check: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) {
        self.enable_pairing_mode(Mode::AllowlistOnly, check);
    }

    fn enable_pairing_mode(
        &self,
        mode: Mode,
        check: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) {
        self.pairing.get_or_init(|| {
            let mut protocols = vec![
                ALPN_AETHER_V1.to_vec(),
                ALPN_AETHER_TUNNEL_V1.to_vec(),
                ALPN.to_vec(),
            ];
            if !self.config.legacy_v1_alpn_only {
                protocols.insert(0, ALPN_AETHER_V2.to_vec());
            }
            self.endpoint.set_alpns(protocols);
            Inbox {
                already_paired: Box::new(check),
                ..Inbox::new(mode)
            }
        });
    }

    pub fn pairing_inbox(&self) -> Option<&Inbox> {
        self.pairing.get()
    }

    pub async fn request_pairing(
        &self,
        target: EndpointAddr,
        pending: impl FnOnce(),
    ) -> Result<Verdict, TransportError> {
        let failed =
            || TransportError::Connection("配对未送达，请检查双方版本、网络和对方被控服务".into());
        if target.id == self.endpoint_id() {
            return Err(failed());
        }
        let target = match self.active_relay_url() {
            Some(relay) => self.peer_addr_with_relay(&target, &relay),
            None => target,
        };
        let (conn, mut stream, mut code) = timeout(Duration::from_secs(15), async {
            let conn = super::nearby::dial(target, |addr| self.endpoint.connect(addr, ALPN))
                .await
                .map_err(|_| failed())?;
            let mut stream = conn.accept_uni().await.map_err(|_| failed())?;
            let mut code = [0];
            stream.read_exact(&mut code).await.map_err(|_| failed())?;
            Ok::<_, TransportError>((conn, stream, code))
        })
        .await
        .map_err(|_| failed())??;
        if code[0] == b'P' {
            pending();
            timeout(TTL + Duration::from_secs(3), stream.read_exact(&mut code))
                .await
                .map_err(|_| failed())?
                .map_err(|_| failed())?;
        }
        conn.close(0u32.into(), b"done");
        match code[0] {
            b'Y' => Ok(Verdict::Accepted),
            b'N' => Ok(Verdict::Declined),
            b'X' => Ok(Verdict::Expired),
            b'B' => Ok(Verdict::Busy),
            _ => Err(failed()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{session::TransportConfig, SecretKey};

    #[test]
    fn expired_and_duplicate_requests_cannot_grant() {
        let inbox = Inbox::new(Mode::Interactive);
        let id = SecretKey::generate().public();
        let _rx = inbox.enqueue(id).unwrap();
        assert!(inbox.enqueue(id).is_none());
        let ticket = inbox.requests()[0].ticket;
        inbox.pending.lock().unwrap()[0].since -= TTL;
        assert!(inbox.decide(ticket, true, |_| panic!()).is_err());
        assert!(inbox.requests().is_empty());
        let rx = inbox.enqueue(id).unwrap();
        drop(rx);
        assert!(inbox.requests().is_empty());
    }

    #[tokio::test]
    async fn persistence_failure_never_acknowledges_approval() {
        let inbox = Inbox::new(Mode::Interactive);
        let rx = inbox.enqueue(SecretKey::generate().public()).unwrap();
        let ticket = inbox.requests()[0].ticket;
        assert!(inbox
            .decide(ticket, true, |_| Err("read-only".into()))
            .is_err());
        assert!(rx.await.is_err());
        assert!(inbox.requests().is_empty());
    }

    #[tokio::test]
    async fn cancelled_application_drops_only_its_request_and_may_retry() {
        let host = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let viewer = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        host.enable_pairing();
        let inbox = host.pairing_inbox().unwrap();
        let listener = host.clone();
        let accept = tokio::spawn(async move { listener.accept_authorized().await });
        for _ in 0..2 {
            let client = viewer.clone();
            let addr = host.endpoint_addr();
            let (tx, ready) = oneshot::channel();
            let request =
                tokio::spawn(
                    async move { client.request_pairing(addr, || tx.send(()).unwrap()).await },
                );
            timeout(Duration::from_secs(6), ready)
                .await
                .unwrap()
                .unwrap();
            timeout(Duration::from_secs(1), inbox.changed())
                .await
                .unwrap();
            let ticket = inbox.requests()[0].ticket;
            request.abort();
            let _ = request.await;
            timeout(Duration::from_secs(4), inbox.changed())
                .await
                .unwrap();
            assert!(inbox.requests().is_empty());
            assert!(inbox.decide(ticket, true, |_| panic!()).is_err());
            assert_eq!(host.allowed_peer_count(), 0);
            assert!(!accept.is_finished());
        }
        accept.abort();
        host.close().await;
        viewer.close().await;
    }

    #[tokio::test]
    async fn standalone_host_reports_allowlist_without_creating_requests() {
        let host = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let viewer = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let active = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let check = active.clone();
        host.enable_allowlist_pairing_with_check(move |_| {
            check.load(std::sync::atomic::Ordering::Acquire)
        });
        let listener = host.clone();
        let accept = tokio::spawn(async move { listener.accept_authorized().await });
        for (ids, expected) in [
            (vec![], Verdict::Declined),
            (vec![viewer.endpoint_id().to_string()], Verdict::Accepted),
            (vec![], Verdict::Declined),
        ] {
            host.set_allowed_peer_ids(ids);
            let result = viewer
                .request_pairing(host.endpoint_addr(), || panic!("unexpected prompt"))
                .await
                .unwrap();
            assert_eq!(result, expected);
            assert!(host.pairing_inbox().unwrap().requests().is_empty());
            assert!(!accept.is_finished());
        }
        host.set_allowed_peer_ids(vec![viewer.endpoint_id().to_string()]);
        active.store(false, std::sync::atomic::Ordering::Release);
        assert_eq!(
            viewer
                .request_pairing(host.endpoint_addr(), || panic!("expired peer"))
                .await
                .unwrap(),
            Verdict::Declined
        );
        assert!(host.pairing_inbox().unwrap().requests().is_empty());
        accept.abort();
        host.close().await;
        viewer.close().await;
    }

    #[tokio::test]
    async fn one_link_requires_explicit_decision_without_opening_desktop() {
        timeout(Duration::from_secs(15), async {
            let host = AetherEndpoint::bind(TransportConfig::loopback(), None)
                .await
                .unwrap();
            let viewer = AetherEndpoint::bind(TransportConfig::loopback(), None)
                .await
                .unwrap();
            assert!(host.pairing_inbox().is_none());
            host.enable_pairing();
            let inbox = host.pairing_inbox().unwrap();
            let listener = host.clone();
            let accept = tokio::spawn(async move { listener.accept_authorized().await });
            for allow in [false, true] {
                let addr = host.endpoint_addr();
                let client = viewer.clone();
                let (tx, ack) = oneshot::channel();
                let response = tokio::spawn(async move {
                    client.request_pairing(addr, || tx.send(()).unwrap()).await
                });
                ack.await.unwrap();
                let list = inbox.requests();
                assert_eq!(list.len(), 1);
                assert_eq!(list[0].peer, viewer.endpoint_id().to_string());
                assert!(!accept.is_finished());
                assert_eq!(host.allowed_peer_count(), 0);
                // Even while the peer is visible in the inbox, desktop admission remains closed.
                let denied = viewer.connect(host.endpoint_addr()).await.unwrap();
                timeout(Duration::from_secs(3), denied.closed())
                    .await
                    .unwrap();
                assert!(!accept.is_finished());
                let ticket = list[0].ticket;
                inbox
                    .decide(ticket, allow, |peer| {
                        assert!(allow);
                        host.set_allowed_peer_ids(vec![peer.to_owned()]);
                        Ok(())
                    })
                    .unwrap();
                assert!(inbox.decide(ticket, true, |_| panic!()).is_err());
                assert_eq!(
                    response.await.unwrap().unwrap(),
                    if allow {
                        Verdict::Accepted
                    } else {
                        Verdict::Declined
                    }
                );
            }
            assert_eq!(
                viewer
                    .request_pairing(host.endpoint_addr(), || panic!())
                    .await
                    .unwrap(),
                Verdict::Accepted
            );
            assert!(!accept.is_finished());
            let _client = viewer.connect(host.endpoint_addr()).await.unwrap();
            assert!(accept.await.unwrap().is_ok());
            host.close().await;
            viewer.close().await;
        })
        .await
        .unwrap();
    }
}
