# M1 stage 2: delay and lost frames

**Result: no lost frames in any run. Delay from capture to a decoded picture on the PC: a median of about
65 to 85 ms, over USB and over Wi-Fi alike.** About 50 ms of that is spent inside ffmpeg on the PC, which
a client that decodes each frame as soon as it arrives (like scrcpy's) would avoid.

## Method

[`spikes/m1/latency.py`](../../spikes/m1/latency.py), with the server started with `--stamp`:

- The server draws 48 blocks of 16x16 pixels into the top-left corner of every frame: a 16-bit frame
  number and the phone's clock (ms) at the moment the frame arrived from mirscreencast.
- On the PC, ffmpeg decodes the stream; the script reads the blocks back and compares with the PC's clock.
- The difference between the two clocks is measured first, through a persistent `adb shell` loop running
  `date`: the sample with the shortest round trip (about 5 ms) is used, so the error is about ±2.5 ms.
- Gaps in the frame numbers are lost frames.

What it covers: conversion, encoding, MPEG-TS, TCP, adb or Wi-Fi, ffmpeg's demuxer and decoder. What it
does not: the time from the compositor to mirscreencast, and showing the picture on the PC (ffplay's
display and the monitor).

Two pitfalls found while building it: ffmpeg needs `-fps_mode passthrough` (otherwise it duplicates
frames to a fixed rate) and must not use `-fflags nobuffer` (see stage 1).

## Results

### Real screen, final version (after a reboot; 1080x2374, 60 fps, 20 s each)

| Path | Received | Lost | Delay median (min / p95 / max) |
| --- | --- | --- | --- |
| Wi-Fi, MPEG-TS | 1174 frames, 59.2 fps | 0 | 82.7 ms (72.6 / 101.2 / 119.1) |
| USB, MPEG-TS | 1183 frames, 59.4 fps | 0 | 82.2 ms (71.4 / 103.6 / 141.0) |

### Repeated runs (test pattern, 1080x2374, 60 fps, 15 s each, alternating)

The screen could not be captured at that point (stage 3), so these use `--source test`: the same path
from conversion onwards.

| Path | Run 1 | Run 2 | Run 3 | Lost frames |
| --- | --- | --- | --- | --- |
| USB, MPEG-TS | 103.5 ms | 69.9 ms | 70.5 ms | 0 |
| USB, raw H.264 | 63.8 ms | 80.1 ms | 63.4 ms | 0 |
| Wi-Fi, MPEG-TS | 65.9 ms | 65.8 ms | 81.9 ms | 0 |

(Medians. Minimum about 50 ms, 95th percentile 80 to 130 ms.) The runs differ by about ±15 ms; within that,
MPEG-TS and raw H.264, and USB and Wi-Fi, are the same. Wi-Fi here: phone on Wi-Fi, PC wired to the same
router; `ping` to the phone varied 24 to 182 ms, so Wi-Fi delay may vary more on other networks.

### Real screen, before the fixes below (USB)

| Run | Received | Lost | Delay median (min / p95) |
| --- | --- | --- | --- |
| 30 s, MPEG-TS, `alignment=7` | 1724 frames, 57.7 fps | 0 | 86 ms (61 / 112) |
| 15 s, the same | 875 frames, 58.7 fps | 0 | 84 ms (62 / 110) |

The phone delivered 57 to 59.5 fps from the screen (`--cap-interval 2`), with no frame dropped on the
phone.

## Where the time goes

| Stage | Time | How measured |
| --- | --- | --- |
| Frame arrives from mirscreencast → NV12 ready | 8 to 9.5 ms | `--timing` (median) |
| NV12 → in the encoder's buffer (copy, stamp, cache flush) | 5.9 ms | `--timing` |
| Encoder | 7.0 to 7.3 ms | `--timing` |
| Coded frame → TCP sink (h264parse, mpegtsmux) | 0.0 to 0.5 ms | `--timing` |
| adb forward over USB, one way | 3.2 ms median (5.6 max) | timestamps sent 60 times a second through `adb forward` |
| ffmpeg on the PC: frame fully received → decoded | **53 ms**, raw and MPEG-TS alike | offline: recorded stream fed at 60 fps, matched by stamp |

The phone side is about **22 ms**. The PC side dominates: ffmpeg outputs each frame about three frame
times after it fully arrived, although the stream says it has no reordering (`max_num_reorder_frames 0`,
`pic_order_cnt_type 2`). Part is inherent to the formats (a raw H.264 or MPEG-TS demuxer only knows a
frame is complete when the next one starts: one frame, 17 ms); the rest is inside ffmpeg and was not
investigated further.

ffplay uses the same demuxer and decoder, so it probably pays much of this too (not measured: ffplay's
display time cannot be read by this method). scrcpy's client knows each frame's size from its packet
header and decodes at once: one more reason for M3.

### Fixes made because of these measurements

| Fix | Effect |
| --- | --- |
| `mpegtsmux alignment=0` (was 7) | Frames left the phone in bursts (median gap 2.4 ms instead of 16.7); median delay 105 → 87 ms in a direct comparison |
| No `-fflags nobuffer` in ffplay and in the measurement | First keyframe no longer thrown away; the picture starts at once instead of after up to 1 s |

## CPU

Not measured again for M1: the chain is M0's (stage 4 there: about 1.2 to 1.4 cores at 1080x2376, 60 fps),
with one pipe less.
