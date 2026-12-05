# M2 stage 5: the second phone, Stone (SM4375)

Date: 2026-12-05. Phone: Stone, SM4375 ("Blair"/"holi"), Adreno 619, kernel 5.4, Ubuntu Touch 24.04
(stone-ut). Screen 1080x2400 at 120 Hz, 6 cores.

**Result: the server works on Stone after six changes, all automatic, and the Ace 5's path is
unchanged (measured again there with the new TCP output, below).**
- **Stream:** 864x1920 H.264 or HEVC at 60 fps, no frames lost, with the colour description.
- **Delay:** median 63.8 ms over USB and 78.7 ms over Wi-Fi.
- **CPU:** about 48% of one core for the capture chain.
- **A fix for both phones:** while getting there, GStreamer's TCP sink turned out to be expensive and
  bursty, and it is replaced by the server's own.

| | Ace 5 (SM8650) | Stone (SM4375) |
| --- | --- | --- |
| Kernel, video driver | 6.1, msm_vidc (iris) | 5.4, msm_vidc (venus, older generation) |
| Encoder device, its access | `/dev/video33`, phablet through logind's ACL | `/dev/video33`, group 1006 only: **phablet cannot open it** (see below) |
| Finding it | memory-to-memory capability flag | separate capture and output flags (now accepted too) |
| Largest size | larger than the screen | **1920 either way, 8160 macroblocks a frame**: 1080x2400 is refused, 864x1920 fits |
| Frame rate | `VIDIOC_S_PARM` | no `S_PARM`; vendor controls FRAME_RATE and OPERATING_RATE (16.16 fixed point) |
| Buffer import | standard DMABUF | **USERPTR queues with the dma-buf fd in the plane's `reserved[0]`**, lengths in 4 KiB pages |
| Control names (`VIDIOC_QUERYCTRL`) | yes | **none** (ranges only); the needed ids come from the kernel's `msm_vidc_utils.h` |
| Low-latency mode | `LOWLATENCY_MODE` by name | base + 56 (0x00992038) |
| Colour description in the stream | from the raw format's colour fields | ignored there; vendor controls base + 60 to 63 (VUI codes) |
| NV12 layout at 864x1920 | | stride 1024, chroma after **2048** lines (512 alignment), reported in `plane_fmt[0].reserved[0]` |
| DMA heaps for coded buffers | `/dev/dma_heap/system` | **none** (ION kernel): gralloc BLOB buffers through the compositor (stage 3) |
| `GL_EXT_YUV_target`, Venus NV12 gralloc | yes | yes: the direct yuv path works |
| Static TLS in `adb shell` | yes (giuliac-ut's C2) | no: the server restarts itself with it (stage 2) |
| Compositor leak (C1) | fixed | **not fixed**: Stone's compositor ran out after today's tests (below) |

How the server finds its way:
- **Every vendor-specific id is used only on a driver that gives no control names** (the 5.4
  generation), and only if the id exists with the expected range. The kernel source for this is
  stone-ut's `third_party/android_kernel_xiaomi_stone/techpack/video`.
- **The size:** the server tries the requested size, then the same picture with its long edge at most
  3840, 2560, 1920, 1600, 1280, and says what it chose. This driver reports a stepwise frame-size range
  but fills it with zeros, so the limits cannot be read.

## The encoder device is not open to phablet

`/dev/video33` is `crw-rw---- system 1006` (Android's camera group), from stone-ut's
`70-sunstone.rules`. It has udev's `uaccess` tag, and phablet's session is active on seat0, but Stone's
kernel has no `CONFIG_TMPFS_POSIX_ACL`, so logind cannot put its access list on `/dev` nodes. That
affects every `uaccess` device, not only this one. For the tests the maintainer ran
`sudo chgrp video /dev/video33` (until the next boot). The fix belongs to stone-ut:
[port-items-for-stone-ut.md](../port-items-for-stone-ut.md), S1.

## Measured

At 864x1920, 60 fps, H.264, low-latency mode on.

**The phone's part** (`--timing`):

| Step | Median |
| --- | --- |
| capture | 5.2 to 6.8 ms |
| convert (yuv) | 2.4 to 2.8 ms |
| queued to coded | 16.5 ms |

Without low-latency mode the encoder takes 47.9 ms. Turbo clocks (`--encoder-ctrl
0x00992035=2147483647`, the operating rate at its maximum) take it to 12.8 ms, at a cost in power, so
they are not the default.

**Delay, capture to decoded on the PC** (`latency.py`, 15 s):

| Transport | Frames | Median | p95 | Max |
| --- | --- | --- | --- | --- |
| USB (adb), with GStreamer's TCP sink | 893, none missing | 101.6 ms | 140.0 ms | 185.9 ms |
| USB (adb), own TCP output | 895, none missing | **63.8 ms** | 82.6 ms | 94.0 ms |
| Wi-Fi, own TCP output, with a second viewer recording over USB | 895, none missing | 78.7 ms | 83.3 ms | 99.7 ms |

**CPU** (`cpu.sh`, 15 s, one viewer over USB; idle with the screen on: the whole system 46%):

| Process | With GStreamer's TCP sink | Own TCP output |
| --- | --- | --- |
| utcapture-server | 68.8% | **27.5%** |
| lomiri-system-compositor | 18.0% | 20.3% |
| whole system busy (6 cores) | 226% | 121% |

## GStreamer's TCP sink, replaced

On Stone the server took 69% of a core with a viewer, against 26% without. Per thread, the TCP sink
took 36% over adb and 48% over Wi-Fi, at only about 4.5 Mbit/s. The per-thread syscall counters
showed why:
- **The muxer:** about 1,300 eventfd wake-ups a second to the sink's thread.
- **The sink:** about 900 eventfd reads a second.

So each frame arrived as about 20 buffers, and every buffer crossed GLib's main context on its own.
Over adb the frames also reached the PC in bursts (a median of 4.5 ms between arrivals at 60 fps),
which raised the delay to about 100 ms.

The server now takes the muxer's output with an `appsink` and writes each frame's packets to every
viewer itself, in one non-blocking write ([`output.rs`](../../server/src/output.rs)). It keeps what
tcpserversink did:
- several viewers at once;
- a new viewer gets the muxer's stream headers (PAT/PMT, from its caps) and starts at the next
  keyframe, which is asked for when it connects;
- a viewer more than 8 MB behind is resynchronised at the next keyframe.

The results on Stone are in the tables above. The earlier conclusion that Stone's adbd was bursty
was wrong: the bursts came from the sink. The change applies to the Ace 5 as well; it has to be
measured there again.

## The packed conversion and the padded luma plane

On Stone the packed path first drew a wrong picture: a pink stamp, doubled icons, a grey bottom. The
server put the chroma plane at stride x align(height, 32) (line 1920). This driver pads the luma
plane to 512 lines, so chroma starts at line 2048, and it says so in `plane_fmt[0].reserved[0]`. The
server now uses that value when the driver gives it. The direct yuv path was right all along: gralloc
lays out its Venus NV12 buffers the same way.

Checked after Stone was restarted. Both paths place chroma at byte 2,097,152, and the pictures are
right. Frame 100 of two separate recordings of a still screen at 30 Mbit/s, compared without the
stamp's rows, agrees to Y 43.4 dB, Cb 49.9 dB, Cr 47.9 dB, which is the encoder's own noise between
two encodes.

## Stone's compositor ran out

After this session's tests (about 40 capture sessions, on top of 4 days of uptime), Stone's
compositor refused new captures with `EGL_BAD_ALLOC`: the C1 leak, which stone-ut has not fixed yet. A
restart of the compositor (or the phone) is needed. giuliac-ut's two patches apply to Stone's Mir as
well, if it is the same Mir 1.8.3 and mir-android2-platform:
[port-items-for-stone-ut.md](../port-items-for-stone-ut.md), S2.

## The Ace 5 again, with the latest server

Same day, after the changes above. The probe: same layout as before (stride 1152, chroma at
2,764,800), standard dma-buf import, `LOWLATENCY_MODE`, both conversions work. A launcher recording:
1080x2374 H.264, BT.709, 454 frames in 7.5 s, nothing left running.

| | Stage 2 (GStreamer's TCP sink) | Own TCP output |
| --- | --- | --- |
| utcapture-server CPU, one viewer over USB | 19.0% | **10.3%** |
| lomiri-system-compositor | 10.6% | 10.1% |
| whole system busy (8 cores) | 70.4% | 45.8% |
| phone's part: capture, convert, encode, to the socket | 4.3, 1.7, 7.0 (no low latency), 0 ms | 4.2, 1.7, 5.1, 1.3 ms (now through the muxer) |
| delay, capture to decoded, three 12 s runs | | medians 68.7, 51.1, 68.6 ms (p95 93.4, 76.1, 93.2) |

The delay keeps stage 3's two groups, one frame apart, which come from the PC side.
