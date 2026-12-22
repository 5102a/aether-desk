//! Read-only auto-discovery of the five local CLI harnesses (`HUB-01`).
//!
//! Supported harness kinds: Codex, Claude Code, Antigravity, Pi, and OMP.
//!
//! Safety invariants:
//! - Discovery only reads the filesystem/env and (optionally) spawns the binary with the single
//!   harmless argument `--version`.
//! - It NEVER runs `login`, `logout`, `select`, `account`, `switch`, or any credential-writing
//!   command, and never writes to the user HOME / XDG directories.
//! - Login state is inferred from read-only presence/non-emptiness of well-known credential
//!   markers (or env tokens). The credential content is never logged or returned.

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The only command-line flag ever passed to a discovered harness binary.
pub const HARNESS_VERSION_FLAG: &str = "--version";

/// Subcommands that discovery must never invoke (login / account switching).
pub const FORBIDDEN_HARNESS_COMMANDS: &[&str] = &[
    "login", "logout", "select", "account", "accounts", "switch", "auth", "signin", "sign-in",
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum HarnessKind {
    Codex,
    ClaudeCode,
    Antigravity,
    Pi,
    Omp,
}

impl HarnessKind {
    pub const ALL: [Self; 5] = [
        Self::Codex,
        Self::ClaudeCode,
        Self::Antigravity,
        Self::Pi,
        Self::Omp,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
            Self::Antigravity => "antigravity",
            Self::Pi => "pi",
            Self::Omp => "omp",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::ClaudeCode => "Claude Code",
            Self::Antigravity => "Antigravity",
            Self::Pi => "Pi",
            Self::Omp => "OMP",
        }
    }

    /// Executable base names searched on PATH and standard install directories.
    pub const fn binary_candidates(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &["codex"],
            Self::ClaudeCode => &["claude"],
            Self::Antigravity => &["agy", "antigravity"],
            Self::Pi => &["pi"],
            Self::Omp => &["omp"],
        }
    }

    /// Explicit binary override environment variable.
    pub const fn env_binary_override(self) -> &'static str {
        match self {
            Self::Codex => "AETHER_HARNESS_CODEX_BIN",
            Self::ClaudeCode => "AETHER_HARNESS_CLAUDE_CODE_BIN",
            Self::Antigravity => "AETHER_HARNESS_ANTIGRAVITY_BIN",
            Self::Pi => "AETHER_HARNESS_PI_BIN",
            Self::Omp => "AETHER_HARNESS_OMP_BIN",
        }
    }

    /// Home-relative candidate install directories checked in addition to PATH.
    pub const fn home_search_dirs(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &[".codex/bin", ".cargo/bin", ".npm-global/bin"],
            Self::ClaudeCode => &[".claude/local", ".npm-global/bin", ".volta/bin"],
            Self::Antigravity => &[".antigravity/bin", ".local/bin"],
            Self::Pi => &[".pi/bin", ".bun/bin", ".local/bin"],
            Self::Omp => &[".omp/bin", ".bun/bin", ".cargo/bin"],
        }
    }

    /// Read-only login markers: env token keys checked for non-empty values.
    pub const fn login_env_keys(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &["OPENAI_API_KEY", "CODEX_API_KEY"],
            Self::ClaudeCode => &["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"],
            Self::Antigravity => &["ANTIGRAVITY_API_KEY", "GEMINI_API_KEY"],
            Self::Pi => &["PI_API_KEY"],
            Self::Omp => &["OMP_API_KEY"],
        }
    }

    /// Read-only login markers: credential files relative to the home directory.
    pub const fn login_files(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &[".codex/auth.json"],
            Self::ClaudeCode => &[".claude/.credentials.json", ".claude.json"],
            Self::Antigravity => &[".antigravity/auth.json", ".gemini/oauth_creds.json"],
            Self::Pi => &[".pi/agent/auth.json", ".pi/auth.json"],
            Self::Omp => &[".omp/agent/auth.json", ".omp/auth.json"],
        }
    }

    /// Commands discovery never executes for this harness (evidence list).
    pub const fn never_invoked_commands(self) -> &'static [&'static str] {
        FORBIDDEN_HARNESS_COMMANDS
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HarnessProbeStatus {
    /// Binary found, version probe succeeded, and a read-only login marker is present.
    Available,
    /// No executable was found in any candidate location (missing or uninstalled).
    NotInstalled,
    /// Binary found but no read-only login marker was found.
    NotLoggedIn,
    /// Binary found but the harmless `--version` probe failed or timed out.
    ProbeFailed,
}

/// Injectable, side-effect-free discovery configuration.
#[derive(Debug, Clone)]
pub struct DiscoveryOptions {
    /// When `Some`, environment lookups consult ONLY this map (never the process env).
    pub env: Option<BTreeMap<String, String>>,
    /// Home directory used read-only for login marker checks and home-relative search dirs.
    /// It is never passed as HOME to the `--version` probe child; the child gets a freshly
    /// created temporary HOME/XDG/AppData directory that is deleted after the probe.
    pub home_dir: PathBuf,
    /// Extra search directories checked right after the explicit env override.
    pub extra_search_dirs: Vec<PathBuf>,
    /// Timeout for the `--version` probe.
    pub version_timeout: Duration,
    /// Skip spawning `--version` entirely (pure file/env probe).
    pub skip_version_probe: bool,
}

impl DiscoveryOptions {
    /// Build options from the current process environment (read-only). `home_dir` is used only
    /// for read-only login marker checks and search dirs; the probe child environment is
    /// isolated to a temporary directory and never inherits the real user profile.
    pub fn from_process_env() -> Self {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            env: None,
            home_dir: home,
            extra_search_dirs: Vec::new(),
            version_timeout: Duration::from_secs(3),
            skip_version_probe: false,
        }
    }

    /// Build fully isolated options that never consult process environment variables.
    pub fn isolated(home_dir: impl Into<PathBuf>) -> Self {
        Self {
            env: Some(BTreeMap::new()),
            home_dir: home_dir.into(),
            extra_search_dirs: Vec::new(),
            version_timeout: Duration::from_secs(5),
            skip_version_probe: false,
        }
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env
            .get_or_insert_with(BTreeMap::new)
            .insert(key.into(), value.into());
        self
    }

    pub fn with_extra_search_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.extra_search_dirs.push(dir.into());
        self
    }

    pub fn with_skip_version_probe(mut self, skip: bool) -> Self {
        self.skip_version_probe = skip;
        self
    }

    fn env_get(&self, key: &str) -> Option<String> {
        match &self.env {
            Some(map) => map.get(key).cloned(),
            None => std::env::var(key).ok(),
        }
    }

    /// Case-insensitive env lookup (Windows env keys are case-insensitive).
    fn env_get_ci(&self, key: &str) -> Option<String> {
        match &self.env {
            Some(map) => map
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.clone()),
            None => {
                if let Ok(v) = std::env::var(key) {
                    return Some(v);
                }
                std::env::vars()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| v)
            }
        }
    }
}

