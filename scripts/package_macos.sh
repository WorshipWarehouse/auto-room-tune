#!/usr/bin/env bash
# Build and package the macOS application.
#
# Set MACOS_SIGNING_IDENTITY to a Developer ID Application identity for a
# distributable build. If it is absent, the bundle is ad-hoc signed so local
# development still produces a launchable app. Ad-hoc builds do not pass
# Gatekeeper when downloaded.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="WING AutoEQ"
APP_BUNDLE="$ROOT/outputs/$APP_NAME.app"
CONTENTS="$APP_BUNDLE/Contents"
MACOS_DIR="$CONTENTS/MacOS"
RESOURCES="$CONTENTS/Resources"
ENTITLEMENTS="$ROOT/macos/entitlements.plist"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)"
ARCH="$(uname -m)"
ZIP="$ROOT/outputs/${APP_NAME// /-}-macOS-$ARCH.zip"

if [[ -z "$VERSION" ]]; then
    echo "error: could not read the workspace version from Cargo.toml" >&2
    exit 1
fi

cargo build --release --locked -p wing-autoeq

rm -rf "$APP_BUNDLE" "$ZIP"
mkdir -p "$MACOS_DIR" "$RESOURCES"
install -m 755 "$ROOT/target/release/wing-autoeq" "$MACOS_DIR/wing-autoeq"
install -m 644 "$ROOT/LICENSE" "$RESOURCES/LICENSE"
install -m 644 "$ROOT/macos/AppIcon.icns" "$RESOURCES/AppIcon.icns"
sed "s/__VERSION__/$VERSION/g" "$ROOT/macos/Info.plist" > "$CONTENTS/Info.plist"
plutil -lint "$CONTENTS/Info.plist" >/dev/null

if [[ -n "${MACOS_SIGNING_IDENTITY:-}" ]]; then
    echo "Signing with Developer ID: $MACOS_SIGNING_IDENTITY"
    codesign --force --deep --options runtime --timestamp \
        --entitlements "$ENTITLEMENTS" \
        --sign "$MACOS_SIGNING_IDENTITY" "$APP_BUNDLE"
    SIGNING_MODE="Developer ID"
else
    echo "warning: MACOS_SIGNING_IDENTITY is not set; using ad-hoc signing." >&2
    echo "warning: ad-hoc builds do not pass Gatekeeper when downloaded." >&2
    codesign --force --deep --entitlements "$ENTITLEMENTS" --sign - "$APP_BUNDLE"
    SIGNING_MODE="ad-hoc"
fi

codesign --verify --deep --strict --verbose=2 "$APP_BUNDLE"
ditto -c -k --norsrc --noextattr --keepParent "$APP_BUNDLE" "$ZIP"

echo "packaged: $APP_BUNDLE ($SIGNING_MODE)"
echo "archive:  $ZIP"
