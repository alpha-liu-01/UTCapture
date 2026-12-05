# M3 stage 1: scrcpy's client shows the phone

Date: 2026-12-05. Phone: OnePlus Ace 5. PC: Ubuntu 26.04. scrcpy: the official Linux builds of 3.3.4
(the version Ubuntu 26.04 packages) and 5.0.1 (the latest release), unpacked in a scratch directory.

**Result: scrcpy's own client, 3.3.4 and 5.0.1 alike, shows and records the phone.**
- **The default:** `pc/utcapture` starts scrcpy when it is installed.
- **On the PC:** a small adb wrapper is in front of adb.
- **On the phone:** `utcapture-server` speaks scrcpy's protocol itself.

Nothing is changed in scrcpy.

## How scrcpy starts its server (read in its source, 3.3.4 and 5.0.1)

The client, `app/src/server.c`:
1. `adb start-server`, `adb devices -l`.
2. `adb push <scrcpy-server> /data/local/tmp/scrcpy-server.jar`. The local file is
   `$SCRCPY_SERVER_PATH` or the installed one.
3. A tunnel to the abstract socket `scrcpy_<scid>` on the device: `adb reverse` (the client listens,
   the server connects), or `adb forward` if that fails or with `--force-adb-forward` (the server
   listens and writes one dummy byte).
4. `adb shell CLASSPATH=/data/local/tmp/scrcpy-server.jar app_process / com.genymobile.scrcpy.Server
   <VERSION> scid=... log_level=... [key=value...]`. Only options that differ from the defaults are
   passed.
5. One connection per enabled stream: video, audio, control. The first starts with the device's name
   (64 bytes).

adb is `$ADB` if set. No other adb commands are used by default; `getprop` is only for `--tcpip`.

Ubuntu Touch's adbd does `adb reverse` to an abstract socket (tested with a Python client on the
phone). `/data/local/tmp` belongs to uid 2000, so the jar could not be pushed there anyway.

### The stream, two formats

| | scrcpy 2.x, 3.x ("v3") | scrcpy 4.0 to 5.0.1 ("v4") |
| --- | --- | --- |
| Stream header | codec id (`h264`, `h265` as 4 ASCII bytes), width, height (32-bit big endian) | codec id, then a 12-byte session header: bit 63 set, client-resized bit, width, height |
| Packet header (12 bytes) | 64-bit PTS in µs with bit 63 = config, bit 62 = keyframe; 32-bit size | bit 63 = 0 (media), bit 62 = config, bit 61 = keyframe; 32-bit size |
| Config packets | SPS/PPS (and VPS) as their own packet before the frame, as Android's MediaCodec gives them; the client merges them with the next frame | same |
| Audio disabled | codec id 0 on the audio socket | same |

The device information (64 bytes of name) is the same in 3.3.4, 4.0, 4.1 and 5.0.1. The server
picks the format from the version the client passes: 2.x and 3.x get v3, 4.0 and later get v4. A
version newer than 5.x gets v4, with a warning. 1.x is refused.

## What UTCapture does

**`pc/utcapture-adb`** (Python, standard library) is the adb that scrcpy's client gets:
- **The push of `scrcpy-server.jar`:** it copies `utcapture-server` to `~/utcapture/` instead, if the
  copy there differs.
- **The `app_process ... com.genymobile.scrcpy.Server VERSION options` command:** it runs
  `~/utcapture/utcapture-server [$UTCAPTURE_SERVER_ARGS] --scrcpy VERSION options` instead.
- **Everything else** goes to the real adb unchanged.

It works with scrcpy run by hand too:
`ADB=pc/utcapture-adb SCRCPY_SERVER_PATH=<utcapture-server> scrcpy --no-audio --no-control`.

**`utcapture-server --scrcpy VERSION key=value...`** ([`scrcpy.rs`](../../server/src/scrcpy.rs)):
- **Picture:** the same capture, GPU conversion and encoder as before, no GStreamer.
- **Options:** `max_size` (the long edge), `max_fps`, `video_bit_rate`, `video_codec` (h264, h265) and
  `capture_orientation` (turns, without flips) apply. Options it cannot honour are listed in its log.
  `list_*` requests print a short note.
- **Sockets:** both tunnel directions; the device's name from the vendor's `build.prop` (`ro.product.*.model`),
  else the device tree.
- **Frames:** parameter sets at the start of a coded frame go out first as a config packet; timestamps
  in µs from the stream's start.
- **Audio:** the stream is declared disabled (M4).
- **Control:** messages are read and dropped (input from the PC is for later); the client closing
  that socket stops the server.

**`pc/utcapture`** (0.3.0) uses scrcpy when it finds it (`--client auto`, the default; `--scrcpy PATH`
to choose a build):
- **It adds:** `--no-audio --no-control`.
- **It maps its own options:** `--record` and `--no-display` (`--no-playback`), `--fps`, `--bitrate`,
  `--codec`, `--serial`, `--window-height`.
