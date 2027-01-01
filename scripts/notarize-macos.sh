#!/usr/bin/env bash
# Run only on a fresh app in the packager's temporary directory.
# Usage: bash scripts/notarize-macos.sh <path-to-Soundjam.app> <output.zip>
set -euo pipefail

APP="${1:?Expected the staged Soundjam.app}"
OUTPUT="${2:?Expected a ZIP destination}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TEAM="${SOUNDJAM_TEAM_ID:-$(git -C "$ROOT" config --local --get soundjam.teamID || true)}"
IDENTITY="${SOUNDJAM_SIGNING_IDENTITY:-$(git -C "$ROOT" config --local --get soundjam.signingIdentity || true)}"
if [[ ! "$TEAM" =~ ^[A-Z0-9]{10}$ || ! "$IDENTITY" =~ ^[A-Fa-f0-9]{40}$ ]]; then
  echo "Missing signing team or certificate fingerprint. See Mac releases in docs/DEVELOPMENT.md." >&2
  exit 1
fi
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
ARCHIVE="$WORK/Soundjam.xcarchive"
STAGED="$ARCHIVE/Products/Applications/Soundjam.app"
mkdir -p "$ARCHIVE/Products/Applications"
ditto "$APP" "$STAGED"
HELPER="$STAGED/Contents/Helpers/SoundjamSpaces"
INFO="$STAGED/Contents/Info.plist"
BUNDLE="$(plutil -extract CFBundleIdentifier raw "$INFO")"

# Xcode replaces these development signatures with Developer ID signatures.
signature=(--force --options runtime --timestamp=none --sign "$IDENTITY")
codesign "${signature[@]}" --identifier "$BUNDLE.Spaces" "$HELPER"
codesign "${signature[@]}" "$STAGED"
codesign --verify --deep --strict "$STAGED"
signer="$(codesign -dvv "$STAGED" 2>&1)"
if ! grep -Fxq "TeamIdentifier=$TEAM" <<<"$signer"; then
  echo "Signing identity does not belong to the configured Apple team." >&2
  exit 1
fi

# Assemble an Xcode archive around the Cargo binary and Swift helper.
name="$(sed -n 's/^Authority=//p' <<<"$signer" | head -1)"
/usr/bin/python3 -I - "$ARCHIVE" "$TEAM" "$name" <<'PY'
import datetime
import pathlib
import plistlib
import subprocess
import sys

archive = pathlib.Path(sys.argv[1])
team, identity = sys.argv[2:]
app = archive / "Products/Applications/Soundjam.app"
info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
binary = app / "Contents/MacOS" / info["CFBundleExecutable"]
properties = {key: info[key] for key in (
    "CFBundleIdentifier", "CFBundleShortVersionString", "CFBundleVersion"
)}
properties.update({
    "ApplicationPath": "Applications/Soundjam.app",
    "Architectures": subprocess.check_output(["lipo", "-archs", str(binary)], text=True).split(),
    "SigningIdentity": identity,
    "Team": team,
})
(archive / "Info.plist").write_bytes(plistlib.dumps({
    "ApplicationProperties": properties,
    "ArchiveVersion": 2,
    "CreationDate": datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None),
    "Name": "Soundjam",
    "SchemeName": "Soundjam",
}))
(archive.parent / "ExportOptions.plist").write_bytes(plistlib.dumps({
    "method": "developer-id",
    "destination": "upload",
    "signingStyle": "automatic",
    "teamID": team,
    "manageAppVersionAndBuildNumber": False,
    "stripSwiftSymbols": False,
    "uploadSymbols": False,
}))
PY
xcodebuild -exportArchive -archivePath "$ARCHIVE" -exportPath "$WORK/upload" \
  -exportOptionsPlist "$WORK/ExportOptions.plist" -allowProvisioningUpdates
# Successful upload only starts notarization. Retry just the processing
# state. Xcode's final export includes the stapled ticket.
until xcodebuild -exportNotarizedApp -archivePath "$ARCHIVE" \
    -exportPath "$WORK/accepted" > "$WORK/export.log" 2>&1; do
  if ! grep -Fq 'is processing and not ready' "$WORK/export.log"; then
    cat "$WORK/export.log" >&2
    exit 1
  fi
  echo "Waiting for Apple to finish notarizing Soundjam…"
  sleep 30
done
SIGNED="$WORK/accepted/Soundjam.app"

# Verify the exact bytes users will extract before putting a ZIP in dist.
ditto -c -k --keepParent "$SIGNED" "$WORK/release.zip"
ditto -x -k "$WORK/release.zip" "$WORK/check"
bash "$ROOT/scripts/verify-macos.sh" "$WORK/check/Soundjam.app" "$TEAM"
mv "$WORK/release.zip" "$OUTPUT"
