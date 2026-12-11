#!/usr/bin/env bash
set -euo pipefail

# Rebuild AetherDesk (GUI + CLI host/viewer) and update /Applications/AetherDesk.app in-place.
# Uses a persistent local code-signing identity ("AetherDesk Local Signing") if available so macOS
# TCC permissions (Screen Recording & Accessibility) survive future rebuilds without re-granting.
#
# Usage:
#   bash scripts/macos-update-app.sh [--create-cert]

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

CREATE_CERT=0
for arg in "$@"; do
  case "${arg}" in
    --create-cert) CREATE_CERT=1 ;;
    *) echo "Unknown option: ${arg}" >&2; exit 1 ;;
  esac
done

export PATH="${HOME}/.cargo/bin:${PATH}"

CERT_NAME="AetherDesk Local Signing"
SIGN_IDENTITY="${AETHER_MAC_SIGN_ID:-}"

if [ -z "${SIGN_IDENTITY}" ]; then
  if security find-identity -v -p codesigning 2>/dev/null | grep -q "${CERT_NAME}"; then
    SIGN_IDENTITY="${CERT_NAME}"
  elif [ "${CREATE_CERT}" -eq 1 ]; then
    echo "Creating persistent local self-signed codesigning certificate '${CERT_NAME}'..."
    TMP_CERT_DIR="$(mktemp -d)"
    trap 'rm -rf "${TMP_CERT_DIR}"' EXIT
    cat > "${TMP_CERT_DIR}/cert.cfg" <<'EOF'
[ req ]
distinguished_name = req_dn
x509_extensions = v3_codesign
prompt = no

[ req_dn ]
CN = AetherDesk Local Signing

[ v3_codesign ]
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
basicConstraints = critical, CA:false
EOF
    OPENSSL_BIN="openssl"
    if [ -x "/usr/bin/openssl" ]; then
      # Prefer Apple LibreSSL so PKCS12 output is always compatible with `security import`.
      OPENSSL_BIN="/usr/bin/openssl"
    fi
    "${OPENSSL_BIN}" req -x509 -newkey rsa:2048 -nodes \
      -keyout "${TMP_CERT_DIR}/key.pem" \
      -out "${TMP_CERT_DIR}/cert.pem" \
      -days 3650 \
      -config "${TMP_CERT_DIR}/cert.cfg" >/dev/null 2>&1
    "${OPENSSL_BIN}" pkcs12 -export \
      -inkey "${TMP_CERT_DIR}/key.pem" \
      -in "${TMP_CERT_DIR}/cert.pem" \
      -out "${TMP_CERT_DIR}/cert.p12" \
      -passout pass:aetherdesk >/dev/null 2>&1
    security import "${TMP_CERT_DIR}/cert.p12" \
      -k "${HOME}/Library/Keychains/login.keychain-db" \
      -P aetherdesk \
      -T /usr/bin/codesign >/dev/null
    security add-trusted-cert -d -r trustRoot -p codeSign \
      -k "${HOME}/Library/Keychains/login.keychain-db" \
      "${TMP_CERT_DIR}/cert.pem" || true
    if security find-identity -v -p codesigning 2>/dev/null | grep -q "${CERT_NAME}"; then
      SIGN_IDENTITY="${CERT_NAME}"
    else
      echo "Warning: local certificate created but not yet trusted for codesigning; falling back to ad-hoc."
      SIGN_IDENTITY="-"
    fi
  else
    SIGN_IDENTITY="-"
  fi
fi

echo "==> Building release binaries (AetherDesk, aether-host, aether-viewer)..."
cargo build --release -p aether-desk -p aether-host -p aether-viewer

