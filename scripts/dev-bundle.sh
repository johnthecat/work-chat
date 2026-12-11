#!/bin/sh
# Wrap the debug build in a minimal macOS app bundle, so features that need
# a bundle identifier (desktop notifications) work during development.
# It is "Work Chat (dev)", with an identifier of its own, so it runs beside
# an installed Work Chat; a debug build also keeps its own data folder and
# keychain entry (work-chat-dev).
#
#   scripts/dev-bundle.sh && open "target/debug/Work Chat (dev).app"
set -eu
cd "$(dirname "$0")/.."
cargo build
app="target/debug/Work Chat (dev).app"
scripts/macos-bundle.sh target/debug/work-chat "$app"
plist="$app/Contents/Info.plist"
plutil -replace CFBundleIdentifier -string dev.workchat.WorkChat.dev "$plist"
plutil -replace CFBundleName -string "Work Chat (dev)" "$plist"
plutil -replace CFBundleDisplayName -string "Work Chat (dev)" "$plist"
scripts/sign-dev.sh "$app"
echo "$app"
