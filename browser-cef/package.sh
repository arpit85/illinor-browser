#!/bin/sh
# Turn the bundle made by bundle.sh into a distributable, signed disk image:
# target/dist/Illinor-Browser-CEF_<version>_<arch>.dmg
#
# Usage: ./bundle.sh && ./package.sh
#
# Signing is controlled by the environment:
#   APPLE_SIGNING_IDENTITY   "Developer ID Application: ..." from the keychain.
#                            Unset: ad-hoc signature, which runs locally but
#                            Gatekeeper blocks when downloaded.
#   APPLE_ID, APPLE_PASSWORD, APPLE_TEAM_ID
#                            With an identity, also notarize and staple.
set -eu
cd "$(dirname "$0")"

SRC="target/bundle-osr/osr_browser.app"
NAME="Illinor Browser CEF"
ID="com.illinor.browser.cef"
VERSION=$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)
ARCH=$(uname -m); [ "$ARCH" = arm64 ] && ARCH=aarch64
OUT="$PWD/target/dist"
DMG="$OUT/Illinor-Browser-CEF_${VERSION}_${ARCH}.dmg"
IDENTITY="${APPLE_SIGNING_IDENTITY:-}"

[ -d "$SRC" ] || { echo "$SRC not found; run ./bundle.sh first" >&2; exit 1; }

# Stage on the system disk: on drives without extended attributes (exFAT)
# macOS adds "._" files, which make a signature invalid.
STAGE=$(mktemp -d "${TMPDIR:-/tmp}/illinor-package.XXXXXX")
trap 'rm -rf "$STAGE"' EXIT
APP="$STAGE/dmg/$NAME.app"
mkdir -p "$STAGE/dmg" "$OUT"
ditto --norsrc --noextattr "$SRC" "$APP"
find "$APP" -name '._*' -delete
find "$APP" -name _CodeSignature -prune -exec rm -rf {} +

FRAMEWORKS="$APP/Contents/Frameworks"
CEF="$FRAMEWORKS/Chromium Embedded Framework.framework"
# Chromium decides the oldest macOS version we can run on.
MIN_OS=$(otool -l "$CEF/Chromium Embedded Framework" | awk '$1 == "minos" { print $2; exit }')

set_key() { plutil -replace "$2" -string "$3" "$1/Contents/Info.plist"; }

# Executable names stay as they are: Chromium finds its helpers by them.
set_key "$APP" CFBundleIdentifier "$ID"
set_key "$APP" CFBundleName "$NAME"
set_key "$APP" CFBundleDisplayName "$NAME"
set_key "$APP" CFBundleIconFile icon
set_key "$APP" NSCameraUsageDescription "Websites you allow can use the camera."
set_key "$APP" NSMicrophoneUsageDescription "Websites you allow can use the microphone."
set_key "$APP" NSBluetoothAlwaysUsageDescription "Websites you allow can use Bluetooth devices."
set_key "$APP" NSWebBrowserPublicKeyCredentialUsageDescription "Websites can use passkeys to sign you in."
set_key "$FRAMEWORKS/osr_browser Helper.app" CFBundleIdentifier "$ID.helper"
for kind in GPU Renderer Plugin Alerts; do
    set_key "$FRAMEWORKS/osr_browser Helper ($kind).app" CFBundleIdentifier \
        "$ID.helper.$(echo "$kind" | tr '[:upper:]' '[:lower:]')"
done
for bundle in "$APP" "$FRAMEWORKS"/*.app; do
    set_key "$bundle" CFBundleVersion "$VERSION"
    set_key "$bundle" CFBundleShortVersionString "$VERSION"
    set_key "$bundle" LSMinimumSystemVersion "$MIN_OS"
done

ICONS="$STAGE/icon.iconset"
mkdir "$ICONS"
for size in 16 32 128 256; do
    sips -z $size $size ../src-tauri/icons/icon.png --out "$ICONS/icon_${size}x${size}.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) ../src-tauri/icons/icon.png --out "$ICONS/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONS" -o "$APP/Contents/Resources/icon.icns"

# Chromium's licences must travel with it.
CEF_PATH="${CEF_PATH:-$HOME/.local/share/cef}"
CREDITS=$(find "$CEF_PATH" -maxdepth 3 -name CREDITS.html 2>/dev/null | head -1)
[ -n "$CREDITS" ] || { echo "CREDITS.html not found under $CEF_PATH" >&2; exit 1; }
cp "$CREDITS" "$APP/Contents/Resources/Chromium-CREDITS.html"

# Sign from the inside out. The hardened runtime needs a real identity: with
# an ad-hoc signature it would refuse to load the Chromium framework.
sign() {
    if [ -n "$IDENTITY" ]; then
        codesign --force --timestamp --options runtime --sign "$IDENTITY" "$@"
    else
        codesign --force --sign - "$@"
    fi
}
for lib in "$CEF"/Libraries/*.dylib; do sign "$lib"; done
sign "$CEF"
for helper in "$FRAMEWORKS"/*.app; do
    case "$helper" in
        *"(Renderer)"* | *"(GPU)"* | *"(Plugin)"*)
            sign --entitlements packaging/helper-jit.entitlements "$helper" ;;
        *) sign "$helper" ;;
    esac
done
sign --entitlements packaging/app.entitlements "$APP"
codesign --verify --deep --strict "$APP"

ln -s /Applications "$STAGE/dmg/Applications"
hdiutil create -quiet -ov -volname "$NAME" -srcfolder "$STAGE/dmg" -format UDZO "$DMG"

if [ -n "$IDENTITY" ]; then
    codesign --force --timestamp --sign "$IDENTITY" "$DMG"
    if [ -n "${APPLE_ID:-}" ] && [ -n "${APPLE_PASSWORD:-}" ] && [ -n "${APPLE_TEAM_ID:-}" ]; then
        xcrun notarytool submit "$DMG" --apple-id "$APPLE_ID" \
            --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID" --wait
        # Fails if Apple rejected the submission, as there is no ticket then.
        xcrun stapler staple "$DMG"
    else
        echo "Signed but not notarized: APPLE_ID, APPLE_PASSWORD or APPLE_TEAM_ID is missing." >&2
    fi
else
    echo "Ad-hoc signed only: no APPLE_SIGNING_IDENTITY." >&2
fi
echo "Packaged: $DMG"
