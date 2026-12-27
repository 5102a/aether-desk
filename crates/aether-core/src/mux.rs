//! Persistent local CLI connection multiplexer (OpenSSH `ControlMaster=auto` equivalent).
//!
//! Keeps a single warm `AetherEndpoint` + `TunnelClient` alive in a lightweight background
//! daemon with an automatic idle timeout (default 120s), serving subsequent `aether-viewer`
//! `info` / `exec` / `push` / `pull` CLI commands in **~2–5 ms** over a local Unix Domain Socket
//! (macOS/Linux, `0600` permissions) or cookie-authenticated loopback TCP socket (Windows).
//!
//! Background file transfers are tracked as durable service tasks (`tx-...`) with progress,
//! digest/error read-back, idempotent re-submission and explicit stop reporting.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aether_protocol::control::PathMode;
use aether_protocol::tunnel::{ExecEvent, ExecRequest, TunnelInfoResponse};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;
use tracing::debug;
#[cfg(unix)]
use tracing::info;

use crate::tunnel::TunnelClient;
use crate::CoreError;

const MAX_MUX_FRAME_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MuxRequest {
    Ping,
    Shutdown,
    Info,
    Exec {
        req: ExecRequest,
    },
    Push {
        local_path: String,
        remote_path: String,
        overwrite: bool,
    },
    Pull {
        remote_path: String,
        local_path: String,
    },
    /// Submit a background push task and return immediately with its durable task record.
    PushDetached {
        local_path: String,
        remote_path: String,
        overwrite: bool,
        request_key: Option<String>,
    },
    /// Submit a background pull task and return immediately with its durable task record.
    PullDetached {
        remote_path: String,
        local_path: String,
        request_key: Option<String>,
    },
    /// List all durable background transfer tasks owned by this service.
    Tasks,
    /// Read a single durable background transfer task by id.
    Task {
        task_id: String,
    },
    /// Cancel an active background transfer task.
    CancelTask {
        task_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MuxEvent {
    Pong {
        remote_id: String,
    },
    Info {
        remote_id: String,
        info: TunnelInfoResponse,
        path_mode: PathMode,
        rtt_ms: f32,
    },
    Exec(ExecEvent),
    FileProgress {
        done: u64,
        total: u64,
    },
    FileDone {
        digest_hex: String,
    },
    Error {
        permission_denied: bool,
        message: String,
    },
    TaskAccepted {
        task: MuxTaskRecord,
    },
    Tasks {
        service_id: String,
        tasks: Vec<MuxTaskRecord>,
    },
    Task {
        task: Option<MuxTaskRecord>,
    },
    TaskCanceled {
        task_id: String,
        canceled: bool,
        message: String,
        task: Option<MuxTaskRecord>,
    },
    Stopped {
        service_id: String,
        affected_tasks: Vec<MuxTaskRecord>,
    },
}

/// Direction of a background file transfer task.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferKind {
    Push,
    Pull,
}

impl TransferKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Push => "push",
            Self::Pull => "pull",
        }
    }
}

/// Lifecycle state of a background file transfer task.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    Queued,
    Running,
    Completed,
    Failed,
    Canceled,
    Interrupted,
}

impl TransferState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }
}

/// Durable record of a background transfer executed by the local mux service.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MuxTaskRecord {
    pub task_id: String,
    pub kind: TransferKind,
    pub local_path: String,
    pub remote_path: String,
    pub overwrite: bool,
    pub state: TransferState,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub digest_hex: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub permission_denied: bool,
    pub service_id: String,
    pub service_pid: u32,
    pub attempts: u32,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MuxTasksFile {
    version: u32,
    service_id: String,
    tasks: Vec<MuxTaskRecord>,
}

/// Persistence path for background transfer tasks belonging to a mux endpoint.
pub fn mux_tasks_path(endpoint_path: &Path) -> PathBuf {
    endpoint_path.with_extension("tasks.json")
}

/// Lock file path guarding single-instance mux daemon ownership.
pub fn mux_lock_path(endpoint_path: &Path) -> PathBuf {
    endpoint_path.with_extension("lock")
}

fn endpoint_is_live(endpoint_path: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::connect(endpoint_path).is_ok()
    }
    #[cfg(not(unix))]
    {
        let Ok(content) = std::fs::read_to_string(endpoint_path) else {
            return false;
        };
        let Some((port_s, _)) = content.trim().split_once(':') else {
            return false;
        };
        let Ok(port) = port_s.parse::<u16>() else {
            return false;
        };
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
    }
}

/// How long an unparseable/partially-written lock file is treated as held before reclaiming it.
const MUX_LOCK_UNPARSEABLE_GRACE: Duration = Duration::from_secs(30);

struct MuxLockOwner {
    pid: u32,
    token: Option<String>,
}

fn new_lock_token() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{}-{}", std::process::id(), nanos, seq)
}

fn parse_mux_lock_owner(content: &str) -> Option<MuxLockOwner> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(pid) = trimmed.parse::<u32>() {
        return Some(MuxLockOwner { pid, token: None });
    }
    let mut pid = None;
    let mut token = None;
    for line in trimmed.lines() {
        if let Some(value) = line.strip_prefix("pid=") {
            pid = value.trim().parse::<u32>().ok();
        } else if let Some(value) = line.strip_prefix("token=") {
            let value = value.trim();
            if !value.is_empty() {
                token = Some(value.to_string());
            }
        }
    }
    pid.map(|pid| MuxLockOwner { pid, token })
}

#[cfg(windows)]
fn process_is_alive(pid: u32) -> bool {
    use std::ffi::c_void;

    type Handle = *mut c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const ERROR_ACCESS_DENIED: u32 = 5;

    #[link(name = "kernel32")]
    extern "system" {
        #[link_name = "OpenProcess"]
        fn open_process(desired_access: u32, inherit_handle: i32, process_id: u32) -> Handle;
        #[link_name = "CloseHandle"]
        fn close_handle(handle: Handle) -> i32;
        #[link_name = "GetLastError"]
        fn get_last_error() -> u32;
    }

    if pid == 0 {
        return false;
    }
    // SAFETY: `OpenProcess` returns either a valid handle or null; a non-null handle is closed
    // before returning and `GetLastError` is read immediately after the failed call.
    unsafe {
        let handle = open_process(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !handle.is_null() {
            let _ = close_handle(handle);
            return true;
        }
        get_last_error() == ERROR_ACCESS_DENIED
    }
}

#[cfg(unix)]
fn process_is_alive(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }

    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // SAFETY: signal 0 performs only existence/permission probing and never delivers a signal.
    let rc = unsafe { kill(pid as i32, 0) };
    if rc == 0 {
        true
    } else {
        // EPERM means the process exists but belongs to another user; ESRCH means it is gone.
        std::io::Error::last_os_error().raw_os_error() == Some(1)
    }
}

#[cfg(not(any(windows, unix)))]
fn process_is_alive(_pid: u32) -> bool {
    true
}

fn mux_lock_is_stale(lock_path: &Path, content: &str) -> bool {
    match parse_mux_lock_owner(content) {
        Some(owner) => !process_is_alive(owner.pid),
        None => {
            let Ok(meta) = std::fs::metadata(lock_path) else {
                return true;
            };
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            SystemTime::now()
                .duration_since(modified)
                .map(|age| age >= MUX_LOCK_UNPARSEABLE_GRACE)
                .unwrap_or(false)
        }
    }
}

/// Exclusive ownership token for a mux daemon endpoint. Dropping it removes the lock file only
/// when the file still carries this owner's token.
pub struct MuxDaemonLock {
    path: PathBuf,
    token: String,
}

