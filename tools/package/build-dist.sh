#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# dist/utcapture-<version>.tar.gz: the same files as the .deb, to run from wherever it is unpacked
# (bin/utcapture finds lib/utcapture/ next to it), for distributions without .deb packages.
# Usage: sh tools/package/build-dist.sh VERSION (make dist).
set -eu
ROOT=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
VERSION=$1
NAME=utcapture-$VERSION
STAGE=$ROOT/dist/tar
rm -rf "$STAGE"
make -C "$ROOT" --no-print-directory install DESTDIR="$STAGE" PREFIX=/$NAME
install -Dm644 "$ROOT/LICENSE" "$STAGE/$NAME/LICENSE"
install -Dm644 "$ROOT/README.md" "$STAGE/$NAME/README.md"
tar -C "$STAGE" --owner=0 --group=0 -czf "$ROOT/dist/$NAME.tar.gz" "$NAME"
rm -rf "$STAGE"
echo "dist/$NAME.tar.gz"
