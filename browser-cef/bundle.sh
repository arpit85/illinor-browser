#!/bin/sh
# Build and bundle the off-screen browser into target/bundle-osr/osr_browser.app.
#
# Chromium must run from a .app bundle with helper apps on macOS. The bundler
# (`bundle-cef-app`) ships inside the `cef` crate this project already depends
# on; it is built once into target/tools from the exact version in Cargo.lock,
# so nothing outside the repository (such as a checkout in /tmp) is needed.
#
# Usage: ./bundle.sh            # optimised build + bundle
#        ./bundle.sh --debug    # unoptimised, faster to compile
#        ./bundle.sh --run      # ...and launch it (combines with --debug)
set -eu

RUN=0
DEBUG=0
for arg in "$@"; do
    case "$arg" in
        --run) RUN=1 ;;
        --debug) DEBUG=1 ;;
        *) echo "Unknown option: $arg" >&2; exit 2 ;;
    esac
done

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

# On macOS the bundler always builds and copies cargo's "dev" profile. So for
# an optimised app, turn that profile's optimisations on, in a target
# directory of its own so ordinary `cargo build` output is left alone.
if [ "$DEBUG" = 0 ]; then
    export CARGO_TARGET_DIR="$PWD/target/optimized"
    export CARGO_PROFILE_DEV_OPT_LEVEL=3
    export CARGO_PROFILE_DEV_LTO=thin
    export CARGO_PROFILE_DEV_DEBUG=line-tables-only
    export CARGO_PROFILE_DEV_DEBUG_ASSERTIONS=false
    export CARGO_PROFILE_DEV_OVERFLOW_CHECKS=false
    export CARGO_PROFILE_DEV_INCREMENTAL=false
fi

# Build before touching the existing app, so a failed build leaves it usable.
if ! cargo build --bin osr_browser --bin illinor_browser_cef_helper; then
    echo "Build failed. The first build of each kind needs cmake and ninja on PATH." >&2
    exit 1
fi

# The bundler overwrites executables in place, but macOS remembers the code
# signature of the old file and then kills the new one at launch
# ("Code Signature Invalid"). Removing them first gives it fresh files.
if [ -d target/bundle-osr/osr_browser.app ]; then
    find target/bundle-osr/osr_browser.app -type f -path "*/MacOS/*" -delete
fi

"$BUNDLER" osr_browser -o target/bundle-osr

APP="target/bundle-osr/osr_browser.app/Contents/MacOS/osr_browser"
if [ "$RUN" = 1 ]; then
    exec "$APP"
fi
echo "Run: $PWD/$APP"
