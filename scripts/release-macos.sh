#!/bin/sh
# Build the macOS release: one universal app (Apple silicon and Intel),
# signed with a Developer ID under the hardened runtime, notarized by Apple
# and stapled, inside a signed, notarized and stapled DMG. See
# docs/RELEASING.md.
#
#   scripts/release-macos.sh [build|package]
#   -> target/release-macos/WorkChat-<version>-macos.dmg (and .sha256)
#      target/release-macos/WorkChat-<version>-macos.app.tar.gz (for the updater)
#
# In two phases, which run one after the other without an argument:
#   build    compiles the universal binary, target/release-macos/work-chat.
#            Needs no signing secrets, and must run without them: building
#            runs third-party code (build scripts, proc macros).
#   package  bundles that binary, signs and notarizes it, and makes the DMG.
#            Compiles nothing and doesn't need Rust. The release workflow
#            runs it in another job, on another machine, from the binary the
#            build job uploaded.
#
# Signing identity: MACOS_SIGN_IDENTITY (a certificate's SHA-1 or name), or
# the first "Developer ID Application" identity in the keychain. "-" signs
# ad hoc and skips notarization: the unsigned release, named
# WorkChat-<version>-macos-unsigned.dmg, which Gatekeeper blocks until the
# user allows it (README.md, "Install").
#
# Notarization credentials, one of:
#   NOTARY_PROFILE        a keychain profile from `xcrun notarytool store-credentials`
#   APPLE_API_KEY_PATH, APPLE_API_KEY_ID, APPLE_API_ISSUER_ID
#                         an App Store Connect API key (.p8), as CI uses
# MACOS_SKIP_NOTARIZE=1 signs without notarizing (a local check).
set -eu
[ "$(uname)" = Darwin ] || { echo "release-macos: needs macOS" >&2; exit 1; }
cd "$(dirname "$0")/.."

die() { echo "release-macos: $*" >&2; exit 1; }

phase=${1:-all}
case "$phase" in
    build | package | all) [ $# -le 1 ] || die "usage: $0 [build|package]" ;;
    *) die "usage: $0 [build|package]" ;;
esac
set --

out=target/release-macos
binary="$out/work-chat"

# Signing settings first, so a full run stops before the long build when
# they're missing.
if [ "$phase" != build ]; then
    # The app's version is the workspace's (the release workflow checks the
    # tag against the same line). Read from Cargo.toml, not cargo, so this
    # phase needs no Rust toolchain.
    version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
    [ -n "$version" ] || die "no version in [workspace.package] of Cargo.toml"

    identity=${MACOS_SIGN_IDENTITY:-$(security find-identity -v -p codesigning |
        awk '/"Developer ID Application: /{print $2; exit}')}
    [ -n "$identity" ] || die 'no "Developer ID Application" identity in the keychain; set MACOS_SIGN_IDENTITY ("-" for an unsigned build)'

    skip_notarize=${MACOS_SKIP_NOTARIZE:-0}
    if [ "$identity" = - ]; then
        skip_notarize=1
        sign_flags="--options runtime"
    else
        # A secure timestamp is required for notarization.
        sign_flags="--options runtime --timestamp"
    fi

    if [ "$skip_notarize" != 1 ]; then
        if [ -n "${NOTARY_PROFILE:-}" ]; then
            set -- --keychain-profile "$NOTARY_PROFILE"
        elif [ -n "${APPLE_API_KEY_PATH:-}" ]; then
            [ -n "${APPLE_API_KEY_ID:-}" ] && [ -n "${APPLE_API_ISSUER_ID:-}" ] ||
                die "APPLE_API_KEY_PATH needs APPLE_API_KEY_ID and APPLE_API_ISSUER_ID"
            set -- --key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID"
        else
            die "no notarization credentials: set NOTARY_PROFILE or APPLE_API_KEY_PATH (or MACOS_SKIP_NOTARIZE=1 for a local check)"
        fi
    fi
fi

