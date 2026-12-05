# For giuliac-ut: what UTCapture leaves to the port

Written 2026-12-04 in UTCapture's repository (`docs/port-items-for-giuliac-ut.md`), to be copied into
giuliac-ut as `docs/utcapture-port-items.md`. UTCapture streams the phone's screen to a PC
(`mirscreencast` on the system compositor's socket, the hardware encoder, MPEG-TS over adb or Wi-Fi). Its
own notes are UTCapture's `docs/m0/` and `docs/m1/`; the leak's first write-up is UTCapture's
`docs/m1/03-compositor-failure.md`.

The items are numbered C1, C2, ... so they do not clash with UTDeck's P items.

## Status and order (2026-12-04, updated the same evening)

| Item | State | Needed for |
|---|---|---|
| **C1** the system compositor leaks GPU memory on every screen capture session | **fixed in giuliac-ut** (`mir-android2-platform-0003`, `mir1-0006`, in the image of 2026-12-04); see Outcome below | anything that captures the screen: UTCapture, `mirscreencast`, screenshots through Mir. After roughly 30 to 60 captures the phone had to be restarted |
| C2 `adb shell 'command'` gets no static TLS setting | **fixed in giuliac-ut** (`patches/environment/0001`) | any libhybris program run with `adb shell 'command'` (tests, scripts); UTCapture works around it |
| C3 Lomiri's own socket gives black captures | for reference, no change asked | explains why captures must use `/run/mir_socket` |
| C4 Mir's Android client loses the format of a YUV buffer | for reference, found in M2; UTCapture works around it | any client that allocates a YUV buffer through Mir and imports it into EGL |
| C5 nothing outside Lomiri can read the shell's orientation | open, small; a request | UTCapture turning its picture by itself when an app is in landscape (today: `--rotate`) |

## Outcome (2026-12-04)

The port fixed C1 and C2 the same day. The analysis, the patches, the live tests and the boot check are
in giuliac-ut's `docs/utcapture-port-items.md` (the copy of this document, with a "Done in
giuliac-ut" section); this copy is not updated past this summary.

- **C1:** cause A confirmed (`mir-android2-platform-0003` keys the EGLImage cache by display). Cause B
  was B2: the session's GL context was left current on an IPC thread, so the driver never destroyed
  it; `mir1-0006` makes it current only while a capture runs. The compositor now holds at most two
  sessions' worth of depth buffers and context memory, and its `egl_image` memory stays the same to the
  byte.
- **C2:** `/etc/environment` sets the static TLS tunable for every PAM session (adb, ssh).
- **Checked from UTCapture** (after the image was installed, 22:32): `adb shell` has
  `GLIBC_TUNABLES=glibc.rtld.optional_static_tls=4096`; `leak_test.sh 8 normal full term kill query` (40
  sessions) left `egl_image` at 56,934,400 bytes throughout and `renderbuffer`, `gl` and `command` at
  most two sessions' worth; every session started.
- Both patches still have to go to UBports (giuliac-ut's `docs/stage7-sharing.md` lists them). Until
  then every other Halium device on Ubuntu Touch 24.04 leaks as described below (cause A is in
  mir-android2-platform, which they all use).

## C1. The system compositor leaks GPU memory on every screen capture session

### What is seen

Every screencast session on `/run/mir_socket` (`lomiri-system-compositor`) leaves GPU memory behind in
the compositor, however the session ends (normally, SIGTERM, SIGKILL), and `mirscreencast --query` is a
full session too. The memory is never given back. After enough sessions every new capture fails:

```
$ GLIBC_TUNABLES=glibc.rtld.optional_static_tls=4096000 mirscreencast -m /run/mir_socket --query
Failed to obtain buffer stream from screencast
```

The server's error, read through `libmirclient`'s `mir_screencast_get_error_message`:

```
Error processing request: Could not create egl context: EGL_BAD_ALLOC (0x3003)
Internal error details: ./src/platform/graphics/egl_resources.cpp(35): Throw in function EGLContextStore
```

Only a restart of the compositor (in practice, of the phone) helps. Seen twice on 2026-12-04: after
roughly 50 to 60 sessions on the first boot (mostly 1080x2374 and 320x704), after 30 on the second (12 of
them full size). That points to a memory limit rather than a count.

### How to see it (no root)

The Adreno driver publishes each process's GPU memory in `/sys/class/kgsl/kgsl/proc/PID/`, readable by
every user: `kernel`, `gpumem_mapped`, `imported_mem`, and by type in `memtype/`. The compositor's own
`/proc/PID/fd` and `smaps` are root-only; these counters are enough.

`tools/phone-debug/screencast-leak-test.sh` (copied from UTCapture's `spikes/m1/leak_test.sh`) runs
batches of sessions and reads the counters around them:

```
adb push tools/phone-debug/screencast-leak-test.sh /home/phablet/
adb shell 'bash ~/screencast-leak-test.sh 5 normal full'
```

It stops at the first refused session: a refused session leaks nothing, so without that check a test on
an exhausted compositor looks like a fix (it happened once while writing this).

### Measured (2026-12-04, Ace 5, second boot)

The compositor's GPU memory by type, right after boot and after 30 sessions (15 at 320x704, 3 at
1080x2374, 12 at full size 1264x2780, including 6 `--query`), when captures started to fail:

| `memtype/` | At boot (21:05) | After 30 sessions (21:15) | Growth | Per session |
|---|---|---|---|---|
| `egl_image` | 56.9 MB | 469.7 MB | +412.8 MB | **13.8 MB**, whatever the capture size |
| `renderbuffer` | not listed (0) | 111.2 MB | +111.2 MB | **follows the capture size** (below) |
| `gl` | 1.6 MB | 35.3 MB | +33.8 MB | 1.1 MB |
| `command` | 0.6 MB | 14.4 MB | +13.7 MB | 0.46 MB |
| `egl_surface` | 43.0 MB | 43.0 MB | none | |
| `imported_mem` (not a memtype) | 43.0 MB | 43.0 MB | none | |

`VmRSS` rose from 61 to 96 MB, `VmSize` from 800 to 968 MB; the thread count stayed at 13.

How each line fits:
- **`renderbuffer`**: each session's `ScreencastDisplayBuffer` makes a `GL_DEPTH_COMPONENT16` renderbuffer
  of the capture size (2 bytes a pixel). Expected for these 30 sessions: 12 x 7.03 MB (full size) +
  3 x 5.13 MB (1080x2374) + 15 x 0.45 MB (320x704) = 106.5 MB; measured 111.2 MB (with padding). The
  first boot's single-session readings agree: about 9.8 MB of `kernel` per full-size session against
  2.9 MB at 320x704, a difference close to the depth buffers' 6.6 MB.
- **`egl_image`**: 13.8 MB a session, whatever the capture size, close to one full-screen RGBA buffer
  (1264 x 2780 x 4 = 14.06 MB): one of the buffers being composited (Lomiri's frames; the system
  compositor composites the nested Lomiri). See cause A.
- **`gl`, `command`**: per-context state; if the session's EGL context were really destroyed, these
  would be freed. See cause B.
- **`imported_mem` flat**: no new client buffers. Lomiri's three frame buffers (3 x 14 MB) are mapped once.

Earlier single readings (first boot, `kernel` counter): 3 frames and 600 frames at full size leak the
same, so the leak is **per session, not per frame**. A long-lived session is safe.

### Cause A, certain: the Android buffer keeps one EGLImage per GL context

`mir-android2-platform`, `src/platforms/android/server/buffer.cpp` (`out/mir-android2-platform-build/src/`
here), `mga::Buffer::do_bind`:

```cpp
DispContextPair current { eglGetCurrentDisplay(), eglGetCurrentContext() };
...
auto it = egl_image_map.find(current);
if (it == egl_image_map.end())
{
    image = egl_extensions->eglCreateImageKHR(current.first, EGL_NO_CONTEXT,
                EGL_NATIVE_BUFFER_ANDROID, native_buffer->anwb(), image_attrs);
    ...
    egl_image_map[current] = image;
}
```

`buffer.h`: `typedef std::pair<EGLDisplay, EGLContext> DispContextPair; std::map<DispContextPair,EGLImageKHR> egl_image_map;`
The images are destroyed only in `mga::Buffer::~Buffer()`.

Each screencast session makes a new EGL context (below), and its renderer binds every buffer it
composites. So every long-lived buffer (Lomiri's frames) gains one more EGLImage per session, kept until
the buffer dies, which for Lomiri's frame buffers is never. The map also keeps the handles of destroyed
contexts.

An EGLImage belongs to the display, not to a context (`EGL_KHR_image_base`: it can be bound in any
context of that display; it is created here with `EGL_NO_CONTEXT`). Keying the map by `EGLDisplay` alone
gives one image per buffer and display, however many contexts bind it.

### Cause B, to confirm: the session's GL objects and context are not freed

`mir1` (Mir 1.8.3, `out/mir1-build/src/` here):

- `src/server/compositor/compositing_screencast.cpp`: `create_session` allocates the buffers and a
  `ScreencastSessionContext`, which builds a `ScreencastDisplayBuffer` and a renderer
  (`db_compositor_factory.create_compositor_for(*display_buffer)`). `destroy_session` erases the
  `shared_ptr` from `session_contexts`. Session ids are capped at `max_screencast_sessions` = 100
  ("Too many screencast sessions!").
- `src/server/compositor/screencast_display_buffer.cpp`: the constructor takes
  `as_context_source(&display)->create_gl_context()` and creates a texture, the depth renderbuffer and an
  FBO. The destructor does `make_current()`, resets the three, `release_current()`. Then the context
  itself is destroyed (`std::unique_ptr` member).
- mir-android2-platform `src/platforms/android/server/display.cpp`: `create_gl_context()` returns a
  `PbufferGLContext` **shared with the display's own context** (`eglCreateContext(..., shared_gl_context.egl_context, ...)`,
  `gl_context.cpp`). Textures and renderbuffers live in that share group, which lives as long as the
  compositor: anything not explicitly deleted stays.
- `src/renderers/gl/renderer.cpp`: `~Renderer()` calls `render_target.ensure_current()` before its
  programs and texture cache are freed.
- `ScreencastSessionContext::capture()` composites and returns without releasing the context, so the
  session's context stays current on the IPC thread that last captured.

On paper the teardown is complete, yet the depth renderbuffers and the per-context `gl` and `command`
memory stay. Two explanations fit, to tell apart first:

- **B1: the session object is never destroyed.** Something else holds the `ScreencastSessionContext`'s
  `shared_ptr` (`session(id)` hands out copies; the scene keeps a `register_compositor(this)` entry until
  the destructor). Then neither `~ScreencastDisplayBuffer` nor the context's destructor runs. 100 sessions
  would end in "Too many screencast sessions!", but memory runs out first (30 to 60).
- **B2: the objects are deleted but not freed.** For example the context's destruction is deferred
  because it is still current on another thread, or the driver frees deleted objects only at a later
  flush in that context.

How to tell: a log line (or a breakpoint) in `~ScreencastSessionContext` and `~ScreencastDisplayBuffer`,
and `eglGetError()` after `eglDestroyContext` in `EGLContextStore`'s destructor
(`src/platform/graphics/egl_resources.cpp`). Then run the leak test.

### Proposed fixes

| Patch | Change | Expected effect |
|---|---|---|
| `mir-android2-platform-0003` | `mga::Buffer`: key `egl_image_map` by `EGLDisplay` only | `egl_image` flat (cause A). Small, safe: EGLImages are display-level objects |
| `mir1-0006` (after B1/B2 is known) | B1: find and drop the extra reference. B2: release the context at the end of `ScreencastSessionContext::capture()` (`display_buffer->release_current()`), and make the teardown order explicit (renderer, then display buffer's GL objects with the context current, release, destroy) | `renderbuffer`, `gl` and `command` flat |

**Done when** `screencast-leak-test.sh 20 normal full` (40 sessions, 20 at full size) shows the four
memtypes flat (within a few hundred kB) and captures still work afterwards, and a 10-minute UTCapture
stream still works (UTCapture's `pc/utcapture --stamp` plus `spikes/m1/latency.py`). Then upstream: both
patches to UBports (`mir-android-platform`, and Mir 1.8 in `packaging/mir1`).

### What UTCapture does meanwhile

- One capture session per stream; the screen size is asked once per boot and cached (a `--query` is a
  full session).
- When the compositor refuses, it tells the user to restart the phone.
- Its next version (M2) keeps one capture session open for the whole boot and serves every stream from
  it, which avoids the leak after the first session. That does not help other programs that capture
  the screen, so C1 is still needed.

## C2. `adb shell 'command'` gets no static TLS setting

```
$ adb shell 'mirscreencast -m /run/user/32011/mir_socket_trusted -n 1 --stdout' >/dev/null
ERROR: Failed to load hybris linker for Android SDK version 29:
/usr/lib/aarch64-linux-gnu/libhybris/linker/q.so: cannot allocate memory in static TLS block
```

The static TLS reservation libhybris needs (`GLIBC_TUNABLES=glibc.rtld.optional_static_tls=4096`) is
set for systemd's system and user managers and for login shells (`/etc/profile.d/hybris-static-tls.sh`
from lxc-android-config, and the port's own copies; stage 2, stage 7 item 3). A command run with
`adb shell 'command'` goes through `adbd-pam-session` without a login shell, so it reads neither and
every libhybris program fails as above (checked 2026-12-04: `GLIBC_TUNABLES` is empty there,
`/etc/environment` has only `PATH`).

UTCapture sets the tunable itself (it used 4096000 from an earlier note; 4096 is what the system uses),
so this is not needed for UTCapture. A fix would help every adb-driven test: set it in the PAM
environment of `adbd-pam-session` (`pam_env`, e.g. `/etc/environment` or an `environment.d` file it
reads), which also covers what lxc-android-config does for login shells. Small; upstream it belongs to
lxc-android-config or adbd's packaging.

## C3. For reference: Lomiri's own socket gives black captures

`mirscreencast` on `/run/user/32011/mir_socket_trusted` (Lomiri's socket) succeeds but every pixel is 0.
Lomiri runs nested inside `lomiri-system-compositor` (`MIR_SERVER_HOST_SOCKET=/run/mir_socket` in Lomiri's
environment), and only the system compositor's capture shows the screen. `/run/mir_socket` is
`srwxrwxrwx`, so any user can capture through it. No change asked; noted because UBports' screencasting
guide and the earlier notes name the other socket. Whether a capture through the system compositor
should be open to every local user is a policy question for the port.

## C4. For reference: Mir's Android client loses the format of a YUV buffer

Found in UTCapture's M2 (`docs/m2/01-gpu-path.md`). A buffer allocated with
`mir_extension_android_buffer`'s `allocate_buffer_android_sync` in a YUV format (here Qualcomm's
`HAL_PIXEL_FORMAT_YCbCr_420_SP_VENUS`, 0x7FA30C04) is allocated correctly by the server (the native
handle has the format, the right stride and size), but the client-side `mcla::Buffer` is made with
`mga::to_mir_format(native_pf)`, which has no YUV formats, so the buffer's `ANativeWindowBuffer` says
format 0 (`hal_pixel_format()` also returns 0), and `eglCreateImageKHR(EGL_NATIVE_BUFFER_ANDROID)` fails
with `EGL_BAD_PARAMETER`. (`mir-android2-platform`, `src/platforms/android/client/android_client_buffer_factory.cpp`,
`create_buffer(package, native_pf, usage)`.)

UTCapture writes the format into the `ANativeWindowBuffer` itself (after checking the struct's width
and height), so no change is needed for it. A fix would keep the HAL format in `mcla::Buffer` for
buffers allocated through the extension. Small; only worth doing alongside other work there.

## C5. Nothing outside Lomiri can read the shell's orientation

Found in UTCapture's M2 (`docs/m2/03-device-support.md`). The system compositor's output is always
portrait (Mir reports orientation 0) and Lomiri turns its own picture, so a capture of an app in
landscape arrives sideways. UTCapture can turn it on the GPU (`--rotate 90` / `270`), but has to be
told by the user, because it cannot find out:

- Lomiri's D-Bus objects (`com.lomiri.Shell` and below) have no orientation.
- The accelerometer is not the answer: it ignores the rotation lock and apps that fix their
  orientation.
- giuliac-ut's `qtmir-0004` already brings the shell's angle (Shell.qml's orientation) into qtmir
  (`shellOrientationAngle` on the Mir object) and on to Xwayland, but not further.

Asked: publish the angle where a phablet process can read it and be told of changes, for example a
read-only `Orientation` property (0, 90, 180, 270, clockwise from the panel) with
`PropertiesChanged` on `com.lomiri.Shell` on the session bus, set wherever `qtmir-0004` gets it. Then
UTCapture follows it (turning the picture, and restarting the encoder at the new size when it
changes between portrait and landscape). Upstream it would belong in Lomiri.

## For reference: the hardware video encoder

No action needed for the camera (it records through Android's `c2.qti` encoders). For other programs:
`/dev/video33` (`msm_vidc_encoder`) supports only imported DMABUF buffers on both queues (no MMAP,
EXPBUF or USERPTR), so GStreamer's `v4l2h264enc` cannot use it, and GStreamer also limits it to 29 fps
because it probes frame intervals only at 8192x8192. Allocating from `/dev/dma_heap/system` (readable by
everyone) and importing works for `phablet`: H.264 and HEVC at over 500 fps at 1080x2376. Details:
UTCapture's `docs/m0/02-encoder.md`.
