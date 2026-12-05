# UTCapture user guide

UTCapture shows, records and streams the screen of an Ubuntu Touch phone on a Linux PC, with its
sound. This guide covers:
- [Before you start](#before-you-start)
- [Install](#install)
- [First stream](#first-stream)
- [Record](#record)
- [OBS](#obs)
- [Over Wi-Fi](#over-wi-fi)
- [Apps in landscape](#apps-in-landscape)
- [All options](#all-options)
- [When something does not work](#when-something-does-not-work)
- [Reporting a problem](#reporting-a-problem)

## Before you start

**The phone** needs Ubuntu Touch 24.04 (arm64):
1. Turn on developer mode: **Settings > About > Developer mode**. It needs a passcode or
   passphrase on the phone.
2. Connect the phone to the PC with a USB cable and unlock its screen.

Whether your phone has been tried: [devices.md](devices.md). Others may work as well;
`utcapture --probe` tells.

**The PC** needs Linux, with:
- **Python 3:** on almost every distribution already.
- **adb:** Debian and Ubuntu: `sudo apt install adb`; Fedora: `sudo dnf install android-tools`;
  Arch: `sudo pacman -S android-tools`.
- **scrcpy 2.0 or later**, recommended: `sudo apt install scrcpy`, or the
  [official build](https://github.com/Genymobile/scrcpy/releases). UTCapture uses scrcpy's window,
  recorder and virtual webcam. Without it, UTCapture uses `ffplay` and `ffmpeg` from FFmpeg, with an
  MPEG-TS stream.

Check that the PC sees the phone: `adb devices` should list it as `device`.

## Install

- **Debian, Ubuntu and derivatives:** download `utcapture_1.0.0_all.deb` from the releases page,
  then `sudo apt install ./utcapture_1.0.0_all.deb`.
- **Other distributions:** download `utcapture-1.0.0.tar.gz`, unpack it anywhere, and run
  `utcapture-1.0.0/bin/utcapture`. Add `utcapture-1.0.0/bin` to your `PATH` if you like.
- **From the source:** you need Docker (the phone part is built in a container). Then:

  ```
  git clone https://github.com/alpha-liu-01/UTCapture && cd UTCapture
  make            # builds the phone part
  pc/utcapture    # runs from the repository; or: sudo make install
  ```

Nothing is installed on the phone. Each time, UTCapture copies its small phone program to
`/home/phablet/utcapture/` (only if it changed) and starts it.

## First stream

```
utcapture
```

A window shows the phone's screen. Close the window, or press Ctrl+C in the terminal, to stop. The
phone's screen is kept on while UTCapture runs, and is turned on if it was off.

By default the picture is 1080 pixels wide (as wide as the phone's encoder allows), at 60 frames a
second and 16 Mbit/s, with the phone's sound. The window is a scrcpy window: scrcpy's keys work, for
example Alt+F for fullscreen.

## Record

```
utcapture --record game.mkv                 record, and show it
utcapture --record game.mkv --no-display    only record
utcapture --record game.mp4 --no-audio      MP4, without sound
```

The file has the picture (H.264) and the phone's sound (Opus), in sync. `--codec hevc` gives HEVC,
which is smaller at the same quality.

## OBS

Two ways:

1. **As a camera** (with scrcpy). Load the virtual camera module once after each start of the PC:

   ```
   sudo apt install v4l2loopback-dkms      # once
   sudo modprobe v4l2loopback video_nr=10 card_label=UTCapture exclusive_caps=1
   utcapture --v4l2-sink=/dev/video10 --no-display
   ```

   In OBS add a **Video Capture Device (V4L2)** source and choose **UTCapture**. The phone's sound
   is not part of a camera: play it on the PC with the window open (leave out `--no-display`), or
   use the second way.

2. **As a media source, with sound** (MPEG-TS):

   ```
   utcapture --client ffplay --no-display
   ```

   In OBS add a **Media Source**, untick "Local File", and enter `tcp://127.0.0.1:27183` as input.

## Over Wi-Fi

```
utcapture --wifi
```

The phone and the PC must be on the same network. adb is still used over USB to start the phone
part, then the stream goes over Wi-Fi as MPEG-TS (scrcpy over Wi-Fi is not supported yet).
**Anyone on the network can watch the stream while it runs**, at `tcp://<phone's address>:27183`.

## Apps in landscape

The phone's compositor always captures the screen upright. Lomiri turns landscape apps inside it, so
they arrive sideways. Turn the picture:

```
utcapture --rotate 90       the phone turned left (its top on the left): the picture turned right
utcapture --rotate 270      the phone turned right
```

If it comes out upside down, use the other one.

## All options

| Option | Default | What it does |
| --- | --- | --- |
| `-s SERIAL`, `--serial SERIAL` | | Which phone, if several are connected (`adb devices`) |
| `--size N` / `--size WxH` / `--size full` | 1080 | Width of the upright picture (keeps the shape), or the exact size, or the screen's own size. Made smaller automatically if the phone's encoder needs it |
| `--fps N` | 60 | Frames a second |
| `--bitrate MBITS` | 16 | Video bit rate in Mbit/s |
| `--codec h264\|hevc` | h264 | Video codec |
| `--no-audio` | | Without the phone's sound |
| `--rotate 0\|90\|180\|270` | 0 | Turn the picture clockwise |
| `-r FILE`, `--record FILE` | | Record to FILE (.mkv, .mp4) |
| `--no-display` | | No window |
| `--window-height N` | 960 | Window height in pixels |
| `--wifi` | | Stream over Wi-Fi (MPEG-TS) |
| `--port N` | 27183 | TCP port of the MPEG-TS stream |
| `--client auto\|scrcpy\|ffplay` | auto | scrcpy if installed, else ffplay with MPEG-TS |
| `--scrcpy PATH` | | A particular scrcpy build |
| `--probe` | | Print what the phone supports, and stop |
| any other option | | Passed to scrcpy, e.g. `--v4l2-sink=/dev/video10`, `--audio-codec=aac`, `--record-format=mkv` |

For tests: `--stamp` (a measurement stamp in the corner), `--timing` (per-stage times on the phone),
`--test-source` (a moving test pattern instead of the screen).

## When something does not work

**"no phone found over adb"**
- Developer mode must be on, and the phone unlocked.
- Try another cable or port, and `adb devices`.
- On some PCs adb needs udev rules for the phone: your distribution's `android-udev-rules` package.

**"the compositor refused a screen capture: ... EGL_BAD_ALLOC"**
- Restart the phone.
- Ubuntu Touch's compositor (Mir 1.8) loses a little graphics memory with every screen capture.
  After a few dozen captures (or `--probe` runs) it refuses new ones.
- Fixed for some phones by their maintainers; see [devices.md](devices.md).

**"no V4L2 H264 encoder found"**
- The phone's video encoder is missing, or the `phablet` user may not open it.
- `utcapture --probe` lists the encoders it found. `adb shell ls -l /dev/video*` shows the
  permissions.
- On some ports only Android's camera group may use it. Until the port fixes that,
  `sudo chgrp video /dev/video33` on the phone (with the encoder's device) helps until the next
  restart.
- Please report it to your port's maintainer.

**"the encoder does not take 1080x2400; using 864x1920"**
- Not an error. Smaller phones' encoders have size limits; UTCapture picks the largest size that fits.

**A black picture**
- The phone's screen must be on; UTCapture turns it on. The lock screen is captured like anything
  else.

**No sound**
- `utcapture --probe` ends with a "sound:" line.
- The sound is what the phone plays, after its volume: a muted phone gives silence.

**"dlopen failed: ..." lines**
- Harmless. They come from the phone's graphics libraries.

**"port 27183 is in use"**
- Another program uses the port; choose another with `--port`.

**"scrcpy ... has not been tested with UTCapture"**
- A warning only. If the picture does not come, try `--client ffplay` and report the scrcpy version.

## Reporting a problem

Please open an issue at https://github.com/alpha-liu-01/UTCapture/issues with:
- the output of `utcapture --probe`;
- what you ran;
- what it printed.

A report of a phone that works is welcome too: it goes into the device list.
