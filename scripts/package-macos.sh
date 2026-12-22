#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"
APP_NAME="DS Note RS"
if [[ -n "${DS_NOTE_VERSION:-}" ]]; then
    VERSION="$DS_NOTE_VERSION"
else
    VERSION="$(sed -n 's/^version = "\([^"]*\)"$/\1/p' "$ROOT_DIR/Cargo.toml" | head -n 1)"
    VERSION="${VERSION:-0.3.0}"
fi
APP_BUNDLE="$DIST_DIR/${APP_NAME}.app"
CONTENTS_DIR="$APP_BUNDLE/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RESOURCES_DIR="$CONTENTS_DIR/Resources"

TARGET_DIR="${TARGET_DIR:-$ROOT_DIR/target/release}"
GUI_BIN="$TARGET_DIR/ds-note-rs"
CLI_BIN="$TARGET_DIR/ds-note-cli"
ICON_PNG="$ROOT_DIR/crates/ds-app/assets/icon-256.png"

if [[ ! -x "$GUI_BIN" ]]; then
    echo "Missing release binary: $GUI_BIN" >&2
    exit 1
fi
if [[ ! -f "$ICON_PNG" ]]; then
    echo "Missing icon PNG: $ICON_PNG" >&2
    exit 1
fi

ARCH_RAW="$(uname -m)"
case "$ARCH_RAW" in
    arm64) ARCH_TAG="arm64" ;;
    x86_64) ARCH_TAG="x64" ;;
    *) ARCH_TAG="$ARCH_RAW" ;;
esac
DMG_PATH="$DIST_DIR/ds-note-rs-${VERSION}-macos-${ARCH_TAG}.dmg"

WORK_TMP="$(mktemp -d)"
trap 'rm -rf "$WORK_TMP"' EXIT

ICONSET_DIR="$WORK_TMP/AppIcon.iconset"
ICNS_OUT="$WORK_TMP/AppIcon.icns"
mkdir -p "$ICONSET_DIR"

render_icon() {
    local px="$1"
    local name="$2"
    sips -z "$px" "$px" "$ICON_PNG" --out "$ICONSET_DIR/$name" >/dev/null
}

render_icon 16 "icon_16x16.png"
render_icon 32 "icon_16x16@2x.png"
render_icon 32 "icon_32x32.png"
render_icon 64 "icon_32x32@2x.png"
render_icon 128 "icon_128x128.png"
render_icon 256 "icon_128x128@2x.png"
render_icon 256 "icon_256x256.png"
render_icon 512 "icon_256x256@2x.png"
render_icon 512 "icon_512x512.png"
render_icon 1024 "icon_512x512@2x.png"

iconutil -c icns "$ICONSET_DIR" -o "$ICNS_OUT"

mkdir -p "$DIST_DIR"
rm -rf "$APP_BUNDLE" "$DMG_PATH"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR"

cp -f "$GUI_BIN" "$MACOS_DIR/ds-note-rs"
chmod 755 "$MACOS_DIR/ds-note-rs"

if [[ -x "$CLI_BIN" ]]; then
    cp -f "$CLI_BIN" "$MACOS_DIR/ds-note-cli"
    chmod 755 "$MACOS_DIR/ds-note-cli"
fi

cp -f "$ICNS_OUT" "$RESOURCES_DIR/AppIcon.icns"

cat > "$CONTENTS_DIR/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>ds-note-rs</string>
    <key>CFBundleIdentifier</key>
    <string>com.ds-note-rs.app</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

codesign --force --deep --sign - "$APP_BUNDLE"
codesign --verify --deep --strict "$APP_BUNDLE"

DMG_STAGE="$WORK_TMP/dmg-stage"
mkdir -p "$DMG_STAGE"
cp -R "$APP_BUNDLE" "$DMG_STAGE/${APP_NAME}.app"
ln -s /Applications "$DMG_STAGE/Applications"

for attempt in 1 2 3; do
    rm -f "$DMG_PATH"
    if hdiutil create \
        -volname "$APP_NAME" \
        -srcfolder "$DMG_STAGE" \
        -ov \
        -format UDZO \
        "$DMG_PATH" >/dev/null; then
        break
    fi
    if [[ "$attempt" -eq 3 ]]; then
        echo "hdiutil create failed after 3 attempts" >&2
        exit 1
    fi
    echo "hdiutil create failed (attempt ${attempt}/3), retrying in 3s..." >&2
    sleep 3
done

echo "Packaged app: $APP_BUNDLE"
echo "Packaged dmg: $DMG_PATH"
