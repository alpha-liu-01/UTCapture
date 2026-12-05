# SPDX-License-Identifier: GPL-3.0-or-later
# UTCapture: build, test, install, package.
#
#   make                    build the phone server (in Docker, tools/cross/)
#   make test               the unit tests (Python here; Rust in Docker)
#   make install            install to $(PREFIX) (default /usr/local); DESTDIR for staging
#   make deb                dist/utcapture_<version>_all.deb
#   make dist               dist/utcapture-<version>.tar.gz (runs from where it is unpacked)

PREFIX ?= /usr/local
DESTDIR ?=
VERSION := $(shell sed -n "s/^VERSION = '\(.*\)'/\1/p" pc/utcapture)
SERVER := server/target/aarch64-unknown-linux-gnu/release/utcapture-server

.PHONY: all server test install deb dist clean

all: server

server:
	sh tools/cross/build.sh

$(SERVER):
	sh tools/cross/build.sh

test:
	python3 -m unittest discover -s tests
	sh tools/cross/build.sh test

install: $(SERVER)
	install -Dm755 pc/utcapture $(DESTDIR)$(PREFIX)/bin/utcapture
	install -Dm755 pc/utcapture-adb $(DESTDIR)$(PREFIX)/lib/utcapture/utcapture-adb
	install -Dm755 $(SERVER) $(DESTDIR)$(PREFIX)/lib/utcapture/utcapture-server
	install -Dm644 README.md $(DESTDIR)$(PREFIX)/share/doc/utcapture/README.md
	install -Dm644 docs/user-guide.md $(DESTDIR)$(PREFIX)/share/doc/utcapture/user-guide.md
	install -Dm644 docs/devices.md $(DESTDIR)$(PREFIX)/share/doc/utcapture/devices.md
	install -Dm644 pc/man/utcapture.1 $(DESTDIR)$(PREFIX)/share/man/man1/utcapture.1

deb: $(SERVER)
	sh tools/package/build-deb.sh $(VERSION)

dist: $(SERVER)
	sh tools/package/build-dist.sh $(VERSION)

clean:
	rm -rf dist