impl MuxDaemonLock {
    /// Acquire the endpoint lock. Returns `Ok(None)` when another live daemon already owns it.
    pub fn try_acquire(endpoint_path: &Path) -> Result<Option<Self>, CoreError> {
        let lock_path = mux_lock_path(endpoint_path);
        let token = new_lock_token();
        let content = format!(
            "v1\npid={}\ncreated={}\ntoken={}\n",
            std::process::id(),
            now_secs(),
            token
        );
        for _attempt in 0..3 {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut file) => {
                    if let Err(e) = file
                        .write_all(content.as_bytes())
                        .and_then(|_| file.sync_all())
                    {
                        let _ = std::fs::remove_file(&lock_path);
                        return Err(CoreError::Io(e));
                    }
                    return Ok(Some(Self {
                        path: lock_path,
                        token,
                    }));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if endpoint_is_live(endpoint_path) {
                        return Ok(None);
                    }
                    let existing = std::fs::read_to_string(&lock_path).unwrap_or_default();
                    if !mux_lock_is_stale(&lock_path, &existing) {
                        return Ok(None);
                    }
                    let current = std::fs::read_to_string(&lock_path).unwrap_or_default();
                    if current != existing {
                        continue;
                    }
                    let _ = std::fs::remove_file(&lock_path);
                    let _ = std::fs::remove_file(endpoint_path);
                    continue;
                }
                Err(e) => return Err(CoreError::Io(e)),
            }
        }
        Err(CoreError::Tunnel(format!(
            "unable to acquire mux daemon lock: {}",
            lock_path.display()
        )))
    }
}

