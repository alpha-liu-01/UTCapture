# M1 stage 1: the two programs

Date: 2026-12-04. Phone: OnePlus Ace 5, Ubuntu Touch 24.04.

## Usage

```
pc/utcapture                         show the phone's screen in a window (ffplay), over USB
pc/utcapture --record out.mkv        record, and show (add --no-display to only record)
pc/utcapture --wifi                  stream over Wi-Fi (adb is still used to start the server)
pc/utcapture --size 720 --fps 30 --bitrate 8 --codec hevc
```

Needs `adb`, `ffplay` and `ffmpeg` on the PC, and developer mode on the phone. Any MPEG-TS player can
also connect to the stream itself: `tcp://127.0.0.1:27183` over USB (after `adb forward`), or
`tcp://PHONE-IP:27183` with `--wifi`. OBS's "Media Source" with that URL works the same way (not tested
yet).

Options for tests: `--test-source` (a moving test pattern instead of the screen), `--stamp` (measurement
stamp, see stage 2), `--timing` (time of each stage on the phone, every 2 s).

## Phone: `phone/utcapture_server.py`

One Python process, standard library plus GStreamer's Python bindings:

```
mirscreencast -m /run/mir_socket --stdout [-s W H] --cap-interval N         (child process)
  -> GStreamer: fdsrc ! rawvideoparse ! queue ! videoconvert ! NV12 ! appsink
  -> feed thread: copy into the encoder's DMA-heap buffer (v4l2enc.py), with the real capture time
  -> drain thread: coded frames -> appsrc
  -> GStreamer: h264parse/h265parse ! mpegtsmux alignment=0 ! tcpserversink
```

| Decision | Why |
| --- | --- |
| One process with GStreamer's Python bindings, instead of M0's three piped processes | Each frame keeps its real capture time (M0's file played 3% fast). One pipe copy less. |
| Capture time = when the whole frame has arrived from mirscreencast (pad probe on `rawvideoparse`) | Closest point to the real capture available without the Mir client library (M2) |
| Timestamps on the output pipeline's clock (`CLOCK_MONOTONIC` minus its base time) | `mpegtsmux` never waits for a timestamp in the future |
| `--cap-interval` = refresh rate / fps | 60 fps on the 120 Hz screen without capturing frames only to throw them away |
| Encoder: `phone/v4l2enc.py` (the M0 spike as a module) | `v4l2h264enc` cannot drive this encoder (M0 stage 2) |
| Rows copied one by one in Python when the strides differ | 1.7 ms per 1080x2374 frame; padding in GStreamer (`videobox` on RGBA) cost 2.8 ms. `videobox` does not take NV12. |
| `tcpserversink sync-method=next-keyframe` and a forced keyframe when a viewer connects | New viewers start at once with a decodable picture; several viewers at the same time work (e.g. a window and a recording) |
| `mpegtsmux alignment=0` | With the default 7 packets per write, small frames waited for the next frame: deliveries came in bursts and the delay rose by about 20 ms (stage 2) |
| `keepDisplayOn` on `com.canonical.Unity.Screen`, released at the end | A screen that is off captures as black. This call also **turns the screen on** if it is off. |
| Stops when its stdin closes | The launcher keeps it open through `adb shell`; if the PC side dies, the phone side stops too |

## PC: `pc/utcapture`

Python, standard library only.

1. Checks the phone over adb: Ubuntu Touch, 24.04, arm64, GStreamer 1.24.
2. Copies the two phone files to `~/utcapture/phone/`.
3. Once per phone: GStreamer's Python bindings are not installed on Ubuntu Touch. The launcher downloads
   three Ubuntu 24.04 packages from `ports.ubuntu.com` (checked against pinned SHA-256 sums, cached in
   `~/.cache/utcapture/`), copies them to the phone and unpacks them into `~/utcapture/root/` with
   `dpkg-deb -x`. The system is not changed.

   | Package | Provides |
   | --- | --- |
   | `gir1.2-gstreamer-1.0` 1.24.2-1ubuntu0.2 | `Gst`, `GstBase` typelibs |
   | `gir1.2-gst-plugins-base-1.0` 1.24.2-1ubuntu0.7 | `GstApp`, `GstVideo` typelibs |
   | `python3-gst-1.0` 1.24.1-1 (universe) | GStreamer's Python overrides (buffer mapping as `memoryview`) |

4. Starts the server through `adb shell` with `GI_TYPELIB_PATH` and `PYTHONPATH` pointing there, waits for
   its `READY` line.
5. USB: `adb forward tcp:27183 tcp:27183`. Wi-Fi: the server listens on all addresses and the launcher
   connects to the phone's `wlan0` address. Anyone on the network can then watch; the launcher says so.
6. Starts `ffplay` (low-delay flags) and/or `ffmpeg -c copy` for `--record`.
7. Ctrl+C: stops the players (SIGINT, so ffmpeg finishes the file), closes the server's stdin, removes
   the port forward. Checked: nothing is left running on either side.

`ffplay` is started **without** `-fflags nobuffer`: with it, ffmpeg drops the packets it reads while
probing the stream, which includes the first keyframe and its SPS/PPS, so the picture only starts at the
next keyframe a second later ("non-existing PPS 0 referenced").

## Checked

| Check | Result |
| --- | --- |
| First run on a phone: bindings download and setup | Works; second run skips it |
| `--record` (screen, USB, 22 s) | 1329 frames, 22.5 s, plays with correct speed (real timestamps) |
| `ffplay` window and a recording at the same time (real screen, 15 s) | Both connect; recording has 891 frames, 15.0 s, picture correct (checked on a frame). The window itself not yet checked by eye. |
| Two viewers at once, viewers joining and leaving | Works |
| Screen off at start | The server turns it on and the capture shows the lock screen |
| Capture refused by the compositor | Clear message, launcher exits (stage 3) |
| Screen size asked once per boot | Cached in `~/utcapture/screen.cache`; each later stream costs one capture session (stage 3) |
