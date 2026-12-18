//! Self-update manifest checker, SHA-256 verified portable archive extractor, and atomic OS-native
//! binary swap/relaunch helper for Windows and macOS.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::Archive;

use crate::version::{current_release_target, is_newer_version, APP_VERSION, GIT_SHA};
use crate::CoreError;

/// Default GitHub Releases manifest URL (no API rate limit).
pub const DEFAULT_UPDATE_MANIFEST_URL: &str =
    "https://github.com/5102a/aether-desk/releases/latest/download/latest.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseAssetInfo {
    pub archive_name: String,
    pub archive_url: String,
    pub archive_sha256: String,
    #[serde(default)]
    pub installer_name: String,
    #[serde(default)]
    pub installer_url: String,
    #[serde(default)]
    pub installer_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: String,
    pub tag: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub notes_url: String,
    #[serde(default)]
    pub assets: BTreeMap<String, ReleaseAssetInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub current_git_sha: String,
    pub release_target: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub published_at: String,
    pub notes_url: String,
    pub update_available: bool,
    pub asset: Option<ReleaseAssetInfo>,
}

/// Resolve the manifest URL (explicit override -> `AETHER_UPDATE_URL` env -> GitHub Releases default).
pub fn resolve_manifest_url(override_url: Option<&str>) -> String {
    if let Some(u) = override_url.map(str::trim).filter(|s| !s.is_empty()) {
        return u.to_string();
    }
    if let Ok(env_url) = std::env::var("AETHER_UPDATE_URL") {
        let trimmed = env_url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    DEFAULT_UPDATE_MANIFEST_URL.to_string()
}

#[allow(deprecated)]
fn ensure_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Fetch `latest.json` and compare it against the running binary's semantic version.
pub async fn check_for_update(
    manifest_url_override: Option<&str>,
) -> Result<UpdateCheckResult, CoreError> {
    ensure_tls_provider();
    let url = resolve_manifest_url(manifest_url_override);
    let client = reqwest::Client::builder()
        .user_agent(format!("AetherDesk/{APP_VERSION}"))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| CoreError::Tunnel(format!("failed building HTTP client: {e}")))?;

    let resp =
        client.get(&url).send().await.map_err(|e| {
            CoreError::Tunnel(format!("failed fetching update manifest ({url}): {e}"))
        })?;

    if !resp.status().is_success() {
        return Err(CoreError::Tunnel(format!(
            "update manifest returned HTTP {} ({url})",
            resp.status()
        )));
    }

    let manifest: ReleaseManifest = resp
        .json()
        .await
        .map_err(|e| CoreError::Tunnel(format!("invalid update manifest JSON: {e}")))?;

    let target = current_release_target().to_string();
    let asset = manifest.assets.get(&target).cloned();
    let update_available = is_newer_version(APP_VERSION, &manifest.version);

    Ok(UpdateCheckResult {
        current_version: APP_VERSION.to_string(),
        current_git_sha: GIT_SHA.to_string(),
        release_target: target,
        latest_version: manifest.version,
        latest_tag: manifest.tag,
        published_at: manifest.published_at,
        notes_url: manifest.notes_url,
        update_available,
        asset,
    })
}

/// Download a `.tar.gz` release archive, verify its exact SHA-256 digest, and extract binaries
/// safely into `stage_dir` (blocking path traversal and unexpected paths).
pub async fn download_and_stage_release(
    asset: &ReleaseAssetInfo,
    stage_dir: &Path,
) -> Result<PathBuf, CoreError> {
    download_and_stage_release_with_progress(asset, stage_dir, |_, _| {}).await
}

