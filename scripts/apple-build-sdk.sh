#!/usr/bin/env bash
set -euo pipefail

# Build a unified multi-platform XCFramework (iOS + iOS Simulator + macOS) and refresh UniFFI
# Swift bindings for `sdk/apple/AetherClientSDK`.
#
# Usage:
#   ./scripts/apple-build-sdk.sh              # iOS arm64 + iOS sim arm64 + macOS arm64
#   ./scripts/apple-build-sdk.sh --universal  # Also includes macOS x86_64 via lipo

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SDK_DIR="$ROOT_DIR/sdk/apple/AetherClientSDK"
FFI_SRC_DIR="$SDK_DIR/Sources/AetherClientFFI"
OUT_FW="$SDK_DIR/Frameworks/AetherMobileFFI.xcframework"

UNIVERSAL_MAC=0
if [[ "${1:-}" == "--universal" ]]; then
  UNIVERSAL_MAC=1
fi

cd "$ROOT_DIR"

TARGETS=(aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin)
if [[ "$UNIVERSAL_MAC" -eq 1 ]]; then
  TARGETS+=(x86_64-apple-darwin)
fi

echo "==> 1. Ensuring Rust Apple targets: ${TARGETS[*]}"
rustup target add "${TARGETS[@]}"

echo "==> 2. Building aether-mobile-ffi staticlibs..."
export IPHONEOS_DEPLOYMENT_TARGET=16.0
export MACOSX_DEPLOYMENT_TARGET=13.0
for target in "${TARGETS[@]}"; do
  cargo build --release --locked -p aether-mobile-ffi --lib --target "$target"
done

echo "==> 3. Generating UniFFI Swift bindings into $FFI_SRC_DIR..."
TMP_GEN="$(mktemp -d)"
trap 'rm -rf "$TMP_GEN"' EXIT
mkdir -p "$FFI_SRC_DIR" "$SDK_DIR/Frameworks"

cargo run --locked -p aether-mobile-ffi --bin uniffi-bindgen -- generate \
  --library "$ROOT_DIR/target/aarch64-apple-darwin/release/libaether_mobile_ffi.a" \
  --language swift \
  --config "$ROOT_DIR/crates/aether-mobile-ffi/uniffi.toml" \
  --out-dir "$TMP_GEN"

cp "$TMP_GEN/AetherMobileFFI.swift" "$FFI_SRC_DIR/AetherMobileFFI.swift"

HEADERS_DIR="$TMP_GEN/headers"
mkdir -p "$HEADERS_DIR"
cp "$TMP_GEN/"*.h "$HEADERS_DIR/"
cp "$TMP_GEN/"*.modulemap "$HEADERS_DIR/module.modulemap"

MAC_LIB="$ROOT_DIR/target/aarch64-apple-darwin/release/libaether_mobile_ffi.a"
if [[ "$UNIVERSAL_MAC" -eq 1 ]]; then
  MAC_LIB="$TMP_GEN/libaether_mobile_ffi_macos_universal.a"
  lipo -create \
    "$ROOT_DIR/target/aarch64-apple-darwin/release/libaether_mobile_ffi.a" \
    "$ROOT_DIR/target/x86_64-apple-darwin/release/libaether_mobile_ffi.a" \
    -output "$MAC_LIB"
fi

echo "==> 4. Packaging multi-platform XCFramework at $OUT_FW..."
rm -rf "$OUT_FW"
xcodebuild -create-xcframework \
  -library "$ROOT_DIR/target/aarch64-apple-ios/release/libaether_mobile_ffi.a" -headers "$HEADERS_DIR" \
  -library "$ROOT_DIR/target/aarch64-apple-ios-sim/release/libaether_mobile_ffi.a" -headers "$HEADERS_DIR" \
  -library "$MAC_LIB" -headers "$HEADERS_DIR" \
  -output "$OUT_FW"

echo "==> Apple Unified Swift SDK ready: $SDK_DIR"
