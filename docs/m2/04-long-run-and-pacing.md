# M2 stage 4: a 10-minute run, the compositor's memory, frame pacing

Date: 2026-12-04. Phone: OnePlus Ace 5, Ubuntu Touch 24.04 (giuliac-ut image of 2026-12-04).

**Result:**
- **10 minutes at 60 fps:** not one frame lost, with the server's and the compositor's memory flat.
- **No leak in the capture path:** capturing into our own buffers leaks nothing in the compositor.
- **Capture cadence:** regular on a still screen. Under load it follows the compositor's response
  time, which the client API cannot lock to the panel's refresh.

## 10 minutes

`spikes/m2/long_run.sh 10`: utcapture-server with the stamp (1080x2374 H.264, yuv conversion,
low-latency encoder, USB), `spikes/m1/latency.py` reading every frame on the PC, and a memory reading
every minute.

| | Result |
| --- | --- |
| Frames | 35,995 read, all with a valid stamp, 0 missing; 60.0 fps over 599.9 s. The server: 36,219 captured, 36,220 encoded, 0 dropped |
| Delay, capture to decoded on the PC | min 47.1, median 62.9, p95 69.8, max 117.5 ms (both groups of stage 3 occur in one run) |
| Server | VmRSS 57.6 MB after the first minute, then 59.8 MB to the end; 12 threads; 43 to 44 open files |
| Compositor during the stream | VmRSS 75.5 to 76.6 MB; `egl_image` 77,824,000 throughout; `renderbuffer` and `gl` flat |

## The capture path and the compositor's memory

After the long run, the compositor held about 10.4 MB more `egl_image` and `imported` memory than at
boot: one 1080x2374 RGBA buffer. Six more streams, at 1080 and 720 wide and with the test pattern,
show the amount does not grow:

| After | `egl_image` | `imported` | `renderbuffer` |
| --- | --- | --- | --- |
| the long run | 67,379,200 | 53,477,376 | 5,623,808 |
| 3 streams at 1080 | 67,379,200 | 53,477,376 | 11,247,616 |
| 2 streams at 720 | 67,379,200 | 53,477,376 | 8,089,600 |
| a test-pattern stream | 67,379,200 | 53,477,376 | 8,089,600 |

So it is a fixed amount kept after the first stream, not a leak. `renderbuffer` stays within the
two sessions' worth giuliac-ut found when it fixed C1.

## Frame pacing

The server asks for a frame every 1/fps seconds on its own clock. Mir 1's client API offers no way
to know when the panel refreshes, so captures cannot be locked to it.

**The capture times**, from the stamps (`latency.py` now reports the intervals between captures, at
the stamps' 1 ms resolution):

| Screen | p1 | p5 | median | p95 | p99 | max |
| --- | --- | --- | --- | --- | --- | --- |
| still | 15 | 16 | 17 | 18 | 19 | 20 ms |
| an app animating full screen (`pacing.qml`) | 12 | 13 | 17 | 21 | 22 | 24 ms |

The requests go out on a regular clock. Under load the compositor takes longer, and more variably, to
draw a capture, and each frame's timestamp is the moment the capture returned. The timestamps
therefore follow the picture, and players show each frame at its time.

**Judder test, inconclusive.** [`spikes/m2/pacing.qml`](../../spikes/m2/pacing.qml) shows its own
count of frames drawn, and [`pacing.py`](../../spikes/m2/pacing.py) reads it from a recording.
`qmlscene` under Lomiri draws about 95 frames a second, not the panel's 120:

| Capture rate | Steps of the app's counter between captured frames |
| --- | --- |
| 60 fps | 1: 43.8%, 2: 56.0%, 3: 0.3% (1.56 on average, so about 94 app frames a second) |
| 120 fps | 0: 21.1%, 1: 77.3%, 2: 1.7% (about 97 a second) |

With content that is itself irregular, the uneven steps come from the app, so this cannot show
whether our timing adds judder. The capture can only show what Lomiri has drawn, and it does so at
regular times.