/// Streaming variant of [`download_and_stage_release`] that reports `(downloaded_bytes, total_bytes)`
/// while downloading the release archive, before verifying SHA-256 and extracting binaries.
pub async fn download_and_stage_release_with_progress<F>(
    asset: &ReleaseAssetInfo,
    stage_dir: &Path,
    mut on_progress: F,
) -> Result<PathBuf, CoreError>
where
    F: FnMut(u64, Option<u64>),
{
    ensure_tls_provider();
    let client = reqwest::Client::builder()
        .user_agent(format!("AetherDesk/{APP_VERSION}"))
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|e| CoreError::Tunnel(format!("failed building download client: {e}")))?;

    let mut resp =
        client.get(&asset.archive_url).send().await.map_err(|e| {
            CoreError::Tunnel(format!("download failed ({}): {e}", asset.archive_url))
        })?;

    if !resp.status().is_success() {
        return Err(CoreError::Tunnel(format!(
            "release archive returned HTTP {} ({})",
            resp.status(),
            asset.archive_url
        )));
    }

    let total_bytes = resp.content_length();
    let mut bytes = Vec::with_capacity(total_bytes.unwrap_or(0).min(64 * 1024 * 1024) as usize);
    let mut downloaded: u64 = 0;
    on_progress(0, total_bytes);

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| CoreError::Tunnel(format!("failed reading release archive chunk: {e}")))?
    {
        bytes.extend_from_slice(&chunk);
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        on_progress(downloaded, total_bytes);
    }

    verify_and_extract_tar_gz(&bytes, &asset.archive_sha256, stage_dir)?;
    Ok(stage_dir.to_path_buf())
}

const UPDATE_NOTICE_FILES: [&str; 3] = ["LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY_NOTICES.txt"];

/// Verify the archive digest and stage the supported binaries and distribution notices.
pub fn verify_and_extract_tar_gz(
    archive_bytes: &[u8],
    expected_sha256_hex: &str,
    stage_dir: &Path,
) -> Result<Vec<PathBuf>, CoreError> {
    let actual_hex = sha256_hex(archive_bytes);
    let expected_norm = expected_sha256_hex.trim().to_ascii_lowercase();
    if expected_norm.len() != 64 || actual_hex != expected_norm {
        return Err(CoreError::Tunnel(format!(
            "SHA-256 mismatch for update archive: expected {expected_norm}, got {actual_hex}"
        )));
    }

    if stage_dir.exists() {
        let _ = std::fs::remove_dir_all(stage_dir);
    }
    std::fs::create_dir_all(stage_dir)?;

    let extract_result = (|| -> Result<Vec<PathBuf>, CoreError> {
        let gz = GzDecoder::new(archive_bytes);
        let mut archive = Archive::new(gz);
        let mut extracted = Vec::new();
        let mut has_binary = false;

        for entry_res in archive.entries()? {
            let mut entry = entry_res?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let rel = entry.path()?.into_owned();
            if rel.is_absolute()
                || rel.components().any(|c| {
                    matches!(
                        c,
                        Component::ParentDir | Component::RootDir | Component::Prefix(_)
                    )
                })
            {
                return Err(CoreError::Tunnel(format!(
                    "rejected unsafe archive entry path: {}",
                    rel.display()
                )));
            }
            let Some(file_name) = rel.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let is_binary = is_allowed_binary_name(file_name);
            if !is_binary && !UPDATE_NOTICE_FILES.contains(&file_name) {
                continue;
            }
            let dst = stage_dir.join(file_name);
            let mut out = std::fs::File::create(&dst)?;
            std::io::copy(&mut entry, &mut out)?;
            out.flush()?;
            #[cfg(unix)]
            if is_binary {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755));
            }
            has_binary |= is_binary;
            extracted.push(dst);
        }

        if !has_binary {
            return Err(CoreError::Tunnel(
                "update archive contained no recognized AetherDesk binaries".into(),
            ));
        }
        Ok(extracted)
    })();

    if extract_result.is_err() {
        let _ = std::fs::remove_dir_all(stage_dir);
    }
    extract_result
}

fn is_allowed_binary_name(name: &str) -> bool {
    matches!(
        name,
        "AetherDesk"
            | "aether-host"
            | "aether-viewer"
            | "AetherDesk.exe"
            | "aether-host.exe"
            | "aether-viewer.exe"
    )
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// What process mode to relaunch after atomic binary replacement finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateRelaunchMode {
    /// Do not relaunch any daemon/GUI after replacing binaries.
    None,
    /// Relaunch the Desktop GUI (`AetherDesk`).
    Gui,
    /// Relaunch the Headless Core Daemon (`aether-host daemon`, ideal for Linux/servers).
    HeadlessDaemon,
}

