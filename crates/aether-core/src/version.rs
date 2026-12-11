//! Compile-time build & version metadata shared by GUI, CLI, Host, and Self-Updater.

/// Semantic version from workspace `Cargo.toml` (e.g. `"0.3.0"`).
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Short Git commit hash embedded at build time (e.g. `"45cebc3"`).
pub const GIT_SHA: &str = env!("AETHER_GIT_SHA");

/// Rust target triple embedded at build time (e.g. `"x86_64-pc-windows-msvc"`).
pub const BUILD_TARGET: &str = env!("AETHER_BUILD_TARGET");

/// Human-friendly banner string (e.g. `"0.3.0 (45cebc3)"`).
pub fn version_banner() -> String {
    if GIT_SHA == "unknown" || GIT_SHA.is_empty() {
        APP_VERSION.to_string()
    } else {
        format!("{APP_VERSION} ({GIT_SHA})")
    }
}

/// Canonical release asset target key matching `.github/workflows/release.yml` and `latest.json`.
pub const fn current_release_target() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
    )))]
    {
        "unknown"
    }
}

/// Parse a `MAJOR.MINOR.PATCH` string (with optional leading `v` and pre-release suffix).
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let core = trimmed.split(['-', '+', ' ']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// Returns `true` when `candidate` is strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_prefixes_and_prereleases() {
        assert_eq!(parse_semver("v0.4.1"), Some((0, 4, 1)));
        assert_eq!(parse_semver("0.3.0 (45cebc3)"), Some((0, 3, 0)));
        assert!(is_newer_version("0.3.0", "v0.4.0"));
        assert!(is_newer_version("0.3.0", "0.3.1"));
        assert!(!is_newer_version("0.4.0", "0.4.0"));
        assert!(!is_newer_version("0.4.0", "0.3.9"));
    }
}
