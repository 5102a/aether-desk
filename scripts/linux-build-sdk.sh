#!/usr/bin/env bash
set -euo pipefail

# Build Linux Desktop/Headless SDK:
#   - libaether_c_abi.so + aether_client.h + aether-client.pc (C/C++/Go/C#)
#   - libaether_mobile_ffi.so + UniFFI Python package (sdk/python/aether-client)
#
# Usage:
#   ./scripts/linux-build-sdk.sh [--release] [--skip-tests]

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
PROFILE="debug"
CARGO_FLAGS=(--locked)
SKIP_TESTS=0

for arg in "$@"; do
  case "$arg" in
    --release)
      PROFILE="release-unstripped"
      CARGO_FLAGS+=(--profile release-unstripped)
      ;;
    --skip-tests)
      SKIP_TESTS=1
      ;;
  esac
done

cd "$ROOT_DIR"

echo "==> 1. Building Linux native SDK libraries (aether-mobile-ffi + aether-c-abi, $PROFILE)..."
cargo build "${CARGO_FLAGS[@]}" -p aether-mobile-ffi -p aether-c-abi

TARGET_DIR="$ROOT_DIR/target/$PROFILE"
FFI_SO="$TARGET_DIR/libaether_mobile_ffi.so"
C_ABI_SO="$TARGET_DIR/libaether_c_abi.so"

echo "==> 2. Generating UniFFI Python bindings..."
PY_FFI_DIR="$ROOT_DIR/sdk/python/aether-client/src/aether_client/_ffi"
mkdir -p "$PY_FFI_DIR"
# Extract UniFFI metadata directly from the unstripped release build (no second Debug compile),
# then strip symbols only on the staged distribution copies.
cargo run --locked -p aether-uniffi-bindgen --bin uniffi-bindgen -- generate \
  --library "$FFI_SO" \
  --language python \
  --out-dir "$PY_FFI_DIR"
cp "$FFI_SO" "$PY_FFI_DIR/libaether_mobile_ffi.so"
: > "$PY_FFI_DIR/__init__.py"

ARCH="$(uname -m)"
DIST_DIR="$ROOT_DIR/dist/sdk/linux-${ARCH}"
mkdir -p "$DIST_DIR/lib/pkgconfig" "$DIST_DIR/include"
cp "$C_ABI_SO" "$DIST_DIR/lib/libaether_c_abi.so"
cp "$FFI_SO" "$DIST_DIR/lib/libaether_mobile_ffi.so"
if [[ "$PROFILE" == "release-unstripped" ]] && command -v strip >/dev/null 2>&1; then
  strip --strip-unneeded "$DIST_DIR/lib/libaether_c_abi.so" "$DIST_DIR/lib/libaether_mobile_ffi.so" "$PY_FFI_DIR/libaether_mobile_ffi.so"
fi
cp "$ROOT_DIR/sdk/c/include/aether_client.h" "$DIST_DIR/include/aether_client.h"
sed "s|@PREFIX@|$DIST_DIR|g" "$ROOT_DIR/sdk/linux/aether-client.pc.in" > "$DIST_DIR/lib/pkgconfig/aether-client.pc"

if [[ "$SKIP_TESTS" -eq 0 ]]; then
  echo "==> 3. Running Rust C-ABI tests and Python + ctypes live smoke verification..."
  cargo test --locked -p aether-c-abi
  AETHER_C_ABI_LIB="$C_ABI_SO" python3 -m unittest discover -s "$ROOT_DIR/sdk/python/aether-client/tests" -v
fi

echo "==> Linux Desktop SDK ready: $DIST_DIR"
