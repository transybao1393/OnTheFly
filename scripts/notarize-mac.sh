#!/bin/sh
# Notarise the OnTheFly.app that scripts/build-mac.sh built, and make a
# notarised disk image for sharing.
#
#   APPLE_SIGNING_IDENTITY=<Developer ID certificate> scripts/build-mac.sh
#   scripts/notarize-mac.sh [keychain-profile]
#
# The app must be signed with a Developer ID Application certificate. The
# Apple ID, team and app-specific password are read from a keychain profile
# (default: OTFProfile), made once with
#   xcrun notarytool store-credentials OTFProfile
# so no password is ever written into this repository.
set -eu
cd "$(dirname "$0")/.."

PROFILE="${1:-OTFProfile}"
OUT="target/release/bundle"
APP="$OUT/macos/OnTheFly.app"
VERSION=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' src-tauri/tauri.conf.json | head -1)
ARCH=$(uname -m)
DMG="$OUT/OnTheFly_${VERSION}_${ARCH}.dmg"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

if [ "$(cat "$OUT/macos/build-kind" 2>/dev/null)" != "release" ]; then
  echo "This is a tracing build (it writes the diagnostic log), or its kind is unknown." >&2
  echo "Build the release for the public first: scripts/build-mac.sh (without --trace)." >&2
  exit 1
fi
codesign --verify --deep --strict "$APP"
IDENTITY=$(codesign -dvv "$APP" 2>&1 | sed -n 's/^Authority=\(Developer ID Application.*\)/\1/p' | head -1)
if [ -z "$IDENTITY" ]; then
  echo "This build is not signed with a Developer ID Application certificate." >&2
  exit 1
fi

echo "1/4 Notarising the app..."
ditto -c -k --keepParent "$APP" "$WORK/OnTheFly.zip"
xcrun notarytool submit "$WORK/OnTheFly.zip" --keychain-profile "$PROFILE" --wait
xcrun stapler staple "$APP"

echo "2/4 Making the disk image..."
mkdir "$WORK/dmg"
ditto "$APP" "$WORK/dmg/OnTheFly.app"
ln -s /Applications "$WORK/dmg/Applications"
rm -f "$DMG"
hdiutil create -quiet -volname "OnTheFly" -srcfolder "$WORK/dmg" -format UDZO "$DMG"
codesign --sign "$IDENTITY" --timestamp "$DMG"

echo "3/4 Notarising the disk image..."
xcrun notarytool submit "$DMG" --keychain-profile "$PROFILE" --wait
xcrun stapler staple "$DMG"

echo "4/4 Checking what Gatekeeper says..."
spctl -a -vv "$APP" 2>&1 | head -2
spctl -a -vv -t open --context context:primary-signature "$DMG" 2>&1 | head -2
echo "Done: $PWD/$DMG"
