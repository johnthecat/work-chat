#!/bin/sh
# The frame benchmark (crates/app/src/bench.rs), on the demo build: invented
# chats on a local fake homeserver, no real account or data. A release
# build opens its window, runs fixed scenarios (idle, scrolling a long chat,
# hovering the chat list, typing, switching chats, resizing), writes what
# each cost as JSON and quits, about a minute a run.
#
#   scripts/bench.sh <label> [runs]
#
# builds target/bench/<label>.app and runs it `runs` times (default 1, 0 to
# only build), into target/bench/<label>-<n>.json. To compare a change,
# build each side under its own label (`scripts/bench.sh before 0` before
# the change, `scripts/bench.sh after 0` with it), run the two bundles in
# turn a few times each, so drift and heat fall on both alike:
#
#   for n in 1 2 3 4 5; do for label in before after; do
#       WORK_CHAT_BENCH=target/bench/$label-$n.json \
#           "target/bench/$label.app/Contents/MacOS/work-chat"
#   done; done
#   scripts/bench-compare.py before after
#
# One run can be off by up to about 10%: trust the medians of several,
# and only differences beyond the runs' spread. macOS only; leave
# the screen unlocked and the window in front (a hidden window stops
# drawing).
set -eu
cd "$(dirname "$0")/.."
[ "$(uname)" = Darwin ] || { echo "bench: macOS only" >&2; exit 1; }
label=${1:?usage: scripts/bench.sh <label> [runs]}
runs=${2:-1}
out=$(pwd)/target/bench
mkdir -p "$out"

# Its own target folder (the screenshots' by default): the demo feature
# would otherwise replace the dev build's binary.
target=${CARGO_TARGET_DIR:-target/demo}
export CARGO_TARGET_DIR="$target"
cargo build --release -p work-chat --features demo
app="$out/$label.app"
scripts/macos-bundle.sh "$target/release/work-chat" "$app"
plist="$app/Contents/Info.plist"
plutil -replace CFBundleIdentifier -string dev.workchat.WorkChat.demo "$plist"
plutil -replace CFBundleName -string "Work Chat" "$plist"
plutil -replace CFBundleDisplayName -string "Work Chat" "$plist"
scripts/sign-dev.sh "$app"

n=1
while [ "$n" -le "$runs" ]; do
    if ioreg -n Root -d1 | grep -q '"CGSSessionScreenIsLocked"=Yes'; then
        echo "bench: the screen is locked" >&2
        exit 1
    fi
    WORK_CHAT_BENCH="$out/$label-$n.json" WORK_CHAT_BENCH_LABEL="$label" "$app/Contents/MacOS/work-chat"
    echo "bench: $out/$label-$n.json"
    n=$((n + 1))
done
