use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use aether_core::protocol::control::{PathMode, PrivacyScreenConfig, RemotePowerAction};
use aether_core::protocol::tunnel::{
    ExecEvent, ExecRequest, PtyOpenRequest, PtyServerMessage, TunnelInfoResponse,
};
use aether_core::socks5::{start_socks5_proxy, Socks5Handle};
use aether_core::transport::identity::parse_endpoint_id;
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::{EndpointAddr, RelayUrl, SecretKey};
use aether_core::tunnel::{
    contains_dsr_cursor_query, strip_ansi_escapes, ActiveLocalForward, ActiveReverseForward,
    PtyClientWriter, TunnelClient,
};
use anyhow::{bail, Context};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tracing::{error, info};

use crate::events::{RuntimeEvent, RuntimeEventSender};
use crate::AppConfig;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum GuiForwardKind {
    Local,
    Reverse,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuiForwardEntry {
    pub id: u64,
    pub kind: GuiForwardKind,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TunnelConnectedInfo {
    pub info: TunnelInfoResponse,
    pub path_mode: PathMode,
    pub rtt_ms: f32,
}

#[derive(Debug, Clone)]
pub enum TunnelWorkspaceCmd {
    AddLocalForward {
        rule_id: u64,
        listen_addr: SocketAddr,
        target_host: String,
        target_port: u16,
    },
    AddReverseForward {
        rule_id: u64,
        remote_port: u16,
        local_target: SocketAddr,
    },
    RemoveForward(u64),
    RunExec {
        command: String,
        cwd: Option<String>,
    },
    OpenPty {
        pty_id: u64,
        cols: u16,
        rows: u16,
        cwd: Option<String>,
    },
    PtyInput {
        pty_id: u64,
        data: Vec<u8>,
    },
    PtyResize {
        pty_id: u64,
        cols: u16,
        rows: u16,
    },
    ClosePty {
        pty_id: u64,
    },
    FsList(String),
    FsMkdir(String),
    FsRemove {
        path: String,
        recursive: bool,
    },
    FsRename {
        from: String,
        to: String,
    },
    StartSocks5(SocketAddr),
    StopSocks5,
    SetRemotePrivacy(PrivacyScreenConfig),
    RemotePower(RemotePowerAction),
    TriggerRemoteUpdate,
    PushFile {
        local_path: PathBuf,
        remote_path: String,
        overwrite: bool,
    },
    PullFile {
        remote_path: String,
        local_path: PathBuf,
    },
    Disconnect,
}

pub struct TunnelWorkspaceHandle {
    pub cmd_tx: mpsc::UnboundedSender<TunnelWorkspaceCmd>,
}

impl TunnelWorkspaceHandle {
    pub fn send(&self, cmd: TunnelWorkspaceCmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn disconnect(&self) {
        let _ = self.cmd_tx.send(TunnelWorkspaceCmd::Disconnect);
    }
}

enum ActiveForward {
    Local(ActiveLocalForward),
    Reverse(ActiveReverseForward),
}

impl ActiveForward {
    fn stop(self) {
        match self {
            Self::Local(h) => h.stop(),
            Self::Reverse(h) => h.stop(),
        }
    }
}

pub fn start_tunnel_workspace(
    rt: &Handle,
    secret_key: SecretKey,
    shared_endpoint: Option<AetherEndpoint>,
    cfg: AppConfig,
    target_id_str: String,
    direct_addr_str: String,
    proxy: RuntimeEventSender,
) -> anyhow::Result<TunnelWorkspaceHandle> {
    let clean_target = target_id_str.trim();
    if clean_target.is_empty() {
        bail!("请输入目标设备的 EndpointId");
    }
    let target_id = parse_endpoint_id(clean_target)
        .context("EndpointId 格式无效（应为 64 位十六进制 Ed25519 公钥）")?;
    if target_id == secret_key.public() {
        bail!("不能连接本机自身的 EndpointId，请填写另一台电脑的 EndpointId");
    }

    let mut target_addr = EndpointAddr::new(target_id);
    let clean_direct = direct_addr_str.trim();
    if !clean_direct.is_empty() {
        let sock: SocketAddr = clean_direct
            .parse()
            .with_context(|| format!("直连地址格式无效：{clean_direct}"))?;
        target_addr = target_addr.with_ip_addr(sock);
    }
    for relay_s in cfg.all_relay_urls() {
        let relay: RelayUrl = relay_s
            .parse()
            .with_context(|| format!("中继 URL 格式无效：{relay_s}"))?;
        target_addr = target_addr.with_relay_url(relay);
    }

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let transport = cfg.build_transport_config(false);
    rt.spawn(async move {
        let res = run_tunnel_workspace_actor(
            secret_key,
            shared_endpoint,
            transport,
            target_addr,
            cmd_rx,
            proxy.clone(),
        )
        .await;
        let reason = match res {
            Ok(msg) => msg,
            Err(err) => {
                error!(error = %err, "tunnel workspace session ended with error");
                format!("无画面隧道断开：{err}")
            }
        };
        let _ = proxy.send_event(RuntimeEvent::TunnelDisconnected(reason));
    });

    Ok(TunnelWorkspaceHandle { cmd_tx })
}

async fn run_tunnel_workspace_actor(
    secret_key: SecretKey,
    shared_endpoint: Option<AetherEndpoint>,
    transport: aether_core::transport::session::TransportConfig,
    target_addr: EndpointAddr,
    mut cmd_rx: mpsc::UnboundedReceiver<TunnelWorkspaceCmd>,
    proxy: RuntimeEventSender,
) -> anyhow::Result<String> {
    let owns_endpoint = shared_endpoint.is_none();
    let endpoint = match shared_endpoint {
        Some(ep) => ep,
        None => AetherEndpoint::bind(transport, Some(secret_key)).await?,
    };

    let conn = match tokio::time::timeout(
        Duration::from_secs(18),
        endpoint.connect_tunnel(target_addr),
    )
    .await
    {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            if owns_endpoint {
                endpoint.close().await;
            }
            let msg = e.to_string();
            if msg.contains("error 120") || msg.contains("doesn't support any known protocol") {
                bail!("远端主机尚未升级到支持无画面隧道（aether-tunnel/1）的 v0.3.0+ 版本，请先更新对方电脑的 AetherDesk");
            }
            return Err(e.into());
        }
        Err(_) => {
            if owns_endpoint {
                endpoint.close().await;
            }
            bail!("无画面隧道连接超时（请确认远端已升级到 v0.3.0+、被控端已启动且已加白名单）");
        }
    };

    let client = TunnelClient::new(conn);
    let metrics = client.link_metrics();
    let info = match client.info().await {
        Ok(i) => i,
        Err(e) => {
            client.close();
            if owns_endpoint {
                endpoint.close().await;
            }
            return Err(e.into());
        }
    };

    info!(
        host = %info.device_name,
        os = ?info.os,
        path = ?metrics.path_mode,
        rtt_ms = metrics.rtt_ms,
        "AetherDesk GUI tunnel workspace connected"
    );

    let _ = proxy.send_event(RuntimeEvent::TunnelConnected(TunnelConnectedInfo {
        info,
        path_mode: metrics.path_mode,
        rtt_ms: metrics.rtt_ms,
    }));

    let mut forwards: HashMap<u64, ActiveForward> = HashMap::new();
    let mut socks5_handle: Option<Socks5Handle> = None;
    let mut pty_sessions: HashMap<u64, (PtyClientWriter, tokio::task::JoinHandle<()>)> =
        HashMap::new();
    let (dsr_tx, mut dsr_rx) = mpsc::unbounded_channel::<(u64, Vec<u8>)>();

    let mut end_reason = "远端隧道已关闭".to_string();

    loop {
        tokio::select! {
            _ = client.closed() => {
                break;
            }
            Some((pty_id, dsr_reply)) = dsr_rx.recv() => {
                if let Some((writer, _)) = pty_sessions.get_mut(&pty_id) {
                    let _ = writer.send_input(dsr_reply).await;
                }
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    end_reason = "已主动断开隧道".to_string();
                    break;
                };
                match cmd {
                    TunnelWorkspaceCmd::Disconnect => {
                        end_reason = "已主动断开隧道".to_string();
                        break;
                    }
                    TunnelWorkspaceCmd::AddLocalForward {
                        rule_id,
                        listen_addr,
                        target_host,
                        target_port,
                    } => {
                        match client
                            .start_local_forward(listen_addr, target_host.clone(), target_port)
                            .await
                        {
                            Ok(handle) => {
                                let entry = GuiForwardEntry {
                                    id: rule_id,
                                    kind: GuiForwardKind::Local,
                                    summary: format!(
                                        "正向拉取：本机 {} -> 远端 {}:{}",
                                        handle.bound_addr, target_host, target_port
                                    ),
                                };
                                forwards.insert(rule_id, ActiveForward::Local(handle));
                                let _ = proxy.send_event(RuntimeEvent::TunnelForwardAdded(entry));
                            }
                            Err(e) => {
                                let _ = proxy.send_event(RuntimeEvent::TunnelForwardError(format!(
                                    "添加正向端口映射失败：{e}"
                                )));
                            }
                        }
                    }
                    TunnelWorkspaceCmd::AddReverseForward {
                        rule_id,
                        remote_port,
                        local_target,
                    } => {
                        match client.start_reverse_forward(remote_port, local_target).await {
                            Ok(handle) => {
                                let entry = GuiForwardEntry {
                                    id: rule_id,
                                    kind: GuiForwardKind::Reverse,
                                    summary: format!(
                                        "反向共享：远端 127.0.0.1:{} -> 本机 {}",
                                        handle.bound_remote_port, local_target
                                    ),
                                };
                                forwards.insert(rule_id, ActiveForward::Reverse(handle));
                                let _ = proxy.send_event(RuntimeEvent::TunnelForwardAdded(entry));
                            }
                            Err(e) => {
                                let _ = proxy.send_event(RuntimeEvent::TunnelForwardError(format!(
                                    "添加反向端口共享失败：{e}"
                                )));
                            }
                        }
                    }
                    TunnelWorkspaceCmd::RemoveForward(rule_id) => {
                        if let Some(active) = forwards.remove(&rule_id) {
                            active.stop();
                        }
                        let _ = proxy.send_event(RuntimeEvent::TunnelForwardRemoved(rule_id));
                    }
                    TunnelWorkspaceCmd::RunExec { command, cwd } => {
                        let c = client.clone();
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            let req = ExecRequest {
                                command,
                                args: Vec::new(),
                                cwd,
                            };
                            let res = c
                                .exec_streaming(req, |ev| match ev {
                                    ExecEvent::Stdout(bytes) => {
                                        let text = strip_ansi_escapes(&String::from_utf8_lossy(&bytes));
                                        let _ = p.send_event(RuntimeEvent::TunnelExecChunk {
                                            is_stderr: false,
                                            text,
                                        });
                                    }
                                    ExecEvent::Stderr(bytes) => {
                                        let text = strip_ansi_escapes(&String::from_utf8_lossy(&bytes));
                                        let _ = p.send_event(RuntimeEvent::TunnelExecChunk {
                                            is_stderr: true,
                                            text,
                                        });
                                    }
                                    ExecEvent::Exit { .. } => {}
                                })
                                .await;
                            match res {
                                Ok(code) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelExecFinished {
                                        exit_code: code,
                                        error: None,
                                    });
                                }
                                Err(e) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelExecFinished {
                                        exit_code: -1,
                                        error: Some(e.to_string()),
                                    });
                                }
                            }
                        });
                    }
                    TunnelWorkspaceCmd::OpenPty { pty_id, cols, rows, cwd } => {
                        if let Some((mut old_w, old_t)) = pty_sessions.remove(&pty_id) {
                            old_w.close().await;
                            old_t.abort();
                        }
                        match client
                            .open_pty(PtyOpenRequest {
                                cols,
                                rows,
                                shell: None,
                                cwd,
                            })
                            .await
                        {
                            Ok(session) => {
                                let (writer, mut reader) = session.split();
                                let p = proxy.clone();
                                let dsr_tx_c = dsr_tx.clone();
                                let _ = p.send_event(RuntimeEvent::TunnelPtyStarted { pty_id });
                                let read_task = tokio::spawn(async move {
                                    loop {
                                        match reader.recv().await {
                                            Ok(Some(PtyServerMessage::Output(bytes))) => {
                                                if contains_dsr_cursor_query(&bytes) {
                                                    let _ = dsr_tx_c.send((pty_id, b"\x1b[1;1R".to_vec()));
                                                }
                                                if !bytes.is_empty() {
                                                    let _ = p.send_event(RuntimeEvent::TunnelPtyRawBytes {
                                                        pty_id,
                                                        bytes,
                                                    });
                                                }
                                            }
                                            Ok(Some(PtyServerMessage::Exit { code, error })) => {
                                                let msg = match error {
                                                    Some(e) => format!("Shell 退出 (code={code}): {e}"),
                                                    None => format!("Shell 已退出 (exit code={code})"),
                                                };
                                                let _ = p.send_event(RuntimeEvent::TunnelPtyExited {
                                                    pty_id,
                                                    message: msg,
                                                });
                                                break;
                                            }
                                            Ok(None) => {
                                                let _ = p.send_event(RuntimeEvent::TunnelPtyExited {
                                                    pty_id,
                                                    message: "远端 Shell 连接已结束".into(),
                                                });
                                                break;
                                            }
                                            Err(e) => {
                                                let _ = p.send_event(RuntimeEvent::TunnelPtyExited {
                                                    pty_id,
                                                    message: format!("PTY 读取异常：{e}"),
                                                });
                                                break;
                                            }
                                        }
                                    }
                                });
                                pty_sessions.insert(pty_id, (writer, read_task));
                            }
                            Err(e) => {
                                let _ = proxy.send_event(RuntimeEvent::TunnelPtyExited {
                                    pty_id,
                                    message: format!("打开交互式终端失败：{e}"),
                                });
                            }
                        }
                    }
                    TunnelWorkspaceCmd::PtyInput { pty_id, data } => {
                        let mut failed_err = None;
                        if let Some((writer, _)) = pty_sessions.get_mut(&pty_id) {
                            if let Err(e) = writer.send_input(data).await {
                                failed_err = Some(format!("写入终端失败：{e}"));
                            }
                        }
                        if let Some(msg) = failed_err {
                            if let Some((_, t)) = pty_sessions.remove(&pty_id) {
                                t.abort();
                            }
                            let _ = proxy.send_event(RuntimeEvent::TunnelPtyExited { pty_id, message: msg });
                        }
                    }
                    TunnelWorkspaceCmd::PtyResize { pty_id, cols, rows } => {
                        if let Some((writer, _)) = pty_sessions.get_mut(&pty_id) {
                            let _ = writer.resize(cols, rows).await;
                        }
                    }
                    TunnelWorkspaceCmd::ClosePty { pty_id } => {
                        if let Some((mut w, t)) = pty_sessions.remove(&pty_id) {
                            w.close().await;
                            t.abort();
                        }
                        let _ = proxy.send_event(RuntimeEvent::TunnelPtyExited {
                            pty_id,
                            message: "已关闭交互式终端".into(),
                        });
                    }
                    TunnelWorkspaceCmd::FsList(path) => {
                        let c = client.clone();
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            match c.fs_list(path).await {
                                Ok(listing) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsListed(listing));
                                }
                                Err(e) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: false,
                                        message: format!("列目录失败：{e}"),
                                    });
                                }
                            }
                        });
                    }
                    TunnelWorkspaceCmd::FsMkdir(path) => {
                        let c = client.clone();
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            match c.fs_mkdir(path.clone()).await {
                                Ok(()) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: true,
                                        message: format!("已新建目录：{path}"),
                                    });
                                }
                                Err(e) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: false,
                                        message: format!("新建目录失败：{e}"),
                                    });
                                }
                            }
                        });
                    }
                    TunnelWorkspaceCmd::FsRemove { path, recursive } => {
                        let c = client.clone();
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            match c.fs_remove(path.clone(), recursive).await {
                                Ok(()) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: true,
                                        message: format!("已删除：{path}"),
                                    });
                                }
                                Err(e) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: false,
                                        message: format!("删除失败：{e}"),
                                    });
                                }
                            }
                        });
                    }
                    TunnelWorkspaceCmd::FsRename { from, to } => {
                        let c = client.clone();
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            match c.fs_rename(from, to.clone()).await {
                                Ok(()) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: true,
                                        message: format!("已重命名为：{to}"),
                                    });
                                }
                                Err(e) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: false,
                                        message: format!("重命名失败：{e}"),
                                    });
                                }
                            }
                        });
                    }
                    TunnelWorkspaceCmd::StartSocks5(bind_addr) => {
                        if let Some(old) = socks5_handle.take() {
                            old.stop();
                        }
                        match start_socks5_proxy(client.clone(), bind_addr).await {
                            Ok(h) => {
                                let addr_str = format!("socks5://{}", h.bound_addr);
                                socks5_handle = Some(h);
                                let _ = proxy.send_event(RuntimeEvent::TunnelSocks5State {
                                    active: true,
                                    bind_addr: Some(addr_str),
                                    error: None,
                                });
                            }
                            Err(e) => {
                                let _ = proxy.send_event(RuntimeEvent::TunnelSocks5State {
                                    active: false,
                                    bind_addr: None,
                                    error: Some(format!("启动 SOCKS5 失败：{e}")),
                                });
                            }
                        }
                    }
                    TunnelWorkspaceCmd::StopSocks5 => {
                        if let Some(old) = socks5_handle.take() {
                            old.stop();
                        }
                        let _ = proxy.send_event(RuntimeEvent::TunnelSocks5State {
                            active: false,
                            bind_addr: None,
                            error: None,
                        });
                    }
                    TunnelWorkspaceCmd::SetRemotePrivacy(cfg) => {
                        let c = client.clone();
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            match c.set_privacy_screen(cfg).await {
                                Ok(st) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: st.error.is_none(),
                                        message: format!(
                                            "远端防窥屏：{} ({})",
                                            if st.active { "已开启" } else { "已关闭" },
                                            st.mode_summary
                                        ),
                                    });
                                }
                                Err(e) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: false,
                                        message: format!("控制远端防窥屏失败：{e}"),
                                    });
                                }
                            }
                        });
                    }
                    TunnelWorkspaceCmd::RemotePower(action) => {
                        let c = client.clone();
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            match c.power_action(action).await {
                                Ok(msg) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: true,
                                        message: format!("远端电源操作：{msg}"),
                                    });
                                }
                                Err(e) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFsOpResult {
                                        ok: false,
                                        message: format!("远端电源操作被拒绝/失败：{e}"),
                                    });
                                }
                            }
                        });
                    }
                    TunnelWorkspaceCmd::TriggerRemoteUpdate => {
                        let c = client.clone();
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            let cmd = "aether-viewer update --restart-gui";
                            let res = c
                                .exec_capture(ExecRequest {
                                    command: cmd.into(),
                                    args: Vec::new(),
                                    cwd: None,
                                })
                                .await;
                            match res {
                                Ok(out) if out.exit_code == 0 => {
                                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                                    let _ = p.send_event(RuntimeEvent::TunnelRemoteUpdateResult(Ok(
                                        if stdout.is_empty() {
                                            "已触发远端主机更新检查/安装".into()
                                        } else {
                                            stdout
                                        },
                                    )));
                                }
                                Ok(out) => {
                                    let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_string();
                                    let _ = p.send_event(RuntimeEvent::TunnelRemoteUpdateResult(Err(
                                        format!("远端更新返回码 {}: {err_txt}", out.exit_code),
                                    )));
                                }
                                Err(e) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelRemoteUpdateResult(Err(
                                        format!("远端更新失败：{e}"),
                                    )));
                                }
                            }
                        });
                    }
                    TunnelWorkspaceCmd::PushFile {
                        local_path,
                        remote_path,
                        overwrite,
                    } => {
                        let c = client.clone();
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            let label = format!("上传 -> {remote_path}");
                            let mut last_bucket = u64::MAX;
                            let res = c
                                .push_file(&local_path, remote_path.clone(), overwrite, |done, total| {
                                    let bucket = (done * 25).checked_div(total).unwrap_or(100);
                                    if bucket != last_bucket || done == total {
                                        last_bucket = bucket;
                                        let _ = p.send_event(RuntimeEvent::TunnelFileProgress {
                                            label: label.clone(),
                                            done,
                                            total,
                                        });
                                    }
                                })
                                .await;
                            match res {
                                Ok(sha) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFileFinished {
                                        ok: true,
                                        message: format!(
                                            "上传成功并完成 SHA-256 校验：{} ({}…)",
                                            remote_path,
                                            &sha[..16]
                                        ),
                                    });
                                }
                                Err(e) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFileFinished {
                                        ok: false,
                                        message: format!("上传失败：{e}"),
                                    });
                                }
                            }
                        });
                    }
                    TunnelWorkspaceCmd::PullFile {
                        remote_path,
                        local_path,
                    } => {
                        let c = client.clone();
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            let label = format!("下载 <- {remote_path}");
                            let mut last_bucket = u64::MAX;
                            let res = c
                                .pull_file(remote_path.clone(), &local_path, |done, total| {
                                    let bucket = (done * 25).checked_div(total).unwrap_or(100);
                                    if bucket != last_bucket || done == total {
                                        last_bucket = bucket;
                                        let _ = p.send_event(RuntimeEvent::TunnelFileProgress {
                                            label: label.clone(),
                                            done,
                                            total,
                                        });
                                    }
                                })
                                .await;
                            match res {
                                Ok(sha) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFileFinished {
                                        ok: true,
                                        message: format!(
                                            "下载成功并完成 SHA-256 校验：{} ({}…)",
                                            local_path.display(),
                                            &sha[..16]
                                        ),
                                    });
                                }
                                Err(e) => {
                                    let _ = p.send_event(RuntimeEvent::TunnelFileFinished {
                                        ok: false,
                                        message: format!("下载失败：{e}"),
                                    });
                                }
                            }
                        });
                    }
                }
            }
        }
    }

    if let Some(h) = socks5_handle.take() {
        h.stop();
    }
    for (_, fwd) in forwards {
        fwd.stop();
    }
    for (_, (mut w, t)) in pty_sessions {
        w.close().await;
        t.abort();
    }
    client.close();
    if owns_endpoint {
        endpoint.close().await;
    }
    Ok(end_reason)
}
