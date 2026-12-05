# M2: the real phone server

Goal from the [roadmap](../roadmap.md): a native `utcapture-server` in Rust that captures inside its
own process, converts colours on the GPU, uses real timestamps, detects the encoder, and works on the
Ace 5 and at least one other device with a different encoder path.

Device: OnePlus Ace 5, Ubuntu Touch 24.04, the giuliac-ut image of 2026-12-04, in which the compositor
leak (M1 stage 3) is fixed. Started 2026-12-04.

**Status: done (2026-12-05).** The launcher works with the native server on the Ace 5 and on Stone,
whose encoder path differs (kernel 5.4 msm_vidc: other sizes, buffer import, controls), which was
the roadmap's condition.

| | Ace 5 (SM8650) | Stone (SM4375) |
| --- | --- | --- |
| Stream | 1080x2374, 60 fps | 864x1920, 60 fps (its encoder's limit) |
| Conversion | yuv (packed also works) | yuv (packed also works) |
| Capture chain CPU (server + compositor), one viewer | 20% of one core (M1: 172%) | 48% |
| Delay to a decoded picture on the PC, USB, median | 51 or 69 ms (M1: 82) | 64 ms |
| Colour description in the stream | BT.709 | BT.709 |

No pixel passes through the CPU on either phone, and nothing was lost in any run.

| Stage | Document | Result |
| --- | --- | --- |
| 1 | [A picture path the CPU never touches](01-gpu-path.md) | Mir captures into our buffer, our EGL context imports it, a `GL_EXT_YUV_target` shader writes NV12 into gralloc buffers laid out like the encoder's, and their dma-bufs go to the encoder. Spike: 15% of one core in Python |
| 2 | [utcapture-server](02-server.md) | Rust, cross-built in Docker, Mir/EGL/GLES through `dlopen`. Phone side about 13 ms (capture 4.3, convert 1.7, encode 7.0); delay to the PC median 72.8 ms, p95 78.7 ms |
| 3 | [Other phones, rotation, a probe, a faster encoder](03-device-support.md) | A portable conversion (NV12 bytes packed into RGBA buffers) as fallback; coded buffers from gralloc where there is no DMA heap; the encoder's low-latency mode (7.0 to 5.1 ms); `--probe`; `--rotate`. Typical delay to the PC now about 52 ms |
| 4 | [A 10-minute run, the compositor's memory, frame pacing](04-long-run-and-pacing.md) | 36,000 frames, none lost, memory flat; capturing into our buffers leaks nothing; captures are regular, and follow the compositor's response time under load |
| 5 | [The second phone, Stone (SM4375)](05-stone.md) | Works after six automatic changes for its older encoder (sizes, frame rate, buffer import, control ids, colour, NV12 padding); 864x1920 at 60 fps, delay 63.8 ms over USB. GStreamer's TCP sink replaced by our own (Stone: server CPU 69% to 28%, delay 102 to 64 ms) |

M1's Python server (`phone/utcapture_server.py`, `pc/utcapture --server python`) is removed; it is in
the M1 commit. Its encoder module, still used by the stage 1 spike, is now `spikes/m1/v4l2enc.py`.

## What changed since the roadmap was written

- **The leak is fixed in the port.** On the Ace 5, giuliac-ut fixed the compositor's per-session leak
  (C1 in [port-items-for-giuliac-ut.md](../port-items-for-giuliac-ut.md)), so M2 no longer needs a
  long-lived process that holds one capture session per boot. The server uses one session per stream.
  Unpatched devices still leak about 14 MB or more per stream until UBports takes the patches. A
  per-boot session stays possible later if that turns out to matter.
- **Colour conversion is not a shader into a CPU buffer, as first thought.** It writes straight into
  the encoder's own buffers (stage 1).

## Left for later

- **With the ports:** follow the shell's orientation by itself (C5,
  [port-items-for-giuliac-ut.md](../port-items-for-giuliac-ut.md)); Stone's encoder access, compositor
  leak and static TLS (S1 to S3, [port-items-for-stone-ut.md](../port-items-for-stone-ut.md)).
- **M3:** the delay's PC side (about 40 ms of the total, and the extra frame in some runs) is
  ffmpeg's; scrcpy's client decodes each frame as it arrives.
- **Frame pacing** cannot be locked to the panel through Mir 1's client API (stage 4).
