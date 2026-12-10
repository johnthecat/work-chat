#!/bin/sh
# Assemble a macOS app bundle around a built binary. Signing is left to the
# caller (scripts/sign-dev.sh for development, scripts/release-macos.sh for
# releases).
#
#   scripts/macos-bundle.sh <binary> <path/Work Chat.app> [version]
set -eu
[ $# -ge 2 ] || { echo "usage: $0 <binary> <app> [version]" >&2; exit 2; }
root="$(cd "$(dirname "$0")/.." && pwd)"
binary=$1
app=$2
version=${3:-0.0.0}
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/work-chat"
cp "$root/packaging/icons/macos/WorkChat.icns" "$app/Contents/Resources/WorkChat.icns"
cp "$root/packaging/macos/Info.plist" "$app/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$version" "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
