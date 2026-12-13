use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=macos/AetherMacBridge.swift");

    // Client-only SDK builds disable `host-os`: skip compiling ScreenCaptureKit Swift bridge
    // and skip linking macOS host capture frameworks.
    if env::var_os("CARGO_FEATURE_HOST_OS").is_none() {
        return;
    }

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let lib_path = out_dir.join("libaether_mac_bridge.a");

    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "aarch64".to_string());
    let swift_arch = match target_arch.as_str() {
        "aarch64" => "arm64",
        other => other,
    };
    let swift_target = format!("{swift_arch}-apple-macos13.0");

    let status = Command::new("swiftc")
        .args([
            "-emit-library",
            "-static",
            "-O",
            "-parse-as-library",
            "-target",
            &swift_target,
            "macos/AetherMacBridge.swift",
            "-o",
        ])
        .arg(&lib_path)
        .status()
        .expect("failed to invoke swiftc; install Xcode Command Line Tools on macOS");

    assert!(
        status.success(),
        "swiftc failed compiling macos/AetherMacBridge.swift"
    );

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=aether_mac_bridge");

    // Link required macOS system frameworks for ScreenCaptureKit, VideoToolbox, CoreImage, CGEvent, IOKit.
    for fw in [
        "Foundation",
        "AppKit",
        "CoreFoundation",
        "CoreAudio",
        "CoreGraphics",
        "CoreImage",
        "CoreMedia",
        "CoreVideo",
        "VideoToolbox",
        "ScreenCaptureKit",
        "IOKit",
        "ApplicationServices",
    ] {
        println!("cargo:rustc-link-lib=framework={fw}");
    }

    // Link Swift standard runtime libraries & toolchain compatibility libs for static Swift bridges.
    if let Ok(out) = Command::new("xcrun").args(["--show-sdk-path"]).output() {
        if out.status.success() {
            let sdk = String::from_utf8_lossy(&out.stdout).trim().to_string();
            println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
        }
    }
    if let Ok(out) = Command::new("swiftc")
        .args(["-target", &swift_target, "-print-target-info"])
        .output()
    {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let trimmed = line.trim().trim_matches(',').trim_matches('"');
                if trimmed.contains("/usr/lib/swift/macosx")
                    && std::path::Path::new(trimmed).exists()
                {
                    println!("cargo:rustc-link-search=native={trimmed}");
                }
            }
        }
    }
    println!("cargo:rustc-link-search=native=/usr/lib/swift");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}
