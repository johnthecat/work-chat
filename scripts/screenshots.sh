#!/bin/sh
# Screenshots for the README, from the demo build: invented people and chats
# on a local fake homeserver (crates/core/src/demo.rs), with no real account
# or data. The app opens a fixed series of screens in the night and the day
# look, saves each window as a PNG (with its shadow, at the display's
# resolution), and quits. Run it again after a redesign.
#
#   scripts/screenshots.sh [folder]     (default: docs/screenshots)
#
# macOS only. The window comes to the front for each screen, for about a
# minute in all: leave the screen unlocked (a locked screen stops the app
# drawing). The first run may ask to allow screen recording for the
# terminal.
set -eu
cd "$(dirname "$0")/.."
[ "$(uname)" = Darwin ] || { echo "screenshots: macOS only" >&2; exit 1; }
if ioreg -n Root -d1 | grep -q '"CGSSessionScreenIsLocked"=Yes'; then
    echo "screenshots: the screen is locked" >&2
    exit 1
fi
out=${1:-docs/screenshots}
mkdir -p "$out"
out=$(cd "$out" && pwd)

# Its own target folder: the demo feature would otherwise replace the dev
# build's binary.
export CARGO_TARGET_DIR=target/demo
cargo build -p work-chat --features demo
app="target/demo/debug/Work Chat (demo).app"
scripts/macos-bundle.sh target/demo/debug/work-chat "$app"
plist="$app/Contents/Info.plist"
plutil -replace CFBundleIdentifier -string dev.workchat.WorkChat.demo "$plist"
plutil -replace CFBundleName -string "Work Chat" "$plist"
plutil -replace CFBundleDisplayName -string "Work Chat" "$plist"
scripts/sign-dev.sh "$app"

WORK_CHAT_SHOTS="$out" "$app/Contents/MacOS/work-chat"
echo "screenshots in $out"