# Build for both architectures and join them.
if [ "$phase" != package ]; then
    rm -rf "$out"
    mkdir -p "$out"
    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    for target in aarch64-apple-darwin x86_64-apple-darwin; do
        MACOSX_DEPLOYMENT_TARGET=12.0 cargo build --locked --release -p work-chat --target "$target"
    done
    lipo -create -output "$binary" \
        target/aarch64-apple-darwin/release/work-chat \
        target/x86_64-apple-darwin/release/work-chat
    echo "$binary"
fi

[ "$phase" != build ] || exit 0

# Submit a file to Apple's notary service and wait for the verdict; on
# rejection print Apple's log, which names each problem.
#   notarize <file> <credential flags>...
notarize() {
    file=$1
    shift
    result=$(xcrun notarytool submit "$file" "$@" --wait --output-format json) || true
    status=$(printf '%s' "$result" | jq -r '.status // empty' 2>/dev/null) || status=
    id=$(printf '%s' "$result" | jq -r '.id // empty' 2>/dev/null) || id=
    echo "notarization of $(basename "$file"): ${status:-no answer} (${id:-no id})"
    if [ "$status" != Accepted ]; then
        printf '%s\n' "$result" >&2
        [ -z "$id" ] || xcrun notarytool log "$id" "$@" >&2
        die "notarization of $file failed"
    fi
}

app="$out/Work Chat.app"
if [ "$identity" = - ]; then
    dmg="$out/WorkChat-$version-macos-unsigned.dmg"
else
    dmg="$out/WorkChat-$version-macos.dmg"
fi

[ -f "$binary" ] || die "no $binary: run the build phase first"
for arch in arm64 x86_64; do
    lipo "$binary" -verify_arch "$arch" || die "the binary lacks $arch"
done
# A binary passed between jobs as an artifact loses its executable bit.
chmod 755 "$binary"
# What an earlier package phase left.
rm -rf "$app" "$out/dmg" "$out/notarize.zip" "$out"/WorkChat-*

scripts/macos-bundle.sh "$binary" "$app" "$version"

# Sign the app: the hardened runtime with only the entitlements it needs.
# shellcheck disable=SC2086 # sign_flags holds several flags
codesign --force $sign_flags \
    --entitlements packaging/macos/WorkChat.entitlements \
    --sign "$identity" "$app"
codesign --verify --strict --verbose=2 "$app"

# Notarize the app and staple its ticket, so it opens offline once copied
# out of the DMG.
if [ "$skip_notarize" != 1 ]; then
    ditto -c -k --keepParent "$app" "$out/notarize.zip"
    notarize "$out/notarize.zip" "$@"
    rm "$out/notarize.zip"
    xcrun stapler staple "$app"
    spctl --assess --type execute --verbose=2 "$app"
fi

# For the app's updater (crates/core/src/update.rs): the same signed, stapled
# app as a tarball, which the release workflow signs and lists in
# latest.json. No AppleDouble files or extended attributes in it.
COPYFILE_DISABLE=1 tar --no-mac-metadata -C "$out" -czf "$out/WorkChat-$version-macos.app.tar.gz" "Work Chat.app"

# The DMG: the app and a link to /Applications to drag it onto.
stage="$out/dmg"
mkdir -p "$stage"
ditto "$app" "$stage/Work Chat.app"
ln -s /Applications "$stage/Applications"
# hdiutil now and then fails with "Resource busy" on CI; try again.
tries=0
until hdiutil create -volname "Work Chat" -srcfolder "$stage" -format UDZO -ov "$dmg"; do
    tries=$((tries + 1))
    [ "$tries" -lt 5 ] || die "hdiutil create failed"
    sleep 5
done
rm -rf "$stage"

if [ "$identity" != - ]; then
    codesign --force --timestamp --sign "$identity" "$dmg"
fi
if [ "$skip_notarize" != 1 ]; then
    notarize "$dmg" "$@"
    xcrun stapler staple "$dmg"
    spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
fi

(cd "$out" && shasum -a 256 "$(basename "$dmg")" > "$(basename "$dmg").sha256")
echo "$dmg"
