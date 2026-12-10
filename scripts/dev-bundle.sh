#!/bin/sh
# Wrap the debug build in a minimal macOS app bundle, so features that need
# a bundle identifier (desktop notifications) work during development.
#
#   scripts/dev-bundle.sh && open "target/debug/Work Chat.app"
set -eu
cd "$(dirname "$0")/.."
cargo build
app="target/debug/Work Chat.app"
scripts/macos-bundle.sh target/debug/work-chat "$app"
scripts/sign-dev.sh "$app"
echo "$app"
