#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# dist/utcapture_<version>_all.deb: the PC launcher, the adb wrapper and the phone server (an arm64
# program that is copied to the phone, so the package itself is for any PC architecture).
# Needs dpkg-deb. Usage: sh tools/package/build-deb.sh VERSION (make deb).
set -eu
ROOT=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
VERSION=$1
STAGE=$ROOT/dist/deb/utcapture_${VERSION}_all
rm -rf "$STAGE"
make -C "$ROOT" --no-print-directory install DESTDIR="$STAGE" PREFIX=/usr
install -Dm644 "$ROOT/tools/package/copyright" "$STAGE/usr/share/doc/utcapture/copyright"
gzip -9n "$STAGE/usr/share/man/man1/utcapture.1"
# Debian's changelog format for the package; the project's own changelog next to it.
install -Dm644 "$ROOT/CHANGELOG.md" "$STAGE/usr/share/doc/utcapture/CHANGELOG.md"
printf 'utcapture (%s) unstable; urgency=medium\n\n  * Release %s. Changes: /usr/share/doc/utcapture/CHANGELOG.md\n\n -- %s  %s\n' \
	"$VERSION" "$VERSION" "alpha-liu-01 <116528196+alpha-liu-01@users.noreply.github.com>" \
	"$(date -R -d "$(git -C "$ROOT" log -1 --format=%cI 2>/dev/null || date -R)")" |
	gzip -9n >"$STAGE/usr/share/doc/utcapture/changelog.gz"
chmod 644 "$STAGE/usr/share/doc/utcapture/changelog.gz"
# The phone server is an arm64 program for the phone (copied there over adb), not for the PC.
install -Dm644 /dev/stdin "$STAGE/usr/share/lintian/overrides/utcapture" <<'OVERRIDES'
# utcapture-server runs on the phone (arm64, Ubuntu Touch), copied there over adb; the PC never runs it.
utcapture: arch-independent-package-contains-binary-or-object [usr/lib/utcapture/utcapture-server]
utcapture: missing-dependency-on-libc needed by usr/lib/utcapture/utcapture-server
OVERRIDES
mkdir -p "$STAGE/DEBIAN"
SIZE=$(du -sk "$STAGE/usr" | cut -f1)
cat >"$STAGE/DEBIAN/control" <<CONTROL
Package: utcapture
Version: $VERSION
Section: video
Priority: optional
Architecture: all
Depends: python3 (>= 3.8), adb | android-tools-adb
Recommends: scrcpy (>= 2.0)
Suggests: ffmpeg, v4l2loopback-dkms, obs-studio
Installed-Size: $SIZE
Maintainer: alpha-liu-01 <116528196+alpha-liu-01@users.noreply.github.com>
Homepage: https://github.com/alpha-liu-01/UTCapture
Description: show, record and stream the screen of an Ubuntu Touch phone
 UTCapture does for Ubuntu Touch phones what scrcpy does for Android:
 over USB (adb) it shows the phone's screen in a window on the PC,
 records it with its sound, or makes it a camera for OBS. It copies a
 small server to the phone that captures the screen through the system
 compositor and encodes it with the phone's hardware encoder, and uses
 scrcpy's own PC client (or ffplay with an MPEG-TS stream).
 .
 Needs Ubuntu Touch 24.04 on the phone, with developer mode on.
CONTROL
mkdir -p "$ROOT/dist"
dpkg-deb --root-owner-group --build "$STAGE" "$ROOT/dist/utcapture_${VERSION}_all.deb" >/dev/null
rm -rf "$ROOT/dist/deb"
echo "dist/utcapture_${VERSION}_all.deb"
