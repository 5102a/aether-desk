#!/usr/bin/env bash
set -euo pipefail

echo "=== AetherDesk macOS M2 Pro Host Setup & Release Build ==="

if ! command -v swiftc >/dev/null 2>&1; then
  echo "Xcode Command Line Tools not found. Run: xcode-select --install"
  exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "Rust toolchain not found. Installing rustup (dependency MSRV 1.95; rust-toolchain.toml pins 1.100.1)..."
  # rustup fetches the pinned 1.100.1 toolchain from the repository's rust-toolchain.toml on first cargo call.
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
  source "$HOME/.cargo/env"
fi

echo "Building aether-host (Route A2: ScreenCaptureKit + VideoToolbox HEVC 10-bit + CGEvent)..."
cargo build --release -p aether-host

echo ""
echo "Build complete: target/release/aether-host"
echo "Before first run, grant Terminal / aether-host permissions in:"
echo "  System Settings -> Privacy & Security -> Screen Recording"
echo "  System Settings -> Privacy & Security -> Accessibility"
echo ""
echo "Start Host example:"
echo "  ./target/release/aether-host \\"
echo "    --key-file ~/.config/aether-desk/host.key \\"
echo "    --allow-peer <WINDOWS_VIEWER_ENDPOINT_ID> \\"
echo "    --relay-url https://<YOUR_RELAY_HOST>/"
