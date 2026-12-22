#!/bin/sh
# Build OnTheFly.app on this Mac. macOS builds are made locally, never on CI.
#
#   scripts/build-mac.sh            build, signed if a signing identity is set
#   scripts/build-mac.sh --open     ... then quit the running copy and open it
#   scripts/build-mac.sh --install  ... then copy it into /Applications and open it
#   scripts/build-mac.sh --trace    a build for tracing bugs: it writes the
#                                   diagnostic log (onthefly.log). Give it first;
#                                   --open or --install may follow. Without it the
#                                   build is the one for the public: no log at all.
#
# Signing: set APPLE_SIGNING_IDENTITY to a certificate name or SHA-1 from
#   security find-identity -v -p codesigning
# With a real certificate, the privacy permissions you grant (Screen
# Recording, Accessibility, Microphone) survive rebuilds. Without one the app
# is signed ad hoc and macOS asks again after every rebuild.
set -eu
cd "$(dirname "$0")/.."

: "${APPLE_SIGNING_IDENTITY:=-}"
export APPLE_SIGNING_IDENTITY
if [ "$APPLE_SIGNING_IDENTITY" = "-" ]; then
  echo "No APPLE_SIGNING_IDENTITY set: signing ad hoc (permissions reset on each rebuild)."
fi

TRACE=""
if [ "${1:-}" = "--trace" ]; then
  TRACE=1
  shift
fi

# Keep this computer's folder names out of the app: compilers write the full
# path of every source file into the binary (for panic and assert messages),
# and that path holds the account name of whoever built it.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build --remap-path-prefix=$PWD=/build/onthefly"
export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$HOME=/build"
export CXXFLAGS="${CXXFLAGS:-} -ffile-prefix-map=$HOME=/build"

pnpm install --frozen-lockfile
if [ -n "$TRACE" ]; then
  echo "Tracing build: writes the diagnostic log. Not for release."
  pnpm tauri build --bundles app --features trace-log
else
  pnpm tauri build --bundles app
fi

APP="target/release/bundle/macos/OnTheFly.app"
codesign --verify --deep --strict "$APP"
# Says which kind of build this is; scripts/notarize-mac.sh reads it, so a
# tracing build is never notarised and shared by mistake.
if [ -n "$TRACE" ]; then echo trace; else echo release; fi > target/release/bundle/macos/build-kind
if strings "$APP"/Contents/MacOS/* | grep -q "$HOME"; then
  echo "Warning: the app still contains paths under $HOME." >&2
fi
echo "Built $PWD/$APP"

case "${1:-}" in
  --open)
    pkill -f "OnTheFly.app/Contents/MacOS" 2>/dev/null || true
    sleep 1
    open "$APP"
    ;;
  --install)
    # Into /Applications, where System Settings' permission lists look.
    pkill -f "OnTheFly.app/Contents/MacOS" 2>/dev/null || true
    sleep 1
    ditto "$APP" /Applications/OnTheFly.app
    open /Applications/OnTheFly.app
    echo "Installed and opened /Applications/OnTheFly.app"
    ;;
esac