/// Result of probing one harness kind.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HarnessProbe {
    pub kind: HarnessKind,
    pub display_name: String,
    pub status: HarnessProbeStatus,
    pub installed: bool,
    /// Inferred from read-only credential markers only; never from running a login command.
    pub logged_in: bool,
    pub resolved_path: Option<String>,
    /// All existing candidate binaries found across search locations (multi-path evidence).
    pub candidate_paths: Vec<String>,
    pub version: Option<String>,
    /// Read-only source of the login marker, e.g. `env:OPENAI_API_KEY` or `file:~/.codex/auth.json`.
    pub login_source: Option<String>,
    /// Actual argv vectors executed by discovery (only ever `<binary> --version` wrappers).
    pub probed_commands: Vec<Vec<String>>,
    pub detail: String,
}

/// Probe all five harness kinds in a stable order.
pub fn discover_harnesses(opts: &DiscoveryOptions) -> Vec<HarnessProbe> {
    HarnessKind::ALL
        .iter()
        .map(|kind| discover_harness(*kind, opts))
        .collect()
}

/// Probe one harness kind without writing any files or invoking login/account commands.
pub fn discover_harness(kind: HarnessKind, opts: &DiscoveryOptions) -> HarnessProbe {
    let candidates = find_candidate_binaries(kind, opts);
    let first_candidate = candidates.first().cloned();
    let (logged_in, login_source) = detect_login_marker(kind, opts);

    if first_candidate.is_none() {
        return HarnessProbe {
            kind,
            display_name: kind.display_name().to_string(),
            status: HarnessProbeStatus::NotInstalled,
            installed: false,
            logged_in,
            resolved_path: None,
            candidate_paths: Vec::new(),
            version: None,
            login_source,
            probed_commands: Vec::new(),
            detail: format!(
                "{} executable not found in PATH or standard install directories (candidates: {})",
                kind.display_name(),
                kind.binary_candidates().join(", ")
            ),
        };
    }

    let first_binary = first_candidate.expect("checked above");
    let mut probed_commands = Vec::new();
    let mut version = None;
    let mut probe_error = None;
    let mut resolved_binary = None;

    if opts.skip_version_probe {
        resolved_binary = Some(first_binary.clone());
    } else {
        // Try candidates in order; a failing/timing-out candidate falls back to the next one.
        for candidate in &candidates {
            let (program, args, display) = build_probe_command(candidate);
            probed_commands.push(display);
            match run_version_probe(&program, &args, candidate, opts) {
                Ok(ver) => {
                    version = Some(ver);
                    resolved_binary = Some(candidate.clone());
                    probe_error = None;
                    break;
                }
                Err(e) => {
                    probe_error = Some(format!("{}: {e}", candidate.display()));
                }
            }
        }
    }

    let candidate_paths = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>();
    let resolved_binary = resolved_binary.unwrap_or(first_binary);
    let resolved_path = Some(resolved_binary.display().to_string());

    if let Some(err) = probe_error {
        return HarnessProbe {
            kind,
            display_name: kind.display_name().to_string(),
            status: HarnessProbeStatus::ProbeFailed,
            installed: true,
            logged_in,
            resolved_path,
            candidate_paths,
            version: None,
            login_source,
            probed_commands,
            detail: format!("version probe failed for all candidates: {err}"),
        };
    }

    if logged_in {
        HarnessProbe {
            kind,
            display_name: kind.display_name().to_string(),
            status: HarnessProbeStatus::Available,
            installed: true,
            logged_in: true,
            resolved_path,
            candidate_paths,
            version,
            login_source,
            probed_commands,
            detail: "binary found and read-only login marker present".to_string(),
        }
    } else {
        HarnessProbe {
            kind,
            display_name: kind.display_name().to_string(),
            status: HarnessProbeStatus::NotLoggedIn,
            installed: true,
            logged_in: false,
            resolved_path,
            candidate_paths,
            version,
            login_source: None,
            probed_commands,
            detail: "binary found but no read-only login marker; discovery never runs login or account-switch commands"
                .to_string(),
        }
    }
}