impl Drop for MuxDaemonLock {
    fn drop(&mut self) {
        let Ok(current) = std::fs::read_to_string(&self.path) else {
            return;
        };
        if parse_mux_lock_owner(&current)
            .and_then(|owner| owner.token)
            .as_deref()
            == Some(self.token.as_str())
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn short_service_id() -> String {
    let seed = format!(
        "mux:{}:{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    format!("mux-{}", crate::app_config::short_id(&seed))
}

/// Maximum number of terminal background-task records retained in memory and in the journal.
/// Active (queued/running) tasks are never evicted.
pub const MAX_RETAINED_TERMINAL_TASKS: usize = 256;

fn prune_terminal_tasks(map: &mut HashMap<String, MuxTaskRecord>, limit: usize) -> bool {
    let mut terminal: Vec<(u64, String)> = map
        .values()
        .filter(|task| task.state.is_terminal())
        .map(|task| (task.updated_at_unix, task.task_id.clone()))
        .collect();
    if terminal.len() <= limit {
        return false;
    }
    terminal.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let remove_count = terminal.len() - limit;
    for (_, task_id) in terminal.into_iter().take(remove_count) {
        map.remove(&task_id);
    }
    true
}

/// Shared durable registry of background transfer tasks for a mux daemon.
#[derive(Clone)]
pub struct MuxTaskRegistry {
    service_id: String,
    tasks_file: PathBuf,
    tasks: Arc<Mutex<HashMap<String, MuxTaskRecord>>>,
    aborts: Arc<Mutex<HashMap<String, tokio::task::AbortHandle>>>,
    persist_lock: Arc<Mutex<()>>,
    terminal_limit: usize,
}

impl MuxTaskRegistry {
    pub fn new(endpoint_path: &Path) -> Self {
        Self::new_with_terminal_limit(endpoint_path, MAX_RETAINED_TERMINAL_TASKS)
    }

    fn new_with_terminal_limit(endpoint_path: &Path, terminal_limit: usize) -> Self {
        let tasks_file = mux_tasks_path(endpoint_path);
        let service_id = short_service_id();
        let mut tasks = HashMap::new();
        let mut recovered = false;
        if let Ok(raw) = std::fs::read_to_string(&tasks_file) {
            if let Ok(file) = serde_json::from_str::<MuxTasksFile>(&raw) {
                for mut task in file.tasks {
                    if !task.state.is_terminal() {
                        task.state = TransferState::Interrupted;
                        task.error = Some(
                            "service exited before the transfer completed; task state recovered from journal"
                                .into(),
                        );
                        task.updated_at_unix = now_secs();
                        recovered = true;
                    }
                    tasks.insert(task.task_id.clone(), task);
                }
            }
        }
        let pruned = prune_terminal_tasks(&mut tasks, terminal_limit);
        let reg = Self {
            service_id,
            tasks_file,
            tasks: Arc::new(Mutex::new(tasks)),
            aborts: Arc::new(Mutex::new(HashMap::new())),
            persist_lock: Arc::new(Mutex::new(())),
            terminal_limit,
        };
        if recovered || pruned {
            reg.persist();
        }
        reg
    }

    pub fn service_id(&self) -> String {
        self.service_id.clone()
    }

    pub fn list(&self) -> Vec<MuxTaskRecord> {
        let Ok(map) = self.tasks.lock() else {
            return Vec::new();
        };
        let mut out: Vec<_> = map.values().cloned().collect();
        drop(map);
        out.sort_by(|a, b| {
            a.created_at_unix
                .cmp(&b.created_at_unix)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        out
    }

    pub fn get(&self, task_id: &str) -> Option<MuxTaskRecord> {
        self.tasks.lock().ok()?.get(task_id).cloned()
    }

    pub fn active_count(&self) -> usize {
        self.tasks
            .lock()
            .map(|map| map.values().filter(|t| !t.state.is_terminal()).count())
            .unwrap_or(0)
    }

    fn persist(&self) {
        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let _persist_guard = self
            .persist_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Ok(mut map) = self.tasks.lock() else {
            return;
        };
        let _ = prune_terminal_tasks(&mut map, self.terminal_limit);
        let mut tasks: Vec<_> = map.values().cloned().collect();
        drop(map);
        tasks.sort_by(|a, b| {
            a.created_at_unix
                .cmp(&b.created_at_unix)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        let payload = MuxTasksFile {
            version: 1,
            service_id: self.service_id.clone(),
            tasks,
        };
        let Ok(json) = serde_json::to_string_pretty(&payload) else {
            return;
        };
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut tmp_os = self.tasks_file.clone().into_os_string();
        tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
        let tmp = PathBuf::from(tmp_os);
        let write_result = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            drop(file);
            match std::fs::rename(&tmp, &self.tasks_file) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let fallback = std::fs::write(&self.tasks_file, json.as_bytes());
                    let _ = std::fs::remove_file(&tmp);
                    fallback
                }
            }
        })();
        if write_result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn build_record(
        &self,
        task_id: String,
        kind: TransferKind,
        local_path: String,
        remote_path: String,
        overwrite: bool,
        now: u64,
    ) -> MuxTaskRecord {
        MuxTaskRecord {
            task_id,
            kind,
            local_path,
            remote_path,
            overwrite,
            state: TransferState::Queued,
            done_bytes: 0,
            total_bytes: 0,
            digest_hex: None,
            error: None,
            permission_denied: false,
            service_id: self.service_id.clone(),
            service_pid: std::process::id(),
            attempts: 1,
            created_at_unix: now,
            updated_at_unix: now,
        }
    }

    /// Register an idempotent background task. Re-submitting the same transfer with an explicit
    /// non-empty request key returns the existing task with `created == false` and does not
    /// relaunch it. Calls without a key always create a fresh task.
    pub fn register_idempotent(
        &self,
        kind: TransferKind,
        local_path: String,
        remote_path: String,
        overwrite: bool,
        request_key: Option<&str>,
    ) -> (MuxTaskRecord, bool) {
        let key = request_key.map(str::trim).unwrap_or("");
        if key.is_empty() {
            let record = self.register_unique(kind, local_path, remote_path, overwrite);
            return (record, true);
        }
        let fingerprint = format!(
            "{}|{}|{}|{}|{}",
            kind.as_str(),
            local_path,
            remote_path,
            overwrite,
            key
        );
        let digest = blake3::hash(fingerprint.as_bytes()).to_hex();
        let task_id = format!("tx-{}", &digest.as_str()[..16]);
        let mut map = self
            .tasks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(existing) = map.get(&task_id) {
            return (existing.clone(), false);
        }
        let record = self.build_record(
            task_id.clone(),
            kind,
            local_path,
            remote_path,
            overwrite,
            now_secs(),
        );
        map.insert(task_id, record.clone());
        prune_terminal_tasks(&mut map, self.terminal_limit);
        drop(map);
        self.persist();
        (record, true)
    }

    /// Register a fresh non-deduplicated task (used by synchronous CLI push/pull commands and
    /// unkeyed background submissions).
    pub fn register_unique(
        &self,
        kind: TransferKind,
        local_path: String,
        remote_path: String,
        overwrite: bool,
    ) -> MuxTaskRecord {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seed = format!(
            "{}|{}|{}|{}|{}|{}|{}",
            kind.as_str(),
            local_path,
            remote_path,
            overwrite,
            std::process::id(),
            nanos,
            seq
        );
        let digest = blake3::hash(seed.as_bytes()).to_hex();
        let task_id = format!("tx-{}", &digest.as_str()[..16]);
        let record = self.build_record(
            task_id.clone(),
            kind,
            local_path,
            remote_path,
            overwrite,
            now_secs(),
        );
        if let Ok(mut map) = self.tasks.lock() {
            map.insert(task_id, record.clone());
            prune_terminal_tasks(&mut map, self.terminal_limit);
        }
        self.persist();
        record
    }

    pub fn track_abort(&self, task_id: &str, handle: tokio::task::AbortHandle) {
        if let Ok(mut aborts) = self.aborts.lock() {
            aborts.insert(task_id.to_string(), handle);
        }
    }

    fn mark_running(&self, task_id: &str) {
        if let Ok(mut map) = self.tasks.lock() {
            if let Some(task) = map.get_mut(task_id) {
                task.state = TransferState::Running;
                task.updated_at_unix = now_secs();
            }
        }
        self.persist();
    }

    fn update_progress(&self, task_id: &str, done: u64, total: u64) {
        let mut should_persist = false;
        if let Ok(mut map) = self.tasks.lock() {
            if let Some(task) = map.get_mut(task_id) {
                let old_pct = (task.done_bytes * 100).checked_div(task.total_bytes);
                task.done_bytes = done;
                task.total_bytes = total;
                task.updated_at_unix = now_secs();
                let new_pct = (done * 100).checked_div(total);
                should_persist = old_pct != new_pct;
            }
        }
        if should_persist {
            self.persist();
        }
    }

    fn finish_success(&self, task_id: &str, digest_hex: &str) {
        let mut persist = false;
        if let Ok(mut map) = self.tasks.lock() {
            if let Some(task) = map.get_mut(task_id) {
                if !task.state.is_terminal() {
                    task.state = TransferState::Completed;
                    task.digest_hex = Some(digest_hex.to_string());
                    task.error = None;
                    task.permission_denied = false;
                    if task.total_bytes > 0 {
                        task.done_bytes = task.total_bytes;
                    }
                    task.updated_at_unix = now_secs();
                    persist = true;
                }
            }
        }
        if persist {
            self.persist();
        }
    }

    fn finish_error(&self, task_id: &str, err: &CoreError) {
        let mut persist = false;
        if let Ok(mut map) = self.tasks.lock() {
            if let Some(task) = map.get_mut(task_id) {
                if !task.state.is_terminal() {
                    task.state = TransferState::Failed;
                    task.error = Some(err.to_string());
                    task.permission_denied = matches!(err, CoreError::PermissionDenied(_));
                    task.updated_at_unix = now_secs();
                    persist = true;
                }
            }
        }
        if persist {
            self.persist();
        }
    }

    /// Cancel an active task. Returns `(canceled, message, updated_record)`.
    pub fn cancel(&self, task_id: &str) -> (bool, String, Option<MuxTaskRecord>) {
        let (result, abort) = {
            let Ok(mut map) = self.tasks.lock() else {
                return (false, "task registry lock poisoned".into(), None);
            };
            let Some(task) = map.get_mut(task_id) else {
                return (false, format!("task '{task_id}' not found"), None);
            };
            if task.state.is_terminal() {
                return (
                    false,
                    format!("task '{task_id}' is already {}", task.state.as_str()),
                    Some(task.clone()),
                );
            }
            task.state = TransferState::Canceled;
            task.error = Some("canceled by local request".into());
            task.updated_at_unix = now_secs();
            let rec = task.clone();
            let abort = self
                .aborts
                .lock()
                .ok()
                .and_then(|mut aborts| aborts.remove(task_id));
            ((true, "canceled".to_string(), Some(rec)), abort)
        };
        if let Some(handle) = abort {
            handle.abort();
        }
        self.persist();
        result
    }

    /// Mark every active task interrupted after aborting its worker, returning those tasks so a
    /// stopping service can report exactly what was affected.
    pub fn interrupt_all(&self) -> Vec<MuxTaskRecord> {
        let mut affected = Vec::new();
        if let Ok(mut map) = self.tasks.lock() {
            let now = now_secs();
            for task in map.values_mut() {
                if !task.state.is_terminal() {
                    task.state = TransferState::Interrupted;
                    task.error = Some("service stopped before the transfer completed".to_string());
                    task.updated_at_unix = now;
                    affected.push(task.clone());
                }
            }
        }
        let handles: Vec<_> = self
            .aborts
            .lock()
            .map(|mut aborts| aborts.drain().map(|(_, handle)| handle).collect())
            .unwrap_or_default();
        for handle in handles {
            handle.abort();
        }
        affected.sort_by(|a, b| {
            a.created_at_unix
                .cmp(&b.created_at_unix)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        if !affected.is_empty() {
            self.persist();
        }
        affected
    }
}

/// Read the persisted task journal directly (used by CLI queries when the mux daemon is stopped).
pub fn read_persisted_mux_tasks(endpoint_path: &Path) -> Option<(String, Vec<MuxTaskRecord>)> {
    let raw = std::fs::read_to_string(mux_tasks_path(endpoint_path)).ok()?;
    let file: MuxTasksFile = serde_json::from_str(&raw).ok()?;
    let mut tasks = Vec::with_capacity(file.tasks.len());
    for mut task in file.tasks {
        if !task.state.is_terminal() {
            task.state = TransferState::Interrupted;
            if task.error.is_none() {
                task.error = Some("service stopped before the transfer completed".into());
            }
        }
        tasks.push(task);
    }
    tasks.sort_by(|a, b| {
        a.created_at_unix
            .cmp(&b.created_at_unix)
            .then_with(|| a.task_id.cmp(&b.task_id))
    });
    Some((file.service_id, tasks))
}

/// Compute a deterministic, collision-resistant per-target local mux endpoint path.
///
/// On Unix, always uses a short path under `/tmp` (`<= 40` bytes, safely well below macOS's
/// 104-byte `sockaddr_un.sun_path` kernel limit even when `$TMPDIR` is deeply nested) with
/// owner-only `0600` socket permissions.
pub fn mux_endpoint_path(key_material: &str) -> PathBuf {
    let hash = blake3::hash(key_material.as_bytes()).to_hex();
    let short = &hash.as_str()[..12];
    #[cfg(unix)]
    {
        let user_tag = std::env::var("USER").unwrap_or_else(|_| "u".into());
        let safe_user: String = user_tag
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(10)
            .collect();
        let dir = if Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        dir.join(format!("amux-{safe_user}-{short}.sock"))
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join(format!("amux-{short}.port"))
    }
}

async fn write_mux_msg<W, T>(writer: &mut W, msg: &T) -> Result<(), CoreError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let payload = postcard::to_stdvec(msg)
        .map_err(|e| CoreError::Tunnel(format!("mux encode error: {e}")))?;
    let len = payload.len() as u32;
    writer.write_all(&len.to_le_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_mux_msg<R, T>(reader: &mut R) -> Result<Option<T>, CoreError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(CoreError::Io(e)),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_MUX_FRAME_BYTES {
        return Err(CoreError::Tunnel(format!(
            "invalid mux frame length: {len}"
        )));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    let msg = postcard::from_bytes(&buf)
        .map_err(|e| CoreError::Tunnel(format!("mux decode error: {e}")))?;
    Ok(Some(msg))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

struct ActiveRequestGuard {
    active: Arc<AtomicUsize>,
    last_activity: Arc<AtomicU64>,
}

impl ActiveRequestGuard {
    fn enter(active: Arc<AtomicUsize>, last_activity: Arc<AtomicU64>) -> Self {
        active.fetch_add(1, Ordering::AcqRel);
        last_activity.store(now_secs(), Ordering::Relaxed);
        Self {
            active,
            last_activity,
        }
    }
}

impl Drop for ActiveRequestGuard {
    fn drop(&mut self) {
        self.last_activity.store(now_secs(), Ordering::Relaxed);
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Serve a persistent local mux daemon backed by a live `TunnelClient` until `idle_timeout`
/// elapses without active or new requests, a `Shutdown` request arrives, or the remote tunnel closes.
pub async fn serve_mux_daemon(
    endpoint_path: &Path,
    client: TunnelClient,
    idle_timeout: Duration,
) -> Result<(), CoreError> {
    let Some(lock) = MuxDaemonLock::try_acquire(endpoint_path)? else {
        debug!("another live mux daemon already owns this endpoint; leaving it untouched");
        return Ok(());
    };
    serve_mux_daemon_with_lock(endpoint_path, client, idle_timeout, lock).await
}

/// Serve a mux daemon using an already-acquired single-instance lock.
pub async fn serve_mux_daemon_with_lock(
    endpoint_path: &Path,
    client: TunnelClient,
    idle_timeout: Duration,
    lock: MuxDaemonLock,
) -> Result<(), CoreError> {
    let registry = MuxTaskRegistry::new(endpoint_path);
    serve_mux_daemon_with_registry(endpoint_path, client, idle_timeout, lock, registry).await
}

async fn serve_mux_daemon_with_registry(
    endpoint_path: &Path,
    client: TunnelClient,
    idle_timeout: Duration,
    _lock: MuxDaemonLock,
    registry: MuxTaskRegistry,
) -> Result<(), CoreError> {
    let last_activity = Arc::new(AtomicU64::new(now_secs()));
    let active_requests = Arc::new(AtomicUsize::new(0));
    let shutdown_notify = Arc::new(Notify::new());

    #[cfg(unix)]
    {
        if endpoint_path.exists() {
            let _ = std::fs::remove_file(endpoint_path);
        }
        let listener = tokio::net::UnixListener::bind(endpoint_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(endpoint_path, std::fs::Permissions::from_mode(0o600));
        }
        info!(socket = %endpoint_path.display(), "started AetherDesk local mux daemon");

        let idle_secs = idle_timeout.as_secs().max(10);
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                _ = client.closed() => {
                    debug!("remote tunnel closed; shutting down mux daemon");
                    break;
                }
                _ = shutdown_notify.notified() => {
                    debug!("received Shutdown request; shutting down mux daemon");
                    break;
                }
                _ = tick.tick() => {
                    if active_requests.load(Ordering::Acquire) == 0
                        && registry.active_count() == 0
                    {
                        let idle = now_secs().saturating_sub(last_activity.load(Ordering::Relaxed));
                        if idle >= idle_secs {
                            debug!(idle, "mux daemon idle timeout reached");
                            break;
                        }
                    }
                }
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let guard = ActiveRequestGuard::enter(
                        Arc::clone(&active_requests),
                        Arc::clone(&last_activity),
                    );
                    let c = client.clone();
                    let act = Arc::clone(&last_activity);
                    let shut = Arc::clone(&shutdown_notify);
                    let reg = registry.clone();
                    tokio::spawn(async move {
                        let _guard = guard;
                        let _ = handle_mux_conn(stream, c, act, shut, reg).await;
                    });
                }
            }
        }
        let _ = std::fs::remove_file(endpoint_path);
        Ok(())
    }

    #[cfg(not(unix))]
    {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let crypto = crate::bulk_tcp::generate_bulk_crypto()?;
        let cookie = crypto.session_token;
        let cookie_hex: String = cookie.iter().map(|b| format!("{b:02x}")).collect();
        std::fs::write(endpoint_path, format!("{port}:{cookie_hex}"))?;

        let idle_secs = idle_timeout.as_secs().max(10);
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                _ = client.closed() => break,
                _ = shutdown_notify.notified() => break,
                _ = tick.tick() => {
                    if active_requests.load(Ordering::Acquire) == 0
                        && registry.active_count() == 0
                    {
                        let idle = now_secs().saturating_sub(last_activity.load(Ordering::Relaxed));
                        if idle >= idle_secs {
                            break;
                        }
                    }
                }
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break };
                    let _ = stream.set_nodelay(true);
                    let guard = ActiveRequestGuard::enter(
                        Arc::clone(&active_requests),
                        Arc::clone(&last_activity),
                    );
                    let c = client.clone();
                    let act = Arc::clone(&last_activity);
                    let shut = Arc::clone(&shutdown_notify);
                    let reg = registry.clone();
                    tokio::spawn(async move {
                        let _guard = guard;
                        let mut got_cookie = [0u8; 16];
                        if stream.read_exact(&mut got_cookie).await.is_err() || got_cookie != cookie {
                            return;
                        }
                        act.store(now_secs(), Ordering::Relaxed);
                        let _ = handle_mux_conn(stream, c, act, shut, reg).await;
                    });
                }
            }
        }
        let _ = registry.interrupt_all();
        let _ = std::fs::remove_file(endpoint_path);
        Ok(())
    }
}

async fn handle_mux_conn<S>(
    mut stream: S,
    client: TunnelClient,
    last_activity: Arc<AtomicU64>,
    shutdown_notify: Arc<Notify>,
    registry: MuxTaskRegistry,
) -> Result<(), CoreError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Some(req) = read_mux_msg::<_, MuxRequest>(&mut stream).await? else {
        return Ok(());
    };
    last_activity.store(now_secs(), Ordering::Relaxed);

    match req {
        MuxRequest::Ping => {
            write_mux_msg(
                &mut stream,
                &MuxEvent::Pong {
                    remote_id: client.remote_id().to_string(),
                },
            )
            .await?;
        }
        MuxRequest::Shutdown => {
            let service_id = registry.service_id();
            let _ = write_mux_msg(
                &mut stream,
                &MuxEvent::Pong {
                    remote_id: client.remote_id().to_string(),
                },
            )
            .await;
            let affected_tasks = registry.interrupt_all();
            let _ = write_mux_msg(
                &mut stream,
                &MuxEvent::Stopped {
                    service_id,
                    affected_tasks,
                },
            )
            .await;
            shutdown_notify.notify_waiters();
        }
        MuxRequest::Tasks => {
            write_mux_msg(
                &mut stream,
                &MuxEvent::Tasks {
                    service_id: registry.service_id(),
                    tasks: registry.list(),
                },
            )
            .await?;
        }
        MuxRequest::Task { task_id } => {
            write_mux_msg(
                &mut stream,
                &MuxEvent::Task {
                    task: registry.get(&task_id),
                },
            )
            .await?;
        }
        MuxRequest::CancelTask { task_id } => {
            let (canceled, message, task) = registry.cancel(&task_id);
            write_mux_msg(
                &mut stream,
                &MuxEvent::TaskCanceled {
                    task_id,
                    canceled,
                    message,
                    task,
                },
            )
            .await?;
        }
        MuxRequest::PushDetached {
            local_path,
            remote_path,
            overwrite,
            request_key,
        } => {
            let (record, created) = registry.register_idempotent(
                TransferKind::Push,
                local_path.clone(),
                remote_path.clone(),
                overwrite,
                request_key.as_deref(),
            );
            if created {
                registry.mark_running(&record.task_id);
                let handle = spawn_transfer(
                    registry.clone(),
                    client.clone(),
                    TransferKind::Push,
                    local_path,
                    remote_path,
                    overwrite,
                    record.task_id.clone(),
                    None,
                    Arc::clone(&last_activity),
                );
                registry.track_abort(&record.task_id, handle.abort_handle());
            }
            let task = registry.get(&record.task_id).unwrap_or(record);
            write_mux_msg(&mut stream, &MuxEvent::TaskAccepted { task }).await?;
        }
        MuxRequest::PullDetached {
            remote_path,
            local_path,
            request_key,
        } => {
            let (record, created) = registry.register_idempotent(
                TransferKind::Pull,
                local_path.clone(),
                remote_path.clone(),
                true,
                request_key.as_deref(),
            );
            if created {
                registry.mark_running(&record.task_id);
                let handle = spawn_transfer(
                    registry.clone(),
                    client.clone(),
                    TransferKind::Pull,
                    local_path,
                    remote_path,
                    true,
                    record.task_id.clone(),
                    None,
                    Arc::clone(&last_activity),
                );
                registry.track_abort(&record.task_id, handle.abort_handle());
            }
            let task = registry.get(&record.task_id).unwrap_or(record);
            write_mux_msg(&mut stream, &MuxEvent::TaskAccepted { task }).await?;
        }
        MuxRequest::Info => match client.info().await {
            Ok(info) => {
                let metrics = client.link_metrics();
                write_mux_msg(
                    &mut stream,
                    &MuxEvent::Info {
                        remote_id: client.remote_id().to_string(),
                        info,
                        path_mode: metrics.path_mode,
                        rtt_ms: metrics.rtt_ms,
                    },
                )
                .await?;
            }
            Err(e) => {
                write_mux_msg(&mut stream, &error_to_mux_event(&e)).await?;
            }
        },
        MuxRequest::Exec { req } => {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ExecEvent>();
            let client_c = client.clone();
            let exec_task = tokio::spawn(async move {
                client_c
                    .exec_streaming(req, |ev| {
                        let _ = tx.send(ev);
                    })
                    .await
            });
            while let Some(ev) = rx.recv().await {
                last_activity.store(now_secs(), Ordering::Relaxed);
                if write_mux_msg(&mut stream, &MuxEvent::Exec(ev))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            match exec_task.await {
                Ok(Ok(_code)) => {}
                Ok(Err(e)) => {
                    let _ = write_mux_msg(&mut stream, &error_to_mux_event(&e)).await;
                }
                Err(je) => {
                    let _ = write_mux_msg(
                        &mut stream,
                        &MuxEvent::Error {
                            permission_denied: false,
                            message: format!("mux exec task panicked: {je}"),
                        },
                    )
                    .await;
                }
            }
        }
        MuxRequest::Push {
            local_path,
            remote_path,
            overwrite,
        } => {
            let record = registry.register_unique(
                TransferKind::Push,
                local_path.clone(),
                remote_path.clone(),
                overwrite,
            );
            registry.mark_running(&record.task_id);
            let (tx, mut rx) = tokio::sync::mpsc::channel::<(u64, u64)>(16);
            let transfer_task = spawn_transfer(
                registry.clone(),
                client.clone(),
                TransferKind::Push,
                local_path,
                remote_path,
                overwrite,
                record.task_id.clone(),
                Some(tx),
                Arc::clone(&last_activity),
            );
            registry.track_abort(&record.task_id, transfer_task.abort_handle());
            while let Some((done, total)) = rx.recv().await {
                if write_mux_msg(&mut stream, &MuxEvent::FileProgress { done, total })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            match transfer_task.await {
                Ok(Ok(digest_hex)) => {
                    let _ = write_mux_msg(&mut stream, &MuxEvent::FileDone { digest_hex }).await;
                }
                Ok(Err(e)) => {
                    let _ = write_mux_msg(&mut stream, &error_to_mux_event(&e)).await;
                }
                Err(je) => {
                    let _ = write_mux_msg(
                        &mut stream,
                        &MuxEvent::Error {
                            permission_denied: false,
                            message: format!("mux push task panicked: {je}"),
                        },
                    )
                    .await;
                }
            }
        }
        MuxRequest::Pull {
            remote_path,
            local_path,
        } => {
            let record = registry.register_unique(
                TransferKind::Pull,
                local_path.clone(),
                remote_path.clone(),
                true,
            );
            registry.mark_running(&record.task_id);
            let (tx, mut rx) = tokio::sync::mpsc::channel::<(u64, u64)>(16);
            let transfer_task = spawn_transfer(
                registry.clone(),
                client.clone(),
                TransferKind::Pull,
                local_path,
                remote_path,
                true,
                record.task_id.clone(),
                Some(tx),
                Arc::clone(&last_activity),
            );
            registry.track_abort(&record.task_id, transfer_task.abort_handle());
            while let Some((done, total)) = rx.recv().await {
                if write_mux_msg(&mut stream, &MuxEvent::FileProgress { done, total })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            match transfer_task.await {
                Ok(Ok(digest_hex)) => {
                    let _ = write_mux_msg(&mut stream, &MuxEvent::FileDone { digest_hex }).await;
                }
                Ok(Err(e)) => {
                    let _ = write_mux_msg(&mut stream, &error_to_mux_event(&e)).await;
                }
                Err(je) => {
                    let _ = write_mux_msg(
                        &mut stream,
                        &MuxEvent::Error {
                            permission_denied: false,
                            message: format!("mux pull task panicked: {je}"),
                        },
                    )
                    .await;
                }
            }
        }
    }

    last_activity.store(now_secs(), Ordering::Relaxed);
    Ok(())
}

// reason: background transfer worker carries paths, task identity and progress sink
#[allow(clippy::too_many_arguments)]
fn spawn_transfer(
    registry: MuxTaskRegistry,
    client: TunnelClient,
    kind: TransferKind,
    local_path: String,
    remote_path: String,
    overwrite: bool,
    task_id: String,
    progress_tx: Option<tokio::sync::mpsc::Sender<(u64, u64)>>,
    last_activity: Arc<AtomicU64>,
) -> tokio::task::JoinHandle<Result<String, CoreError>> {
    tokio::spawn(async move {
        let mut last_pct = 101u64;
        let mut on_progress = |done: u64, total: u64| {
            registry.update_progress(&task_id, done, total);
            last_activity.store(now_secs(), Ordering::Relaxed);
            let pct = (done * 100).checked_div(total).unwrap_or(100);
            if pct != last_pct && (pct == 100 || pct.is_multiple_of(10)) {
                last_pct = pct;
                if let Some(tx) = &progress_tx {
                    let _ = tx.try_send((done, total));
                }
            }
        };
        let result = match kind {
            TransferKind::Push => {
                client
                    .push_file(
                        Path::new(&local_path),
                        remote_path,
                        overwrite,
                        &mut on_progress,
                    )
                    .await
            }
            TransferKind::Pull => {
                client
                    .pull_file(remote_path, Path::new(&local_path), &mut on_progress)
                    .await
            }
        };
        match &result {
            Ok(digest) => registry.finish_success(&task_id, digest),
            Err(e) => registry.finish_error(&task_id, e),
        }
        result
    })
}

fn error_to_mux_event(err: &CoreError) -> MuxEvent {
    match err {
        CoreError::PermissionDenied(m) => MuxEvent::Error {
            permission_denied: true,
            message: m.clone(),
        },
        other => MuxEvent::Error {
            permission_denied: false,
            message: other.to_string(),
        },
    }
}

/// Send a single `MuxRequest` to a running local mux daemon and stream every `MuxEvent` callback.
/// Returns `Ok(true)` if the daemon was reachable and processed the request, or `Ok(false)` if no
/// mux daemon is currently listening at `endpoint_path`.
pub async fn send_mux_request(
    endpoint_path: &Path,
    req: &MuxRequest,
    mut on_event: impl FnMut(MuxEvent),
) -> Result<bool, CoreError> {
    #[cfg(unix)]
    {
        let Ok(mut stream) = tokio::net::UnixStream::connect(endpoint_path).await else {
            return Ok(false);
        };
        write_mux_msg(&mut stream, req).await?;
        while let Some(ev) = read_mux_msg::<_, MuxEvent>(&mut stream).await? {
            on_event(ev);
        }
        Ok(true)
    }

    #[cfg(not(unix))]
    {
        let Ok(content) = std::fs::read_to_string(endpoint_path) else {
            return Ok(false);
        };
        let Some((port_s, hex_cookie)) = content.trim().split_once(':') else {
            return Ok(false);
        };
        let Ok(port) = port_s.parse::<u16>() else {
            return Ok(false);
        };
        if hex_cookie.len() != 32 {
            return Ok(false);
        }
        let mut cookie = [0u8; 16];
        for i in 0..16 {
            let Ok(b) = u8::from_str_radix(&hex_cookie[i * 2..i * 2 + 2], 16) else {
                return Ok(false);
            };
            cookie[i] = b;
        }
        let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else {
            return Ok(false);
        };
        let _ = stream.set_nodelay(true);
        stream.write_all(&cookie).await?;
        write_mux_msg(&mut stream, req).await?;
        while let Some(ev) = read_mux_msg::<_, MuxEvent>(&mut stream).await? {
            on_event(ev);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::RwLock;

    use aether_protocol::tunnel::TunnelCapabilities;
    use aether_transport::iroh_backend::AetherEndpoint;
    use aether_transport::session::TransportConfig;
    use aether_transport::SecretKey;

    use super::*;
    use crate::tunnel::{serve_tunnel_connection, TunnelHostContext};

    #[tokio::test]
    async fn mux_daemon_serves_ping_info_exec_and_clean_shutdown() {
        let client_key = SecretKey::generate();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg
            .allowed_peer_ids
            .push(client_key.public().to_string());

        let host_ep = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();

        let mut acl = crate::peer_acl::PeerAcl::default();
        acl.insert(
            &client_ep.endpoint_id().to_string().to_ascii_lowercase(),
            crate::protocol::tunnel::PeerPermissions::default(),
            None,
        );
        let ctx = TunnelHostContext::new(
            "mux-test-host",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_peer_acl(Arc::new(RwLock::new(acl)));
        let host_bg = host_ep.clone();
        tokio::spawn(async move {
            if let Ok(conn) = host_bg.accept_authorized().await {
                if conn.is_tunnel() {
                    serve_tunnel_connection(conn, ctx).await;
                }
            }
        });

        let conn = client_ep
            .connect_tunnel(host_ep.endpoint_addr())
            .await
            .unwrap();
        let client = TunnelClient::new(conn);

        let endpoint_path =
            mux_endpoint_path(&format!("unit-test-{}-{}", std::process::id(), now_secs()));
        let path_srv = endpoint_path.clone();
        let client_srv = client.clone();
        let srv_task = tokio::spawn(async move {
            serve_mux_daemon(&path_srv, client_srv, Duration::from_secs(30)).await
        });

        // Wait briefly for mux listener to bind.
        let mut pong_seen = false;
        for _ in 0..40 {
            if send_mux_request(&endpoint_path, &MuxRequest::Ping, |ev| {
                if matches!(ev, MuxEvent::Pong { .. }) {
                    pong_seen = true;
                }
            })
            .await
            .unwrap()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(pong_seen, "mux daemon must answer Ping");

        let mut got_info = false;
        assert!(send_mux_request(&endpoint_path, &MuxRequest::Info, |ev| {
            if let MuxEvent::Info { info, .. } = ev {
                assert_eq!(info.device_name, "mux-test-host");
                got_info = true;
            }
        })
        .await
        .unwrap());
        assert!(got_info);

        let mut exec_out = String::new();
        let mut exec_code = None;
        assert!(send_mux_request(
            &endpoint_path,
            &MuxRequest::Exec {
                req: ExecRequest {
                    command: "echo mux_ok".into(),
                    args: vec![],
                    cwd: None,
                },
            },
            |ev| match ev {
                MuxEvent::Exec(ExecEvent::Stdout(b)) => {
                    exec_out.push_str(&String::from_utf8_lossy(&b));
                }
                MuxEvent::Exec(ExecEvent::Exit { code, .. }) => exec_code = Some(code),
                _ => {}
            }
        )
        .await
        .unwrap());
        assert_eq!(exec_code, Some(0));
        assert!(exec_out.contains("mux_ok"));

        assert!(
            send_mux_request(&endpoint_path, &MuxRequest::Shutdown, |_| {})
                .await
                .unwrap()
        );
        srv_task.await.unwrap().unwrap();

        client.close();
        host_ep.close().await;
        client_ep.close().await;
    }

    #[tokio::test]
    async fn mux_background_transfer_is_idempotent_queryable_and_reports_stop_impact() {
        let client_key = SecretKey::generate();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg
            .allowed_peer_ids
            .push(client_key.public().to_string());

        let host_ep = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();
        let mut acl = crate::peer_acl::PeerAcl::default();
        acl.insert(
            &client_ep.endpoint_id().to_string().to_ascii_lowercase(),
            crate::protocol::tunnel::PeerPermissions::default(),
            None,
        );
        let ctx = TunnelHostContext::new(
            "mux-bg-host",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_peer_acl(Arc::new(RwLock::new(acl)));
        let host_bg = host_ep.clone();
        tokio::spawn(async move {
            while let Ok(conn) = host_bg.accept_authorized().await {
                if conn.is_tunnel() {
                    let ctx_c = ctx.clone();
                    tokio::spawn(async move { serve_tunnel_connection(conn, ctx_c).await });
                }
            }
        });

        let conn = client_ep
            .connect_tunnel(host_ep.endpoint_addr())
            .await
            .unwrap();
        let client = TunnelClient::new(conn);

        let endpoint_path = mux_endpoint_path(&format!(
            "unit-test-bg-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let path_srv = endpoint_path.clone();
        let client_srv = client.clone();
        let srv_task = tokio::spawn(async move {
            serve_mux_daemon(&path_srv, client_srv, Duration::from_secs(30)).await
        });

        // Wait for the listener to accept requests.
        for _ in 0..60 {
            let mut ready = false;
            let _ = send_mux_request(&endpoint_path, &MuxRequest::Ping, |ev| {
                if matches!(ev, MuxEvent::Pong { .. }) {
                    ready = true;
                }
            })
            .await;
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let tmp_dir = std::env::temp_dir().join(format!(
            "aether-mux-bg-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let src_file = tmp_dir.join("src.bin");
        let dst_file = tmp_dir.join("pushed.bin");
        let payload: Vec<u8> = (0..(800 * 1024)).map(|i| ((i * 17) % 251) as u8).collect();
        std::fs::write(&src_file, &payload).unwrap();
        let mut dst_file_str = dst_file.to_string_lossy().to_string();
        if cfg!(windows) {
            dst_file_str = dst_file_str.replace('\\', "/");
        }

        // Submit the same background transfer twice: second call must reuse the task id and not
        // launch a second worker (attempts remains 1).
        let mut accepted: Vec<MuxTaskRecord> = Vec::new();
        for _ in 0..2 {
            let mut got = None;
            assert!(send_mux_request(
                &endpoint_path,
                &MuxRequest::PushDetached {
                    local_path: src_file.to_string_lossy().to_string(),
                    remote_path: dst_file_str.clone(),
                    overwrite: true,
                    request_key: Some("sdk03-proof".into()),
                },
                |ev| {
                    if let MuxEvent::TaskAccepted { task } = ev {
                        got = Some(task);
                    }
                }
            )
            .await
            .unwrap());
            accepted.push(got.expect("TaskAccepted event"));
        }
        assert_eq!(accepted[0].task_id, accepted[1].task_id);
        assert_eq!(accepted[0].attempts, 1);
        assert_eq!(accepted[1].attempts, 1);

        // Poll the task until it completes; the HTTP-style connection already closed after
        // TaskAccepted, proving the transfer continues inside the service.
        let mut final_task = None;
        for _ in 0..200 {
            let mut got = None;
            assert!(send_mux_request(
                &endpoint_path,
                &MuxRequest::Task {
                    task_id: accepted[0].task_id.clone(),
                },
                |ev| {
                    if let MuxEvent::Task { task } = ev {
                        got = task;
                    }
                }
            )
            .await
            .unwrap());
            if let Some(t) = got {
                if t.state.is_terminal() {
                    final_task = Some(t);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let done = final_task.expect("transfer task should reach a terminal state");
        assert_eq!(done.state, TransferState::Completed, "task: {done:?}");
        assert_eq!(done.attempts, 1);
        assert_eq!(done.done_bytes, payload.len() as u64);
        assert!(done.digest_hex.is_some());
        assert_eq!(std::fs::read(&dst_file).unwrap(), payload);

        // Tasks list must contain exactly one task for the repeated submission.
        let mut task_count = 0usize;
        let mut listed_service = String::new();
        assert!(send_mux_request(&endpoint_path, &MuxRequest::Tasks, |ev| {
            if let MuxEvent::Tasks { service_id, tasks } = ev {
                listed_service = service_id;
                task_count = tasks.len();
            }
        })
        .await
        .unwrap());
        assert_eq!(task_count, 1);
        assert_eq!(listed_service, done.service_id);

        // The journal survives a daemon shutdown and can be read offline.
        let mut stopped_affected = None;
        assert!(
            send_mux_request(&endpoint_path, &MuxRequest::Shutdown, |ev| {
                if let MuxEvent::Stopped {
                    service_id: _,
                    affected_tasks,
                } = ev
                {
                    stopped_affected = Some(affected_tasks);
                }
            })
            .await
            .unwrap()
        );
        assert_eq!(
            stopped_affected.unwrap().len(),
            0,
            "completed task is not affected"
        );
        srv_task.await.unwrap().unwrap();
        let (persisted_service, persisted_tasks) =
            read_persisted_mux_tasks(&endpoint_path).expect("persisted journal");
        assert_eq!(persisted_service, done.service_id);
        assert_eq!(persisted_tasks.len(), 1);
        assert_eq!(persisted_tasks[0].task_id, done.task_id);
        assert_eq!(persisted_tasks[0].state, TransferState::Completed);

        // A second daemon on the same endpoint must not create a duplicate instance.
        let second_path = endpoint_path.clone();
        let client_second = client.clone();
        let second_task = tokio::spawn(async move {
            serve_mux_daemon(&second_path, client_second.clone(), Duration::from_secs(5)).await
        });
        // Wait until the fresh daemon owns the endpoint.
        let mut second_ready = false;
        for _ in 0..60 {
            let _ = send_mux_request(&endpoint_path, &MuxRequest::Ping, |ev| {
                if matches!(ev, MuxEvent::Pong { .. }) {
                    second_ready = true;
                }
            })
            .await;
            if second_ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            second_ready,
            "fresh daemon must bind after previous lock release"
        );
        let third_path = endpoint_path.clone();
        let client_third = client.clone();
        let third = tokio::spawn(async move {
            serve_mux_daemon(&third_path, client_third, Duration::from_secs(5)).await
        });
        let third_res = tokio::time::timeout(Duration::from_secs(2), third)
            .await
            .expect("third daemon must exit immediately when lock is held")
            .unwrap();
        assert!(third_res.is_ok());
        // Shut down the second daemon cleanly, then release the tunnel client.
        let _ = send_mux_request(&endpoint_path, &MuxRequest::Shutdown, |_| {}).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), second_task).await;
        client.close();
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let _ = std::fs::remove_file(mux_tasks_path(&endpoint_path));
        let _ = std::fs::remove_file(mux_lock_path(&endpoint_path));
        host_ep.close().await;
        client_ep.close().await;
    }

    #[test]
    fn mux_registry_dedupes_cancels_interrupts_and_recovers_journal() {
        let endpoint_path = mux_endpoint_path(&format!(
            "unit-test-reg-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let reg = MuxTaskRegistry::new(&endpoint_path);
        let (a, created_a) = reg.register_idempotent(
            TransferKind::Pull,
            "/tmp/local-a".into(),
            "/remote/a".into(),
            true,
            Some("k1"),
        );
        assert!(created_a);
        let (b, created_b) = reg.register_idempotent(
            TransferKind::Pull,
            "/tmp/local-a".into(),
            "/remote/a".into(),
            true,
            Some("k1"),
        );
        assert!(!created_b);
        assert_eq!(a.task_id, b.task_id);
        assert_eq!(b.attempts, 1);
        assert_eq!(a.service_pid, std::process::id());

        let unique_1 = reg.register_unique(
            TransferKind::Push,
            "/tmp/src".into(),
            "/remote/dst".into(),
            true,
        );
        let unique_2 = reg.register_unique(
            TransferKind::Push,
            "/tmp/src".into(),
            "/remote/dst".into(),
            true,
        );
        assert_ne!(unique_1.task_id, unique_2.task_id);

        let (canceled, msg, rec) = reg.cancel(&a.task_id);
        assert!(canceled, "cancel message: {msg}");
        assert_eq!(rec.unwrap().state, TransferState::Canceled);
        let (canceled_again, _, _) = reg.cancel(&a.task_id);
        assert!(!canceled_again);

        let affected = reg.interrupt_all();
        assert_eq!(affected.len(), 2, "two unique tasks were still active");
        assert!(affected
            .iter()
            .all(|t| t.state == TransferState::Interrupted && t.error.is_some()));

        // A fresh registry (simulating a restarted service) keeps terminal states and reads the
        // same deduplicated task id from the journal.
        let reg2 = MuxTaskRegistry::new(&endpoint_path);
        let loaded = reg2.list();
        assert_eq!(loaded.len(), 3);
        let loaded_a = reg2.get(&a.task_id).unwrap();
        assert_eq!(loaded_a.state, TransferState::Canceled);
        assert!(loaded_a.attempts == 1);

        let (c, created_c) = reg2.register_idempotent(
            TransferKind::Pull,
            "/tmp/local-a".into(),
            "/remote/a".into(),
            true,
            Some("k1"),
        );
        assert!(!created_c);
        assert_eq!(c.task_id, a.task_id);

        let (service_id, tasks) = read_persisted_mux_tasks(&endpoint_path).unwrap();
        assert_eq!(service_id, reg.service_id());
        assert_eq!(tasks.len(), 3);

        let _ = std::fs::remove_file(mux_tasks_path(&endpoint_path));
        let _ = std::fs::remove_file(mux_lock_path(&endpoint_path));
    }

    fn test_endpoint(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        mux_endpoint_path(&format!("unit-test-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn mux_daemon_lock_does_not_steal_live_lock_without_endpoint() {
        let endpoint = test_endpoint("lock-live");
        let lock_path = mux_lock_path(&endpoint);
        let _ = std::fs::remove_file(&lock_path);

        let first = MuxDaemonLock::try_acquire(&endpoint)
            .unwrap()
            .expect("first lock acquisition");
        assert!(lock_path.exists());
        assert!(
            MuxDaemonLock::try_acquire(&endpoint).unwrap().is_none(),
            "a live same-process owner must not be stolen even before the endpoint is bound"
        );

        let foreign = MuxDaemonLock {
            path: lock_path.clone(),
            token: "foreign-token".into(),
        };
        drop(foreign);
        assert!(
            lock_path.exists(),
            "dropping a lock with a different token must not remove the owner's file"
        );
        assert!(MuxDaemonLock::try_acquire(&endpoint).unwrap().is_none());

        drop(first);
        assert!(!lock_path.exists(), "owner drop removes the lock file");
        let second = MuxDaemonLock::try_acquire(&endpoint)
            .unwrap()
            .expect("lock reacquisition after owner drop");
        let content = std::fs::read_to_string(&lock_path).unwrap();
        assert!(content.contains("pid="));
        assert!(content.contains("token="));
        drop(second);
        let _ = std::fs::remove_file(&lock_path);
        let _ = std::fs::remove_file(&endpoint);
    }

    #[test]
    fn mux_daemon_lock_reclaims_dead_pid_and_aged_unparseable_lock() {
        let endpoint = test_endpoint("lock-stale");
        let lock_path = mux_lock_path(&endpoint);
        let _ = std::fs::remove_file(&lock_path);

        #[cfg(unix)]
        let dead_pid = i32::MAX as u32;
        #[cfg(not(unix))]
        let dead_pid = u32::MAX;
        std::fs::write(
            &lock_path,
            format!("v1\npid={dead_pid}\ncreated=0\ntoken=dead\n"),
        )
        .unwrap();
        let reclaimed = MuxDaemonLock::try_acquire(&endpoint)
            .unwrap()
            .expect("dead owner pid must be reclaimed");
        let content = std::fs::read_to_string(&lock_path).unwrap();
        assert!(!content.contains("token=dead"));
        assert!(content.contains(&format!("pid={}", std::process::id())));
        drop(reclaimed);

        std::fs::write(&lock_path, "garbage").unwrap();
        let old = SystemTime::now() - Duration::from_secs(120);
        let file = OpenOptions::new().write(true).open(&lock_path).unwrap();
        file.set_modified(old).unwrap();
        drop(file);
        let reclaimed_aged = MuxDaemonLock::try_acquire(&endpoint)
            .unwrap()
            .expect("aged unparseable lock must be reclaimed");
        drop(reclaimed_aged);

        std::fs::write(&lock_path, "garbage").unwrap();
        assert!(
            MuxDaemonLock::try_acquire(&endpoint).unwrap().is_none(),
            "fresh unparseable lock is given a grace period"
        );
        let _ = std::fs::remove_file(&lock_path);
        let _ = std::fs::remove_file(&endpoint);
    }

    #[test]
    fn mux_unkeyed_tasks_are_always_new_while_explicit_keys_dedupe() {
        let endpoint = test_endpoint("reg-key");
        let reg = MuxTaskRegistry::new(&endpoint);
        let (first, created_first) = reg.register_idempotent(
            TransferKind::Push,
            "local-a".into(),
            "remote-a".into(),
            true,
            None,
        );
        assert!(created_first);
        reg.finish_success(&first.task_id, "digest-1");

        let (second, created_second) = reg.register_idempotent(
            TransferKind::Push,
            "local-a".into(),
            "remote-a".into(),
            true,
            None,
        );
        assert!(
            created_second,
            "unkeyed resubmission must create a new task"
        );
        assert_ne!(second.task_id, first.task_id);
        assert_eq!(second.state, TransferState::Queued);
        assert_eq!(second.attempts, 1);

        let (blank, created_blank) = reg.register_idempotent(
            TransferKind::Push,
            "local-a".into(),
            "remote-a".into(),
            true,
            Some("   "),
        );
        assert!(created_blank, "blank request keys must not dedupe");
        assert_ne!(blank.task_id, first.task_id);
        assert_ne!(blank.task_id, second.task_id);

        let (keyed, created_keyed) = reg.register_idempotent(
            TransferKind::Push,
            "local-a".into(),
            "remote-a".into(),
            true,
            Some("key-1"),
        );
        assert!(created_keyed);
        reg.finish_success(&keyed.task_id, "digest-2");
        let (keyed_again, created_keyed_again) = reg.register_idempotent(
            TransferKind::Push,
            "local-a".into(),
            "remote-a".into(),
            true,
            Some("key-1"),
        );
        assert!(!created_keyed_again);
        assert_eq!(keyed_again.task_id, keyed.task_id);
        assert_eq!(keyed_again.attempts, 1);
        assert_eq!(keyed_again.state, TransferState::Completed);

        let (other_key, created_other_key) = reg.register_idempotent(
            TransferKind::Push,
            "local-a".into(),
            "remote-a".into(),
            true,
            Some("key-2"),
        );
        assert!(created_other_key);
        assert_ne!(other_key.task_id, keyed.task_id);

        let (other_path, created_other_path) = reg.register_idempotent(
            TransferKind::Push,
            "local-b".into(),
            "remote-a".into(),
            true,
            Some("key-1"),
        );
        assert!(created_other_path);
        assert_ne!(other_path.task_id, keyed.task_id);

        let _ = std::fs::remove_file(mux_tasks_path(&endpoint));
        let _ = std::fs::remove_file(mux_lock_path(&endpoint));
    }

    #[test]
    fn mux_registry_bounds_terminal_retention_and_keeps_active_tasks() {
        let endpoint = test_endpoint("retention");
        let reg = MuxTaskRegistry::new_with_terminal_limit(&endpoint, 3);
        let active = reg.register_unique(
            TransferKind::Push,
            "active-src".into(),
            "active-dst".into(),
            true,
        );
        reg.mark_running(&active.task_id);

        let mut terminal_ids = Vec::new();
        for i in 0..5u64 {
            let task = reg.register_unique(
                TransferKind::Push,
                format!("src-{i}"),
                format!("dst-{i}"),
                true,
            );
            terminal_ids.push(task.task_id.clone());
            {
                let mut map = reg.tasks.lock().unwrap();
                let record = map.get_mut(&task.task_id).unwrap();
                record.state = TransferState::Completed;
                record.updated_at_unix = 1_000 + i;
            }
            reg.persist();
        }

        let listed = reg.list();
        assert!(listed
            .iter()
            .any(|task| task.task_id == active.task_id && task.state == TransferState::Running));
        let terminal_count = listed.iter().filter(|t| t.state.is_terminal()).count();
        assert_eq!(terminal_count, 3);
        assert!(reg.get(&terminal_ids[0]).is_none());
        assert!(reg.get(&terminal_ids[1]).is_none());
        for task_id in &terminal_ids[2..] {
            assert!(
                reg.get(task_id).is_some(),
                "recent terminal task kept: {task_id}"
            );
        }
        let (_, persisted) = read_persisted_mux_tasks(&endpoint).expect("persisted journal");
        assert_eq!(persisted.len(), 4);
        assert!(persisted.iter().any(|task| task.task_id == active.task_id));

        let _ = std::fs::remove_file(mux_tasks_path(&endpoint));
        let _ = std::fs::remove_file(mux_lock_path(&endpoint));
    }

    #[test]
    fn mux_registry_concurrent_persist_does_not_lose_updates() {
        let endpoint = test_endpoint("concurrent");
        let reg = MuxTaskRegistry::new(&endpoint);
        let mut handles = Vec::new();
        for worker in 0..8 {
            let reg = reg.clone();
            handles.push(std::thread::spawn(move || {
                let mut ids = Vec::new();
                for i in 0..8 {
                    let task = reg.register_unique(
                        TransferKind::Push,
                        format!("src-{worker}-{i}"),
                        format!("dst-{worker}-{i}"),
                        true,
                    );
                    ids.push(task.task_id);
                }
                ids
            }));
        }
        let mut all_ids = Vec::new();
        for handle in handles {
            all_ids.extend(handle.join().unwrap());
        }
        all_ids.sort();
        all_ids.dedup();
        assert_eq!(all_ids.len(), 64);

        let (_, persisted) = read_persisted_mux_tasks(&endpoint).expect("persisted journal");
        let mut persisted_ids: Vec<String> =
            persisted.iter().map(|task| task.task_id.clone()).collect();
        persisted_ids.sort();
        assert_eq!(persisted_ids, all_ids);

        let _ = std::fs::remove_file(mux_tasks_path(&endpoint));
        let _ = std::fs::remove_file(mux_lock_path(&endpoint));
    }

    #[tokio::test]
    async fn mux_shutdown_reports_and_interrupts_active_tasks() {
        let client_key = SecretKey::generate();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg
            .allowed_peer_ids
            .push(client_key.public().to_string());

        let host_ep = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();
        let mut acl = crate::peer_acl::PeerAcl::default();
        acl.insert(
            &client_ep.endpoint_id().to_string(),
            crate::protocol::tunnel::PeerPermissions::paired(),
            None,
        );
        let ctx = TunnelHostContext::new(
            "mux-shutdown-host",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_peer_acl(Arc::new(RwLock::new(acl)));
        let host_bg = host_ep.clone();
        tokio::spawn(async move {
            if let Ok(conn) = host_bg.accept_authorized().await {
                if conn.is_tunnel() {
                    serve_tunnel_connection(conn, ctx).await;
                }
            }
        });
        let conn = client_ep
            .connect_tunnel(host_ep.endpoint_addr())
            .await
            .unwrap();
        let client = TunnelClient::new(conn);

        let endpoint_path = test_endpoint("shutdown-active");
        let registry = MuxTaskRegistry::new(&endpoint_path);
        let (active, created) = registry.register_idempotent(
            TransferKind::Push,
            "active-local".into(),
            "active-remote".into(),
            true,
            Some("active-key"),
        );
        assert!(created);
        registry.mark_running(&active.task_id);
        let lock = MuxDaemonLock::try_acquire(&endpoint_path)
            .unwrap()
            .expect("daemon lock");
        let path_srv = endpoint_path.clone();
        let client_srv = client.clone();
        let reg_srv = registry.clone();
        let srv_task = tokio::spawn(async move {
            serve_mux_daemon_with_registry(
                &path_srv,
                client_srv,
                Duration::from_secs(30),
                lock,
                reg_srv,
            )
            .await
        });

        let mut ready = false;
        for _ in 0..60 {
            let _ = send_mux_request(&endpoint_path, &MuxRequest::Ping, |ev| {
                if matches!(ev, MuxEvent::Pong { .. }) {
                    ready = true;
                }
            })
            .await;
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(ready, "mux daemon must answer Ping");

        let mut affected = None;
        assert!(
            send_mux_request(&endpoint_path, &MuxRequest::Shutdown, |ev| {
                if let MuxEvent::Stopped { affected_tasks, .. } = ev {
                    affected = Some(affected_tasks);
                }
            })
            .await
            .unwrap()
        );
        let affected = affected.expect("Stopped event must report active tasks");
        assert_eq!(affected.len(), 1);
        assert_eq!(affected[0].task_id, active.task_id);
        assert_eq!(affected[0].state, TransferState::Interrupted);
        srv_task.await.unwrap().unwrap();

        let after = registry.get(&active.task_id).expect("task remains listed");
        assert_eq!(after.state, TransferState::Interrupted);
        assert!(after
            .error
            .as_deref()
            .unwrap_or("")
            .contains("service stopped"));
        let (_, persisted) = read_persisted_mux_tasks(&endpoint_path).expect("persisted journal");
        assert!(
            persisted
                .iter()
                .any(|task| task.task_id == active.task_id
                    && task.state == TransferState::Interrupted)
        );

        client.close();
        let _ = std::fs::remove_file(&endpoint_path);
        let _ = std::fs::remove_file(mux_tasks_path(&endpoint_path));
        let _ = std::fs::remove_file(mux_lock_path(&endpoint_path));
        host_ep.close().await;
        client_ep.close().await;
    }
}
