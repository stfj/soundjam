#!/usr/bin/env bash
# Makes the macOS app from a program already built, as a zip in dist/.
# Usage: bash scripts/package-macos.sh <program> <name>
set -euo pipefail

PROGRAM="${1:?the program}"
NAME="${2:?a name such as macos-arm64}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

APP="$WORK/Soundjam.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$WORK/icon.iconset" "$ROOT/dist"
install -m755 "$PROGRAM" "$APP/Contents/MacOS/Soundjam"

# A separate native helper keeps OAuth in Keychain and runs only when
# Friends is connected. Other playback features keep their existing OS floor.
mkdir -p "$APP/Contents/Helpers"
read -ra archs <<< "$(lipo -archs "$PROGRAM")"
helpers=()
for arch in "${archs[@]}"; do
  xcrun swiftc -swift-version 6 -O -parse-as-library -target "$arch-apple-macos14.0" \
    "$ROOT"/vendor/attodo-atproto/*.swift "$ROOT"/packaging/macos/Friends/*.swift \
    -o "$WORK/Spaces-$arch"
  helpers+=("$WORK/Spaces-$arch")
done
if [[ ${#helpers[@]} -eq 1 ]]; then
  install -m755 "${helpers[0]}" "$APP/Contents/Helpers/SoundjamSpaces"
else
  lipo -create "${helpers[@]}" -output "$APP/Contents/Helpers/SoundjamSpaces"
fi
cp "$ROOT/vendor/attodo-atproto/LICENSE" "$APP/Contents/Resources/Attodo-LICENSE.txt"
codesign --force --sign - "$APP/Contents/Helpers/SoundjamSpaces"

ICON="$WORK/Soundjam.png"
xcrun clang -fobjc-arc -framework AppKit "$ROOT/scripts/macos-icon.m" -o "$WORK/macos-icon"
"$WORK/macos-icon" "$ROOT/crates/am-ui/assets/soundjam.png" "$ICON"
for size in 16 32 128 256 512; do
  for scale in 1 2; do
    pixels=$((size * scale))
    suffix=""
    if [[ $scale == 2 ]]; then suffix="@2x"; fi
    sips -z "$pixels" "$pixels" "$ICON" \
      --out "$WORK/icon.iconset/icon_${size}x${size}${suffix}.png" >/dev/null
  done
done
iconutil -c icns "$WORK/icon.iconset" -o "$APP/Contents/Resources/icon.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Soundjam</string>
  <key>CFBundleDisplayName</key><string>Soundjam</string>
  <key>CFBundleExecutable</key><string>Soundjam</string>
  <key>CFBundleIdentifier</key><string>dev.apple-music-rust.AppleMusicRust</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Signed without a certificate: Apple's processors refuse a program with no signature.
codesign --force --deep --sign - "$APP"
ditto -c -k --keepParent "$APP" "$ROOT/dist/Soundjam-$NAME.zip"
ls -l "$ROOT/dist"
