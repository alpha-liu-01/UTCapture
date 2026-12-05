# M0 stage 1: what the phone has, and the GStreamer tools

Date: 2026-12-04. Phone: OnePlus Ace 5, reached over adb (USB).

## The phone

| Item | Value |
| --- | --- |
| System | Ubuntu Touch 24.04 (Ubuntu 24.04.5 base), Lomiri 0.5.0 |
| Kernel | 6.1.175-halium, aarch64, 8 cores, 11 GB RAM |
| Display server | Mir **1.8.3** (`libmir1*`, `mir1-utils`). Still Mir 1, so the Mir client library and `mirscreencast` are there. |
| GStreamer | 1.24.2 (base, good, bad; no ugly, no libav) |
| Sound | PulseAudio 16.1 with the Android audio modules (`pulseaudio-modules-droid-30`) |
| User | `phablet`, in groups `video`, `audio`, `android_media` and others |

## GStreamer elements that matter

Found with `gst-inspect-1.0` (see below for how it got onto the phone).

| Purpose | Present | Missing |
| --- | --- | --- |
| Hardware encoders | `v4l2h264enc`, `v4l2h265enc` (on `/dev/video33`, see stage 2) | |
| Software encoders | `openh264enc`, `x265enc` | `x264enc` (in plugins-ugly, not installed) |
| Android codecs through libhybris (`gst-hybris`) | `amcviddec-c2qti*`: **decoders only** (AVC, HEVC, VP9, AV1) | encoders: the plugin has `amcvidenc-` strings but registers none |
| Conversion | `videoconvert`, `videoscale`, `rawvideoparse` | OpenGL elements (`glupload`, `glcolorconvert`) |
| Sound | `pulsesrc`, `opusenc` | |
| Containers and network | `mpegtsmux`, `mp4mux`, `matroskamux`, `h264parse`, `tcpserversink`, RTP, SRT | |

`gst-hybris` is worth remembering: it reaches the Android media codecs (Codec2) through libhybris, which every
Halium device has. Adding encoder support to it would be a hardware-encoding route for phones that do not
expose a V4L2 encoder.

## Getting gst-launch and gst-inspect onto the phone

The phone has no apt package lists, so `apt download` fails. Instead, on the PC:

```
curl -LO https://ports.ubuntu.com/ubuntu-ports/pool/main/g/gstreamer1.0/gstreamer1.0-tools_1.24.2-1ubuntu0.2_arm64.deb
# sha256 66fadb4505fc5597086ed879c89681a8ef170dce53f251b072d996064f7ad1ce
dpkg-deb -x gstreamer1.0-tools_1.24.2-1ubuntu0.2_arm64.deb x
adb shell mkdir -p ~/utcapture/tools
adb push x/usr/bin/gst-launch-1.0 x/usr/bin/gst-inspect-1.0 /home/phablet/utcapture/tools/
```

The version matches the phone's `libgstreamer1.0-0` exactly (1.24.2-1ubuntu0.2), and the two programs need
nothing else. The system is not changed.

## Phone working folder

`~/utcapture/` on the phone holds the tools and the spike scripts (`spikes/m0/` in this repository), plus
`media/utcapture-motion.mp4`, the motion test video used in stage 4.
