#!/usr/bin/env bash
# Packages a program already built as an AppImage, in dist/.
# Usage: bash scripts/package-appimage.sh <program> <name> [arch]
# Example: bash scripts/package-appimage.sh target/release/apple-music-rust linux-x64
set -euo pipefail

PROGRAM="$(realpath "${1:?the program}")"
NAME="${2:?a name such as linux-x64}"
RAW_ARCH="${3:-${ARCH:-$(uname -m)}}"
APPIMAGETOOL="${APPIMAGETOOL:-}"

APPIMAGETOOL_VERSION="1.9.1"
# The start of every AppImage. Left to itself appimagetool takes the newest one,
# unchecked, so a dated release is named here.
RUNTIME_VERSION="20251108"
case "$RAW_ARCH" in
  x86_64|amd64|x64)
    ARCH="x86_64"
    APPIMAGETOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
    RUNTIME_SHA256="2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
    ;;
  aarch64|arm64)
    ARCH="aarch64"
    APPIMAGETOOL_SHA256="f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158"
    RUNTIME_SHA256="00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444"
    ;;
  *)
    echo "unsupported architecture: $RAW_ARCH (expected x86_64 or aarch64)" >&2
    exit 1
    ;;
esac

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ICON="$ROOT/crates/am-ui/assets/app-icon.png"
OUT="$ROOT/dist/apple-music-rust-$NAME.AppImage"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
APPDIR="$WORK/AppDir"

mkdir -p "$ROOT/dist"

# Build AppDir manually without bundling host graphics/audio/system libraries.
install -Dm755 "$PROGRAM" "$APPDIR/usr/bin/apple-music-rust"
install -Dm644 "$ICON" "$APPDIR/usr/share/icons/hicolor/256x256/apps/apple-music-rust.png"
install -Dm644 "$ICON" "$APPDIR/apple-music-rust.png"
ln -sf apple-music-rust.png "$APPDIR/.DirIcon"
install -Dm644 -t "$APPDIR/usr/share/doc/apple-music-rust" "$ROOT"/LICENSE* "$ROOT/crates/am-auth/LICENSE-hiro"

mkdir -p "$APPDIR/usr/share/applications"
cat > "$APPDIR/usr/share/applications/apple-music-rust.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Soundjam
Comment=Lossless Apple Music player
Exec=apple-music-rust
Icon=apple-music-rust
Terminal=false
Categories=AudioVideo;Audio;Player;
DESKTOP
cp "$APPDIR/usr/share/applications/apple-music-rust.desktop" "$APPDIR/apple-music-rust.desktop"

cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
set -eu
APPDIR="${APPDIR:-$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)}"
exec "$APPDIR/usr/bin/apple-music-rust" "$@"
APPRUN
chmod 755 "$APPDIR/AppRun"

if [ -n "$APPIMAGETOOL" ]; then
  APPIMAGETOOL_BIN="$APPIMAGETOOL"
elif command -v appimagetool >/dev/null 2>&1; then
  APPIMAGETOOL_BIN="$(command -v appimagetool)"
else
  APPIMAGETOOL_BIN="$WORK/appimagetool"
  curl -fsSL \
    "https://github.com/AppImage/appimagetool/releases/download/${APPIMAGETOOL_VERSION}/appimagetool-${ARCH}.AppImage" \
    -o "$APPIMAGETOOL_BIN"
  printf '%s  %s\n' "$APPIMAGETOOL_SHA256" "$APPIMAGETOOL_BIN" | sha256sum -c -
  chmod 755 "$APPIMAGETOOL_BIN"
fi

RUNTIME="$WORK/runtime"
curl -fsSL \
  "https://github.com/AppImage/type2-runtime/releases/download/${RUNTIME_VERSION}/runtime-${ARCH}" \
  -o "$RUNTIME"
printf '%s  %s\n' "$RUNTIME_SHA256" "$RUNTIME" | sha256sum -c -

ARCH="$ARCH" APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL_BIN" --no-appstream \
  --runtime-file "$RUNTIME" "$APPDIR" "$OUT"
chmod 755 "$OUT"
ls -l "$OUT"
