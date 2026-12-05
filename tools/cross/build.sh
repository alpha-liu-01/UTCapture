#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds utcapture-server for Ubuntu Touch 24.04 arm64 in Docker (tools/cross/Dockerfile): no Rust,
# cross compiler or arm64 libraries needed on the PC. The binary ends up in
# server/target/aarch64-unknown-linux-gnu/release/utcapture-server.
#
#   sh tools/cross/build.sh                  release build
#   sh tools/cross/build.sh clippy           any cargo command, run in server/ for the phone's target
set -eu
ROOT=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
IMAGE=utcapture-cross
CACHE=${XDG_CACHE_HOME:-$HOME/.cache}/utcapture/cargo-registry
docker build -q -t "$IMAGE" "$ROOT/tools/cross" >/dev/null
mkdir -p "$CACHE"
if [ $# -eq 0 ]; then set -- build --release; fi
cmd=$1; shift
exec docker run --rm -u "$(id -u):$(id -g)" -v "$ROOT:/w" -v "$CACHE:/opt/cargo/registry" -w /w/server \
	"$IMAGE" cargo "$cmd" --target aarch64-unknown-linux-gnu "$@"
