# M0 stage 3: screen capture with mirscreencast

**Result: capture works for an ordinary user, but only through the system compositor's socket
`/run/mir_socket`.** Lomiri's own socket gives black frames. Capture is fast enough: 70 fps at full size,
more when scaled down on the GPU.

## The socket matters

| Socket | Owner | Result |
| --- | --- | --- |
| `/run/user/32011/mir_socket_trusted` | Lomiri (`phablet`) | `--query` works, but **every frame is zeros**, screen on or off |
| `/run/mir_socket` | `lomiri-system-compositor` (root, mode `srwxrwxrwx`) | **Real frames** |

Why: Lomiri runs *nested* inside `lomiri-system-compositor`. Lomiri's environment says so
(`MIR_SERVER_HOST_SOCKET=/run/mir_socket`). The system compositor is the one that puts pixels on the panel,
so it is the one to ask. Its socket is open to every user.

(screen-capture.md, written before this test, names the trusted socket; that is now known to be wrong.)

## Other facts

- The `GLIBC_TUNABLES=glibc.rtld.optional_static_tls=4096000` fix is still needed for every run.
- Format: **RGBA**, 1264x2780, display at 120 Hz. Checked visually: colours and orientation are correct,
  portrait, status bar on top.
- `-s W H` scales on the GPU before reading back, so smaller sizes cost less CPU.
- `--cap-interval 2` captures every second refresh: 60 fps on this 120 Hz screen.
- **Screen off means black frames** (backlight 0, all pixels zero). The server must keep the screen on while
  streaming, like scrcpy's `--stay-awake`. The system bus has `com.canonical.Unity.Screen` with
  `keepDisplayOn` / `removeDisplayOnRequest`, which looks like the right tool (not tested yet).
  `setScreenPowerMode("on", 0)` from adb returned `false` and did nothing.
- Mir 1.8 has no Wayland screen copy (`zwlr_screencopy` is not in `libmir1server`), so `mirscreencast`'s
  route (the Mir client screencast API) is the only one on Ubuntu Touch 24.04 today.

## Speed

240 frames to `wc -c` (just reading the pipe), static home screen, 120 Hz capture:

| Size | Time | Frame rate | Data rate |
| --- | --- | --- | --- |
| 1264x2780 (full) | 3.43 s | 70 fps | 984 MB/s |
| 1080x2376 (`-s`) | 3.12 s | 77 fps | 790 MB/s |
| 720x1584 (`-s`) | 2.21 s | 108 fps | 495 MB/s |

Most of the time is spent in the kernel (`sys` 2.4 s of 3.4 s at full size): moving 14 MB frames through a
pipe. Capturing inside the server process, through the Mir client library, removes that copy.
