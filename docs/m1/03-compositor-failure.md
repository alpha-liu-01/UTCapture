# M1 stage 3: the system compositor leaks GPU memory per capture session

**Result: proven. Every screen capture session leaks GPU memory in `lomiri-system-compositor`, however
it ends. After roughly 50 to 60 sessions, new captures fail until the compositor restarts.** The leak is
per session, not per frame, and larger captures leak more. UTCapture now uses one session per stream; the
real fix belongs in the compositor (Mir 1.8).

**Update (2026-12-04, evening): fixed in the port.** giuliac-ut patched mir-android2-platform and Mir
1.8 the same day (cause A and cause B2 below); checked from UTCapture with `leak_test.sh` over 40
sessions. Other devices keep leaking until UBports takes the patches. See
[port-items-for-giuliac-ut.md](../port-items-for-giuliac-ut.md), Outcome.

## What happened

At 20:44 on 2026-12-04, after a day of tests (roughly 50 to 60 capture sessions in M0 and M1), every new
screen capture through `/run/mir_socket` failed:

```
$ mirscreencast -m /run/mir_socket --query
Failed to obtain buffer stream from screencast
```

at every size. Lomiri's own socket still accepted captures (black, as always). Asking Mir directly (Python
`ctypes` on `libmirclient.so.9`: `mir_screencast_create_sync`, then `mir_screencast_get_error_message`)
gave the reason:

```
Error processing request: Could not create egl context: EGL_BAD_ALLOC (0x3003)
Internal error details: ./src/platform/graphics/egl_resources.cpp(35): Throw in function EGLContextStore
```

Each screencast session makes its own EGL context inside the compositor, and it could no longer create
one. A reboot fixed it.

## How to see it without root

The Adreno driver publishes each process's GPU memory in `/sys/class/kgsl/kgsl/proc/PID/`, readable by
every user: `kernel`, `gpumem_mapped`, `imported_mem`, and a breakdown by type in `memtype/`. The
compositor's own files (`/proc/PID/fd`, smaps) are root-only, but these are enough.

[`spikes/m1/leak_test.sh`](../../spikes/m1/leak_test.sh) reads them around batches of sessions.

## Results (fresh boot, 2026-12-04 21:05)

Five sessions of each kind, 320x704 capture, 3 s pause before each reading:

| After 5 sessions that | GPU `kernel` | `gl` | `command` | `imported_mem` (frame buffers) |
| --- | --- | --- | --- | --- |
| end normally (`-n 3`) | +14.3 MB | +6.0 MB | +2.5 MB | unchanged (43 MB) |
| are stopped with SIGTERM | +8.8 MB | +3.6 MB | +1.6 MB | unchanged |
| are killed with SIGKILL | +14.8 MB | +6.0 MB | +2.7 MB | unchanged |
| are `--query` only | +48.5 MB | +6.0 MB | +2.2 MB | unchanged |

Single sessions at full size (1264x2780):

| Session | GPU `kernel` | `gl` | `command` |
| --- | --- | --- | --- |
| 3 frames | +9.8 MB | +1.2 MB | +0.5 MB |
| 600 frames | +9.8 MB | +1.2 MB | +0.5 MB |
| `--query` (three in a row) | +9.6 MB each | +1.2 MB each | +0.4 MB each |

Over the whole test, `VmSize` grew from 800 to 880 MB and `VmRSS` from 61 to 82 MB; the thread count
stayed at 13.

What this shows:

- **Every session leaks**, whether it ends normally, by SIGTERM or by SIGKILL. The frame buffers
  (`imported_mem`) are freed; what stays is GL state (`gl`, `command` buffers) and GPU kernel memory:
  what an EGL context and its render targets would hold.
- **Per session, not per frame:** 3 frames and 600 frames leak the same. A long-lived session is safe.
- **Size matters:** about 2.9 MB of `kernel` per session at 320x704, about 9.8 MB at full size.
- **`mirscreencast --query` is a full session** and leaks like one.

### Second boot: the breakdown by type, and the causes in the source

The same boot ran out after **30 sessions** (12 of them full size), against 50 to 60 smaller ones on the
first boot: the limit is memory, not a count. By memory type (`memtype/`), from boot to failure:

| Type | At boot | After 30 sessions | Per session |
| --- | --- | --- | --- |
| `egl_image` | 56.9 MB | 469.7 MB | 13.8 MB, any capture size (one full-screen RGBA buffer is 14.06 MB) |
| `renderbuffer` | 0 | 111.2 MB | the capture size x 2 bytes (expected 106.5 MB for these sessions) |
| `gl` | 1.6 MB | 35.3 MB | 1.1 MB |
| `command` | 0.6 MB | 14.4 MB | 0.46 MB |

Read in the source (giuliac-ut builds Mir 1.8.3 and mir-android2-platform itself):

- **Certain:** mir-android2-platform's `mga::Buffer::do_bind` caches one EGLImage per
  `(EGLDisplay, EGLContext)` and frees them only when the buffer dies. Each session has a new context, so
  each of Lomiri's long-lived frame buffers gains one more EGLImage per session (`egl_image`).
- **To confirm:** Mir's `ScreencastDisplayBuffer` makes a depth renderbuffer of the capture size and a
  context shared with the display's own; its destructor deletes them, yet `renderbuffer`, `gl` and
  `command` keep growing. Either the session object is never destroyed, or the deletion is deferred.

The analysis, the proposed patches and how to check them are in
[port-items-for-giuliac-ut.md](../port-items-for-giuliac-ut.md), item C1: the port (giuliac-ut) builds
both libraries and will fix it there.

A pitfall met here: a session the compositor refuses leaks nothing, so a test run on an exhausted
compositor looks like a fix. `leak_test.sh` now stops at the first refused session.

## What UTCapture does about it

- **The server asks for the screen size once per boot** (cached in `~/utcapture/screen.cache`, keyed by
  `/proc/sys/kernel/random/boot_id`). One stream now costs one session: measured +17 MB for the first
  stream after boot (query + session at 1080 wide) and +8 MB for the next.
- When the compositor refuses, the server says so and asks for a restart of the phone.
- **M2:** a phone-side process that keeps **one capture session for the whole boot** and serves every
  stream from it. With the Mir client API, an idle session costs nothing (no frames are captured until
  asked for).

## Upstream

Handed to the port (giuliac-ut, item C1 of [port-items-for-giuliac-ut.md](../port-items-for-giuliac-ut.md)),
which builds Mir 1.8 and mir-android2-platform; the patches go to UBports from there. Cause A is in
mir-android2-platform, so other Halium devices on Mir 1.8 probably leak the same way (not checked).
