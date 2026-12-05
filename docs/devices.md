# Phones

Phones UTCapture has been run on, with what `utcapture --probe` reported. To add yours, open an issue
with the output of `utcapture --probe` and a word on what worked (window, recording, sound).

All need Ubuntu Touch 24.04.

| Phone (port) | Chip, GPU | Video encoder | Picture | Sound | Notes |
| --- | --- | --- | --- | --- | --- |
| OnePlus Ace 5 ([giuliac-ut](https://github.com/alpha-liu-01/giuliac-ut)) | SM8650, Adreno 750 | msm_vidc (kernel 6.1), `/dev/video33`; H.264, HEVC | 1080x2374 at 60 fps (up to the full 1264x2780); conversion: yuv | PulseAudio, Android HAL sink | Works fully. The compositor's memory leak per capture is fixed in the port (2026-12-04) |
| Stone (stone-ut) | SM4375, Adreno 619 | msm_vidc (kernel 5.4), `/dev/video33`; H.264, HEVC; at most 1920 in either direction | 864x1920 at 60 fps; conversion: yuv | PulseAudio, ALSA sink | Works. The encoder needs `sudo chgrp video /dev/video33` after each restart until the port fixes its permissions. The compositor leaks memory per capture: restart after a few dozen captures |

## What decides whether a phone works

UTCapture needs:
- **Mir 1's client library** and the system compositor's socket (`/run/mir_socket`): Ubuntu
  Touch 24.04 on Lomiri.
- **An Android graphics stack through libhybris:**
  - EGL with `EGL_ANDROID_image_native_buffer`;
  - OpenGL ES 3 with `GL_OES_EGL_image_external_essl3`.
- **A V4L2 hardware video encoder** (a memory-to-memory device with H.264 or HEVC) that the `phablet`
  user may open. Tested: Qualcomm's msm_vidc, two generations.
- **PulseAudio** for the sound (optional).

The server adapts to what it finds:
- **Conversion:** the direct `yuv` path (`GL_EXT_YUV_target` and Qualcomm's NV12 buffers), or a
  portable `packed` path (any GPU).
- **Encoder buffers:** from a DMA heap or from gralloc (older kernels).
- **Encoder generations:** the older msm_vidc's way of taking buffers, frame rate and controls.
- **Size:** the encoder's size limit.

Phones with other video encoders (MediaTek, Samsung Exynos, ...) have not been tried. If yours does
not work, the probe's output shows which step fails; please report it.
