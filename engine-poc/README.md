# Illinor Engine PoC — embedded Chromium (Phase 1)

Proof-of-concept for replacing the OS webviews with an **inbuilt Chromium
rendering engine**, embedded in Rust via
[CEF](https://bitbucket.org/chromiumembedded/cef) (Rust bindings:
[tauri-apps/cef-rs](https://github.com/tauri-apps/cef-rs)).

On startup it opens a page in an embedded Chromium window and then runs an
**EME/DRM capability probe** that reports whether the DRM key systems needed
by Netflix & friends are available:

| Key system | Used by | Platform |
|---|---|---|
| `com.widevine.alpha` | Netflix, Spotify, most services | Windows, Linux, Android |
| `com.apple.fps` (FairPlay) | Netflix, Apple TV+ | macOS, iOS |
| `com.microsoft.playready` | Netflix (4K), some services | Windows |

The probe result is printed to stdout and the page stays open so you can see
the embedded engine rendering.

## Prerequisites

- Rust toolchain (rustup)
- ~2 GB free disk for the prebuilt CEF binaries (shared cache below)

## One-time setup: shared CEF binaries

Download the prebuilt Chromium/CEF binaries once so all builds share them:

```sh
git clone --depth 1 https://github.com/tauri-apps/cef-rs /tmp/cef-rs
cd /tmp/cef-rs
cargo run -p export-cef-dir -- --force "$HOME/.local/share/cef"
```

Then export the environment (add to your shell profile):

```sh
export CEF_PATH="$HOME/.local/share/cef"
export DYLD_FALLBACK_LIBRARY_PATH="$DYLD_FALLBACK_LIBRARY_PATH:$CEF_PATH:$CEF_PATH/Chromium Embedded Framework.framework/Libraries"
```

## Build & run (macOS)

On macOS the Chromium framework must run from a proper `.app` bundle with a
Helper app (Chromium subprocess requirement). Use the bundler from cef-rs:

```sh
# build the bundler tool once
cd /tmp/cef-rs && cargo build --bin bundle-cef-app

# build + bundle the PoC (run from this directory)
cd "<repo>/engine-poc"
cargo build
/tmp/cef-rs/target/debug/bundle-cef-app illinor-engine-poc -o target/bundle

open target/bundle/illinor-engine-poc.app
# or with a specific page:
open target/bundle/illinor-engine-poc.app --args --url=https://shaka-player-demo.appspot.com/
```

Launch the binary directly to see the probe on stdout:

```sh
./target/bundle/illinor-engine-poc.app/Contents/MacOS/illinor-engine-poc
```

### Verified output (macOS 27, Apple Silicon, 2026-12-17)

```
[illinor-engine-poc] page loaded — running EME/DRM probe
[illinor-engine-poc] DRM probe result:
  EME API available: true
  MediaSource (MSE): true
  Engine: Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36
    com.widevine.alpha: NotSupportedError
    com.apple.fps: NotSupportedError
    com.microsoft.playready: NotSupportedError
```

**What this proves:** a real Chromium 158 engine is embedded and rendering in
Rust, and the EME/DRM plumbing works end to end. All three key systems report
`NotSupportedError` because **no DRM component (CDM) is shipped yet** — that is
exactly what Phase 3 adds:

- `com.widevine.alpha` → ship the Widevine CDM after Google certification.
- `com.apple.fps` (FairPlay) → requires Apple's FairPlay entitlement.
- `com.microsoft.playready` → ship the PlayReady component (Windows).

Once a CDM is present and the page is a DRM-licensed one (e.g. Netflix), the
matching system flips to `SUPPORTED` and playback works.

## Notes / known limitations (deliberate, for the PoC)

- **No sandbox**: renderer sandboxing needs signed entitlements; disabled here
  (`no_sandbox`). Re-enable via the `cef/sandbox` feature before shipping.
- **No DRM CDM shipped yet**: CEF does not bundle a Widevine CDM. Production
  Netflix playback requires requesting Widevine certification from Google and
  (on macOS) Apple's FairPlay entitlement — Phase 3 of the plan.
- Windows/Linux window creation uses the native window path; only macOS has
  been exercised so far.
