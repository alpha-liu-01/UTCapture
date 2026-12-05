# M5: public release (version 1.0.0)

Goal from the [roadmap](../roadmap.md):
- packages for the PC;
- a user guide;
- a device list from `--probe` reports;
- continuous integration;
- issue templates that ask for `--probe`.

Date: 2026-12-05. **Status: ready to publish.** Everything is in the repository and checked locally.
Pushing, tagging `v1.0.0` and publishing the draft release are the maintainer's steps (below).

## What the release contains

| Part | Where |
| --- | --- |
| A Debian package, `utcapture_1.0.0_all.deb` | `make deb` ([`tools/package/build-deb.sh`](../../tools/package/build-deb.sh)) |
| A tarball that runs from wherever it is unpacked, `utcapture-1.0.0.tar.gz` | `make dist` ([`tools/package/build-dist.sh`](../../tools/package/build-dist.sh)) |
| Installation from the source | `make`, `sudo make install` ([`Makefile`](../../Makefile)) |
| User guide, list of phones, README, changelog, licence, man page | [user-guide.md](../user-guide.md), [devices.md](../devices.md), [README](../../README.md), [CHANGELOG](../../CHANGELOG.md), [LICENSE](../../LICENSE), [`pc/man/utcapture.1`](../../pc/man/utcapture.1) |
| Continuous integration | [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) |
| Issue templates | [`.github/ISSUE_TEMPLATE/`](../../.github/ISSUE_TEMPLATE/): "Something does not work" and "My phone works", both asking for `utcapture --probe` |

Both packages hold the same files:

| Path | What |
| --- | --- |
| `bin/utcapture` | the launcher |
| `lib/utcapture/utcapture-adb` | the adb wrapper for scrcpy |
| `lib/utcapture/utcapture-server` | the phone server, arm64, copied to the phone over adb |
| `share/doc/utcapture/` | documents |
| `share/man/man1/utcapture.1` | the man page |

The launcher and the wrapper find each other and the server both there and in the repository.

## Decision: a .deb and a tarball, not a Flatpak or AppImage

The roadmap named a Flatpak or AppImage. Neither fits:
- **What the launcher is:** a Python script that runs the user's own adb and scrcpy.
- **A Flatpak's sandbox** would have to reach both on the host, and the USB devices.
- **An AppImage** would have to carry Python (every desktop has one) or a second adb.

The tarball covers distributions without .deb packages with the same files: unpack and run.
scrcpy and adb come from the distribution, as the roadmap planned.

The .deb is `Architecture: all` (Python and a phone program). lintian's two complaints about the arm64
program in it are overridden, with the reason in the override file: the PC never runs it. lintian is
otherwise clean.

## Changes for the release

- **Probe:** `--probe` also records one second from PulseAudio and reports the sound path.
- **Noise:** libhybris's harmless `dlopen failed: ...` lines are filtered in the MPEG-TS mode (Stone
  prints other ones than the Ace 5).
- **Testable launcher:** its scrcpy command is built in `scrcpy_command()`, and its parser in
  `parser()`.
- **Version:** 1.0.0 for the launcher and the server.

## Tests

| Tests | Where | Run |
| --- | --- | --- |
| The adb wrapper: other commands pass through; scrcpy's server start becomes `utcapture-server --scrcpy ...`; scrcpy's push copies our server (against a fake adb) | [`tests/test_utcapture_adb.py`](../../tests/test_utcapture_adb.py) | `python3 -m unittest discover -s tests` |
| The launcher: its options become scrcpy's and the server's; unknown ones go to scrcpy | [`tests/test_launcher.py`](../../tests/test_launcher.py) | same |
| The server: scrcpy's version picks the stream format; the client's options; the split of parameter sets from a frame (H.264, HEVC); sizes and rotation | `server/src/scrcpy.rs`, `main.rs` | `sh tools/cross/build.sh test` |

`make test` runs both. The Rust tests run on the build machine (amd64), in their own image
([`tools/test/Dockerfile`](../../tools/test/Dockerfile)): GStreamer's amd64 and arm64 development
packages cannot be installed side by side, so the cross image cannot hold both.

Everything that needs a phone was checked by hand, on the Ace 5, with the packages as a user gets them
(the tarball unpacked, the .deb's files from `dpkg -x`):
- `--version` gives 1.0.0;
- `--probe` reports every step, including sound;
- a scrcpy 5.0.1 recording through the .deb's files has H.264 and Opus;
- nothing was left on the phone.

## Continuous integration

On every push to `main`, every pull request and every `v*` tag:
1. **launcher:** the Python tests.
2. **server:** builds the phone server in `tools/cross/`'s image (as locally), clippy with warnings as
   errors, the Rust tests; the server is kept as an artifact.
3. **package:** `make deb dist` with that server; the packages are kept as artifacts.
4. **release** (tags only): a **draft** GitHub release with the packages, to be published by hand.

Not run yet: it runs once the workflow is pushed. Locally, the same steps pass: tests, clippy
`-D warnings`, build, packages.

## Releasing (the maintainer)

1. Push `main`; check that the "ci" workflow passes.
2. `git tag v1.0.0 && git push origin v1.0.0`.
3. The workflow makes a draft release with the .deb and the tarball. Read it, then publish it.

The user guide and README link the releases page and
`https://github.com/alpha-liu-01/UTCapture/issues`.
