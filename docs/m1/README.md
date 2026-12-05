# M1: first stream (version 0.1)

Goal from the [roadmap](../roadmap.md): one command on the PC shows the phone's screen live, over USB and
over Wi-Fi, and the delay and dropped frames are measured.

Device: OnePlus Ace 5, Ubuntu Touch 24.04. Date: 2026-12-04.

**Status: done, with one known limit.** `pc/utcapture` shows and records the screen over USB and Wi-Fi.
With the real screen: about 59 fps, no lost frames, median delay about 82 ms from capture to a decoded
picture. The known limit: the phone's system compositor leaks GPU memory on every capture session, so
after roughly 50 to 60 streams the phone must be restarted. Fixing that is for M2 and upstream.

| Stage | Document | Result |
| --- | --- | --- |
| 1 | [The two programs](01-design.md) | `phone/utcapture_server.py` + `phone/v4l2enc.py`, `pc/utcapture`. MPEG-TS over TCP, one command, clean stop |
| 2 | [Delay and lost frames](02-measurements.md) | No lost frames. Real screen: median 82 ms capture to decoded, USB and Wi-Fi alike; about 22 ms of it on the phone, about 50 ms in ffmpeg on the PC |
| 3 | [The compositor leaks per capture session](03-compositor-failure.md) | Proven with the GPU driver's per-process counters: every session leaks (3 to 10 MB), however it ends; not per frame. The server now uses one session per stream |

## Not done in M1

- Looking at the ffplay window by eye (the recording made at the same time is correct).
- OBS's Media Source.
- Reporting the leak to UBports.

## Learned for later milestones

- **M2:** keep **one capture session per boot** in a long-lived phone-side process (the leak is per
  session, not per frame). The phone side (22 ms) is small next to the PC side; copy and conversion are
  still the main CPU cost.
- **M3:** a client that decodes each frame as soon as it has arrived would remove most of the measured
  ~50 ms on the PC. scrcpy's client does that.