fn expand_tilde_under(raw: &str, home: &Path) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

fn candidate_file_names(kind: HarnessKind) -> Vec<String> {
    let mut names = Vec::new();
    for base in kind.binary_candidates() {
        #[cfg(target_os = "windows")]
        {
            for ext in [".exe", ".cmd", ".bat", ".ps1", ""] {
                names.push(format!("{base}{ext}"));
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            names.push((*base).to_string());
        }
    }
    names
}

fn push_dir_unique(dirs: &mut Vec<PathBuf>, seen: &mut HashSet<String>, dir: PathBuf) {
    let key = dir.to_string_lossy().to_ascii_lowercase();
    if seen.insert(key) {
        dirs.push(dir);
    }
}

fn collect_search_dirs(kind: HarnessKind, opts: &DiscoveryOptions) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();

    // 1. Explicit PATH entries from the (possibly isolated) environment.
    if let Some(path_var) = opts.env_get_ci("PATH").or_else(|| opts.env_get("PATH")) {
        for dir in std::env::split_paths(&path_var) {
            if !dir.as_os_str().is_empty() {
                push_dir_unique(&mut dirs, &mut seen, dir);
            }
        }
    }
    // 2. Optional extra search path variable.
    if let Some(extra) = opts.env_get("AETHER_HARNESS_SEARCH_PATH") {
        for dir in std::env::split_paths(&extra) {
            if !dir.as_os_str().is_empty() {
                push_dir_unique(&mut dirs, &mut seen, dir);
            }
        }
    }
    // 3. Caller-provided extra search directories.
    for dir in &opts.extra_search_dirs {
        push_dir_unique(&mut dirs, &mut seen, dir.clone());
    }

    let home = &opts.home_dir;
    for rel in [
        ".local/bin",
        ".npm-global/bin",
        ".cargo/bin",
        ".volta/bin",
        ".bun/bin",
        ".claude/local",
        ".codex/bin",
        ".antigravity/bin",
        ".pi/bin",
        ".omp/bin",
        "bin",
    ] {
        push_dir_unique(&mut dirs, &mut seen, home.join(rel));
    }
    for rel in kind.home_search_dirs() {
        push_dir_unique(&mut dirs, &mut seen, home.join(rel));
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = opts.env_get_ci("APPDATA") {
            push_dir_unique(&mut dirs, &mut seen, PathBuf::from(appdata).join("npm"));
        }
        if let Some(local) = opts.env_get_ci("LOCALAPPDATA") {
            let base = PathBuf::from(local);
            push_dir_unique(&mut dirs, &mut seen, base.join("Programs"));
            push_dir_unique(
                &mut dirs,
                &mut seen,
                base.join("Microsoft").join("WinGet").join("Links"),
            );
        }
        push_dir_unique(&mut dirs, &mut seen, home.join("scoop").join("shims"));
    }

    // Explicit environments must not fall through to real system-wide CLIs.
    #[cfg(not(target_os = "windows"))]
    if opts.env.is_none() {
        for sys in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
            push_dir_unique(&mut dirs, &mut seen, PathBuf::from(sys));
        }
    }

    dirs
}

fn find_candidate_binaries(kind: HarnessKind, opts: &DiscoveryOptions) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let mut push_found = |p: PathBuf| {
        if p.is_file() {
            let key = p.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                found.push(p);
            }
        }
    };

    // Explicit env override always wins (and is the first candidate path).
    if let Some(raw) = opts.env_get(kind.env_binary_override()) {
        if !raw.trim().is_empty() {
            let p = expand_tilde_under(&raw, &opts.home_dir);
            if p.is_file() {
                push_found(p);
            } else if !p.is_absolute() {
                for dir in collect_search_dirs(kind, opts) {
                    let cand = dir.join(&p);
                    if cand.is_file() {
                        push_found(cand);
                        break;
                    }
                }
            }
        }
    }

    let names = candidate_file_names(kind);
    for dir in collect_search_dirs(kind, opts) {
        for name in &names {
            let full = dir.join(name);
            if full.is_file() {
                push_found(full);
            }
        }
    }
    found
}

fn detect_login_marker(kind: HarnessKind, opts: &DiscoveryOptions) -> (bool, Option<String>) {
    for key in kind.login_env_keys() {
        if let Some(val) = opts.env_get(key) {
            if !val.trim().is_empty() {
                return (true, Some(format!("env:{key}")));
            }
        }
    }
    for rel in kind.login_files() {
        let path = opts.home_dir.join(rel);
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if credential_marker_has_auth(&raw) {
                return (true, Some(format!("file:~/{rel}")));
            }
        }
    }
    (false, None)
}

/// Minimal, non-revealing credential marker check: `{}`/empty/whitespace-only or objects whose
/// values are all empty/null are treated as "not logged in".
fn credential_marker_has_auth(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => map.values().any(json_value_is_non_empty),
        Ok(Value::Array(items)) => !items.is_empty(),
        Ok(Value::Null) => false,
        Ok(Value::Bool(b)) => b,
        Ok(Value::Number(_)) => true,
        Ok(Value::String(s)) => !s.trim().is_empty(),
        Err(_) => true,
    }
}

fn json_value_is_non_empty(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(_) => true,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => o.values().any(json_value_is_non_empty),
    }
}

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn build_probe_command(binary: &Path) -> (PathBuf, Vec<String>, Vec<String>) {
    #[cfg(target_os = "windows")]
    {
        let bin = binary.to_string_lossy().to_string();
        let ext = binary
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let (program, args) = match ext.as_str() {
            "cmd" | "bat" => (
                PathBuf::from("cmd.exe"),
                vec![
                    "/D".to_string(),
                    "/C".to_string(),
                    bin.clone(),
                    HARNESS_VERSION_FLAG.to_string(),
                ],
            ),
            "ps1" => (
                PathBuf::from("powershell.exe"),
                vec![
                    "-NoProfile".to_string(),
                    "-NonInteractive".to_string(),
                    "-ExecutionPolicy".to_string(),
                    "Bypass".to_string(),
                    "-File".to_string(),
                    bin.clone(),
                    HARNESS_VERSION_FLAG.to_string(),
                ],
            ),
            _ => (binary.to_path_buf(), vec![HARNESS_VERSION_FLAG.to_string()]),
        };
        let mut display = vec![program.to_string_lossy().to_string()];
        display.extend(args.iter().cloned());
        (program, args, display)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let bin = binary.to_string_lossy().to_string();
        let args = vec![HARNESS_VERSION_FLAG.to_string()];
        let mut display = vec![bin];
        display.extend(args.iter().cloned());
        (binary.to_path_buf(), args, display)
    }
}

fn spawn_reader<R: Read + Send + 'static>(pipe: Option<R>) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        let _ = tx.send(String::from_utf8_lossy(&buf).to_string());
    });
    rx
}

static PROBE_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Owns a temporary probe HOME directory and removes it on drop.
struct ProbeHomeGuard {
    path: PathBuf,
}

