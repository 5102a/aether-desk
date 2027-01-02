#!/usr/bin/env bash
set -euo pipefail

# Rebuild AetherDesk (GUI + CLI host/viewer) and update /Applications/AetherDesk.app in-place.
#
# Local signing policy:
#   - Default: ad-hoc (`codesign --sign -`). It never touches the login keychain, so local rebuilds
#     show no keychain authorization dialog. Rebuilds whose app content is unchanged skip codesign
#     entirely and reuse the existing signature, so they also keep the same CDHash for TCC.
#   - After a content change, ad-hoc TCC identity (Screen Recording / Accessibility) changes with
#     the bundle CDHash and macOS asks again once. For a stable TCC identity across changed builds,
#     opt into a keychain certificate explicitly:
#         bash scripts/macos-update-app.sh --create-cert   # one-time; may ask for admin/keychain once
#         AETHER_MAC_SIGN_ID="AetherDesk Local Signing" bash scripts/macos-update-app.sh
#   - AETHER_APP_DIR overrides the app bundle path (default /Applications/AetherDesk.app).
#
# Usage:
#   bash scripts/macos-update-app.sh [--create-cert] [--skip-build] [--no-launch]

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

CREATE_CERT=0
SKIP_BUILD=0
LAUNCH=1
for arg in "$@"; do
  case "${arg}" in
    --create-cert) CREATE_CERT=1 ;;
    --skip-build) SKIP_BUILD=1 ;;
    --no-launch) LAUNCH=0 ;;
    *) echo "Unknown option: ${arg}" >&2; exit 1 ;;
  esac
done

export PATH="${HOME}/.cargo/bin:${PATH}"

CERT_NAME="AetherDesk Local Signing"
SIGN_IDENTITY="${AETHER_MAC_SIGN_ID:-}"
APP_DIR="${AETHER_APP_DIR:-/Applications/AetherDesk.app}"

if [ "${CREATE_CERT}" -eq 1 ]; then
  echo "Creating persistent local self-signed codesigning certificate '${CERT_NAME}'..."
  TMP_CERT_DIR="$(mktemp -d)"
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
  rm -rf "${TMP_CERT_DIR}"
  echo "Certificate created. Local builds still default to ad-hoc; enable the stable identity with:"
  echo "  AETHER_MAC_SIGN_ID=\"${CERT_NAME}\" bash scripts/macos-update-app.sh"
fi

if [ -z "${SIGN_IDENTITY}" ]; then
  SIGN_IDENTITY="-"
elif [ "${SIGN_IDENTITY}" != "-" ]; then
  if ! security find-identity -v -p codesigning 2>/dev/null | grep -Fq "${SIGN_IDENTITY}"; then
    echo "Error: AETHER_MAC_SIGN_ID='${SIGN_IDENTITY}' is not a valid codesigning identity." >&2
    echo "Leave AETHER_MAC_SIGN_ID unset for ad-hoc signing, or run --create-cert once." >&2
    exit 1
  fi
fi

if [ "${SKIP_BUILD}" -eq 0 ]; then
  echo "==> Building release binaries (AetherDesk, aether-host, aether-viewer)..."
  python3 scripts/build_desktop.py --release
fi

for bin in AetherDesk aether-host aether-viewer; do
  if [ ! -f "target/release/${bin}" ]; then
    echo "Error: target/release/${bin} is missing; run without --skip-build." >&2
    exit 1
  fi
done

if [ ! -d "${APP_DIR}/Contents/MacOS" ]; then
  echo "==> ${APP_DIR} not found; creating app bundle..."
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

VERSION="$(grep -m1 '^version = ' Cargo.toml | sed 's/version = "\(.*\)"/\1/')"
SRC_PNG="assets/icon/icon-1024.png"
ICNS="${APP_DIR}/Contents/Resources/AetherDesk.icns"
PLIST="${APP_DIR}/Contents/Info.plist"
STAMP="${APP_DIR}/Contents/Resources/.aether-local-build-stamp"
mkdir -p "${APP_DIR}/Contents/Resources"

# `codesign` rewrites the installed executables and seals the bundle, so the installed binaries
# never byte-match the unsigned Cargo output. Track the Cargo inputs in a sealed stamp instead.
file_hash() {
  shasum -a 256 "$1" | awk '{print $1}'
}

SRC_PNG_HASH="none"
if [ -f "${SRC_PNG}" ]; then
  SRC_PNG_HASH="$(file_hash "${SRC_PNG}")"
fi

NEW_STAMP="$(mktemp)"
trap 'rm -f "${NEW_STAMP}"' EXIT
{
  echo "version ${VERSION}"
  echo "icon ${SRC_PNG_HASH}"
  for bin in AetherDesk aether-host aether-viewer; do
    echo "bin:${bin} $(file_hash "target/release/${bin}")"
  done
} > "${NEW_STAMP}"

stamp_hash() {
  [ -f "${STAMP}" ] || return 0
  awk -v key="$1" '$1==key {print $2}' "${STAMP}" 2>/dev/null || true
}

stamp_differs() {
  [ ! -f "${STAMP}" ] || ! cmp -s "${NEW_STAMP}" "${STAMP}"
}

