# M2: the real phone server

Goal from the [roadmap](../roadmap.md): a native `utcapture-server` in Rust that captures inside its
own process, converts colours on the GPU, uses real timestamps, detects the encoder, and works on the
Ace 5 and at least one other device with a different encoder path.

Device: OnePlus Ace 5, Ubuntu Touch 24.04, the giuliac-ut image of 2026-12-04, in which the compositor
leak (M1 stage 3) is fixed. Started 2026-12-04.

**Status: in progress; on the Ace 5 everything is done, Stone (the second device) is next.** The
server works on the Ace 5 and `pc/utcapture` uses it:
- No pixel passes through the CPU.
- 60 fps with no lost frames.
- The capture chain takes 30% of one core (M1 took 172%).
- The stream carries its colour description.
- The delay to a decoded picture on the PC is typically about 52 ms (M1: 82 ms).
- Portable fallbacks are in place for phones without this one's GPU and kernel features.

| Stage | Document | Result |
| --- | --- | --- |
| 1 | [A picture path the CPU never touches](01-gpu-path.md) | Mir captures into our buffer, our EGL context imports it, a `GL_EXT_YUV_target` shader writes NV12 into gralloc buffers laid out like the encoder's, and their dma-bufs go to the encoder. Spike: 15% of one core in Python |
| 2 | [utcapture-server](02-server.md) | Rust, cross-built in Docker, Mir/EGL/GLES through `dlopen`. Phone side about 13 ms (capture 4.3, convert 1.7, encode 7.0); delay to the PC median 72.8 ms, p95 78.7 ms |
| 3 | [Other phones, rotation, a probe, a faster encoder](03-device-support.md) | A portable conversion (NV12 bytes packed into RGBA buffers) as fallback; coded buffers from gralloc where there is no DMA heap; the encoder's low-latency mode (7.0 to 5.1 ms); `--probe`; `--rotate`. Typical delay to the PC now about 52 ms |
| 4 | [A 10-minute run, the compositor's memory, frame pacing](04-long-run-and-pacing.md) | 36,000 frames, none lost, memory flat; capturing into our buffers leaks nothing; captures are regular, and follow the compositor's response time under load |

## What changed since the roadmap was written

- **The leak is fixed in the port.** On the Ace 5, giuliac-ut fixed the compositor's per-session leak
  (C1 in [port-items-for-giuliac-ut.md](../port-items-for-giuliac-ut.md)), so M2 no longer needs a
  long-lived process that holds one capture session per boot. The server uses one session per stream.
  Unpatched devices still leak about 14 MB or more per stream until UBports takes the patches. A
  per-boot session stays possible later if that turns out to matter.
- **Colour conversion is not a shader into a CPU buffer, as first thought.** It writes straight into
  the encoder's own buffers (stage 1).

## Still to do in M2

- **Second device: Stone** (SM4375, a low-end Qualcomm chip). Still Qualcomm, but probably an older
  encoder and GPU generation and an older kernel; the portable conversion and the gralloc coded
  buffers are there for what it lacks.
- **Remove M1's Python server** (`phone/`, `--server python`) once M2 is done.
- **Later, with the port:** follow the shell's orientation by itself (C5).
