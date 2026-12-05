# UTCapture

Show, record and stream the screen of an **Ubuntu Touch** phone on a Linux PC, with its sound: like
[scrcpy](https://github.com/Genymobile/scrcpy) does for Android phones. In fact it uses scrcpy's own
PC program for the window, recording and virtual webcam.

```
utcapture                              the phone's screen in a window
utcapture --record game.mkv            record it, with sound
utcapture --v4l2-sink=/dev/video10     a camera for OBS
```

Over USB at 60 fps, the PC has each frame decoded about 40 to 55 ms after the phone captured it.
On the phone, the capture, colour conversion and video encoding run on the GPU and the hardware
encoder, so the phone's CPU stays free for what you are recording.

## What you need

- **The phone:** Ubuntu Touch 24.04 (arm64), with developer mode on (Settings > About > Developer
  mode) and a USB cable.
- **The PC:** Linux with Python 3 and adb, plus scrcpy 2.0 or later (3.1 to 5.0.1 tested). Without
  scrcpy, UTCapture uses ffplay/ffmpeg and an MPEG-TS stream instead.

Which phones are known to work: [docs/devices.md](docs/devices.md).

## Install

- **Debian, Ubuntu:** `sudo apt install ./utcapture_1.0.0_all.deb` (from the releases page). It
  brings in adb and recommends scrcpy.
- **Other distributions:** unpack `utcapture-1.0.0.tar.gz` anywhere and run `bin/utcapture` from it.
- **From source:** `make` builds the phone part in Docker; then `pc/utcapture` runs from the
  repository, or `sudo make install`.

## Use

Connect the phone, unlock it, and run `utcapture`. The [user guide](docs/user-guide.md) covers
recording, OBS, Wi-Fi, apps in landscape, all options and what to do when something does not work.
`utcapture --probe` prints what your phone supports; please include it in bug reports.

## How it works

`utcapture` copies a small program, `utcapture-server`, to the phone over adb and starts it:
1. **Capture:** the phone's system compositor (Mir) draws each frame into a buffer the server owns.
2. **Colour conversion:** the GPU converts it into the hardware video encoder's own buffers.
3. **Encoding:** the encoder makes H.264 or HEVC.
4. **Sound:** PulseAudio's copy of the speaker output is encoded to Opus, on the same clock.

On the PC, scrcpy's client starts "its" server through an adb wrapper that starts ours instead.
The milestones' notes, with all measurements, are in [docs/](docs/roadmap.md).

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE).