APP_DIR="/Applications/AetherDesk.app"
if [ ! -d "${APP_DIR}/Contents/MacOS" ]; then
  echo "==> /Applications/AetherDesk.app not found; creating bundle via create-dmg.sh..."
  VERSION="$(grep -m1 '^version = ' Cargo.toml | sed 's/version = "\(.*\)"/\1/')"
  mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"
  cat > "${APP_DIR}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>zh_CN</string>
    <key>CFBundleDisplayName</key>
    <string>AetherDesk</string>
    <key>CFBundleExecutable</key>
    <string>AetherDesk</string>
    <key>CFBundleIconFile</key>
    <string>AetherDesk</string>
    <key>CFBundleIdentifier</key>
    <string>com.aetherdesk.app</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>AetherDesk</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSScreenCaptureUsageDescription</key>
    <string>AetherDesk 需要屏幕录制权限以低延迟硬件编码本机画面并传输至您授权的远端设备。</string>
    <key>NSAppleEventsUsageDescription</key>
    <string>AetherDesk 需要辅助功能与事件控制权限以响应您授权的远端鼠标键盘操作。</string>
</dict>
</plist>
EOF
fi

echo "==> Stopping existing AetherDesk instance..."
pkill -x AetherDesk 2>/dev/null || true
sleep 1

echo "==> Updating binaries in ${APP_DIR}..."
cp target/release/AetherDesk "${APP_DIR}/Contents/MacOS/AetherDesk"
cp target/release/aether-host "${APP_DIR}/Contents/MacOS/aether-host"
cp target/release/aether-viewer "${APP_DIR}/Contents/MacOS/aether-viewer"
chmod +x "${APP_DIR}/Contents/MacOS/AetherDesk" \
         "${APP_DIR}/Contents/MacOS/aether-host" \
         "${APP_DIR}/Contents/MacOS/aether-viewer"

# Refresh app icon (.icns) and bundle version on every update so Dock/Finder always show the new brand icon.
VERSION="$(grep -m1 '^version = ' Cargo.toml | sed 's/version = "\(.*\)"/\1/')"
SRC_PNG="assets/icon/icon-1024.png"
if [ -f "${SRC_PNG}" ] && command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
  echo "==> Refreshing AetherDesk.icns app icon from ${SRC_PNG}..."
  ICON_TMP="$(mktemp -d)"
  ICONSET="${ICON_TMP}/AetherDesk.iconset"
  mkdir -p "${ICONSET}" "${APP_DIR}/Contents/Resources"
  for s in 16 32 128 256 512; do
    sips -z "${s}" "${s}" "${SRC_PNG}" --out "${ICONSET}/icon_${s}x${s}.png" >/dev/null
    s2=$((s * 2))
    sips -z "${s2}" "${s2}" "${SRC_PNG}" --out "${ICONSET}/icon_${s}x${s}@2x.png" >/dev/null
  done
  iconutil -c icns "${ICONSET}" -o "${APP_DIR}/Contents/Resources/AetherDesk.icns"
  rm -rf "${ICON_TMP}"
fi
if [ -f "${APP_DIR}/Contents/Info.plist" ] && command -v /usr/libexec/PlistBuddy >/dev/null 2>&1; then
  /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "${APP_DIR}/Contents/Info.plist" 2>/dev/null || true
  /usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${VERSION}" "${APP_DIR}/Contents/Info.plist" 2>/dev/null || true
fi

echo "==> Signing ${APP_DIR} with identity: ${SIGN_IDENTITY}"
codesign --force --deep --sign "${SIGN_IDENTITY}" "${APP_DIR}"
xattr -dr com.apple.quarantine "${APP_DIR}" 2>/dev/null || true
touch "${APP_DIR}" "${APP_DIR}/Contents/Info.plist" 2>/dev/null || true

if [ "${SIGN_IDENTITY}" = "-" ]; then
  echo ""
  echo "Note: Signed with ad-hoc (-). macOS TCC binds ad-hoc signatures to CDHash, so after"
  echo "rebuilding you may need to remove (-) and re-add AetherDesk in Screen Recording &"
  echo "Accessibility. Run once with --create-cert to create a stable local signing cert."
fi

echo "==> Launching AetherDesk..."
open -a "${APP_DIR}"
echo "Done."
