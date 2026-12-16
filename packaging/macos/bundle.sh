#!/bin/bash
# Build bungeejump.app for macOS: a universal (Apple silicon + Intel) app bundle with the GUI,
# the `bj` command line tool, the icon and an ad-hoc signature.
#
#   packaging/macos/bundle.sh            # -> dist/macos/bungeejump.app
#   SIGN_ID="Developer ID Application: ..." packaging/macos/bundle.sh   # real signature + hardened runtime
#   ARCHS="aarch64" packaging/macos/bundle.sh                           # one architecture only
#   MODELS=1 packaging/macos/bundle.sh   # also copy models/*.bin into Contents/Resources/models
#
# Needs: Xcode command line tools (clang, lipo, iconutil, codesign, PlistBuddy), cmake (whisper.cpp),
# and the Rust targets: rustup target add aarch64-apple-darwin x86_64-apple-darwin
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"
ARCHS="${ARCHS:-aarch64 x86_64}"
OUT="$ROOT/dist/macos"
APP="$OUT/bungeejump.app"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"

# 1. Build each architecture. No CUDA on a Mac: --no-default-features (Metal is on for macOS builds).
BINS_GUI=()
BINS_CLI=()
for a in $ARCHS; do
  t="$a-apple-darwin"
  echo "==> building $t"
  cargo build --release --target "$t" --no-default-features -p bj-gui -p bj-cli
  BINS_GUI+=("target/$t/release/bungeejump")
  BINS_CLI+=("target/$t/release/bj")
done

# 2. Bundle layout.
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create -output "$APP/Contents/MacOS/bungeejump" "${BINS_GUI[@]}"
lipo -create -output "$APP/Contents/MacOS/bj" "${BINS_CLI[@]}"
sed "s/__VERSION__/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

# 3. Icon: build.rs drew the .iconset; iconutil makes the .icns.
ICONSET="crates/bj-gui/assets/macos/bungeejump.iconset"
if [ -d "$ICONSET" ]; then
  iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/bungeejump.icns"
else
  echo "warning: $ICONSET is missing (the bj-gui build script writes it); the app has no icon" >&2
fi

# 4. Speech models (large; optional). Without them the app looks in
#    ~/Library/Application Support/bungeejump/models.
if [ "${MODELS:-0}" = "1" ] && ls models/*.bin >/dev/null 2>&1; then
  mkdir -p "$APP/Contents/Resources/models"
  cp models/*.bin "$APP/Contents/Resources/models/"
fi

# 5. Sign. Ad hoc by default (runs on this Mac; Gatekeeper still asks on others). The signature
#    is what macOS ties the Accessibility and Microphone permissions to, so re-granting may be
#    needed after a rebuild with a different identity.
ID="${SIGN_ID:--}"
OPTS=(--force --timestamp=none --sign "$ID")
if [ "$ID" != "-" ]; then
  OPTS=(--force --timestamp --options runtime --sign "$ID")
fi
codesign "${OPTS[@]}" --entitlements packaging/macos/bungeejump.entitlements "$APP/Contents/MacOS/bj"
codesign "${OPTS[@]}" --entitlements packaging/macos/bungeejump.entitlements "$APP"
codesign --verify --deep --strict "$APP"

echo "==> $APP ($VERSION, $ARCHS)"
echo "    First start: allow the microphone, then System Settings → Privacy & Security → Accessibility → bungeejump."
