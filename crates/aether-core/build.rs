fn main() {
    println!("cargo:rerun-if-env-changed=AETHER_GIT_SHA");

    // Do not watch `.git/HEAD` or shell out to `git` during dev/PR builds:
    // watching HEAD invalidates `aether-core` and all downstream crates on every commit.
    // Release workflows explicitly pass `AETHER_GIT_SHA` to embed the exact commit hash.
    let git_sha = std::env::var("AETHER_GIT_SHA")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    let target = std::env::var("TARGET")
        .unwrap_or_else(|_| format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS));

    println!("cargo:rustc-env=AETHER_GIT_SHA={git_sha}");
    println!("cargo:rustc-env=AETHER_BUILD_TARGET={target}");
}
