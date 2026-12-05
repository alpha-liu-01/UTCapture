# Screen capture to the PC

Goal: film the phone's screen at full quality for the videos, without pointing a camera at it. The Ace 5
has no display output, so the capture card cannot be used.

**Short answer: the capture part already works on the phone. What is missing is compressing the frames
on the phone and sending them to the PC.** No scrcpy fork is needed for a first version.

Status: checked read-only on the phone (2026-12-04); nothing recorded yet.

> **Update after M0 ([m0/](m0/README.md)):** two points below turned out wrong. Capture needs the system
> compositor's socket `/run/mir_socket`; Lomiri's `mir_socket_trusted` gives black frames. And
> `v4l2h264enc` cannot drive this phone's encoder; it needs DMA-heap buffers, which our own code provides.

## What the phone already has

| Piece | State on the Ace 5 (checked 2026-12-04) |
| --- | --- |
| `mirscreencast` (Mir's screen capture tool, package `mir1-utils`) | Installed. `--query` reports RGBA, **1264x2780 at 120 Hz**, on `/run/user/32011/mir_socket_trusted`. |
| The libhybris crash at start | `mirscreencast` first fails with "cannot allocate memory in static TLS block" (libhybris needs more of the space glibc reserves for thread data). `GLIBC_TUNABLES=glibc.rtld.optional_static_tls=4096000` fixes it. |
| Hardware video encoder | `/dev/video32` and `/dev/video33` are Qualcomm's video driver (`msm_vidc`, a V4L2 "memory to memory" encoder and decoder), and `phablet` can open them. |
| FFmpeg's libraries | `libavcodec.so.60` (FFmpeg 6.1) includes the `h264_v4l2m2m` hardware encoder, a second route to the same encoder; the `ffmpeg` command itself is not installed. |
| GStreamer | Its V4L2 plugin (`libgstvideo4linux2.so`), `openh264` (a software H.264 encoder), RTP, TCP, UDP, MP4 and Matroska are installed. `gst-launch-1.0` (the command-line tool) is **not** installed, so the encoder could not be tested yet. |

The UBports documentation already describes the simplest use: `mirscreencast --stdout` over
`adb exec-out`, piped into a player on the PC
([UBports: screencasting](https://docs.ubports.com/en/latest/userguide/advanceduse/screencasting.html)).

## Why raw frames are not enough

One frame is 1264 x 2780 x 4 bytes = 14 MB. At 60 frames per second that is 843 MB/s, far above what USB
or Wi-Fi carries (adb over USB manages tens of MB/s). Even at half size, 60 fps is still 211 MB/s. So the
frames must be encoded (compressed to H.264 or H.265) on the phone, and the hardware encoder is the way to
do it without slowing the game.

## The plan

```
phone:  mirscreencast --stdout (RGBA frames)
        -> GStreamer: rawvideoparse, videoconvert, v4l2h264enc (the hardware encoder)
        -> mpegtsmux -> tcpserversink, or srtsink
        -> USB networking (giuliac_dev mode, 10.15.19.82) or Wi-Fi
PC:     OBS "Media Source" (or ffplay / ffmpeg to a file), rotated and cropped there
```

Steps:

1. Get `gst-launch-1.0` onto the phone without changing the system: unpack the `gstreamer1.0-tools`
   package into a folder in the home directory (the system's GStreamer libraries are already there).
   Check that `v4l2h264enc` appears.
2. Encode a short capture to a file on the phone; check quality and how much CPU and GPU it costs.
3. Stream to the PC; measure the delay and dropped frames.
4. Sound: `mirscreencast` has none. Record the phone's audio output (the PulseAudio "monitor" of the speaker
   sink) into the same stream, or record it separately and line it up in the editor.
5. Wrap it in one script on each side (start and stop, resolution, frame rate, bitrate).

## Fairness for the benchmarks

Capturing costs work: copying each frame, converting colours, encoding. Two rules for Video 1:

- **Benchmark runs are measured with capture off**, and filmed in a second run, or the cost of capture is
  measured and stated.
- If the Android side is filmed with scrcpy, that also uses the phone's hardware encoder, so the two
  sides pay a similar price. Say so in the video.

## Other options looked at

| Option | Verdict |
| --- | --- |
| The OpenStore's old "Screen Recorder" app | Records on the phone, no sound, needs full system access ([forum](https://forums.ubports.com/post/86621)). Status today unclear. Recording on the phone costs storage and work during the game. |
| A scrcpy fork | scrcpy's PC side (`scrcpy --record`) is excellent, but its phone side is an Android program. A small Ubuntu Touch "server" that sends the same H.264 stream in scrcpy's format would let us reuse its PC client, and later add touch control from the PC. Worth doing only after the GStreamer route works. |
| Wayland screen-copy tools (`wf-recorder`, `grim`, waystream) | Need the `wlr-screencopy` interface. Whether Lomiri offers it is not checked yet; `mirscreencast` works today, so it comes first. |
| A camera pointed at the screen | The fallback, and good for showing the phone in the hand (B-roll). |

## Where the work goes

A **separate repository**: a small Ubuntu Touch screen streaming tool (phone script plus PC script, maybe a
click later). It works on any Halium phone running Lomiri, so it belongs to neither UTDeck nor the port.
The `GLIBC_TUNABLES` fix is worth reporting to UBports, since it affects `mirscreencast` for everyone on
libhybris.

## Open questions

- Is USB networking (the `giuliac_dev` mode) acceptable during filming, or should it work over Wi-Fi only,
  as for a normal user?
- Which capture resolution and frame rate does the video need: full 1264x2780 at 60, or 1080p-class?
