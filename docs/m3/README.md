# M3: scrcpy as the PC client (version 0.3)

Goal from the [roadmap](../roadmap.md): the phone server writes scrcpy's stream format, and
`pc/utcapture` starts scrcpy's own client with an adb wrapper, so scrcpy's window, recording and
virtual webcam (`--v4l2-sink`) work with an Ubuntu Touch phone.

**Done when:** `utcapture --record=out.mkv` records the phone, and `utcapture --v4l2-sink=/dev/video10`
appears in OBS as a camera.

Started and done 2026-12-05. **Status: done.**
- `pc/utcapture --record out.mkv` records the phone through scrcpy's client.
- `pc/utcapture --v4l2-sink=/dev/video10` shows in OBS as a camera (checked by eye, "smooth and
  clear").
- Six scrcpy versions work, 3.1 to 5.0.1.
- The delay to a decoded frame on the PC is about 39 ms on the Ace 5 and 52 ms on Stone.


| Stage | Document | Result |
| --- | --- | --- |
| 1 | [scrcpy's client shows the phone](01-scrcpy-client.md) | scrcpy 3.3.4 and 5.0.1 (two stream formats) show and record the Ace 5 and Stone through `pc/utcapture-adb`; `pc/utcapture` uses scrcpy by default. Into a v4l2loopback webcam; delay to a decoded frame about 39 ms on the Ace 5 (M2 with ffplay: 51 to 69), 52 ms on Stone (64) |

## Left for later

- **Audio (M4):** the server declares the audio stream disabled; the launcher passes `--no-audio`.
- **Input from the PC:** control messages are read and dropped; the launcher passes `--no-control`.
- **scrcpy over Wi-Fi:** needs adb over TCP on the phone; `--wifi` uses the MPEG-TS stream.
- **New scrcpy releases:** run the version table again (stage 1).