- **Phone-side options** (`--size`, `--rotate`, `--stamp`, `--timing`, `--test-source`) go to the
  server through the wrapper.
- **Any option it does not know** is passed to scrcpy (`--v4l2-sink=...`, `--record-format=...`).
- **Wi-Fi and the fallback:** `--wifi` and `--client ffplay` keep M1's MPEG-TS stream; scrcpy over
  Wi-Fi would need adb over TCP. Without scrcpy installed, it falls back to ffplay and says so.

## Checked (Ace 5, USB)

Each case ran about 7 to 11 s and recorded with `--record`:

| scrcpy | Case | Recording |
| --- | --- | --- |
| 5.0.1 | `--no-audio --no-control` | 1080x2374 H.264, 668 frames in 11.2 s, picture correct |
| 3.3.4 | same | 1080x2374 H.264, 689 frames in 11.5 s, picture correct |
| 5.0.1 and 3.3.4 | defaults (audio and control on) | correct; the client warns "audio stream explicitly disabled by the device" and records video only |
| 5.0.1 and 3.3.4 | `--force-adb-forward` | correct |
| 5.0.1 and 3.3.4 | `--video-codec=h265` | HEVC, correct |
| 5.0.1, through `pc/utcapture --rotate 90` | | 2374x1080, 552 frames |
| 5.0.1, window | | opens; decoded with VA-API ("Texture (VA-API): 1080x2374") |

After every run the server had stopped and the tunnel was removed.

## The virtual webcam, and the delay through scrcpy's client

`pc/utcapture --v4l2-sink=/dev/video10 --no-display` streams into a v4l2loopback device. The module
must be loaded on the PC, once per boot, as root:
`sudo modprobe v4l2loopback video_nr=10 card_label=UTCapture exclusive_caps=1`.

The delay was measured from that device: `latency.py --url /dev/video10 --format v4l2` reads the
frames scrcpy has decoded and written there, with the server's stamp. 12 s runs on the Ace 5, USB,
1080x2374 H.264:

| scrcpy | Frames | Median delay, capture to decoded | p95 |
| --- | --- | --- | --- |
| 5.0.1 (4 runs) | 705 to 719 each, all stamped, none missing | 38.4, 39.0, 39.0, 39.4 ms | 44.8 to 45.7 ms |
| 3.3.4 (3 runs) | 717 to 719 each, none missing | 38.8, 39.4, 56.0 ms | 44.3 to 61.3 ms |

Through ffplay/ffmpeg and MPEG-TS (M2) it was 51 or 69 ms. scrcpy's client decodes each frame as soon
as it has arrived, with its size known from the packet header, where ffmpeg's MPEG-TS path waits. The
v4l2loopback hop is included here. One 3.3.4 run was a frame slower; the cause was not pursued.

**A bug found and fixed.** Without a control socket (`--no-control`), the server did not notice a
client that had gone without a clean exit. Writing to its video socket failed, but only the drain
thread stopped, and capture went on. A failed stream now stops the server: with scrcpy killed with
SIGKILL, the server logged "the scrcpy client has gone: Broken pipe" and exited, and nothing was left
on either side.

## Stone

Stone (SM4375, kernel 5.4 msm_vidc; M2 stage 5) with scrcpy 5.0.1, recording and feeding
`/dev/video10` at once:
- **Stream:** the server fitted the size to 864x1920 itself and used the yuv conversion with the legacy
  buffer import.
- **The recording:** H.264, BT.709, 1138 frames.
- **Delay**, measured from `/dev/video10`: 719 of 719 frames stamped, none missing; min 43.5, median
  **51.9**, p95 57.9 ms. Through ffplay and MPEG-TS it was 63.8 ms.

The encoder's group had to be set by hand after the boot (stone-ut's S1).

## Versions tested

The official Linux x86_64 builds exist from 3.1 on (none for 2.x or 3.0). Each version recorded through
`pc/utcapture --scrcpy <build> --no-display --record` (about 8 s):

| scrcpy | Stream format | Phone | Recording |
| --- | --- | --- | --- |
| 3.1 | v3 | Stone | 864x1920 H.264, 418 frames |
| 3.3.4 (Ubuntu 26.04's version) | v3 | Ace 5, Stone | correct (above) |
| 4.0 | v4 | Stone | 864x1920, 419 frames |
| 4.1 | v4 | Stone | 864x1920, 426 frames |
| 5.0 | v4 | Stone | 864x1920, 418 frames |
| 5.0.1 (latest) | v4 | Ace 5, Stone | correct (above) |

`pc/utcapture` names these as tested and warns for other versions. 2.x should work (same format as
3.x) but has not been run. For a new scrcpy release: run this table again; if its stream format
changed, `scrcpy.rs` needs a third format.

## OBS

With `pc/utcapture --v4l2-sink=/dev/video10 --no-display` running, OBS's "Video Capture Device
(V4L2)" source shows the phone as the "UTCapture" camera. The maintainer checked it by eye: "video is
smooth and clear".
