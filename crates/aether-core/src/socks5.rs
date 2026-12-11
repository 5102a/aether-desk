//! P2 Developer Networking Power-Tools over encrypted QUIC tunnel:
//! - RFC 1928 SOCKS5 dynamic proxy (`CONNECT` for IPv4, Domain, and IPv6) backed by `TunnelClient`
//! - SSH `ProxyCommand` stdio <-> remote TCP bridge (`aether-viewer ssh-proxy <TARGET>`)

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tracing::{debug, info};

use crate::tunnel::{ForwardStats, TunnelClient};
use crate::CoreError;

/// Handle controlling a running local SOCKS5 dynamic proxy backed by `TunnelClient`.
pub struct Socks5Handle {
    pub bound_addr: SocketAddr,
    stop_tx: watch::Sender<bool>,
    active_conns: Arc<AtomicU32>,
    total_conns: Arc<AtomicU64>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
}

impl Socks5Handle {
    pub fn stats(&self) -> ForwardStats {
        ForwardStats {
            active_connections: self.active_conns.load(Ordering::Relaxed),
            total_connections: self.total_conns.load(Ordering::Relaxed),
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
        }
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

impl Drop for Socks5Handle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start a local RFC 1928 SOCKS5 proxy listening on `listen_addr` that forwards every `CONNECT`
/// request through the remote Host's encrypted `TunnelClient` (uses `TcpForward` over QUIC).
pub async fn start_socks5_proxy(
    client: TunnelClient,
    listen_addr: SocketAddr,
) -> Result<Socks5Handle, CoreError> {
    let listener = TcpListener::bind(listen_addr).await?;
    let bound_addr = listener.local_addr()?;
    let active_conns = Arc::new(AtomicU32::new(0));
    let total_conns = Arc::new(AtomicU64::new(0));
    let bytes_tx = Arc::new(AtomicU64::new(0));
    let bytes_rx = Arc::new(AtomicU64::new(0));
    let (stop_tx, mut stop_rx) = watch::channel(false);

    let active_t = Arc::clone(&active_conns);
    let total_t = Arc::clone(&total_conns);
    let tx_t = Arc::clone(&bytes_tx);
    let rx_t = Arc::clone(&bytes_rx);
    tokio::spawn(async move {
        info!(bind = %bound_addr, "started AetherDesk SOCKS5 dynamic proxy");
        loop {
            let accept_res = tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                    continue;
                }
                _ = client.closed() => break,
                res = listener.accept() => res,
            };
            let Ok((socket, peer)) = accept_res else {
                break;
            };
            let _ = socket.set_nodelay(true);
            let cli = client.clone();
            let a = Arc::clone(&active_t);
            let t = Arc::clone(&total_t);
            let tx = Arc::clone(&tx_t);
            let rx = Arc::clone(&rx_t);
            tokio::spawn(async move {
                a.fetch_add(1, Ordering::Relaxed);
                t.fetch_add(1, Ordering::Relaxed);
                if let Err(e) = handle_socks5_client(socket, cli, &tx, &rx).await {
                    debug!(peer = %peer, error = %e, "socks5 client ended");
                }
                a.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });

    Ok(Socks5Handle {
        bound_addr,
        stop_tx,
        active_conns,
        total_conns,
        bytes_tx,
        bytes_rx,
    })
}

async fn handle_socks5_client(
    mut stream: TcpStream,
    client: TunnelClient,
    total_tx: &AtomicU64,
    total_rx: &AtomicU64,
) -> Result<(), CoreError> {
    // 1. Greeting: VER(1) | NMETHODS(1) | METHODS(N)
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).await?;
    if hdr[0] != 0x05 {
        return Err(CoreError::Tunnel(format!(
            "unsupported SOCKS version {}",
            hdr[0]
        )));
    }
    let nmethods = hdr[1] as usize;
    let mut methods = vec![0u8; nmethods];
    stream.read_exact(&mut methods).await?;
    if !methods.contains(&0x00) {
        let _ = stream.write_all(&[0x05, 0xFF]).await;
        return Err(CoreError::Tunnel(
            "SOCKS5 client requires unsupported auth".into(),
        ));
    }
    // Reply: no authentication required (0x00)
    stream.write_all(&[0x05, 0x00]).await?;

    // 2. Request: VER(1) | CMD(1) | RSV(1) | ATYP(1) | DST.ADDR | DST.PORT(2)
    let mut req = [0u8; 4];
    stream.read_exact(&mut req).await?;
    if req[0] != 0x05 {
        return Err(CoreError::Tunnel("invalid SOCKS5 request version".into()));
    }
    if req[1] != 0x01 {
        let _ = stream
            .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        return Err(CoreError::Tunnel(format!(
            "unsupported SOCKS5 cmd {}",
            req[1]
        )));
    }

    let target_host = match req[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            stream.read_exact(&mut ip).await?;
            Ipv4Addr::from(ip).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            let mut domain = vec![0u8; len[0] as usize];
            stream.read_exact(&mut domain).await?;
            String::from_utf8(domain)
                .map_err(|_| CoreError::Tunnel("non-UTF8 SOCKS5 domain".into()))?
        }
        0x04 => {
            let mut ip = [0u8; 16];
            stream.read_exact(&mut ip).await?;
            Ipv6Addr::from(ip).to_string()
        }
        other => {
            let _ = stream
                .write_all(&[0x05, 0x08, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
            return Err(CoreError::Tunnel(format!(
                "unsupported SOCKS5 atyp {other}"
            )));
        }
    };

    let mut port_buf = [0u8; 2];
    stream.read_exact(&mut port_buf).await?;
    let target_port = u16::from_be_bytes(port_buf);

    match client
        .open_tcp_forward_stream(&target_host, target_port)
        .await
    {
        Ok((mut q_send, mut q_recv)) => {
            stream
                .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await?;
            let (mut tcp_r, mut tcp_w) = stream.into_split();
            let tx_counter = Arc::new(AtomicU64::new(0));
            let rx_counter = Arc::new(AtomicU64::new(0));
            let tx_c = Arc::clone(&tx_counter);
            let rx_c = Arc::clone(&rx_counter);

            let c2s = async move {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let n = tcp_r.read(&mut buf).await?;
                    if n == 0 {
                        let _ = q_send.finish();
                        break;
                    }
                    q_send.write_all(&buf[..n]).await.map_err(|e| {
                        std::io::Error::new(std::io::ErrorKind::BrokenPipe, e.to_string())
                    })?;
                    tx_c.fetch_add(n as u64, Ordering::Relaxed);
                }
                Ok::<(), std::io::Error>(())
            };

            let s2c = async move {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match q_recv.read(&mut buf).await {
                        Ok(Some(0)) | Ok(None) => {
                            let _ = tcp_w.shutdown().await;
                            break;
                        }
                        Ok(Some(n)) => {
                            tcp_w.write_all(&buf[..n]).await?;
                            rx_c.fetch_add(n as u64, Ordering::Relaxed);
                        }
                        Err(e) => {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::BrokenPipe,
                                e.to_string(),
                            ));
                        }
                    }
                }
                Ok::<(), std::io::Error>(())
            };

            let _ = tokio::join!(c2s, s2c);
            total_tx.fetch_add(tx_counter.load(Ordering::Relaxed), Ordering::Relaxed);
            total_rx.fetch_add(rx_counter.load(Ordering::Relaxed), Ordering::Relaxed);
            Ok(())
        }
        Err(e) => {
            let _ = stream
                .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
            Err(e)
        }
    }
}

