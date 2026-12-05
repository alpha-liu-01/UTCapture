# SPDX-License-Identifier: GPL-3.0-or-later
# Cross-build environment for utcapture-server: Ubuntu 24.04 host (the phone's glibc 2.39), arm64
# target, Rust from rustup. (The unit tests run on the build machine: tools/test/Dockerfile.) Only GStreamer is linked at build time (Ubuntu 24.04's 1.24, the same
# release Ubuntu Touch 24.04 ships); Mir's client library, EGL and GLES are loaded at run time with
# dlopen, so no UBports packages are needed here.
FROM ubuntu:24.04
ARG RUST_VERSION=1.100.1
ENV DEBIAN_FRONTEND=noninteractive
RUN dpkg --add-architecture arm64 && \
    sed -i 's|^Types: deb|Types: deb\nArchitectures: amd64|' /etc/apt/sources.list.d/ubuntu.sources && \
    printf 'Types: deb\nArchitectures: arm64\nURIs: http://ports.ubuntu.com/ubuntu-ports/\nSuites: noble noble-updates noble-security\nComponents: main universe\nSigned-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n' > /etc/apt/sources.list.d/ports.sources && \
    apt-get update && \
    apt-get install -y --no-install-recommends build-essential crossbuild-essential-arm64 pkgconf \
        ca-certificates curl python3 libglib2.0-dev-bin libgstreamer1.0-dev:arm64 libgstreamer-plugins-base1.0-dev:arm64 && \
    rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal \
        --default-toolchain "$RUST_VERSION" --target aarch64-unknown-linux-gnu --component clippy,rustfmt && \
    chmod -R a+rwX /opt/cargo /opt/rustup
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    PKG_CONFIG_ALLOW_CROSS=1 \
    PKG_CONFIG_LIBDIR=/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig
