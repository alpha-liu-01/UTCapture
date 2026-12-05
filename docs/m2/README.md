# M2: the real phone server

Goal from the [roadmap](../roadmap.md): a native `utcapture-server` in Rust that captures inside its
own process, converts colours on the GPU, uses real timestamps, detects the encoder, and works on the
Ace 5 and at least one other device with a different encoder path.

Device: OnePlus Ace 5, Ubuntu Touch 24.04, the giuliac-ut image of 2026-12-04, in which the compositor
leak (M1 stage 3) is fixed. Started 2026-12-04.

**Status: in progress.** The server works on the Ace 5 and `pc/utcapture` uses it:
- No pixel passes through the CPU.
- 60 fps with no lost frames.
- The capture chain takes 30% of one core (M1 took 172%).
- The stream carries its colour description.

| Stage | Document | Result |
| --- | --- | --- |
| 1 | [A picture path the CPU never touches](01-gpu-path.md) | Mir captures into our buffer, our EGL context imports it, a `GL_EXT_YUV_target` shader writes NV12 into gralloc buffers laid out like the encoder's, and their dma-bufs go to the encoder. Spike: 15% of one core in Python |
| 2 | [utcapture-server](02-server.md) | Rust, cross-built in Docker, Mir/EGL/GLES through `dlopen`. Phone side about 13 ms (capture 4.3, convert 1.7, encode 7.0); delay to the PC median 72.8 ms, p95 78.7 ms |

## What changed since the roadmap was written

- **The leak is fixed in the port.** On the Ace 5, giuliac-ut fixed the compositor's per-session leak
  (C1 in [port-items-for-giuliac-ut.md](../port-items-for-giuliac-ut.md)), so M2 no longer needs a
  long-lived process that holds one capture session per boot. The server uses one session per stream.
  Unpatched devices still leak about 14 MB or more per stream until UBports takes the patches. A
  per-boot session stays possible later if that turns out to matter.
- **Colour conversion is not a shader into a CPU buffer, as first thought.** It writes straight into
  the encoder's own buffers (stage 1).

## Still to do in M2

- **Second device:** the roadmap asks for one with a different encoder path. Several parts of the path
  are specific to this phone:
  - `GL_EXT_YUV_target`;
  - Qualcomm's Venus NV12 HAL format;
  - the encoder at a V4L2 device.

  Next steps: a portable conversion (a shader that packs NV12 bytes into an RGBA buffer), encoder
  fallbacks, and a test on another phone.
- **`--probe`:** print what the device supports (Mir, EGL/GL extensions, encoders and their formats),
  for bug reports.
- **Rotation:** the system compositor's output stays portrait (orientation 0) and Lomiri rotates its own
  picture, so a landscape app arrives sideways. Either follow the orientation (from Lomiri or the
  sensors) and rotate in the shader, or let the PC rotate.
- **Encoder delay:** 7 ms from queued to coded. Try the driver's low-latency settings.
- **Frame pacing:** captures run on our own 60 Hz timer, not on the screen's refresh. Check whether
  that shows as judder when content moves at 60 fps on a 120 Hz screen.
- **Long run:** 10 minutes or more, watching the server's and the compositor's memory.
- **Remove M1's Python server** (`phone/`, `--server python`) once M2 is done.
