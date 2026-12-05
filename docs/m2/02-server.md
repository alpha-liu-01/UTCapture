# M2 stage 2: utcapture-server, the native phone server

Date: 2026-12-04. Phone: OnePlus Ace 5, Ubuntu Touch 24.04 (giuliac-ut image of 2026-12-04).

**Result: `utcapture-server` (Rust) replaces M1's Python server.**
- It uses stage 1's path: capture into our buffer, convert on the GPU, then the V4L2 encoder.
- It keeps M1's MPEG-TS over TCP, its command line and its `READY` line, so `pc/utcapture` drives it
  unchanged apart from copying a binary instead of Python files.
- 60 fps with no lost frames.
- The capture chain uses **30% of one core, against 172% for M1** measured the same way.
- The stream now carries its colour description (BT.709, limited range).

## Build

```
sh tools/cross/build.sh            # -> server/target/aarch64-unknown-linux-gnu/release/utcapture-server
sh tools/cross/build.sh clippy     # any cargo command, for the phone's target
```

The build runs in Docker ([`tools/cross/Dockerfile`](../../tools/cross/Dockerfile)), so the PC needs
no Rust, cross compiler or arm64 libraries:
- **Base:** Ubuntu 24.04, which has the phone's glibc 2.39. The binary needs at most `GLIBC_2.34`.
- **Rust:** 1.100.1 from rustup, with the `aarch64-unknown-linux-gnu` target.
- **Libraries:** GStreamer 1.24's arm64 development packages from `ports.ubuntu.com`, the same release
  the phone has.
- **Crate cache:** `~/.cache/utcapture/cargo-registry`.

One pitfall: GLib's development tools pulled in arm64 Python, whose install script cannot run on
amd64. The image installs amd64 `python3` and `libglib2.0-dev-bin` first, as giuliac-ut's images do.

The binary is 857 KB (stripped, LTO). It links only GStreamer, GLib/GIO, libgcc and libc. **Mir's client
library, EGL and GLES are loaded with `dlopen`** ([`dl.rs`](../../server/src/dl.rs)):
- the build needs no UBports packages;
- a phone without `libmirclient.so.9` (Mir 2, later) gets a clear message instead of a loader error.

## Structure

| File | Does |
| --- | --- |
| [`mir.rs`](../../server/src/mir.rs) | Mir client: connect to `/run/mir_socket`, the screen's output, a capture session without buffers, `capture_to_buffer_sync`, Android buffer allocation (with stage 1's format fix) |
| [`gpu.rs`](../../server/src/gpu.rs) | EGL (no surface), the captured buffer as an external texture, one framebuffer per NV12 buffer, the shader: RGB to Y'CbCr (`GL_EXT_YUV_target`), the measurement stamp, the test pattern |
| [`v4l2.rs`](../../server/src/v4l2.rs) | the encoder, ported from `phone/v4l2enc.py`: raw queue takes the GPU's dma-bufs, coded queue uses DMA-heap buffers; finds the encoder by its capabilities |
| [`output.rs`](../../server/src/output.rs) | GStreamer (gstreamer-rs 0.25): `appsrc ! h264parse/h265parse ! mpegtsmux alignment=0 ! tcpserversink`, as in M1. Stage 5 replaced `tcpserversink` with the server's own TCP output |
| [`display.rs`](../../server/src/display.rs) | keeps the screen on (`com.canonical.Unity.Screen.keepDisplayOn`, GIO D-Bus) |
| [`main.rs`](../../server/src/main.rs) | command line, threads, timestamps, statistics |

Threads:

| Thread | Work |
| --- | --- |
| `capture` | paced at the frame rate; for each frame it takes a free NV12 buffer, captures, converts on the GPU and queues the buffer to the encoder with its capture time |
| `drain` | coded frames to `appsrc` |
| `report` | the status line every 2 s, and medians with `--timing` |
| `signals`, `stdin` | wait for SIGINT, SIGTERM and SIGHUP (blocked in every other thread), and for the PC closing stdin. Both start before setup, so a server that is still starting can be stopped too (it then exits at once) |

Details:
- **Timestamps:** `CLOCK_MONOTONIC` right after the capture returns, minus the output pipeline's base
  time.
- **Colour:** the shader converts with BT.709 (or BT.601 with `--matrix bt601`). The raw format given to
  the encoder carries the matching V4L2 colorspace, Y'CbCr encoding, limited quantization and transfer
  function, and the encoder writes them into the stream's VUI. ffprobe now reports `color_range=tv`
  and `color_space`, `color_transfer` and `color_primaries` all `bt709`.
