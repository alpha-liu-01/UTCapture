# M0 stage 4: the whole chain, and what it costs

**Result: a 60-second recording at 1080x2376, 60 fps, made on the phone with the hardware encoder,
plays correctly on the PC.** The cost is about 1.2 to 1.4 CPU cores and 10 points of GPU load. Most of that
CPU goes to converting colours and to moving frames through pipes, which M2 can remove.

## The chain

[`spikes/m0/capture_test.sh`](../../spikes/m0/capture_test.sh):

```
mirscreencast -m /run/mir_socket --stdout [-s W H] [--cap-interval 2]      RGBA frames
  | gst-launch-1.0 fdsrc ! rawvideoparse ! queue ! videoconvert ! NV12 ! queue ! fdsink
  | python3 v4l2_dmabuf_enc.py --input -                                    H.264 to a file
```

It prints the frame rate, the CPU time of the chain, the whole system's CPU load (sampled from
`/proc/stat`) and the GPU load (`/sys/class/kgsl/kgsl-3d0/gpu_busy_percentage`). The CPU figures count time,
not energy: when the load is light the cores run at lower clocks, so the same work shows as more time.

Idle phone, screen on: 1% CPU, 0% GPU.

## Speed and load

600 frames each, home screen (little motion).

**As fast as possible** (capture at 120 Hz), with queues between stages:

| Size | Frame rate | CPU (whole system) | GPU |
| --- | --- | --- | --- |
| 720x1584 | 112.5 fps | 2.0 cores | 16% |
| 1080x2376 | 72.5 fps | 2.3 cores | 16% |
| 1264x2780 (full) | 56.0 fps | 2.3 cores | 14% |

Without the `queue`s the stages wait for each other (frames of 4 to 14 MB through 64 KB pipes) and the rates
drop to 73.8, 50.4 and 40.1 fps. At full size the width (1264) differs from the encoder's stride (1280), so
the Python script copies row by row; that is the main reason full size is slower.

**Paced at 60 fps** (`--cap-interval 2`):

| Size | Frame rate | CPU (whole system) | GPU |
| --- | --- | --- | --- |
| 720x1584 | 56.5 fps | 2.0 cores | 9% |
| 1080x2376 | 58.1 fps | 2.0 cores | 11% |
| 1264x2780 (full) | 50.2 fps | 2.2 cores | 12% |

Where the time goes (720x1584 at 60 fps, `top`): `gst-launch-1.0` (colour conversion) 93% of a core,
`mirscreencast` 29%, `python3` 29%.

### Colour conversion

`videoconvert` takes about **9 ms per frame** at 1080x2376 on one thread: about half a core at 60 fps at full
clock speed. `dither=none`, `chroma-mode=none` and `matrix-mode=output-only` make no measurable difference.
More threads (`n-threads=4` or `8`) are *slower* in this chain, not faster.

## The 60-second recording

To have real motion on screen, a 1080x1920, 60 fps test video (`testsrc2`, made on the PC with ffmpeg) played
full screen in the phone's media player. Started with:

```
DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/32011/bus XDG_RUNTIME_DIR=/run/user/32011 \
  lomiri-app-launch lomiri-mediaplayer-app file:///home/phablet/utcapture/media/utcapture-motion.mp4
```

(Without `XDG_RUNTIME_DIR`, an app started from adb cannot find the Mir socket.)

| | CPU (whole system) | GPU |
| --- | --- | --- |
| Video playing, no capture | 1.44 cores | 36% |
| Video playing, capture 1080x2376 at 60 fps, 20 Mbit/s | 2.62 cores | 46% |
| **Cost of capture** | **about 1.2 cores** (the chain's own CPU time: 1.43 cores) | **about +10 points** |

The recording:

| Check | Result |
| --- | --- |
| Frames | 3600 captured, encoded and decoded |
| Real duration | 61.9 s, so **58.2 fps** on average, not quite 60 |
| Format on the PC | H.264 High, level 5.0, 1080x2376; ffmpeg decodes all 3600 frames without errors |
| Size | 83 MB, 10.8 Mbit/s (target 20 Mbit/s, variable bitrate) |
| Keyframes | 30 (one every 2 s, as set) |
| Repeated frames | none in frames 600 to 1800 (ffmpeg `mpdecimate`) |
| Picture | sharp; thin coloured lines and the checkerboard keep their edges (checked on crops) |

One flaw: the script stamps frames as exactly 1/60 s apart, but they really came at 58.2 fps, so the file
plays 3% fast. The server must use the capture time of each frame (M2).

## What this means for M1 and M2

- **M1 can use this chain as it is**, adding MPEG-TS and a TCP server after the encoder.
- **M2 must remove the copies.** Today a frame is copied GPU → mirscreencast → pipe → GStreamer → conversion →
  pipe → Python → dmabuf. In one process, capture into memory, convert, and write straight into the
  encoder's dmabuf: two of the three pipe copies disappear.
- **Colour conversion on the GPU** is the biggest saving left. The encoder accepts dmabufs, so a GLES shader
  could render NV12 directly into the encoder's input buffers. Whether Mir's screencast buffer can be read
  by our own EGL context on libhybris is the question to answer first in M2.
- **Real timestamps** per frame.
- **Keep the screen on** while streaming.
