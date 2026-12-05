# UTCapture roadmap

UTCapture streams the screen (and later the sound) of an Ubuntu Touch phone to a PC, in the spirit of
scrcpy. It is meant for anyone running Ubuntu Touch, not only for one phone, and it is GPL software.

Background and first measurements on the OnePlus Ace 5: [screen-capture.md](screen-capture.md).

Status (2026-12-05): M0 and M1 done ([m0/](m0/README.md), [m1/](m1/README.md)). M2 done
([m2/](m2/README.md)): the native Rust server, used by `pc/utcapture`, on the Ace 5 and Stone. M3 done
([m3/](m3/README.md)): scrcpy's client (3.1 to 5.0.1) shows and records the phone and makes it an OBS
camera. M4 done ([m4/](m4/README.md)): the phone's sound comes along, in sync. M5 ([m5/](m5/README.md)):
version 1.0.0 is ready to publish (packages, user guide, device list, CI, issue templates). The compositor's
per-session leak (M1) is fixed in the Ace 5's port (giuliac-ut); other devices keep it until UBports
takes the patches.

## Principles

1. **Reuse before writing.** Capture comes from Mir. Encoding comes from GStreamer and the phone's hardware
   encoder. Display, recording and the OBS route come from scrcpy's PC client, or from any ordinary player.
   UTCapture is mostly the glue between them.
2. **Nothing to install on the phone, at first.** Like scrcpy, the PC copies a small "server" to the phone
   over adb and starts it. The user only has to turn on developer mode. An OpenStore app comes later.
3. **Works over plain adb.** USB through `adb forward`, or TCP over Wi-Fi. No special USB networking modes.
4. **Every device is different.** Capture and encoding are pluggable, detected at start, with a slow but
   safe software fallback.

## Licence

**GPL-3.0-or-later.** Every planned dependency allows it:

| Dependency | Licence | With GPL-3.0 |
| --- | --- | --- |
| scrcpy (PC client, protocol) | Apache-2.0 | Compatible with GPLv3 (not with GPLv2-only, so we do not choose GPLv2) |
| GStreamer core and plugins | LGPL-2.1+ | Compatible |
| FFmpeg (libavcodec) | LGPL-2.1+, GPL if built with x264 and similar | Compatible |
| Mir client libraries | LGPL-3 / GPL-3 | Compatible |
| libhybris | Apache-2.0 | Compatible with GPLv3 |
| adb (Android platform tools) | Apache-2.0 | Called as a separate program, so no licence mixing |

## Architecture

```
PHONE  (utcapture-server, started over adb)
  capture backend      Mir 1 client API on /run/mir_socket, into our own buffers (M2) | wayland-screencopy (future Mir 2)
        |
  convert              RGBA -> NV12 on the GPU, written into the encoder's buffers (M2 stage 1) |
                       portable shader (planned) | CPU (fallback)
        |
  encoder backend      v4l2-dmabuf   (own V4L2 code, dma-buf import: Ace 5 /dev/video33, M0 stage 2, M2)
                       v4l2h264enc   (GStreamer, for V4L2 drivers that support MMAP)
                       amc-hybris    (Android codecs through libhybris: gst-hybris has decoders only today)
                       openh264enc   (software fallback, low resolution only)
        |
  output format        scrcpy stream format   |   MPEG-TS
        |
  transport            TCP on localhost, reached by `adb forward` (USB) or directly (Wi-Fi)

PC
  utcapture (launcher) starts the server over adb, sets up the tunnel, then hands the stream to:
    - scrcpy's own client: window, --record, --v4l2-sink (webcam device for OBS), audio
    - or any player: ffplay, mpv, VLC, OBS "Media Source", GStreamer
```

### Why speak scrcpy's format

scrcpy's PC client already does everything we want on the PC: low-latency window, recording to MP4/MKV,
a virtual webcam (`--v4l2-sink`) for OBS, audio playback, and it runs on Linux, Windows and macOS. If the
phone server sends its video and audio in scrcpy's format, we get all of that without writing a player.

