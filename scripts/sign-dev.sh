#!/bin/sh
# Sign a dev build with your "Apple Development" certificate, so keychain
# access survives rebuilds.
#
# Why a team certificate: macOS ties a keychain item to the signer's Team ID
# ("partition list"). Ad-hoc and self-signed builds have no Team ID, so the
# item is tied to the exact build and every rebuild asks for the keychain
# password again. Any Apple ID gives a free Apple Development certificate:
# Xcode > Settings > Accounts > add the Apple ID > Manage Certificates >
# + > Apple Development. Without one, builds stay ad-hoc (and keep asking).
#
#   scripts/sign-dev.sh <binary or .app>...
set -eu
[ "$(uname)" = Darwin ] || exit 0
# The dev build's own identifier (scripts/dev-bundle.sh), apart from releases.
IDENTIFIER="dev.workchat.WorkChat.dev"
identity=$(security find-identity -v -p codesigning | awk '/"Apple Development: /{print $2; exit}')
if [ -z "$identity" ]; then
    echo "sign-dev: no Apple Development certificate; see scripts/sign-dev.sh" >&2
    exit 0
fi
for target in "$@"; do
    codesign --force --sign "$identity" --identifier "$IDENTIFIER" "$target" 2>/dev/null
done
