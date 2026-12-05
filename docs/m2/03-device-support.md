# M2 stage 3: other phones, rotation, a probe, a faster encoder

Date: 2026-12-04. Phone: OnePlus Ace 5 (SM8650, Adreno 750), Ubuntu Touch 24.04.

**Result:** the server no longer depends on this phone's special features where it can do without
them:
- **Two conversions** with a fallback, both checked against each other.
- **Two sources of coded buffers:** a DMA heap, or gralloc where there is none.
- **The encoder** found by its capabilities, and its low-latency mode found by name.
- **`--probe`** reports what a phone supports.
- **`--rotate`** turns the picture for apps in landscape.

## Two ways to write the encoder's frames

Stage 1's path (`--convert yuv`) needs three things only some phones have:
- `GL_EXT_YUV_target`;
- Qualcomm's `YCbCr_420_SP_VENUS` gralloc format;
- that format's layout matching the encoder's.

The portable path (`--convert packed`) needs none of them:
- **The buffers:** plain RGBA buffers (`HAL_PIXEL_FORMAT_RGBA_8888`), which every gralloc has, sized
  to hold the encoder's whole raw frame.
- **The shader:** treats the buffer as a run of bytes. Each output pixel is 4 bytes of the NV12 frame.
  From the pixel's byte offset the shader finds the encoder's line and column. A luma line writes 4
  luma samples; a chroma line writes 2 Cb/Cr pairs, each the average of a 2x2 block. The colour
  matrix is the same as the yuv path's (BT.709 or BT.601, limited range).
- **Gralloc's padding:** it may pad RGBA lines more than the encoder pads its lines. Here it pads to
  64 pixels, so lines are 1280 bytes where the encoder's are 1152. So the server allocates one buffer
  to learn gralloc's stride, then uses buffers exactly that wide. Treating the buffer as bytes makes
  the line lengths not matter.

`--convert auto` (the default) tries yuv and falls back to packed, saying why. On the Ace 5 both work:

| | yuv | packed |
| --- | --- | --- |
| GPU time per 1080x2374 frame (draw + finish) | 1.65 ms | 2.20 ms |
| Same still screen, frame 200, PSNR of packed against yuv | | Y 90.4 dB, Cb 52.4 dB, Cr 45.6 dB |

The luma is identical. The chroma differs slightly because the driver's YUV target picks its chroma
samples its own way, where the packed shader averages each 2x2 block. Both pictures are correct; at
1000 pixels wide (encoder stride 1024) the packed path is right too.

## Coded buffers without a DMA heap

The encoder imports its coded buffers as dma-bufs too. They came from `/dev/dma_heap/system`, which
older kernels (ION) do not have. Where that heap cannot be opened, or with `--dma-heap none`, the
server asks the compositor for gralloc BLOB buffers (`HAL_PIXEL_FORMAT_BLOB`, the size as width, usage
`SW_READ_OFTEN | HW_VIDEO_ENCODER`), and maps them for reading the same way.

## Finding the encoder and its low-latency mode

- **The encoder:** the first `/dev/video*` that is a memory-to-memory device with H.264 or HEVC on its
  coded queue (stage 2).
- **The controls:** `spikes/m2/v4l2_ctrls.py` lists a device's controls (92 on the Ace 5's
  `msm_vidc_encoder`) and its formats (raw: Q08C, NV12, NV21).
- **Low latency:** msm_vidc has a vendor control `LOWLATENCY_MODE` (0x00992003). Its id differs between
  driver generations, so the server finds it by name (any 0..1 control whose name, without spaces and
  underscores, contains "lowlatency") and turns it on (`--no-low-latency` leaves it off).
- **`--encoder-ctrl ID=VALUE`** sets any control, for experiments.

Time from queued to coded, 1080x2374 H.264, medians of 2-second windows:

