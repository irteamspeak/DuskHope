#!/usr/bin/env bash
# Builds target/macos/DuskHope.app, and packs it as target/release/DuskHope-macos-arm64.tar.gz.
# Has to run on a Mac with Apple Silicon.
set -euo pipefail
cd "$(dirname "$0")/../../.."
[ "$(uname -sm)" = "Darwin arm64" ] || { echo "This needs a Mac with Apple Silicon." >&2; exit 1; }

target=${CARGO_TARGET_DIR:-target}
out=$target/macos
app=$out/DuskHope.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

cargo build --locked --release -p duskhope-client-app

rm -rf "$out"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$out/DuskHope.iconset"
cp "$target/release/duskhope-client-app" "$app/Contents/MacOS/"
cp crates/client-app/macos/Info.plist "$app/Contents/"
plutil -insert CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
plutil -insert CFBundleVersion -string "${version%%-*}" "$app/Contents/Info.plist"

# icon.png with the room around it that every icon has on a Mac: the logo is 256 of its 318 pixels, so there are no
# larger ones.
icon() { sips -z "$1" "$1" crates/client-app/assets/icon-macos.png --out "$out/DuskHope.iconset/icon_$2.png" > /dev/null; }
icon 16 16x16
icon 32 16x16@2x
icon 32 32x32
icon 64 32x32@2x
icon 128 128x128
icon 256 128x128@2x
icon 256 256x256
iconutil -c icns "$out/DuskHope.iconset" -o "$app/Contents/Resources/DuskHope.icns"

# Without an Apple developer certificate, but Apple Silicon starts nothing that has no signature at all.
codesign --force --sign - "$app"
codesign --verify --strict "$app"
COPYFILE_DISABLE=1 tar -C "$out" -czf "$target/release/DuskHope-macos-arm64.tar.gz" DuskHope.app
