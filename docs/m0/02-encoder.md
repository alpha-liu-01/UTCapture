# M0 stage 2: the hardware encoder

**Result: the hardware encoder works for an ordinary user, but not through GStreamer.** It needs buffers
allocated from a DMA heap on both sides, which GStreamer's V4L2 encoder cannot do. A 300-line Python script
using plain V4L2 calls encodes H.264 and HEVC at well over 60 fps.

## The device

`/dev/video33`, driver name `msm_vidc_encoder` (Qualcomm's downstream video driver, the one Android uses).
Permissions `crw-rw----+ system root`: the `+` is an access list that lets `phablet` open it.
(`/dev/video32` is the matching decoder.)

| | Formats |
| --- | --- |
| Raw input (V4L2 "output" queue) | `NV12`, `NV21`, `Q08C` (Qualcomm's compressed UBWC layout; GStreamer does not know it) |
| Coded output (V4L2 "capture" queue) | `H264`, `HEVC` |
| Sizes | 128 to 8192, step 1 |
| Profiles offered | H.264 baseline, main, high, constrained baseline and high |

No RGB input, so screen frames (RGBA) must be converted to NV12 first.

## Why GStreamer's v4l2h264enc fails

Two separate problems.

1. **Frame rate negotiation.** GStreamer asks the driver for frame intervals only at the largest size
   (8192x8192). There the driver says "at most 29 fps, in steps of 1/31457280", which GStreamer cannot use
   ("could not step fraction"). So the encoder only accepts 29 fps input; 30 or 60 fps fails with
   "not-negotiated".
2. **Buffer memory.** With 29 fps the format is accepted, but no buffer mode works:

   | `output-io-mode` | Result |
   | --- | --- |
   | `auto` / `mmap` | `Failed to mmap buffer: No such device` |
   | `rw` | `does not support the IO method 1` |
   | `userptr` | `REQBUFS: Invalid argument` |
   | `dmabuf` (export) | `Failed to export DMABUF: Inappropriate ioctl` |
   | `dmabuf-import` | input accepted, but the coded side then fails the same way (mmap / export) |

The driver supports only imported DMABUF buffers, on both queues. That is what Android's Codec2 does: it
allocates from a DMA heap and hands the buffers to the driver. GStreamer 1.24 has no way to allocate from a
DMA heap for this element.

Both are worth reporting to GStreamer (item for "Contributions upstream" in the roadmap).

## What works: DMABUF on both queues

[`spikes/m0/v4l2_dmabuf_enc.py`](../../spikes/m0/v4l2_dmabuf_enc.py) (standard library only):

1. `S_FMT` coded side (`H264` or `HEVC`), then `S_FMT` raw side (`NV12`, width, height).
   The coded side first answers 320x240; after the raw format is set, `G_FMT` gives the right size.
2. `S_PARM` frame rate (60/1 accepted), controls: bitrate mode, bitrate, GOP size, B-frames, H.264 profile.
3. `REQBUFS` with `V4L2_MEMORY_DMABUF` on both queues (8 + 8).
4. Allocate each buffer from **`/dev/dma_heap/system`** (`DMA_HEAP_IOCTL_ALLOC`). The heap node is
   `cr--r--r-- root system`; opening it read-only is enough to allocate.
5. Write NV12 into the input buffers through `mmap` of the dmabuf (with `DMA_BUF_IOCTL_SYNC`), queue,
   poll, dequeue coded data, requeue.
6. Drain with `VIDIOC_ENCODER_CMD STOP` and wait for the buffer flagged `LAST`.

### NV12 layout the driver wants

| Size | Stride (`bytesperline`) | Buffer size | Meaning |
| --- | --- | --- | --- |
| 1280x720 | 1280 | 1,413,120 | 1280 x 736 x 1.5: luma padded to 32 lines |
| 1080x2376 | 1152 | 4,149,248 | stride rounded up to 128 bytes |
| 1264x2780 | 1280 | 5,345,280 | |

The colour plane starts at `stride x round_up(height, 32)`. With that, the pictures decode with correct
colours.

### Results

| Test | Result |
| --- | --- |
| H.264, 1280x720, 120 frames, test pattern | 121 packets; decodes on the PC as High profile, level 3.1, 120 frames, picture correct |
| H.264, 1080x2376 and 1264x2780 | High profile, level 5.0, decodes correctly |
| HEVC, 1080x2376, 120 frames | Main profile, decodes correctly |
| Speed | 120 frames of 1080x2376 in 0.24 s including the Python test pattern: **over 500 fps**. The encoder is never the bottleneck. |
| Rate control | Variable bitrate. With a 20 Mbit/s target the 60-second motion test came out at 10.8 Mbit/s. |
| Keyframes | GOP size control works (one keyframe every 120 frames when asked). |

## What this means for the design

- The Rust server needs its own V4L2 encoder code with DMA-heap buffers, not `v4l2h264enc`. Candidates to
  evaluate: the `v4l2r` crate (ChromeOS's V4L2 library, has a stateful encoder and DMABUF support) and a
  DMA-heap crate (or the one ioctl by hand).
- Because the encoder takes dmabufs, a GPU colour conversion could write NV12 straight into the encoder's
  input buffers, with no CPU copy at all (see stage 4).
- Other phones will differ. The encoder backend must probe: V4L2 with MMAP (GStreamer works), V4L2 with
  DMABUF only (this phone), Android codecs through libhybris, software.
