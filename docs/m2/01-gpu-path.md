# M2 stage 1: a picture path the CPU never touches

Date: 2026-12-04. Phone: OnePlus Ace 5 (Adreno 750), Ubuntu Touch 24.04, the giuliac-ut image of
2026-12-04 (C1 and C2 fixed). Spikes: [`spikes/m2/capture_probe.py`](../../spikes/m2/capture_probe.py)
and [`spikes/m2/gpu_nv12_probe.py`](../../spikes/m2/gpu_nv12_probe.py) (Python `ctypes`, run on the
phone).

**Result: the whole chain runs on the GPU and the encoder.**
1. The compositor captures the screen into a buffer we own.
2. Our own EGL context reads that buffer as a texture.
3. A shader writes NV12 into a buffer laid out exactly as the encoder wants it.
4. That buffer's dma-buf goes straight into the encoder.

At 1080x2376, 60 fps, this takes about 15% of one core, even with Python driving it. M1 took about
170%.

## The question

M1 piped RGBA out of `mirscreencast` and converted it to NV12 on the CPU. That was the main cost (M0
stage 4). The roadmap's first M2 question was: can our own EGL context on libhybris read Mir's capture
buffer?

## What Mir 1.8's client API offers

mirscreencast uses the oldest path: a screencast buffer stream, mapped for the CPU. Mir 1.8 also has:

| Call | Does |
| --- | --- |
| `mir_screencast_spec_set_number_of_buffers(spec, 0)` | a capture session with no buffers of its own |
| `mir_connection_allocate_buffer_sync(conn, w, h, format)` | the compositor allocates a buffer for us (gralloc) |
| `mir_screencast_capture_to_buffer_sync(sc, buf)` | the compositor draws the screen into our buffer now (scaled to its size), and returns when done |
| `mir_extension_android_egl` v1, `create_buffer` | the buffer's `ANativeWindowBuffer`, which any EGL display imports with `EGL_NATIVE_BUFFER_ANDROID` |
| `mir_extension_android_buffer` v2 | allocate an Android buffer of any HAL format and gralloc usage; its native handle (dma-buf fds), stride |

libhybris has no Mir EGL platform (only fbdev, hwcomposer, null and wayland), and this path does not
need one: `eglGetDisplay(EGL_DEFAULT_DISPLAY)` with no surface (`EGL_KHR_surfaceless_context`) is enough.

## Capture into our buffer (`capture_probe.py`)

At full size (1264x2780), over 60 captures:
- **`mir_screencast_capture_to_buffer_sync`:** median 4.5 ms, maximum 11 ms. The compositor draws a
  fresh frame on request, so the capture time is known to the millisecond.
- **The buffer:** RGBA (`mir_pixel_format_abgr_8888`, R, G, B, A in memory), stride 1280 pixels,
  linear. It is upright, with row 0 at the top, so no flip is needed.
- **EGL:** "1.5 Android META-EGL". It has `EGL_KHR_image_base`, `EGL_ANDROID_image_native_buffer`,
  `EGL_KHR_surfaceless_context`, `EGL_KHR_fence_sync`, `EGL_ANDROID_native_fence_sync`,
  `EGL_KHR_wait_sync` and `EGL_ANDROID_get_native_client_buffer`. It does not have
  `EGL_EXT_image_dma_buf_import`.
- **The import:** `eglCreateImageKHR(EGL_NATIVE_BUFFER_ANDROID)` on the captured buffer works.
- **GLES:** 3.2 (Adreno 750), with `GL_EXT_YUV_target` and `GL_OES_EGL_image_external_essl3`.

## NV12 for the encoder, drawn by the GPU (`gpu_nv12_probe.py`)

Without dma-buf import, EGL cannot wrap the encoder's own DMA-heap buffers. It goes the other way round:

1. **Allocate the NV12 buffers through Mir:** `allocate_buffer_android_sync` with Qualcomm's
   `HAL_PIXEL_FORMAT_YCbCr_420_SP_VENUS` (0x7FA30C04) and usage `HW_RENDER | HW_VIDEO_ENCODER`. Gralloc
   lays it out the way the Venus/Iris video hardware does, which is exactly the layout the encoder asks
   for at 1080x2376:

   | | stride | luma lines | buffer size |
   | --- | --- | --- | --- |
   | gralloc buffer | 1152 | 2400 | 4,149,248 bytes |
   | encoder's `S_FMT` | 1152 | chroma at 1152 x 2400 | `sizeimage` 4,149,248 |

2. **Import it into EGL and use it as a framebuffer.** `GL_EXT_YUV_target` lets a shader write Y'CbCr
   to a YUV image: `layout(yuv) out vec4 color; color.rgb = rgb_2_yuv(rgb, itu_709);`, and the driver
   lays it out as NV12. The framebuffer is complete.
3. **Hand its dma-buf (`fds[0]` of the native handle) to the encoder** as the raw buffer (V4L2 DMABUF
   import). The encoder accepts it.

One snag, Mir's client side: the `ANativeWindowBuffer` of the YUV buffer says format 0, so EGL refuses
it (`EGL_BAD_PARAMETER`). The client converts the HAL format to a Mir pixel format and back, and Mir has
no YUV formats. The buffer itself is right. Writing the HAL format into the `ANativeWindowBuffer`
(offset 68: `android_native_base_t`, then width, height, stride, format; width and height are checked
first) fixes it. Recorded as C4 in [port-items-for-giuliac-ut.md](../port-items-for-giuliac-ut.md); no
change is needed in the port.

### Measured

300 frames at 1080x2376, 60 fps, 4 NV12 buffers, H.264 16 Mbit/s:

| Step | Median | p95 |
| --- | --- | --- |
| capture (`capture_to_buffer_sync`) | 3.81 ms | 4.58 ms |
| convert (draw + `glFinish`) | 1.55 ms | 2.16 ms |
| queue to the encoder | 0.21 ms | 0.68 ms |

60.1 fps, 300 frames coded, **the probe process at 15% of one core** (Python, everything included).

The picture checks out:
- **Three images agree:** the compositor's RGBA frame, the NV12 the GPU wrote (read back from the
  dma-buf) and frame 150 of the H.264 stream.
- **Luma range:** 31 to 233 on a middle row, which is limited range as intended.
- **Colour description:** the stream had none (`color_space=unknown`), and players would guess, usually
  BT.601. Stage 2 sets it on the encoder.

## What it means for the server

- **No CPU copy or conversion at all.** The CPU only passes buffer handles, and the frame rate is
  bounded by the encoder, not the CPU.
- **Real capture times:** the server asks for each frame, so it knows when the frame was taken. M1
  could only see when a frame had arrived through a pipe.
- **Device-specific parts:** `GL_EXT_YUV_target`, the Qualcomm Venus NV12 HAL format, and gralloc's
  layout matching the encoder's. The server checks all three and says which one is missing. A portable
  fallback (an RGBA buffer the shader packs NV12 bytes into, which needs no YUV target) is for the
  other-device work later in M2.