- **Finding the encoder:** the first `/dev/video*` that is a memory-to-memory device with H.264 or HEVC
  on its coded queue (`VIDIOC_QUERYCAP`, `VIDIOC_ENUM_FMT`). The names in sysfs are empty on this phone.
- **Static TLS:** if `GLIBC_TUNABLES` lacks `glibc.rtld.optional_static_tls`, the server restarts itself
  with the system's value (4096). That covers ports without giuliac-ut's C2 fix.
- **Options:** the same as M1's server, plus `--matrix`, `--mir-socket`, `--encoder`, `--dma-heap` and
  `--buffers`. `--source test` draws a moving test pattern on the GPU. It still connects to Mir to
  allocate the buffers, but starts no capture session.

The screen size now comes from Mir's display configuration, which is not a capture session, so M1's
per-boot cache of `mirscreencast --query` is gone. Each stream is exactly one capture session.

## The launcher

`pc/utcapture` (0.2.0) copies `utcapture-server` to `~/utcapture/` on the phone when its SHA-256
differs, and starts it as before. Notes:
- **`--server python`** still runs M1's Python server, for comparisons until M2 is done.
- **No downloads:** the native server needs no GStreamer Python bindings, so nothing is downloaded on
  first use.
- **libhybris noise:** it prints one harmless line on every start (`dlopen failed: ... gralloc.default.so`);
  the launcher hides it.

## Measured

### CPU (`spikes/m2/cpu.sh`, 20 s, screen on, one stamped 1080x2374 H.264 stream to the PC over USB)

| Process | M1 (Python server) | M2 (utcapture-server) |
| --- | --- | --- |
| server | 134.9% | 19.0% |
| mirscreencast | 30.8% | none |
| lomiri-system-compositor | 5.9% | 10.6% (it now draws every frame into our buffer) |
| **capture chain** | **171.6%** | **29.6%** |
| whole system busy | 210.5% | 70.4% |

Percentages are of one core; the phone has 8. Idle with the screen off: the compositor at 1.2%, the
whole system at 9.7%.

### Time on the phone (`--timing`, medians per 2 s)

| Step | Median |
| --- | --- |
| capture (`capture_to_buffer_sync`) | 4.3 ms |
| convert (GPU, until done) | 1.7 ms |
| queued to coded (encoder) | 7.0 ms |

Steady at 60.0 fps captured and encoded, 0 dropped. A still screen gives about 2.3 Mbit/s.

### Delay, capture to decoded on the PC (`spikes/m1/latency.py`, 30 s, USB)

| Server | Frames | Median | p95 | Max |
| --- | --- | --- | --- | --- |
| M1, measured again today | 1768, none missing, 59.1 fps | 69.4 ms | 92.0 ms | 133.8 ms |
| M2 | 1795, none missing, 60.0 fps | 72.8 ms | 78.7 ms | 131.0 ms |

The two medians do not measure the same span. M1 stamped a frame when it had arrived through
mirscreencast's pipe, after the read-back. M2 stamps it the moment the compositor has drawn it, so M2
counts more of the real delay and still has the same median, with a much lower p95. Most of what is
left is on the PC: ffmpeg holds each frame about 50 ms (M1 stage 2), which M3 (scrcpy's client)
addresses. The phone's own part is about 13 ms: 4.3 + 1.7 + 7.0.

### Checked

| Check | Result |
| --- | --- |
| Screen, USB, `--record` | 1080x2374 H.264, 454 frames in 7.55 s, picture and stamp correct |
| `--test-source` | test pattern (colour bars, moving ball), 454 frames |
| `--codec hevc --size 720` | 720x1584 HEVC, 453 frames, picture correct |
| `--wifi` | 1080x2374 over Wi-Fi, 453 frames |
| Stop (SIGINT to the launcher, i.e. Ctrl+C) | the recording is finished, the server stops on stdin EOF, the port forward is removed, nothing is left on the phone |
| Stop while the server is still starting | exits at once (before, SIGTERM was ignored until setup finished) |
| Screen off at start | turned on, captured |

A test pitfall: `setsid` forks and returns at once when it is started as a process group leader, so
tests run one after another with `setsid timeout ...` overlapped and fought over the port. Use
`setsid -w`.

## Not done yet in M2

See [README.md](README.md).
