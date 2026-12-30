#!/usr/bin/env bash
# MintDisk macOS 正式发版打包脚本
# 生成原生 MintDisk.app、可拖拽安装的 .dmg 镜像、便携 .zip 压缩包以及 SHA-256 校验清单。

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

VERSION=""
SKIP_BUILD=0
OUT_DIR="${REPO_ROOT}/dist/macos"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      VERSION="${2:-}"
      shift 2
      ;;
    --skip-build)
      SKIP_BUILD=1
      shift
      ;;
    --out-dir)
      OUT_DIR="${2:-}"
      shift 2
      ;;
    -h|--help)
      cat <<'EOF'
用法: ./scripts/package-macos.sh [--version X.Y.Z] [--skip-build] [--out-dir DIR]

说明:
  --version     发版版本号（默认自动从根目录 Cargo.toml 读取）
  --skip-build  跳过 cargo build，直接复用 target/release/mintdisk
  --out-dir     输出目录（默认 dist/macos）
EOF
      exit 0
      ;;
    *)
      echo "错误: 未知参数 $1" >&2
      exit 1
      ;;
  esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "错误: scripts/package-macos.sh 仅支持在 macOS 上运行。" >&2
  exit 1
fi

if [[ -z "${VERSION}" ]]; then
  VERSION="$(awk '
    /^\[workspace\.package\]/ { in_pkg=1; next }
    /^\[/ { in_pkg=0 }
    in_pkg && /^version[[:space:]]*=/ {
      gsub(/.*=[[:space:]]*"/, "", $0)
      gsub(/".*/, "", $0)
      print $0
      exit
    }
  ' "${REPO_ROOT}/Cargo.toml")"
fi

VERSION="${VERSION#v}"
VERSION="${VERSION#V}"
if [[ -z "${VERSION}" ]]; then
  echo "错误: 无法解析版本号，请通过 --version 传入。" >&2
  exit 1
fi

RAW_ARCH="$(uname -m)"
case "${RAW_ARCH}" in
  arm64|aarch64)
    ARCH_LABEL="arm64"
    ;;
  x86_64)
    ARCH_LABEL="x64"
    ;;
  *)
    ARCH_LABEL="${RAW_ARCH}"
    ;;
esac

echo "==> MintDisk macOS Packaging (v${VERSION}, ${ARCH_LABEL})"

if [[ "${SKIP_BUILD}" -eq 0 ]]; then
  echo "==> Building release binary (cargo build --release --locked -p mintdisk)..."
  (cd "${REPO_ROOT}" && cargo build --release --locked -p mintdisk)
fi

BIN_PATH="${REPO_ROOT}/target/release/mintdisk"
ICON_PATH="${REPO_ROOT}/assets/logo/mintdisk.icns"

if [[ ! -x "${BIN_PATH}" ]]; then
  echo "错误: 找不到编译后的可执行文件 ${BIN_PATH}" >&2
  exit 1
fi
if [[ ! -f "${ICON_PATH}" ]]; then
  echo "错误: 找不到 macOS 应用图标 ${ICON_PATH}" >&2
  exit 1
fi

mkdir -p "${OUT_DIR}"
OUT_DIR="$(cd "${OUT_DIR}" && pwd)"

APP_DIR="${OUT_DIR}/MintDisk.app"
DMG_NAME="MintDisk-${VERSION}-macos-${ARCH_LABEL}.dmg"
ZIP_NAME="MintDisk-${VERSION}-macos-${ARCH_LABEL}.zip"
DMG_PATH="${OUT_DIR}/${DMG_NAME}"
ZIP_PATH="${OUT_DIR}/${ZIP_NAME}"
SHA_PATH="${OUT_DIR}/MintDisk-${VERSION}-macos-${ARCH_LABEL}.sha256.txt"

rm -rf "${APP_DIR}" "${DMG_PATH}" "${ZIP_PATH}" "${SHA_PATH}"

echo "==> Assembling MintDisk.app bundle..."
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"
cp "${BIN_PATH}" "${APP_DIR}/Contents/MacOS/mintdisk"
chmod 755 "${APP_DIR}/Contents/MacOS/mintdisk"
cp "${ICON_PATH}" "${APP_DIR}/Contents/Resources/mintdisk.icns"
printf 'APPL????' > "${APP_DIR}/Contents/PkgInfo"

cat > "${APP_DIR}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>zh_CN</string>
  <key>CFBundleDisplayName</key>
  <string>MintDisk</string>
  <key>CFBundleExecutable</key>
  <string>mintdisk</string>
  <key>CFBundleIconFile</key>
  <string>mintdisk</string>
  <key>CFBundleIdentifier</key>
  <string>io.github.lufe12138.mintdisk</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>MintDisk</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.utilities</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSHumanReadableCopyright</key>
  <string>Copyright © MintDisk Contributors. Licensed under MITNC-1.1.</string>
</dict>
</plist>
EOF

plutil -lint "${APP_DIR}/Contents/Info.plist"

echo "==> Ad-hoc code signing MintDisk.app..."
codesign --force --deep --sign - "${APP_DIR}"
codesign --verify --deep --strict "${APP_DIR}"

echo "==> Building drag-to-Applications DMG (${DMG_NAME})..."
DMG_STAGE="$(mktemp -d "${TMPDIR:-/tmp}/mintdisk-dmg-stage.XXXXXX")"
trap 'rm -rf "${DMG_STAGE}"' EXIT

ditto "${APP_DIR}" "${DMG_STAGE}/MintDisk.app"
ln -s /Applications "${DMG_STAGE}/Applications"

hdiutil create \
  -volname "MintDisk ${VERSION}" \
  -srcfolder "${DMG_STAGE}" \
  -ov \
  -format UDZO \
  "${DMG_PATH}"

hdiutil verify "${DMG_PATH}"

echo "==> Building portable ZIP (${ZIP_NAME})..."
ditto -c -k --sequesterRsrc --keepParent "${APP_DIR}" "${ZIP_PATH}"

echo "==> Generating SHA-256 checksums..."
(
  cd "${OUT_DIR}"
  shasum -a 256 "${DMG_NAME}" "${ZIP_NAME}" > "$(basename "${SHA_PATH}")"
)

echo "==> macOS packaging completed successfully:"
cat "${SHA_PATH}"
