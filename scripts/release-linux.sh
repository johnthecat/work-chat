#!/bin/sh
# Build the Linux release for this machine's architecture (x86_64 or
# aarch64): a Debian package and a tarball with the same /usr layout. See
# docs/RELEASING.md.
#
#   scripts/release-linux.sh
#   -> target/release-linux/work-chat_<version>_<amd64|arm64>.deb
#      target/release-linux/WorkChat-<version>-linux-<x86_64|aarch64>.tar.gz
#      (each with a .sha256)
#
# Needs the build libraries from README.md and dpkg-dev (dpkg-shlibdeps,
# dpkg-deb). CI builds on the oldest Ubuntu LTS it has, so the binary needs
# only that glibc.
set -eu
[ "$(uname)" = Linux ] || { echo "release-linux: needs Linux" >&2; exit 1; }
cd "$(dirname "$0")/.."
repo="$(pwd)"

die() { echo "release-linux: $*" >&2; exit 1; }

version=$(cargo metadata --locked --no-deps --format-version 1 |
    jq -r '.packages[] | select(.name == "work-chat") | .version')
[ -n "$version" ] || die "no version for work-chat in cargo metadata"

arch=$(uname -m)
case "$arch" in
    x86_64) deb_arch=amd64 ;;
    aarch64) deb_arch=arm64 ;;
    *) die "unsupported architecture $arch" ;;
esac

cargo build --locked --release -p work-chat

out=target/release-linux
root="$out/root"
rm -rf "$out"
mkdir -p "$out"

# The /usr tree both packages install.
install -Dm755 target/release/work-chat "$root/usr/bin/work-chat"
install -Dm644 packaging/linux/dev.workchat.WorkChat.desktop \
    "$root/usr/share/applications/dev.workchat.WorkChat.desktop"
mkdir -p "$root/usr/share/icons"
cp -R packaging/icons/linux/hicolor "$root/usr/share/icons/"
find "$root/usr/share" -type f -exec chmod 644 {} +

# Tarball: extract into ~/.local or /usr/local (README.md, "Install").
name="WorkChat-$version-linux-$arch"
mkdir "$out/$name"
cp -R "$root/usr/." "$out/$name/"
tar -C "$out" --owner=0 --group=0 -czf "$out/$name.tar.gz" "$name"
rm -rf "$out/$name"

# Debian package. Libraries the binary links come from dpkg-shlibdeps; the
# ones gpui opens at run time (Vulkan, Wayland, xkbcommon) are added by hand.
shlibs_dir=$(mktemp -d)
mkdir "$shlibs_dir/debian"
touch "$shlibs_dir/debian/control"
linked=$(cd "$shlibs_dir" && dpkg-shlibdeps -O -e "$repo/$root/usr/bin/work-chat" 2>/dev/null |
    sed -n 's/^shlibs:Depends=//p')
rm -rf "$shlibs_dir"
[ -n "$linked" ] || die "dpkg-shlibdeps found no dependencies"
depends="$linked, libvulkan1, libwayland-client0, libxkbcommon0, libxkbcommon-x11-0, libx11-xcb1"

mkdir -p "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<CONTROL
Package: work-chat
Version: $version
Architecture: $deb_arch
Maintainer: Work Chat <https://github.com/johnthecat/work-chat/issues>
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: $depends
Recommends: mesa-vulkan-drivers, gnome-keyring | org.freedesktop.secrets, geoclue-2.0
Section: net
Priority: optional
Homepage: https://github.com/johnthecat/work-chat
Description: Desktop Matrix client for work
 An end-to-end encrypted team messenger for Matrix: chats, threads, voice
 messages, calls (Element Call) and live location. Sign-in secrets are kept
 in the desktop's secret service (GNOME Keyring, KWallet, KeePassXC).
CONTROL
deb="$out/work-chat_${version}_${deb_arch}.deb"
dpkg-deb --root-owner-group --build "$root" "$deb"
dpkg-deb --info "$deb"
rm -rf "$root"

(cd "$out" && for f in *.deb *.tar.gz; do sha256sum "$f" > "$f.sha256"; done)
ls -l "$out"
