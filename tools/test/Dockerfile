# SPDX-License-Identifier: GPL-3.0-or-later
# The server's unit tests on the build machine (amd64): Ubuntu 24.04 with GStreamer's development
# files and the same Rust as tools/cross/Dockerfile. Used by tools/cross/build.sh test.
FROM ubuntu:24.04
ARG RUST_VERSION=1.100.1
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && \
    apt-get install -y --no-install-recommends build-essential pkgconf ca-certificates curl \
        libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev && \
    rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal \
        --default-toolchain "$RUST_VERSION" && \
    chmod -R a+rwX /opt/cargo /opt/rustup
