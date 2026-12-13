//! Task-scoped A2A Artifact sandbox store (`aether://artifact/...`).
//!
//! Enables cross-device AI Agents to exchange arbitrary files, diffs, or build outputs without
//! bloating A2A JSON-RPC messages with base64. Files are content-hashed with BLAKE3 and stored
//! strictly inside `<config_dir>/agent-artifacts/` so remote peers can only pull explicitly
//! staged `artifact_id`s (never arbitrary host filesystem paths).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::agent_hub::a2a::build_artifact_uri;
use crate::app_config::now_unix_secs;
use crate::CoreError;

/// Maximum single artifact size accepted into the sandbox store (256 MiB).
pub const MAX_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StagedArtifact {
    pub artifact_id: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub blake3_hex: String,
    pub local_path: PathBuf,
    pub created_at_unix: u64,
}

impl StagedArtifact {
    pub fn uri_for(&self, endpoint_id: &str) -> String {
        build_artifact_uri(endpoint_id, &self.artifact_id, &self.name)
    }
}

#[derive(Debug)]
pub struct ArtifactStore {
    root_dir: PathBuf,
    index: RwLock<HashMap<String, StagedArtifact>>,
}

impl ArtifactStore {
    pub fn new(root_dir: PathBuf) -> Self {
        Self {
            root_dir,
            index: RwLock::new(HashMap::new()),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn incoming_task_dir(&self, task_id: &str) -> PathBuf {
        let safe_tid: String = task_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(64)
            .collect();
        self.root_dir.join("incoming").join(if safe_tid.is_empty() {
            "task".to_string()
        } else {
            safe_tid
        })
    }

    pub fn stage_file(
        &self,
        source_path: &Path,
        custom_name: Option<&str>,
    ) -> Result<StagedArtifact, CoreError> {
        let meta = std::fs::metadata(source_path)?;
        if !meta.is_file() {
            return Err(CoreError::Tunnel(format!(
                "artifact source is not a file: {}",
                source_path.display()
            )));
        }
        if meta.len() > MAX_ARTIFACT_BYTES {
            return Err(CoreError::Tunnel(format!(
                "artifact exceeds limit ({} > {} bytes)",
                meta.len(),
                MAX_ARTIFACT_BYTES
            )));
        }
        let bytes = std::fs::read(source_path)?;
        let default_name = source_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("artifact.bin");
        let name = custom_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_name);
        let mime = guess_mime_type(name);
        self.stage_bytes(name, mime, &bytes)
    }

    pub fn stage_bytes(
        &self,
        name: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<StagedArtifact, CoreError> {
        if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
            return Err(CoreError::Tunnel(format!(
                "artifact exceeds limit ({} > {} bytes)",
                bytes.len(),
                MAX_ARTIFACT_BYTES
            )));
        }
        let staged_dir = self.root_dir.join("staged");
        std::fs::create_dir_all(&staged_dir)?;
        let artifact_id = generate_artifact_id();
        let safe_name = sanitize_filename(name);
        let blake3_hex = blake3::hash(bytes).to_hex().to_string();
        let dest_path = staged_dir.join(format!("{artifact_id}__{safe_name}"));
        std::fs::write(&dest_path, bytes)?;

        let item = StagedArtifact {
            artifact_id: artifact_id.clone(),
            name: safe_name,
            mime_type: if mime_type.trim().is_empty() {
                "application/octet-stream".to_string()
            } else {
                mime_type.trim().to_string()
            },
            size_bytes: bytes.len() as u64,
            blake3_hex,
            local_path: dest_path,
            created_at_unix: now_unix_secs(),
        };
        if let Ok(mut g) = self.index.write() {
            g.insert(artifact_id, item.clone());
        }
        Ok(item)
    }

    pub fn lookup(&self, artifact_id: &str) -> Option<StagedArtifact> {
        if !is_valid_artifact_id(artifact_id) {
            return None;
        }
        if let Ok(g) = self.index.read() {
            if let Some(found) = g.get(artifact_id) {
                if found.local_path.is_file() {
                    return Some(found.clone());
                }
            }
        }
        // Fallback scan in `staged/` so artifacts survive daemon restart.
        let staged_dir = self.root_dir.join("staged");
        let prefix = format!("{artifact_id}__");
        let entries = std::fs::read_dir(&staged_dir).ok()?;
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if let Some(orig_name) = fname.strip_prefix(&prefix) {
                let path = entry.path();
                let bytes = std::fs::read(&path).ok()?;
                let blake3_hex = blake3::hash(&bytes).to_hex().to_string();
                let item = StagedArtifact {
                    artifact_id: artifact_id.to_string(),
                    name: orig_name.to_string(),
                    mime_type: guess_mime_type(orig_name).to_string(),
                    size_bytes: bytes.len() as u64,
                    blake3_hex,
                    local_path: path,
                    created_at_unix: now_unix_secs(),
                };
                if let Ok(mut g) = self.index.write() {
                    g.insert(artifact_id.to_string(), item.clone());
                }
                return Some(item);
            }
        }
        None
    }

    pub fn materialize_incoming(
        &self,
        task_id: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, CoreError> {
        let dir = self.incoming_task_dir(task_id);
        std::fs::create_dir_all(&dir)?;
        let safe_name = sanitize_filename(filename);
        let dest = dir.join(safe_name);
        std::fs::write(&dest, bytes)?;
        Ok(dest)
    }
}

pub fn is_valid_artifact_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn generate_artifact_id() -> String {
    let mut bytes = [0u8; 12];
    let rng = SystemRandom::new();
    let _ = rng.fill(&mut bytes);
    let mut hex = String::with_capacity(28);
    hex.push_str("art_");
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("artifact.bin");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "artifact.bin".to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

pub fn guess_mime_type(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "txt" | "log" | "rs" | "py" | "ts" | "tsx" | "js" | "swift" | "kt" | "c" | "h" | "cpp"
        | "toml" | "yaml" | "yml" => "text/plain",
        "md" => "text/markdown",
        "json" => "application/json",
        "csv" => "text/csv",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_lookup_and_restart_recovery() {
        let tmp = std::env::temp_dir().join(format!("aether-art-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let store = ArtifactStore::new(tmp.clone());
        let item = store
            .stage_bytes("report.md", "text/markdown", b"# hello artifact")
            .expect("stage");
        assert_eq!(item.size_bytes, 16);
        assert!(store.lookup(&item.artifact_id).is_some());

        // Simulate restart with fresh index.
        let store2 = ArtifactStore::new(tmp.clone());
        let recovered = store2.lookup(&item.artifact_id).expect("recover from disk");
        assert_eq!(recovered.blake3_hex, item.blake3_hex);
        assert_eq!(recovered.name, "report.md");

        // Reject traversal IDs.
        assert!(store2.lookup("../secret").is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
