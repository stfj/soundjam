#!/usr/bin/env bash
# Check both executables, the Apple ticket and Gatekeeper before publication.
set -euo pipefail
APP="${1:?Expected Soundjam.app}"
TEAM="${2:?Expected an Apple team ID}"
[[ "$TEAM" =~ ^[A-Z0-9]{10}$ ]] || exit 1
codesign --verify --deep --strict "$APP"
requirement="anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$TEAM\""
for executable in "$APP" "$APP/Contents/Helpers/SoundjamSpaces"; do
  codesign --verify --strict -R="$requirement" "$executable"
  details="$(codesign -dvv "$executable" 2>&1)"
  if ! grep -q 'flags=.*runtime' <<<"$details" || ! grep -q '^Timestamp=' <<<"$details"; then
    echo "Missing hardened runtime or secure timestamp on $executable" >&2
    exit 1
  fi
done
xcrun stapler validate "$APP"
spctl --assess --type execute --verbose=4 "$APP"
if command -v syspolicy_check >/dev/null; then
  syspolicy_check distribution "$APP"
fi
