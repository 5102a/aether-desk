#!/usr/bin/env bash
set -euo pipefail

# Build a macOS drag-to-Applications .dmg containing signed AetherDesk.app.
# Usage:
#   bash packaging/macos/create-dmg.sh <TAG> <ARCH_LABEL> <BIN_DIR> <OUT_DMG>

TAG="${1:?missing TAG (e.g. v0.2.0)}"
ARCH_LABEL="${2:?missing ARCH_LABEL (e.g. macos-arm64)}"
BIN_DIR="${3:?missing BIN_DIR}"
OUT_DMG="${4:?missing OUT_DMG}"

VERSION="${TAG#v}"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

APP_DIR="${WORK_DIR}/dmg-root/AetherDesk.app"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"

# 1. Copy binaries (unified GUI app + optional headless CLI binaries)
cp "${BIN_DIR}/AetherDesk" "${APP_DIR}/Contents/MacOS/AetherDesk"
cp "${BIN_DIR}/aether-host" "${APP_DIR}/Contents/MacOS/aether-host"
cp "${BIN_DIR}/aether-viewer" "${APP_DIR}/Contents/MacOS/aether-viewer"
chmod +x "${APP_DIR}/Contents/MacOS/AetherDesk" \
         "${APP_DIR}/Contents/MacOS/aether-host" \
         "${APP_DIR}/Contents/MacOS/aether-viewer"

cp LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.txt "${APP_DIR}/Contents/Resources/"

# 2. Generate Apple .icns icon from master 1024x1024 PNG
ICONSET="${WORK_DIR}/AetherDesk.iconset"
mkdir -p "${ICONSET}"
SRC_PNG="assets/icon/icon-1024.png"
for s in 16 32 128 256 512; do
  sips -z "${s}" "${s}" "${SRC_PNG}" --out "${ICONSET}/icon_${s}x${s}.png" >/dev/null
  s2=$((s * 2))
  sips -z "${s2}" "${s2}" "${SRC_PNG}" --out "${ICONSET}/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "${ICONSET}" -o "${APP_DIR}/Contents/Resources/AetherDesk.icns"

# 3. Write Info.plist with Screen Recording & Accessibility descriptions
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
    <key>NSLocalNetworkUsageDescription</key>
    <string>AetherDesk 使用本地网络查找附近的电脑，并与您选择的设备建立直连。</string>
    <key>NSScreenCaptureUsageDescription</key>
    <string>AetherDesk 需要屏幕录制权限以低延迟硬件编码本机画面并传输至您授权的远端设备。</string>
    <key>NSAppleEventsUsageDescription</key>
    <string>AetherDesk 需要辅助功能与事件控制权限以响应您授权的远端鼠标键盘操作。</string>
</dict>
</plist>
EOF

# 4. Codesign: prefer a stable local keychain certificate (preserves macOS TCC permissions
# across rebuilds), falling back to ad-hoc `-` when running on CI runners without a local cert.
SIGN_IDENTITY="${AETHER_MAC_SIGN_ID:-}"
if [ -z "${SIGN_IDENTITY}" ]; then
  if security find-identity -v -p codesigning 2>/dev/null | grep -q "AetherDesk Local Signing"; then
    SIGN_IDENTITY="AetherDesk Local Signing"
  else
    SIGN_IDENTITY="-"
  fi
fi
echo "Signing AetherDesk.app with identity: ${SIGN_IDENTITY}"
codesign --force --deep --sign "${SIGN_IDENTITY}" "${APP_DIR}"

# 5. Prepare drag-to-Applications DMG root
ln -s /Applications "${WORK_DIR}/dmg-root/Applications"
cat > "${WORK_DIR}/dmg-root/安装说明.txt" <<EOF
AetherDesk ${TAG} (${ARCH_LABEL})

安装步骤：
1. 将左侧的 AetherDesk.app 拖入右侧 Applications 文件夹。
2. 首次打开如提示“无法验证开发者”，请在「系统设置 -> 隐私与安全性」底部点击“仍要打开”，或在终端执行：
   xattr -dr com.apple.quarantine /Applications/AetherDesk.app
3. 如作为被控端运行，请在「系统设置 -> 隐私与安全性」中为 AetherDesk 勾选：
   - 屏幕录制（Screen Recording）
   - 辅助功能（Accessibility）
EOF

mkdir -p "$(dirname "${OUT_DMG}")"
rm -f "${OUT_DMG}"
hdiutil create \
  -volname "AetherDesk ${TAG}" \
  -srcfolder "${WORK_DIR}/dmg-root" \
  -ov \
  -format UDZO \
  "${OUT_DMG}"

echo "Created macOS installer DMG: ${OUT_DMG} ($(du -h "${OUT_DMG}" | awk '{print $1}'))"
