# M0: proof by hand

Goal from the [roadmap](../roadmap.md): show that the phone can capture its screen, encode it in hardware
and produce a file that plays on the PC, and write down what it costs.

Device: OnePlus Ace 5, Ubuntu Touch 24.04. Date: 2026-12-04.

**Status: done.** The exit criterion ("a 60-second, 1080p-class, 60 fps H.264 file plays on the PC, and the
cost on the phone is written down") is met, with one small gap: the recording averaged 58.2 fps, not 60.

| Stage | Document | Result |
| --- | --- | --- |
| 1 | [What the phone has, and the GStreamer tools](01-tools.md) | Mir 1.8.3, GStreamer 1.24.2; `gst-launch-1.0` added without changing the system |
| 2 | [The hardware encoder](02-encoder.md) | Works, but only with DMA-heap buffers on both queues. GStreamer's `v4l2h264enc` cannot drive it. H.264 and HEVC, over 500 fps |
| 3 | [Screen capture](03-capture.md) | `mirscreencast` works only on the system compositor's socket `/run/mir_socket`; up to 70 fps at full size |
| 4 | [The whole chain and its cost](04-pipeline.md) | 60 s at 1080x2376, 58 fps, 10.8 Mbit/s; costs about 1.2 cores and 10 points of GPU |

## What changed in the plan

1. **The encoder is our own code, not GStreamer's element.** On this phone the driver only accepts imported
   DMABUF buffers. The Rust server will talk V4L2 directly (the `v4l2r` crate is the first candidate) and
   allocate from `/dev/dma_heap/system`. GStreamer stays useful for colour conversion in M1, and for audio
   and MPEG-TS later.
2. **Capture uses `/run/mir_socket`**, not Lomiri's trusted socket.
3. **Colour conversion on the GPU** is the main performance task in M2. The CPU conversion alone is about
   half a core at 60 fps.
4. **The server keeps the screen on** while streaming; a dark screen captures as black.

## Spike scripts

In [`spikes/m0/`](../../spikes/m0/). They run on the phone from `~/utcapture/`, with the GStreamer tools in
`~/utcapture/tools/` (stage 1).

| Script | Purpose |
| --- | --- |
| `v4l2_dmabuf_enc.py` | NV12 in (test pattern or stdin), H.264/HEVC out, through V4L2 with DMA-heap buffers |
| `capture_test.sh` | The whole chain with frame rate, CPU and GPU measurement |

Re-run the main measurement:

```
adb push spikes/m0/*.py spikes/m0/*.sh /home/phablet/utcapture/
adb shell 'cd ~/utcapture && CAPINT=2 ./capture_test.sh 1080 2376 600 20000000 H264 /dev/null'
```

## Open questions carried forward

- Quality with real game content, and the right bitrate for it (the test pattern is easy to encode).
- Whether `keepDisplayOn` works from the server's session.
- Delay from screen to PC (M1).
- Other devices: whether their encoders are V4L2 with MMAP, DMABUF only, or reachable only through Android
  codecs.