The catch: scrcpy documents its protocol as **internal**: it changes between versions, and the client
checks that the server version matches its own
([develop.md](https://github.com/Genymobile/scrcpy/blob/master/doc/develop.md)). The plan copes with that:

- Support a **pinned list of scrcpy versions**, and test each new scrcpy release.
- Always keep the **MPEG-TS output** as well. It is a stable, standard format that any player reads, so the
  project never depends on scrcpy alone.
- The scrcpy client normally pushes an Android `.jar` and starts it with `app_process`. We will make it start
  our server instead with a thin **adb wrapper** that the launcher puts in front of the real adb (to check:
  that the client lets us choose the adb program, through the `ADB` environment variable). If this proves
  too fragile, the fallbacks are, in order: propose a "start a custom server" option to scrcpy upstream, then
  a small fork of the client (Apache-2.0 code can live in a GPLv3 project).

## Milestones

### M0: Prove it works by hand: done (2026-12-04)

**Done when:** a 60-second, 1080p-class, 60 fps H.264 file plays on the PC, and the cost on the phone is
written down.

Result ([m0/](m0/README.md)): 60 s at 1080x2376, 58 fps average, hardware H.264, about 1.2 CPU cores and
10 points of GPU. GStreamer's `v4l2h264enc` does not work on this phone; a small script driving V4L2 with
DMA-heap buffers does. Capture must use `/run/mir_socket`.

### M1: First stream, two scripts (version 0.1)

- Phone script: the M0 chain (`spikes/m0/`), with the encoder's H.264 output put into MPEG-TS
  (`h264parse ! mpegtsmux`) and served on a localhost TCP port. Keeps the screen on while running.
- PC script: copies the phone script and the GStreamer tools over adb, runs `adb forward`, opens `ffplay`
  (or prints the URL for OBS's Media Source).
- Settings: size, frame rate, bitrate. Clean stop on Ctrl+C on the PC.

**Done when:** one command on the PC shows the phone's screen live, over USB and over Wi-Fi, and the delay
and dropped frames are measured.

Result ([m1/](m1/README.md)): `pc/utcapture` works over USB and Wi-Fi; about 59 fps, no lost frames;
median delay 82 ms from capture to a decoded picture, about 22 ms of it on the phone. Every capture
session leaked GPU memory in the system compositor (3 to 10 MB, however it ends, not per frame); fixed
the same day in the Ace 5's port (giuliac-ut).

### M2: The real phone server

A small native program, `utcapture-server`, written in **Rust**, with a minimal binding to Mir's client
library, its own V4L2 encoder code (ported from M1's `v4l2enc.py`; the `v4l2r` crate was the candidate,
but the driver's dma-buf-only quirks are easier in a few hundred lines of our own) and `gstreamer-rs` where GStreamer helps
(muxing, audio, fallback encoders).

- Capture inside the process with the Mir client library (`mir_screencast`) on `/run/mir_socket`, not
  through a pipe. **Done** (stage 1, 2): into our own buffers, one session per stream. The roadmap
  first planned one session per boot because of the compositor leak (M1 stage 3); the leak is fixed in
  the Ace 5's port, so that waits until an unpatched device shows it matters. Applies the
  `GLIBC_TUNABLES` fix itself by restarting with the variable set (done).
- Colour conversion on the GPU, ideally rendering NV12 straight into the encoder's dmabufs (no CPU copy).
  **Done on the Ace 5** (stage 1): `GL_EXT_YUV_target` into gralloc NV12 buffers whose dma-bufs the
  encoder imports. A portable path for GPUs without it is still to do.
- Real capture timestamps on every frame (M0's file played 3% fast without them).
- Encoder detection: try the hardware encoders in order, fall back to software, report what was chosen.
- Screen rotation: follow the phone's orientation, or let the PC rotate.
- Command-line options and a `--probe` mode that prints what the device supports (for bug reports).
- Built for Ubuntu Touch 24.04 arm64, cross-compiled against the 24.04 system libraries (GStreamer 1.24,
  Mir 1.8).

**Done when:** the M1 PC script works with the native server on the Ace 5 and on at least one other device

Result ([m2/](m2/README.md)): `utcapture-server` captures into its own buffers through Mir's client
API, converts to NV12 on the GPU straight into the encoder's buffers, and serves MPEG-TS with its own
TCP output. Ace 5: 1080x2374 at 60 fps, capture chain 20% of one core (M1: 172%), delay about 51 to 69
ms. Stone (SM4375, kernel 5.4 msm_vidc): 864x1920 at 60 fps, 48%, 64 ms. Portable fallbacks for GPUs
without `GL_EXT_YUV_target` and kernels without DMA heaps; `--probe` and `--rotate`.
with a different encoder path.

### M3: scrcpy as the PC client

- Server option to write scrcpy's video stream format (device name, codec header, per-frame header).
- PC launcher `utcapture` (Python, standard library only): starts scrcpy with the adb wrapper, passes
  through scrcpy's options (`--record`, `--v4l2-sink`, `--max-size`, `--max-fps`, `--video-bit-rate`).
- Test matrix of the supported scrcpy versions.

**Done when:** `utcapture --record=out.mkv` records the phone, and `utcapture --v4l2-sink=/dev/video10`
appears in OBS as a camera.

Result ([m3/](m3/README.md)): `utcapture-server --scrcpy` speaks scrcpy's two stream formats (2.x/3.x
and 4.0 to 5.0.1); `pc/utcapture-adb` makes scrcpy's client start it instead of its Android server.
Recording, window and `--v4l2-sink` work (OBS checked); delay to a decoded frame about 39 ms (Ace 5),
52 ms (Stone). Tested with scrcpy 3.1, 3.3.4, 4.0, 4.1, 5.0, 5.0.1.

### M4: Sound

- Phone: record the PulseAudio monitor of the speaker output with `pulsesrc`, encode to Opus.
- Send it as scrcpy's audio stream, and as a second track in MPEG-TS.
- Keep sound and picture in sync: both use the same clock for timestamps.

**Done when:** a recording made with M3 has sound in sync with the picture over 10 minutes.

Result ([m4/](m4/README.md)): PulseAudio's monitor of the default sink, Opus by default (AAC, PCM on
request), as scrcpy's audio stream and as a second MPEG-TS track, on the video's monotonic clock. A
10-minute scrcpy recording on Stone: 609 of 609 flash/beep pairs, sound 6 to 16 ms ahead, no drift.

### M5: Public release (version 1.0)

- Packages for the PC: a Debian package and a Flatpak or AppImage (the launcher plus the prebuilt phone
  servers). scrcpy comes from the user's distribution.
- User guide: turn on developer mode, connect, first stream, OBS setup, troubleshooting.
- Device list: which phones work, with which encoder, filled from `--probe` reports.
- Continuous integration: build every phone server variant, run the PC launcher's tests.
- Issue templates that ask for the `--probe` output.

Result ([m5/](m5/README.md)): a Debian package and a portable tarball (not a Flatpak or AppImage:
the launcher runs the user's own adb and scrcpy), `make install`, a user guide, a list of phones,
GitHub Actions (build, clippy, tests, packages, draft release on a tag), issue templates that ask for
`utcapture --probe`. Publishing is the maintainer's step.

### Later

| Item | Notes |
| --- | --- |
| Wayland screen copy backend | UBports is moving Lomiri to current Mir (2.x), which has no Mir client library but does offer `zwlr_screencopy_manager_v1` ([Mir docs](https://canonical.com/mir/docs/stable/configuring/how-to/enable-screencasting/)). Whether Lomiri turns it on is not known yet. This is the path once mirscreencast is gone. |
| OpenStore app | A click with a start/stop button for Wi-Fi streaming without adb on the PC. Needs an unconfined app, so OpenStore review. |
| Control from the PC | Touch and keyboard from the PC, through scrcpy's control channel. Needs a way to inject input on Lomiri (uinput needs extra rights). Research first. |
| Windows and macOS PCs | Mostly free with the scrcpy route: the launcher is Python and scrcpy runs there. Test and document. |
| H.265 | If the encoder offers it and scrcpy accepts it, for better quality at the same bitrate. |

## Contributions upstream

- The screencast leak in lomiri-system-compositor (M1 stage 3): fixed in giuliac-ut
  (`mir-android2-platform-0003`, `mir1-0006`), to be sent to UBports from there.
- Report the `GLIBC_TUNABLES` fix for `mirscreencast` on libhybris devices to UBports, and that the trusted
  Lomiri socket gives black frames (only `/run/mir_socket` works).
- Report to GStreamer: `v4l2h264enc` probes frame intervals only at the largest size (limits Qualcomm's
  encoder to 29 fps), and cannot drive an encoder that supports only imported DMABUF.
- Encoder support in `gst-hybris` (Android codecs through libhybris) would help every Halium phone.
- If the adb wrapper is fragile, propose a supported "custom server" option to scrcpy.
- Device findings (which encoder works on which port) go back to the port maintainers.

## Risks

| Risk | What we do |
| --- | --- |
| scrcpy changes its protocol | Pinned version list, tests per release, MPEG-TS output always available. |
| Copying and converting 60 frames a second costs too much | Scale down before converting, GL conversion, or an encoder that takes RGBA. Measured in M0. |
| Many ports have no V4L2 encoder, or one that needs special buffers | Several encoder backends with probing (see Architecture), software fallback at lower resolution. |
| The compositor leaks GPU memory per capture session (proven in M1, every kind of ending) | Fixed in the Ace 5's port (giuliac-ut, 2026-12-04), patches for UBports listed there. Unpatched devices: about 14 MB or more per stream; one long-lived session per boot if that matters. |
| mirscreencast disappears with Lomiri on Mir 2 | Pluggable capture, Wayland screen copy backend. |
| Ubuntu Touch versions ship different GStreamer versions | 24.04 only for now; one server build per base if more are added. |

## Decisions (2026-12-04)

1. **Server language: Rust**, with `gstreamer-rs` for the pipeline. Mir's client library is C, so the
   capture backend needs a small hand-written binding (only the screencast calls).
2. **First PC target: MPEG-TS** for ffplay and OBS (M1), scrcpy second (M3).
3. **Ubuntu Touch 24.04 only (arm64)** for now. 20.04 is not supported until someone with a 20.04 device
   can test it.
4. **Name: UTCapture.**
