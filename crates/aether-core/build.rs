use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=AETHER_GIT_SHA");
    if let Ok(git_dir) = std::fs::canonicalize("../../.git") {
        let head = git_dir.join("HEAD");
        if head.exists() {
            println!("cargo:rerun-if-changed={}", head.display());
            if let Ok(raw) = std::fs::read_to_string(&head) {
                if let Some(ref_path) = raw.trim().strip_prefix("ref: ") {
                    let full_ref = git_dir.join(ref_path);
                    if full_ref.exists() {
                        println!("cargo:rerun-if-changed={}", full_ref.display());
                    }
                }
            }
        }
    }

    let git_sha = std::env::var("AETHER_GIT_SHA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let out = Command::new("git")
                .args(["rev-parse", "--short=7", "HEAD"])
                .output()
                .ok()?;
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
            None
        })
        .unwrap_or_else(|| "unknown".to_string());

    let target = std::env::var("TARGET")
        .unwrap_or_else(|_| format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS));

    println!("cargo:rustc-env=AETHER_GIT_SHA={git_sha}");
    println!("cargo:rustc-env=AETHER_BUILD_TARGET={target}");
}