/// Bridge local stdin/stdout directly to a remote TCP service (default `127.0.0.1:22`)
/// for seamless `ssh -o ProxyCommand="aether-viewer ssh-proxy MacBook-Pro" user@mac`.
pub async fn run_ssh_proxy_stdio(
    client: &TunnelClient,
    target_host: &str,
    target_port: u16,
) -> Result<(), CoreError> {
    let (mut q_send, mut q_recv) = client
        .open_tcp_forward_stream(target_host, target_port)
        .await?;

    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();

    let in_task = async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = stdin.read(&mut buf).await?;
            if n == 0 {
                let _ = q_send.finish();
                break;
            }
            q_send
                .write_all(&buf[..n])
                .await
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::BrokenPipe, e.to_string()))?;
        }
        Ok::<(), std::io::Error>(())
    };

    let out_task = async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match q_recv.read(&mut buf).await {
                Ok(Some(0)) | Ok(None) => {
                    let _ = stdout.flush().await;
                    break;
                }
                Ok(Some(n)) => {
                    stdout.write_all(&buf[..n]).await?;
                    stdout.flush().await?;
                }
                Err(e) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        e.to_string(),
                    ));
                }
            }
        }
        Ok::<(), std::io::Error>(())
    };

    tokio::select! {
        r = in_task => { r?; }
        r = out_task => { r?; }
    }
    Ok(())
}
