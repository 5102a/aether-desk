#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
IOS_DIR="$ROOT_DIR/apps/ios"
OUT_FW="$IOS_DIR/Frameworks/AetherMobileFFI.xcframework"

case "${1:-}" in
  "") targets=(aarch64-apple-ios aarch64-apple-ios-sim) ;;
  --device-only) targets=(aarch64-apple-ios) ;;
  *) echo "Usage: $0 [--device-only]" >&2; exit 2 ;;
esac

cd "$ROOT_DIR"
echo "==> Adding iOS Rust targets: ${targets[*]}"
rustup target add "${targets[@]}"

echo "==> Building aether-mobile-ffi staticlibs..."
# Match the iOS deployment target in apps/ios/project.yml.
export IPHONEOS_DEPLOYMENT_TARGET=16.0
for target in "${targets[@]}"; do
  cargo rustc --release -p aether-mobile-ffi --lib --target "$target" --crate-type staticlib
done

echo "==> Generating UniFFI Swift bindings into apps/ios/Generated..."
mkdir -p "$IOS_DIR/Generated" "$IOS_DIR/Frameworks"
cargo run -p aether-uniffi-bindgen --bin uniffi-bindgen -- generate \
  --library "$ROOT_DIR/target/aarch64-apple-ios/release/libaether_mobile_ffi.a" \
  --language swift \
  --out-dir "$IOS_DIR/Generated"

HEADERS_DIR="$(mktemp -d "${TMPDIR:-/tmp}/aether-ios-headers.XXXXXX")"
trap 'rm -rf "$HEADERS_DIR"' EXIT
# Remove the old staging directory so Swift finds only the packaged module map.
rm -rf "$IOS_DIR/Generated/headers" "$OUT_FW"
cp "$IOS_DIR/Generated/"*.h "$HEADERS_DIR/"
cp "$IOS_DIR/Generated/"*.modulemap "$HEADERS_DIR/module.modulemap"

echo "==> Packaging AetherMobileFFI.xcframework..."
xcframework_args=()
for target in "${targets[@]}"; do
  xcframework_args+=(-library "$ROOT_DIR/target/$target/release/libaether_mobile_ffi.a" -headers "$HEADERS_DIR")
done
xcodebuild -create-xcframework "${xcframework_args[@]}" -output "$OUT_FW"

echo "==> Generating Xcode project via XcodeGen (if installed)..."
if command -v xcodegen >/dev/null 2>&1; then
  (cd "$IOS_DIR" && xcodegen generate)
fi

echo "==> iOS XCFramework & bindings ready at $OUT_FW"