/// Spawn a detached OS-native swap helper that waits for this process to exit, stops any running
/// single-instance binary cleanly, atomically replaces all binaries from `stage_dir`, re-signs
/// `/Applications/AetherDesk.app` on macOS (preserving TCC), and relaunches in `relaunch_mode`.
pub fn spawn_self_update_helper(stage_dir: &Path, restart_gui: bool) -> Result<(), CoreError> {
    spawn_self_update_helper_with_mode(
        stage_dir,
        if restart_gui {
            UpdateRelaunchMode::Gui
        } else {
            UpdateRelaunchMode::None
        },
    )
}

pub fn spawn_self_update_helper_with_mode(
    stage_dir: &Path,
    relaunch_mode: UpdateRelaunchMode,
) -> Result<(), CoreError> {
    let current_exe = std::env::current_exe()?;
    let install_dir = current_exe.parent().ok_or_else(|| {
        CoreError::Tunnel("could not resolve current executable directory".into())
    })?;
    let pid = std::process::id();

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW and DETACHED_PROCESS are mutually exclusive on Windows;
        // combining them causes powershell.exe to exit silently without running the script.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

        let current_exe_name = current_exe
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("AetherDesk.exe");
        let is_dev_tauri_name = current_exe_name.eq_ignore_ascii_case("aether-desktop-tauri.exe");
        let gui_relaunch_path = if is_dev_tauri_name {
            current_exe.clone()
        } else {
            install_dir.join("AetherDesk.exe")
        };
        let extra_dev_swap = if is_dev_tauri_name {
            format!(
                "$srcGui = Join-Path '{}' 'AetherDesk.exe'\n\
                 $dstDev = '{}'\n\
                 if (Test-Path $srcGui) {{\n\
                   for ($r = 0; $r -lt 12; $r++) {{\n\
                     try {{ Copy-Item -Force $srcGui $dstDev -ErrorAction Stop; break }} catch {{\n\
                       if (Test-Path $dstDev) {{\n\
                         try {{\n\
                           Remove-Item -Force \"$dstDev.old\" -ErrorAction SilentlyContinue\n\
                           Move-Item -Force $dstDev \"$dstDev.old\" -ErrorAction Stop\n\
                           Copy-Item -Force $srcGui $dstDev -ErrorAction Stop\n\
                           break\n\
                         }} catch {{ Start-Sleep -Milliseconds 350 }}\n\
                       }} else {{ Start-Sleep -Milliseconds 350 }}\n\
                     }}\n\
                   }}\n\
                 }}\n",
                ps_escape(&stage_dir.display().to_string()),
                ps_escape(&current_exe.display().to_string()),
            )
        } else {
            String::new()
        };
        let notice_names = UPDATE_NOTICE_FILES
            .map(|name| format!("'{name}'"))
            .join(", ");
        let notice_stage = ps_escape(&stage_dir.display().to_string());
        let notice_target = ps_escape(&install_dir.display().to_string());
        let script_path = std::env::temp_dir().join(format!("aether-self-update-{pid}.ps1"));
        let relaunch_line = match relaunch_mode {
            UpdateRelaunchMode::Gui => format!(
                "if (Test-Path '{}') {{ Start-Process -FilePath '{}' }}",
                ps_escape(&gui_relaunch_path.display().to_string()),
                ps_escape(&gui_relaunch_path.display().to_string()),
            ),
            UpdateRelaunchMode::HeadlessDaemon => format!(
                "if (-not $hasSvc -and (Test-Path '{}')) {{ Start-Process -WindowStyle Hidden -FilePath '{}' -ArgumentList 'daemon' }}",
                ps_escape(&install_dir.join("aether-host.exe").display().to_string()),
                ps_escape(&install_dir.join("aether-host.exe").display().to_string()),
            ),
            UpdateRelaunchMode::None => String::new(),
        };
        let script = format!(
            "$ErrorActionPreference = 'SilentlyContinue'\n\
             for ($i = 0; $i -lt 40; $i++) {{\n\
               if (-not (Get-Process -Id {pid} -ErrorAction SilentlyContinue)) {{ break }}\n\
               Start-Sleep -Milliseconds 250\n\
             }}\n\
             $hasSvc = $false\n\
             $svc = Get-Service -Name 'AetherDeskService' -ErrorAction SilentlyContinue\n\
             if ($svc) {{\n\
               $hasSvc = $true\n\
               if ($svc.Status -ne 'Stopped') {{\n\
                 Stop-Service -Name 'AetherDeskService' -Force -ErrorAction SilentlyContinue\n\
                 for ($s = 0; $s -lt 40; $s++) {{\n\
                   $svc.Refresh()\n\
                   if ($svc.Status -eq 'Stopped') {{ break }}\n\
                   Start-Sleep -Milliseconds 200\n\
                 }}\n\
               }}\n\
             }}\n\
             Get-Process -Name 'AetherDesk' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue\n\
             Get-Process -Name 'aether-desktop-tauri' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue\n\
             if (-not $hasSvc) {{\n\
               Get-Process -Name 'aether-host' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue\n\
             }}\n\
             Start-Sleep -Milliseconds 500\n\
             Get-ChildItem -Path '{}' -Filter '*.old' -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue\n\
             foreach ($bin in @('AetherDesk.exe', 'aether-host.exe', 'aether-viewer.exe')) {{\n\
               $src = Join-Path '{}' $bin\n\
               $dst = Join-Path '{}' $bin\n\
               if (Test-Path $src) {{\n\
                 for ($r = 0; $r -lt 12; $r++) {{\n\
                   try {{ Copy-Item -Force $src $dst -ErrorAction Stop; break }} catch {{\n\
                     if (Test-Path $dst) {{\n\
                       try {{\n\
                         Remove-Item -Force \"$dst.old\" -ErrorAction SilentlyContinue\n\
                         Move-Item -Force $dst \"$dst.old\" -ErrorAction Stop\n\
                         Copy-Item -Force $src $dst -ErrorAction Stop\n\
                         break\n\
                       }} catch {{ Start-Sleep -Milliseconds 350 }}\n\
                     }} else {{ Start-Sleep -Milliseconds 350 }}\n\
                   }}\n\
                 }}\n\
               }}\n\
             }}\n\
             {extra_dev_swap}\
             foreach ($notice in @({notice_names})) {{\n\
               $src = Join-Path '{notice_stage}' $notice\n\
               if (Test-Path -LiteralPath $src) {{ Copy-Item -LiteralPath $src -Destination (Join-Path '{notice_target}' $notice) -Force }}\n\
             }}\n\
             if ($hasSvc) {{\n\
               Start-Service -Name 'AetherDeskService' -ErrorAction SilentlyContinue\n\
             }}\n\
             Start-Process -FilePath 'ie4uinit.exe' -ArgumentList '-show' -WindowStyle Hidden -ErrorAction SilentlyContinue\n\
             {relaunch_line}\n\
             Remove-Item -Recurse -Force '{}' -ErrorAction SilentlyContinue\n\
             Remove-Item -Force '{}' -ErrorAction SilentlyContinue\n",
            ps_escape(&install_dir.display().to_string()),
            ps_escape(&stage_dir.display().to_string()),
            ps_escape(&install_dir.display().to_string()),
            ps_escape(&stage_dir.display().to_string()),
            ps_escape(&script_path.display().to_string()),
        );
        std::fs::write(&script_path, script)?;
        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script_path)
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let app_dir = if install_dir.ends_with("Contents/MacOS") {
            install_dir
                .parent()
                .and_then(|p| p.parent())
                .unwrap_or(Path::new("/Applications/AetherDesk.app"))
                .to_path_buf()
        } else {
            PathBuf::from("/Applications/AetherDesk.app")
        };
        let target_macos = app_dir.join("Contents/MacOS");
        let notice_names = UPDATE_NOTICE_FILES.join(" ");
        let notice_stage = stage_dir.display();
        let notice_resources = app_dir.join("Contents/Resources");
        let notice_target = notice_resources.display();
        let script_path = std::env::temp_dir().join(format!("aether-self-update-{pid}.sh"));
        let relaunch = match relaunch_mode {
            UpdateRelaunchMode::Gui => format!("open -a \"{}\"", app_dir.display()),
            UpdateRelaunchMode::HeadlessDaemon => format!(
                "nohup \"{}/aether-host\" daemon </dev/null >/dev/null 2>&1 &",
                target_macos.display()
            ),
            UpdateRelaunchMode::None => String::new(),
        };
        let script = format!(
            "#!/usr/bin/env bash\n\
             set -euo pipefail\n\
             unset TMPDIR TEMP TMP\n\
             for i in $(seq 1 30); do kill -0 {pid} 2>/dev/null || break; sleep 0.25; done\n\
             pkill -x AetherDesk 2>/dev/null || true\n\
             pkill -x aether-host 2>/dev/null || true\n\
             sleep 0.8\n\
             mkdir -p \"{}\"\n\
             for bin in AetherDesk aether-host aether-viewer; do\n\
               if [ -f \"{}/$bin\" ]; then\n\
                 cp \"{}/$bin\" \"{}/$bin\"\n\
                 chmod +x \"{}/$bin\"\n\
               fi\n\
             done\n\
             if [ -f \"{}/AetherDesk.icns\" ]; then\n\
               mkdir -p \"{}/Contents/Resources\"\n\
               cp \"{}/AetherDesk.icns\" \"{}/Contents/Resources/AetherDesk.icns\"\n\
             fi\n\
             for notice in {notice_names}; do\n\
               if [ -f \"{notice_stage}/$notice\" ]; then\n\
                 mkdir -p \"{notice_target}\"\n\
                 cp \"{notice_stage}/$notice\" \"{notice_target}/$notice\"\n\
               fi\n\
             done\n\
             if [ -d \"{}\" ]; then\n\
               if security find-identity -v -p codesigning 2>/dev/null | grep -q \"AetherDesk Local Signing\"; then\n\
                 codesign --force --deep --sign \"AetherDesk Local Signing\" \"{}\"\n\
               else\n\
                 codesign --force --deep --sign - \"{}\"\n\
               fi\n\
               xattr -dr com.apple.quarantine \"{}\" 2>/dev/null || true\n\
               touch \"{}\" \"{}/Contents/Info.plist\" 2>/dev/null || true\n\
             fi\n\
             {relaunch}\n\
             rm -rf \"{}\" \"{}\"\n",
            target_macos.display(),
            stage_dir.display(),
            stage_dir.display(),
            target_macos.display(),
            target_macos.display(),
            stage_dir.display(),
            app_dir.display(),
            stage_dir.display(),
            app_dir.display(),
            app_dir.display(),
            app_dir.display(),
            app_dir.display(),
            app_dir.display(),
            app_dir.display(),
            app_dir.display(),
            stage_dir.display(),
            script_path.display(),
        );
        std::fs::write(&script_path, script)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;
        std::process::Command::new("nohup")
            .arg(&script_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let notice_names = UPDATE_NOTICE_FILES.join(" ");
        let notice_stage = stage_dir.display();
        let notice_target = install_dir.display();
        let script_path = std::env::temp_dir().join(format!("aether-self-update-{pid}.sh"));
        let relaunch = match relaunch_mode {
            UpdateRelaunchMode::Gui => format!(
                "if [ -x \"{0}/AetherDesk\" ]; then nohup \"{0}/AetherDesk\" </dev/null >/dev/null 2>&1 & elif [ -x \"{0}/aether-host\" ]; then nohup \"{0}/aether-host\" daemon </dev/null >/dev/null 2>&1 & fi",
                install_dir.display()
            ),
            UpdateRelaunchMode::HeadlessDaemon => format!(
                "nohup \"{}/aether-host\" daemon </dev/null >/dev/null 2>&1 &",
                install_dir.display()
            ),
            UpdateRelaunchMode::None => String::new(),
        };
        let script = format!(
            "#!/usr/bin/env bash\n\
             set -euo pipefail\n\
             for i in $(seq 1 30); do kill -0 {pid} 2>/dev/null || break; sleep 0.25; done\n\
             pkill -x aether-host 2>/dev/null || true\n\
             sleep 0.5\n\
             for bin in aether-host aether-viewer AetherDesk; do\n\
               if [ -f \"{}/$bin\" ]; then\n\
                 install -m 755 \"{}/$bin\" \"{}/$bin\"\n\
               fi\n\
             done\n\
             for notice in {notice_names}; do\n\
               if [ -f \"{notice_stage}/$notice\" ]; then\n\
                 install -m 644 \"{notice_stage}/$notice\" \"{notice_target}/$notice\"\n\
               fi\n\
             done\n\
             {relaunch}\n\
             rm -rf \"{}\" \"{}\"\n",
            stage_dir.display(),
            stage_dir.display(),
            install_dir.display(),
            stage_dir.display(),
            script_path.display(),
        );
        std::fs::write(&script_path, script)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;
        std::process::Command::new("nohup")
            .arg(&script_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn ps_escape(s: &str) -> String {
    s.replace('\'', "''")
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;

    #[test]
    fn verify_and_extract_tar_gz_validates_sha256_and_extracts_binaries() {
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut builder = tar::Builder::new(&mut gz);
            let data = b"dummy-binary-payload";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "AetherDesk.exe", &data[..])
                .unwrap();
            builder.finish().unwrap();
        }
        let archive_bytes = gz.finish().unwrap();
        let digest = sha256_hex(&archive_bytes);

        let stage =
            std::env::temp_dir().join(format!("aether-updater-test-{}", std::process::id()));
        let extracted = verify_and_extract_tar_gz(&archive_bytes, &digest, &stage)
            .expect("valid archive should extract");
        assert_eq!(extracted.len(), 1);
        assert_eq!(
            std::fs::read(&extracted[0]).unwrap(),
            b"dummy-binary-payload"
        );

        let bad = verify_and_extract_tar_gz(
            &archive_bytes,
            "0000000000000000000000000000000000000000000000000000000000000000",
            &stage,
        );
        assert!(bad.is_err(), "mismatched SHA-256 must be rejected");
        let _ = std::fs::remove_dir_all(&stage);
    }

    #[test]
    fn update_archives_stage_notices_as_data_and_still_require_a_binary() {
        fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
            let mut gz = GzEncoder::new(Vec::new(), Compression::default());
            {
                let mut builder = tar::Builder::new(&mut gz);
                for (name, data) in files {
                    let mut header = tar::Header::new_gnu();
                    header.set_size(data.len() as u64);
                    header.set_mode(0o755);
                    header.set_cksum();
                    builder.append_data(&mut header, name, *data).unwrap();
                }
                builder.finish().unwrap();
            }
            gz.finish().unwrap()
        }

        let stage =
            std::env::temp_dir().join(format!("aether-update-notices-{}", std::process::id()));
        let archive_bytes = archive(&[
            ("AetherDesk", b"binary"),
            ("LICENSE-MIT", b"MIT text"),
            ("LICENSE-APACHE", b"Apache text"),
            ("THIRD_PARTY_NOTICES.txt", b"Third-party notices"),
            ("unexpected.txt", b"not part of the update"),
        ]);
        let extracted =
            verify_and_extract_tar_gz(&archive_bytes, &sha256_hex(&archive_bytes), &stage).unwrap();
        assert_eq!(extracted.len(), 4);
        for (name, expected) in UPDATE_NOTICE_FILES.into_iter().zip([
            b"MIT text".as_slice(),
            b"Apache text".as_slice(),
            b"Third-party notices".as_slice(),
        ]) {
            let notice = stage.join(name);
            assert_eq!(std::fs::read(&notice).unwrap(), expected);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(notice.metadata().unwrap().permissions().mode() & 0o111, 0);
            }
        }
        assert!(!stage.join("unexpected.txt").exists());

        let notices_only = archive(&[("LICENSE-MIT", b"MIT text")]);
        assert!(
            verify_and_extract_tar_gz(&notices_only, &sha256_hex(&notices_only), &stage).is_err()
        );
        let _ = std::fs::remove_dir_all(stage);
    }
}
