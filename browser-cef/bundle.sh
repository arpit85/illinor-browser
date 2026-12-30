#!/bin/sh
# Build and bundle the off-screen browser into target/bundle-osr/osr_browser.app.
#
# Chromium must run from a .app bundle with helper apps on macOS. The bundler
# (`bundle-cef-app`) ships inside the `cef` crate this project already depends
# on; it is built once into target/tools from the exact version in Cargo.lock,
# so nothing outside the repository (such as a checkout in /tmp) is needed.
#
# Usage: ./bundle.sh            # build + bundle
#        ./bundle.sh --run      # ...and launch it
set -eu

cd "$(dirname "$0")"

: "${CEF_PATH:=$HOME/.local/share/cef}"
export CEF_PATH
if [ ! -d "$CEF_PATH" ]; then
    echo "CEF binaries not found at $CEF_PATH (see engine-poc/README.md)" >&2
    exit 1
fi

TOOLS="$PWD/target/tools"
BUNDLER="$TOOLS/bin/bundle-cef-app"

# Version of the cef crate pinned in Cargo.lock (e.g. 158.1.1+158.0.7).
CEF_VERSION=$(awk '/^name = "cef"$/ { getline; gsub(/version = |"/, ""); print; exit }' Cargo.lock)

if [ ! -x "$BUNDLER" ] || [ "$(cat "$TOOLS/cef-version" 2>/dev/null)" != "$CEF_VERSION" ]; then
    if ! command -v cmake >/dev/null 2>&1 || ! command -v ninja >/dev/null 2>&1; then
        echo "Building the bundler needs cmake and ninja on PATH." >&2
        exit 1
    fi
    echo "Building bundle-cef-app from cef $CEF_VERSION..."
    cargo install cef --version "=$CEF_VERSION" --locked \
        --features build-util --bin bundle-cef-app --root "$TOOLS"
    echo "$CEF_VERSION" > "$TOOLS/cef-version"
fi

"$BUNDLER" osr_browser -o target/bundle-osr

APP="target/bundle-osr/osr_browser.app/Contents/MacOS/osr_browser"
if [ "${1:-}" = "--run" ]; then
    exec "$APP"
fi
echo "Run: $PWD/$APP"