SIG_OK=0
if codesign --verify --deep --strict "${APP_DIR}" >/dev/null 2>&1; then
  info="$(codesign -dv --verbose=4 "${APP_DIR}" 2>&1 || true)"
  if [ "${SIGN_IDENTITY}" = "-" ]; then
    if grep -q '^Signature=adhoc$' <<<"${info}"; then SIG_OK=1; fi
  else
    if grep -Fq "Authority=${SIGN_IDENTITY}" <<<"${info}"; then SIG_OK=1; fi
  fi
fi

CHANGED_BINS=""
for bin in AetherDesk aether-host aether-viewer; do
  dst="${APP_DIR}/Contents/MacOS/${bin}"
  if [ ! -f "${dst}" ] || [ "$(stamp_hash "bin:${bin}")" != "$(file_hash "target/release/${bin}")" ]; then
    CHANGED_BINS="${CHANGED_BINS} ${bin}"
  fi
done

CHANGED_META=0
if [ ! -f "${ICNS}" ] || [ "$(stamp_hash icon)" != "${SRC_PNG_HASH}" ]; then
  if [ -f "${SRC_PNG}" ] && command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
    echo "==> Refreshing AetherDesk.icns app icon from ${SRC_PNG}..."
    ICON_TMP="$(mktemp -d)"
    ICONSET="${ICON_TMP}/AetherDesk.iconset"
    mkdir -p "${ICONSET}"
    for s in 16 32 128 256 512; do
      sips -z "${s}" "${s}" "${SRC_PNG}" --out "${ICONSET}/icon_${s}x${s}.png" >/dev/null
      s2=$((s * 2))
      sips -z "${s2}" "${s2}" "${SRC_PNG}" --out "${ICONSET}/icon_${s}x${s}@2x.png" >/dev/null
    done
    iconutil -c icns "${ICONSET}" -o "${ICNS}"
    rm -rf "${ICON_TMP}"
    CHANGED_META=1
  fi
fi
if [ -f "${PLIST}" ] && command -v /usr/libexec/PlistBuddy >/dev/null 2>&1; then
  for key in CFBundleShortVersionString CFBundleVersion; do
    current="$(/usr/libexec/PlistBuddy -c "Print :${key}" "${PLIST}" 2>/dev/null || true)"
    if [ "${current}" != "${VERSION}" ]; then
      /usr/libexec/PlistBuddy -c "Set :${key} ${VERSION}" "${PLIST}" 2>/dev/null || true
      CHANGED_META=1
    fi
  done
fi
if stamp_differs; then
  CHANGED_META=1
fi

NEED_SIGN=0
if [ -n "${CHANGED_BINS}" ] || [ "${CHANGED_META}" -eq 1 ] || [ "${SIG_OK}" -eq 0 ]; then
  NEED_SIGN=1
fi

if [ "${NEED_SIGN}" -eq 0 ]; then
  echo "==> Content and signature for ${APP_DIR} are unchanged; skipping update and codesign (${SIGN_IDENTITY})."
else
  if [ -n "${CHANGED_BINS}" ] || [ "${CHANGED_META}" -eq 1 ]; then
    echo "==> Stopping existing AetherDesk instance..."
    pkill -x AetherDesk 2>/dev/null || true
    sleep 1
  fi
  if [ -n "${CHANGED_BINS}" ]; then
    echo "==> Updating binaries in ${APP_DIR}:${CHANGED_BINS}"
    for bin in ${CHANGED_BINS}; do
      dst="${APP_DIR}/Contents/MacOS/${bin}"
      cp "target/release/${bin}" "${dst}"
      chmod +x "${dst}"
    done
  else
    echo "==> Binaries unchanged; keeping existing copies."
  fi
  if stamp_differs; then
    cp "${NEW_STAMP}" "${STAMP}"
  fi

  echo "==> Signing ${APP_DIR} with identity: ${SIGN_IDENTITY}"
  if [ "${SIG_OK}" -eq 0 ]; then
    # Identity switch or an invalid legacy signature: re-sign every executable in place.
    for bin in AetherDesk aether-host aether-viewer; do
      codesign --force --sign "${SIGN_IDENTITY}" "${APP_DIR}/Contents/MacOS/${bin}"
    done
  else
    for bin in ${CHANGED_BINS}; do
      codesign --force --sign "${SIGN_IDENTITY}" "${APP_DIR}/Contents/MacOS/${bin}"
    done
  fi
  codesign --force --sign "${SIGN_IDENTITY}" "${APP_DIR}"
  xattr -dr com.apple.quarantine "${APP_DIR}" 2>/dev/null || true
  codesign --verify --deep --strict "${APP_DIR}"
fi

if [ "${SIGN_IDENTITY}" = "-" ] && [ "${NEED_SIGN}" -eq 1 ]; then
  echo ""
  echo "Note: Signed with ad-hoc (-), no keychain access was needed. macOS TCC binds ad-hoc"
  echo "signatures to the bundle CDHash, so after a rebuild that changes binaries macOS may ask"
  echo "for Screen Recording & Accessibility again. Unchanged rebuilds skip signing and keep"
  echo "permissions. For a stable identity across changed builds, run once with --create-cert"
  echo "and then use AETHER_MAC_SIGN_ID=\"${CERT_NAME}\"."
fi

if [ "${LAUNCH}" -eq 1 ]; then
  echo "==> Launching AetherDesk..."
  open -a "${APP_DIR}"
fi
echo "Done."
