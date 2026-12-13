//! One relay registration per local identity. A lease owns a role, never the transport.
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::session::TransportConfig;
use aether_core::transport::{EndpointId, RelayUrl, SecretKey};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::{watch, Mutex as AsyncMutex, Notify};

use super::MobileError;

fn unavailable(message: &str) -> MobileError {
    MobileError::Message {
        msg: message.to_owned(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Client,
    Viewer(EndpointId),
    Host,
}

struct User {
    role: Role,
    stop: Option<watch::Receiver<bool>>,
}

impl User {
    fn stopping(&self) -> bool {
        self.stop
            .as_ref()
            .is_some_and(|rx| *rx.borrow() || rx.has_changed().is_err())
    }
}

struct Binding {
    endpoint: AetherEndpoint,
    users: Vec<User>,
}

// Only the single Host listener owns the mutable incoming ACL. The remaining
// settings must agree, including relay priority and per-relay authentication.
fn compatible(a: &TransportConfig, b: &TransportConfig) -> bool {
    let left = a.effective_relay_servers();
    let right = b.effective_relay_servers();
    a.allow_relay_fallback == b.allow_relay_fallback
        && a.use_default_public_relays == b.use_default_public_relays
        && a.respect_env_proxy == b.respect_env_proxy
        && a.relay_failover == b.relay_failover
        && a.bind_loopback_only == b.bind_loopback_only
        && a.legacy_v1_alpn_only == b.legacy_v1_alpn_only
        && a.max_frame_age_ms == b.max_frame_age_ms
        && a.fec == b.fec
        && left.len() == right.len()
        && left.iter().zip(&right).all(|(l, r)| {
            l.auth_token == r.auth_token
                && matches!((l.url.parse::<RelayUrl>(), r.url.parse::<RelayUrl>()), (Ok(x), Ok(y)) if x == y)
        })
}

pub(super) struct EndpointPool {
    runtime: Weak<Runtime>,
    secret: SecretKey,
    binding: AsyncMutex<Option<Binding>>,
    changed: Notify,
}

impl EndpointPool {
    // Independently constructed cores may load the same persistent identity.
    // Keep only weak entries here and share its runtime, so a sibling core
    // cannot shut down a runtime still serving another window.
    pub(super) fn for_identity(
        secret: &SecretKey,
    ) -> Result<(Arc<Runtime>, Arc<Self>), MobileError> {
        static POOLS: OnceLock<Mutex<HashMap<EndpointId, Weak<EndpointPool>>>> = OnceLock::new();
        let mut pools = POOLS
            .get_or_init(Mutex::default)
            .lock()
            .map_err(|_| unavailable("本地端点不可用"))?;
        pools.retain(|_, entry| entry.strong_count() != 0);
        let id = secret.public();
        if let Some(pool) = pools.get(&id).and_then(Weak::upgrade) {
            let rt = pool
                .runtime
                .upgrade()
                .ok_or_else(|| unavailable("本地端点正在关闭"))?;
            return Ok((rt, pool));
        }
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("aether-mobile-rt")
                .build()
                .map_err(|_| unavailable("创建异步运行时失败"))?,
        );
        let pool = Arc::new(Self {
            runtime: Arc::downgrade(&rt),
            secret: secret.clone(),
            binding: AsyncMutex::new(None),
            changed: Notify::new(),
        });
        pools.insert(id, Arc::downgrade(&pool));
        Ok((rt, pool))
    }

    pub(super) async fn acquire(
        self: &Arc<Self>,
        config: &TransportConfig,
        role: Role,
        stop: Option<watch::Receiver<bool>>,
    ) -> Result<Lease, MobileError> {
        let user = User { role, stop };
        loop {
            let changed = self.changed.notified();
            let mut slot = self.binding.lock().await;
            if user.stopping() {
                return Err(unavailable("连接已取消"));
            }
            if let Some(active) = slot.as_ref() {
                let conflict = !compatible(active.endpoint.config(), config);
                let mut waiting = false;
                for other in &active.users {
                    if conflict || (role != Role::Client && role == other.role) {
                        if !other.stopping() {
                            return Err(unavailable(if conflict {
                                "当前已有会话使用其他中继配置，请先结束该会话"
                            } else {
                                "该设备已有桌面会话或被控服务正在运行"
                            }));
                        }
                        waiting = true;
                    }
                }
                if waiting {
                    drop(slot);
                    tokio::time::timeout(Duration::from_secs(10), changed)
                        .await
                        .map_err(|_| unavailable("等待原会话退出超时"))?;
                    continue;
                }
            } else {
                let mut neutral = config.clone();
                neutral.allowed_peer_ids.clear();
                let endpoint = AetherEndpoint::bind(neutral, Some(self.secret.clone()))
                    .await
                    .map_err(|_| unavailable("初始化本地网络端点失败"))?;
                *slot = Some(Binding {
                    endpoint,
                    users: Vec::new(),
                });
            }
            let active = slot.as_mut().expect("binding initialized under lock");
            if role == Role::Host {
                active
                    .endpoint
                    .set_allowed_peer_ids(config.allowed_peer_ids.clone());
            }
            active.users.push(user);
            return Ok(Lease {
                endpoint: active.endpoint.clone(),
                pool: Arc::clone(self),
                role: Some(role),
                runtime: Handle::current(),
            });
        }
    }

    async fn release(&self, role: Role) {
        let mut slot = self.binding.lock().await;
        if let Some(active) = slot.as_mut() {
            if role == Role::Host {
                active.endpoint.set_allowed_peer_ids(Vec::new());
            }
            if let Some(i) = active.users.iter().position(|user| user.role == role) {
                active.users.swap_remove(i);
            }
            if active.users.is_empty() {
                // Keep the lock until close completes. A new bind must never race the old registration.
                if let Some(last) = slot.take() {
                    last.endpoint.close().await;
                }
            }
        }
        self.changed.notify_waiters();
    }
}

pub(super) struct Lease {
    endpoint: AetherEndpoint,
    pool: Arc<EndpointPool>,
    role: Option<Role>,
    runtime: Handle,
}

impl Deref for Lease {
    type Target = AetherEndpoint;
    fn deref(&self) -> &Self::Target {
        &self.endpoint
    }
}

impl Lease {
    fn retire(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        let role = self.role.take()?;
        let pool = Arc::clone(&self.pool);
        Some(self.runtime.spawn(async move { pool.release(role).await }))
    }

    pub(super) async fn release(mut self) {
        if let Some(task) = self.retire() {
            let _ = task.await;
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Includes early errors, interrupted probes and task cancellation.
        drop(self.retire());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_core::transport::iroh_backend::AetherConnection;

    #[test]
    fn profiles_compare_canonical_routes_in_priority_order() {
        let a = super::super::build_transport_config("https://a.example,https://b.example", "a,b");
        let b =
            super::super::build_transport_config("https://a.example/,https://b.example/", "a,b");
        assert!(compatible(&a, &b));
        for (urls, tokens) in [
            ("https://a.example,https://b.example", "a,c"),
            ("https://b.example,https://a.example", "b,a"),
            ("https://a.example", "a"),
        ] {
            assert!(!compatible(
                &a,
                &super::super::build_transport_config(urls, tokens)
            ));
        }
    }

    async fn connect(
        client: &AetherEndpoint,
        host: &AetherEndpoint,
    ) -> (AetherConnection, AetherConnection) {
        host.set_allowed_peer_ids(vec![client.endpoint_id().to_string()]);
        let (outgoing, incoming) =
            tokio::join!(client.connect(host.endpoint_addr()), host.accept_once());
        (outgoing.unwrap(), incoming.unwrap())
    }

    #[test]
    fn two_windows_survive_probe_host_stop_and_sibling_disconnect() {
        let key = SecretKey::generate();
        let (rt, pool) = EndpointPool::for_identity(&key).unwrap();
        let (second_rt, other) = EndpointPool::for_identity(&key).unwrap();
        assert!(Arc::ptr_eq(&pool, &other));
        assert!(Arc::ptr_eq(&rt, &second_rt));
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(20), async {
                let cfg = TransportConfig::loopback();
                let first = AetherEndpoint::bind(cfg.clone(), None).await.unwrap();
                let second = AetherEndpoint::bind(cfg.clone(), None).await.unwrap();
                let a = Role::Viewer(first.endpoint_id());
                let b = Role::Viewer(second.endpoint_id());
                let (one, two) =
                    tokio::join!(pool.acquire(&cfg, a, None), other.acquire(&cfg, b, None));
                let (one, two) = (one.unwrap(), two.unwrap());
                assert_eq!(one.endpoint_addr(), two.endpoint_addr());
                assert!(other.acquire(&cfg, a, None).await.is_err());
                let mut changed = cfg.clone();
                changed.max_frame_age_ms += 1;
                assert!(pool.acquire(&changed, Role::Client, None).await.is_err());
                let ((out_a, in_a), (out_b, in_b)) =
                    tokio::join!(connect(&one, &first), connect(&two, &second));
                let probe = pool.acquire(&cfg, Role::Client, None).await.unwrap();
                let (probe_client, probe_server) = tokio::join!(
                    probe.connect_tunnel(first.endpoint_addr()),
                    first.accept_once()
                );
                probe_client.unwrap().close(0, b"probe done");
                probe_server.unwrap().closed().await;
                probe.release().await;

                let mut host_cfg = cfg.clone();
                host_cfg.allowed_peer_ids = vec![first.endpoint_id().to_string()];
                let host = pool.acquire(&host_cfg, Role::Host, None).await.unwrap();
                assert_eq!(host.allowed_peer_count(), 1);
                assert!(pool.acquire(&host_cfg, Role::Host, None).await.is_err());
                host.release().await;
                assert_eq!(two.allowed_peer_count(), 0);
                out_a.close(0, b"slot closed");
                in_a.closed().await;
                one.release().await;
                let (mut send, _recv) = out_b.open_raw_bi().await.unwrap();
                send.write_all(b"alive").await.unwrap();
                send.finish().unwrap();
                let (_reply, mut recv) = in_b.accept_raw_bi().await.unwrap();
                let mut buf = [0; 5];
                recv.read_exact(&mut buf).await.unwrap();
                assert_eq!(&buf, b"alive");
                out_b.close(0, b"done");
                two.release().await;
                assert!(pool.binding.lock().await.is_none());
                first.close().await;
                second.close().await;
            })
            .await
            .expect("bounded loopback lifecycle");
        });
    }

    #[test]
    fn cancelled_lease_drains_before_replacement_and_rebind() {
        let (rt, pool) = EndpointPool::for_identity(&SecretKey::generate()).unwrap();
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let mut cfg = TransportConfig::loopback();
                let role = Role::Viewer(SecretKey::generate().public());
                let (tx, rx) = watch::channel(false);
                let old = pool.acquire(&cfg, role, Some(rx)).await.unwrap();
                tx.send(true).unwrap();
                let pending = tokio::spawn(async move {
                    let _lease = old;
                    std::future::pending::<()>().await;
                });
                pending.abort();
                assert!(pending.await.unwrap_err().is_cancelled());
                cfg.max_frame_age_ms += 1;
                let next = pool.acquire(&cfg, role, None).await.unwrap();
                next.release().await;
                assert!(pool.binding.lock().await.is_none());
            })
            .await
            .expect("lease cleanup timed out");
        });
    }
}