impl Drop for ProbeHomeGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn create_probe_home() -> Result<ProbeHomeGuard, String> {
    let seq = PROBE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("aether-harness-probe-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&path)
        .map_err(|e| format!("failed to create isolated probe home: {e}"))?;
    let guard = ProbeHomeGuard { path };
    for rel in [
        ".config",
        ".local/share",
        ".local/state",
        ".cache",
        "AppData/Roaming",
        "AppData/Local",
        "Temp",
    ] {
        std::fs::create_dir_all(guard.path.join(rel))
            .map_err(|e| format!("failed to prepare isolated probe home: {e}"))?;
    }
    Ok(guard)
}

fn probe_os_env(opts: &DiscoveryOptions, key: &str) -> Option<String> {
    opts.env_get_ci(key).or_else(|| std::env::var(key).ok())
}

fn run_version_probe(
    program: &Path,
    args: &[String],
    binary: &Path,
    opts: &DiscoveryOptions,
) -> Result<String, String> {
    let probe_home = create_probe_home()?;
    let home = &probe_home.path;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        // Minimal OS runtime variables only; never forward user secrets/tokens from the parent.
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("APPDATA", home.join("AppData/Roaming"))
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("TEMP", home.join("Temp"))
        .env("TMP", home.join("Temp"));
    if let Some(path) = opts.env_get_ci("PATH") {
        cmd.env("PATH", path);
    } else if opts.env.is_none() {
        if let Ok(path) = std::env::var("PATH") {
            cmd.env("PATH", path);
        }
    }
    for key in ["PATHEXT", "SystemRoot", "WINDIR", "COMSPEC"] {
        if let Some(v) = probe_os_env(opts, key) {
            cmd.env(key, v);
        }
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", binary.display()))?;
    let stdout_rx = spawn_reader(child.stdout.take());
    let stderr_rx = spawn_reader(child.stderr.take());

    let deadline = Instant::now() + opts.version_timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "timed out after {} ms",
                        opts.version_timeout.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("wait failed: {e}"));
            }
        }
    };

    let stdout = stdout_rx
        .recv_timeout(Duration::from_millis(750))
        .unwrap_or_default();
    let stderr = stderr_rx
        .recv_timeout(Duration::from_millis(750))
        .unwrap_or_default();

    if !status.success() {
        return Err(format!(
            "exited with status {:?}",
            status.code().unwrap_or(-1)
        ));
    }
    let combined = if !stdout.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let line = combined
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(120)
        .collect::<String>();
    if line.is_empty() {
        return Err("empty version output".to_string());
    }
    Ok(line)
    // `probe_home` guard drops here and removes the temporary isolated HOME/XDG/AppData dirs.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn isolated_discovery_only_visits_explicit_paths_and_test_home() {
        let home = Path::new("/isolated-home");
        let opts = DiscoveryOptions::isolated(home).with_env("PATH", "/test-bin");
        let dirs = collect_search_dirs(HarnessKind::Codex, &opts);
        assert_eq!(dirs[0], Path::new("/test-bin"));
        assert!(dirs[1..].iter().all(|dir| dir.starts_with(home)));
    }

    #[test]
    fn credential_marker_ignores_empty_shapes() {
        assert!(!credential_marker_has_auth(""));
        assert!(!credential_marker_has_auth("   "));
        assert!(!credential_marker_has_auth("{}"));
        assert!(!credential_marker_has_auth(r#"{"token":null,"empty":""}"#));
        assert!(!credential_marker_has_auth("null"));
        assert!(credential_marker_has_auth(r#"{"token":"abc"}"#));
        assert!(credential_marker_has_auth(r#"{"nested":{"k":1}}"#));
        assert!(credential_marker_has_auth("plain-token"));
    }

    #[test]
    fn five_harness_kinds_have_distinct_binaries_and_forbidden_commands() {
        assert_eq!(HarnessKind::ALL.len(), 5);
        for kind in HarnessKind::ALL {
            assert!(!kind.binary_candidates().is_empty());
            assert!(!kind.env_binary_override().is_empty());
            for forbidden in FORBIDDEN_HARNESS_COMMANDS {
                assert!(kind.never_invoked_commands().contains(forbidden));
            }
        }
        assert_eq!(HarnessKind::Codex.binary_candidates(), &["codex"]);
        assert_eq!(HarnessKind::ClaudeCode.binary_candidates(), &["claude"]);
        assert_eq!(
            HarnessKind::Antigravity.binary_candidates(),
            &["agy", "antigravity"]
        );
        assert_eq!(HarnessKind::Pi.binary_candidates(), &["pi"]);
        assert_eq!(HarnessKind::Omp.binary_candidates(), &["omp"]);
    }
}