| Settings | Encoder |
| --- | --- |
| default | 6.97 ms |
| `LOWLATENCY_MODE` 1 | **5.07 ms** |
| `PRIORITY` 0 (realtime) | 6.97 ms |
| both, and `CRITICAL_PRIORITY` 1 | 5.07 ms |
| `LOWLATENCY_MODE` 1, `COMPLEXITY` 0 | 5.07 ms |
| `LOWLATENCY_MODE` 1, `COMPLEXITY` 100 | 9.67 ms |

The phone's whole part is now about 11 ms: capture 4.2, convert 1.7, encode 5.1, and 0 from the push
to the TCP sink (`--timing` measures that too now).

### End-to-end delay: one frame comes and goes on the PC side

Repeated 10 to 20 s runs of `latency.py` (USB, 1080x2374, still screen) fall into two groups,
whatever the encoder setting:

| Runs | Median delay, capture to decoded |
| --- | --- |
| 8 of 12 | 51.9 to 55.6 ms |
| 4 of 12 | 67.6 to 71.7 ms |

The difference is one frame (16.7 ms). The phone's part is the same in every run, to a tenth of a
millisecond, so the frame is held after the phone: in the adb transport, or in ffmpeg's MPEG-TS
demuxer and H.264 parser on the PC, which may wait for the next frame to know the current one is
complete. M3's client (scrcpy) receives frames with their sizes and decodes each at once. Either way,
the typical delay is now about 52 ms, against 82 ms in M1.

## `--probe`

`utcapture-server --probe` (or `pc/utcapture --probe`) runs each step on its own and prints what it
finds:
- the system and kernel;
- the static TLS setting;
- the Mir connection and the screen;
- the DMA heaps;
- each encoder: driver, codecs, raw formats, the layout at the chosen size, whether it opens, and its
  low-latency control;
- EGL and GL, with the extensions that matter;
- whether each conversion works;
- a timed capture.

Each step reports its own error and the next one still runs. Ace 5:

```
system: Ubuntu 24.04.5 LTS; kernel 6.1.175-halium-g401c752bf56d aarch64; Qualcomm Technologies, Inc. Pineapple MTP,giulia
mir: /run/mir_socket connected; screen 1264x2780 at 0,0 120.0 Hz, orientation 0
dma heaps: qcom,ubwcp qcom,secure-sp-tz ... system qcom,system
encoder: /dev/video33 msm_vidc_driver (msm_vidc_encoder): [H264, Hevc], raw Q08C NV12 NV21
encoder /dev/video33 at 1080x2374 H264: opens; raw stride 1152, chroma at 2764800, 4149248 bytes, 7 raw slots; low latency: LOWLATENCY_MODE
egl: Android 1.5 Android META-EGL
gl: Adreno (TM) 750; OpenGL ES 3.2 V@0762.41 ...
  GL_EXT_YUV_target: yes
conversion Yuv: works (yuv (GL_EXT_YUV_target into NV12 buffers))
conversion Packed: works (packed (NV12 bytes in RGBA buffers))
capture 1080x2374: works, 4.4 ms a frame
```

## Rotation

The system compositor's output is always portrait (orientation 0), and Lomiri turns its own picture
inside it. So an app in landscape arrives sideways.
- **Lomiri's orientation can't be read from outside:** Lomiri's D-Bus objects do not publish it, and
  the accelerometer ignores the rotation lock and apps that fix their orientation.
- **So rotation is manual for now:** `--rotate 90|180|270` turns the picture clockwise in the
  shader, and the encoder gets the turned size. At 90 degrees the top of the screen goes to the right
  edge.
- **The stamp and the test pattern** are drawn in the turned picture's coordinates, so `latency.py`
  works the same (475 of 475 frames read at 90 degrees).
- **Asked of the port:** publishing the shell's orientation, C5 in
  [port-items-for-giuliac-ut.md](../port-items-for-giuliac-ut.md). With that, the server could follow
  the orientation by itself.

`--size N` is the short edge (the portrait width), whatever the rotation; `--size WxH` is the size as
encoded.
