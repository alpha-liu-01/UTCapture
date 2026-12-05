# For stone-ut: what UTCapture leaves to the port

Written 2026-12-05 in UTCapture's repository, for stone-ut (Stone, SM4375, Ubuntu Touch 24.04, kernel
5.4). UTCapture streams the phone's screen to a PC. Its notes on Stone are UTCapture's
`docs/m2/05-stone.md`. The items are numbered S1, S2, ... The same maintainers' giuliac-ut (OnePlus Ace
5) had the C items (`docs/port-items-for-giuliac-ut.md` here, `docs/utcapture-port-items.md` there).

| Item | State | Needed for |
|---|---|---|
| **S1** the video encoder cannot be opened by phablet | open | UTCapture on Stone at all (`--probe` says "encoders: none found"); any user program using the hardware encoder or decoder |
| **S2** the system compositor leaks GPU memory on every screen capture session | open; giuliac-ut's fix probably applies | anything that captures the screen; after enough captures every new one fails until the compositor restarts |
| S3 `adb shell 'command'` gets no static TLS setting | open, small; giuliac-ut's fix applies | libhybris programs run through `adb shell 'command'`; UTCapture works around it |

## S1. The video encoder cannot be opened by phablet

```
$ ls -l /dev/video32 /dev/video33
crw-rw---- 1 system 1006 81, 0 ... /dev/video32      (venus_dec)
crw-rw---- 1 system 1006 81, 1 ... /dev/video33      (venus_enc)
```

`/etc/udev/rules.d/70-sunstone.rules`, line 127, gives every `/dev/video*` to 1000:1006 (Android's
system and camera), 0660. phablet is not in 1006.
- **On the Ace 5:** the same node is reachable through logind's access list (`crw-rw----+`).
  udev tags video4linux devices `uaccess`, and logind grants the active session's user access.
- **On Stone:** the tag is there (`udevadm info /dev/video33`: `TAGS=:seat:uaccess:`) and phablet's
  session is active on seat0, but the kernel has **no `CONFIG_TMPFS_POSIX_ACL`**
  (`zgrep TMPFS_POSIX_ACL /proc/config.gz`: not set). devtmpfs cannot hold the access list, so
  `uaccess` does nothing, for every tagged device (sound, input, video, ...).

Two ways to fix it:
- **Enable `CONFIG_TMPFS_POSIX_ACL`** in Stone's kernel. Every `uaccess` device then works as on the
  Ace 5 and other Ubuntu systems. This is the general fix; check that nothing relied on those devices
  being closed.
- **Or a udev rule after line 127** giving the Venus nodes to a group phablet is in, e.g.
  `KERNEL=="video3[23]", GROUP="video"`. Narrower; the camera's nodes keep their group.

Tested by hand (2026-12-05, until reboot): `sudo chgrp video /dev/video33`, after which UTCapture
streamed. Whether the camera stack (which uses 1006) still works with the node in group video was not
checked; with the ACL fix the group stays 1006.

## S2. The system compositor leaks GPU memory on every screen capture session

Seen on Stone on 2026-12-05: after about 40 capture sessions (UTCapture's tests) on a compositor
running for 4 days, every new capture failed:

```
Error processing request: Could not create egl context: EGL_BAD_ALLOC (0x3003)
Internal error details: ./src/platform/graphics/egl_resources.cpp(35): Throw in function EGLContextStore
```

This is giuliac-ut's C1. The analysis and the fix are in giuliac-ut's `docs/utcapture-port-items.md`:
- **`mir-android2-platform-0003`:** one EGLImage per buffer and display.
- **`mir1-0006`:** release a screencast session's GL context after each capture.

Both are against UBports' mir-android2-platform (`72f96d2`) and Mir 1.8.3 packaging (`5e637dbb`).
If Stone's image has the same packages, they apply unchanged. To check before and after:
UTCapture's `spikes/m1/leak_test.sh`, or giuliac-ut's `tools/phone-debug/screencast-leak-test.sh`.
The `/sys/class/kgsl/kgsl/proc/PID/` counters exist on Stone too (Adreno).

## S3. `adb shell 'command'` gets no static TLS setting

`adb shell 'echo $GLIBC_TUNABLES'` prints nothing on Stone, so libhybris programs run that way fail
with "cannot allocate memory in static TLS block". This is giuliac-ut's C2, fixed there with
`patches/environment/0001` (`/etc/environment` sets the tunable for every PAM session). UTCapture's
server restarts itself with the tunable, so it is not blocked.

## For reference: Stone's encoder, as UTCapture uses it

No change needed; for anyone else driving it. `msm_vidc_venc`, kernel 5.4:
- **Sizes:** at most 1920 either way and 8160 macroblocks a frame. 864x1920 is the largest portrait
  size at the screen's aspect ratio.
- **Buffers:** USERPTR queues with the dma-buf fd in each plane's `reserved[0]`
  (`MSM_VIDC_BUFFER_FD`), lengths in 4 KiB pages; DMABUF is refused.
- **Frame rate:** set with vendor controls (`V4L2_CID_MPEG_VIDC_VIDEO_FRAME_RATE` and `..._OPERATING_RATE`,
  16.16 fixed point); there is no `VIDIOC_S_PARM`.
- **Controls:** `VIDIOC_QUERYCTRL` gives ranges but no names or types.
- **NV12 layout:** luma lines padded to 512 (reported in `plane_fmt[0].reserved[0]`).
- **Low-latency mode:** base + 56. It brings the encoder from 47.9 to 16.5 ms per 864x1920 frame.
