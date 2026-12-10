#!/bin/sh
# Cargo runner (see .cargo/config.toml): sign the dev build, then run it.
set -eu
"$(dirname "$0")/sign-dev.sh" "$1"
exec "$@"
