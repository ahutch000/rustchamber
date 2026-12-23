#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"

VERSION="${VERSION:-$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name == "rchamber") | .version')}"
BUILD="${BUILD:-1}"
export RCHAMBER_VERSION="$VERSION"
ARM_TARGET="aarch64-apple-darwin"
INTEL_TARGET="x86_64-apple-darwin"
APP="dist/RustChamber.app"
DMG="dist/RustChamber-${VERSION}-macos-universal.dmg"
ZIP="dist/RustChamber-${VERSION}-macos-universal.zip"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

rm -rf "$APP" "$DMG" "$ZIP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

rustup target add "$ARM_TARGET" "$INTEL_TARGET"
cargo build --release -p rchamber --target "$ARM_TARGET"
cp "target/$ARM_TARGET/release/rchamber" "$STAGE/rchamber-$ARM_TARGET"
rm -rf "target/$ARM_TARGET"

cargo build --release -p rchamber --target "$INTEL_TARGET"
cp "target/$INTEL_TARGET/release/rchamber" "$STAGE/rchamber-$INTEL_TARGET"
rm -rf "target/$INTEL_TARGET"

lipo -create \
  "$STAGE/rchamber-$ARM_TARGET" \
  "$STAGE/rchamber-$INTEL_TARGET" \
  -output "$APP/Contents/MacOS/rchamber"
rm -rf "$STAGE"

cp packaging/macos/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
sed -e "s/__VERSION__/$VERSION/g" -e "s/__BUILD__/$BUILD/g" \
  packaging/macos/Info.plist > "$APP/Contents/Info.plist"
chmod +x "$APP/Contents/MacOS/rchamber"

if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
  codesign --force --options runtime --timestamp --sign "$CODESIGN_IDENTITY" "$APP"
else
  codesign --force --sign - "$APP"
fi

if [[ -n "${APPLE_ID:-}" && -n "${APPLE_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
  NOTARIZE_ZIP="$(mktemp -d)/RustChamber.zip"
  ditto -c -k --keepParent "$APP" "$NOTARIZE_ZIP"
  xcrun notarytool submit "$NOTARIZE_ZIP" \
    --apple-id "$APPLE_ID" \
    --password "$APPLE_PASSWORD" \
    --team-id "$APPLE_TEAM_ID" \
    --wait
  xcrun stapler staple "$APP"
  rm -rf "$(dirname "$NOTARIZE_ZIP")"
fi

ditto -c -k --keepParent "$APP" "$ZIP"

STAGING="$(mktemp -d)"
cp -R "$APP" "$STAGING/"
rm -rf "$APP"
ln -s /Applications "$STAGING/Applications"
RW_DIR="$(mktemp -d)"
RW_IMAGE="$RW_DIR/RustChamber-rw.dmg"
MOUNT_POINT="$RW_DIR/mnt"
mkdir -p "$MOUNT_POINT"
SIZE_MB=$(( $(du -sm "$STAGING" | cut -f1) + 128 ))
if (( SIZE_MB < 512 )); then
  SIZE_MB=512
fi
hdiutil create -size "${SIZE_MB}m" -fs HFS+ -volname "RustChamber" -ov "$RW_IMAGE" >/dev/null
hdiutil attach "$RW_IMAGE" -nobrowse -readwrite -mountpoint "$MOUNT_POINT" >/dev/null
cp -R "$STAGING/." "$MOUNT_POINT/"
hdiutil detach "$MOUNT_POINT" >/dev/null
hdiutil convert "$RW_IMAGE" -format UDZO -o "$DMG" >/dev/null
rm -rf "$STAGING" "$RW_DIR"

if [[ -n "${APPLE_ID:-}" && -n "${APPLE_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
  xcrun notarytool submit "$DMG" \
    --apple-id "$APPLE_ID" \
    --password "$APPLE_PASSWORD" \
    --team-id "$APPLE_TEAM_ID" \
    --wait
  xcrun stapler staple "$DMG"
fi

echo "$DMG"
echo "$ZIP"
