#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""UTCapture phone server, version 0.1 (milestone M1).

    mirscreencast (RGBA) -> GStreamer: rawvideoparse, videoconvert (NV12) -> appsink
    -> V4L2 hardware encoder with DMA-heap buffers (v4l2enc.py)
    -> appsrc -> h264parse / h265parse -> mpegtsmux -> tcpserversink

Any MPEG-TS player can connect: ffplay, mpv, VLC, OBS "Media Source".

Needs GStreamer's Python bindings (typelibs and overrides); pc/utcapture sets GI_TYPELIB_PATH and
PYTHONPATH to copies unpacked in ~/utcapture. See docs/m1/.
"""
import argparse
import collections
import os
import re
import signal
import subprocess
import sys
import threading
import time

import gi
gi.require_version('Gst', '1.0')
gi.require_version('GstApp', '1.0')
gi.require_version('GstVideo', '1.0')
from gi.repository import Gio, GLib, Gst, GstApp, GstVideo  # noqa: E402

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from v4l2enc import Encoder  # noqa: E402

VERSION = '0.1.0'
MIR_SOCKET = '/run/mir_socket'  # the system compositor; Lomiri's own socket gives black frames
TLS_FIX = 'glibc.rtld.optional_static_tls=4096000'

# Measurement stamp: 48 bits (16-bit frame number, 32-bit wall clock in ms) as 16x16 blocks of luma
# in the top-left corner. Read back by spikes/m1/latency.py on the PC.
STAMP_BITS, STAMP_BLOCK = 48, 16


def log(*a):
    print('[utcapture]', *a, file=sys.stderr, flush=True)


def mir_env():
    env = dict(os.environ)
    tun = env.get('GLIBC_TUNABLES')
    env['GLIBC_TUNABLES'] = f'{tun}:{TLS_FIX}' if tun else TLS_FIX
    return env


SCREEN_CACHE = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'screen.cache')


def query_screen():
    """(width, height, refresh) of the screen, cached per boot.

    Every screencast session, including mirscreencast --query, leaks GPU memory in the system
    compositor on the Ace 5 (docs/m1/03-compositor-failure.md), so ask only once per boot.
    """
    try:
        with open('/proc/sys/kernel/random/boot_id') as f:
            boot = f.read().strip()
    except OSError:
        boot = None
    try:
        with open(SCREEN_CACHE) as f:
            cached = f.read().split()
        if boot and len(cached) == 4 and cached[0] == boot:
            return int(cached[1]), int(cached[2]), int(cached[3])
    except (OSError, ValueError):
        pass
    w, h, rate = _query_screen()
    if boot:
        try:
            with open(SCREEN_CACHE, 'w') as f:
                f.write(f'{boot} {w} {h} {rate}\n')
        except OSError:
            pass
    return w, h, rate


def _query_screen():
    r = subprocess.run(['mirscreencast', '-m', MIR_SOCKET, '--query'], env=mir_env(),
                       capture_output=True, text=True, timeout=10)
    out = r.stdout
    size = re.search(r'Output size: (\d+)x(\d+)', out)
    rate = re.search(r'Capture rate \(Hz\): (\d+)', out)
    if not size:
        msg = (out + r.stderr).strip()
        hint = ''
        if 'Failed to obtain buffer stream' in msg:
            # Seen on the OnePlus Ace 5 after many capture sessions: the system compositor can no
            # longer create the EGL context a screencast needs (EGL_BAD_ALLOC). See docs/m1/.
            hint = ('\nThe system compositor refused to start a screen capture. On some phones this '
                    'happens after many captures; restarting the phone fixes it.')
        log(f'cannot capture the screen through {MIR_SOCKET}: {msg}{hint}')
        raise SystemExit(1)
    return int(size[1]), int(size[2]), int(rate[1]) if rate else 60


def parse_size(spec, sw, sh):
    """'full', a width ('1080') or 'WxH'. Keeps the aspect ratio for a width; sizes are made even."""
    if spec == 'full':
        w, h = sw, sh
    elif 'x' in spec:
        w, h = (int(v) for v in spec.split('x'))
    else:
        w = int(spec)
        h = round(sh * w / sw)
    return w - w % 2, h - h % 2


def backlight_on():
    try:
        for d in os.listdir('/sys/class/backlight'):
            with open(f'/sys/class/backlight/{d}/brightness') as f:
                if int(f.read().strip() or 0) > 0:
                    return True
        return False
    except OSError:
        return None


class DisplayKeeper:
    """Keeps the screen on while streaming (a screen that is off captures as black)."""

    def __init__(self):
        self.cookie = None
        self.bus = None
        try:
            self.bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
            r = self.bus.call_sync('com.canonical.Unity.Screen', '/com/canonical/Unity/Screen',
                                   'com.canonical.Unity.Screen', 'keepDisplayOn', None,
                                   GLib.VariantType('(i)'), Gio.DBusCallFlags.NONE, 2000, None)
            self.cookie = r.unpack()[0]
            log(f'keeping the screen on (request {self.cookie})')
        except GLib.Error as e:
            log(f'cannot keep the screen on: {e.message}')

    def release(self):
        if self.cookie is None:
            return
        try:
            self.bus.call_sync('com.canonical.Unity.Screen', '/com/canonical/Unity/Screen',
                               'com.canonical.Unity.Screen', 'removeDisplayOnRequest',
                               GLib.Variant('(i)', (self.cookie,)), None, Gio.DBusCallFlags.NONE,
                               2000, None)
        except GLib.Error:
            pass
        self.cookie = None


class Server:
    def __init__(self, a):
        self.a = a
        if a.source == 'test':
            sw, sh, refresh = 1264, 2780, 120  # no screen needed; size defaults like the Ace 5
        else:
            sw, sh, refresh = query_screen()
        self.screen = (sw, sh)
        self.w, self.h = parse_size(a.size, sw, sh)
        self.cap_interval = max(1, round(refresh / a.fps))
        log(f'UTCapture server {VERSION}; screen {sw}x{sh} at {refresh} Hz; '
            f'capturing {self.w}x{self.h}, every {self.cap_interval} refresh(es)')

        self.stop_event = threading.Event()
        self.times = collections.deque()  # (monotonic ns, wall s) per captured frame, in order
        self.stats = dict(captured=0, encoded=0, dropped=0, bytes=0, clients=0)
        self.frame_no = 0
        self.timing = collections.defaultdict(list)  # stage -> [ms], with --timing
        self.t_in = {}  # ts_us -> (capture ns, pulled ns, queued ns)

        self.enc = Encoder(self.w, self.h, fps=a.fps, bitrate=a.bitrate, codec=a.codec,
                           gop_seconds=a.gop, log=log)
        self._build_output()
        self._build_capture()

    # ---- output: appsrc -> parser -> MPEG-TS -> TCP ----

    def _build_output(self):
        a = self.a
        caps = 'video/x-h264' if a.codec == 'h264' else 'video/x-h265'
        parser = 'h264parse' if a.codec == 'h264' else 'h265parse'
        self.out = Gst.parse_launch(
            f'appsrc name=src is-live=true format=time do-timestamp=false '
            f'caps="{caps},stream-format=byte-stream,alignment=au" '
            f'! {parser} config-interval=-1 ! '
            + (f'mpegtsmux alignment={a.ts_alignment} latency=0 ' if a.container == 'ts' else 'identity ') +
            f'! tcpserversink name=sink host={a.listen} port={a.port} sync=false '
            f'sync-method=next-keyframe recover-policy=keyframe')
        self.appsrc = self.out.get_by_name('src')
        sink = self.out.get_by_name('sink')
        self.pushed = collections.deque()  # push times waiting for their first bytes at the TCP sink
        if a.timing:
            sink.get_static_pad('sink').add_probe(Gst.PadProbeType.BUFFER, self._on_sink)
        sink.connect('client-added', self._client_added)
        sink.connect('client-socket-removed', self._client_removed)
        self.out.get_bus().add_signal_watch()
        self.out.get_bus().connect('message', self._bus_message)

    def _on_sink(self, pad, info):
        # First data reaching the TCP sink after a frame was pushed: how long the muxer held it.
        now = time.monotonic_ns()
        while self.pushed:
            self.timing['pushed->tcp'].append((now - self.pushed.popleft()) / 1e6)
        return Gst.PadProbeReturn.OK

    def _client_added(self, sink, client):
        self.stats['clients'] += 1
        log(f'viewer connected ({self.stats["clients"]} now)')
        self.enc.request_keyframe()

    def _client_removed(self, sink, socket):
        self.stats['clients'] = max(0, self.stats['clients'] - 1)
        log(f'viewer left ({self.stats["clients"]} now)')

    # ---- capture: mirscreencast -> NV12 -> appsink ----

    def _build_capture(self):
        a = self.a
        if a.source == 'test':
            # Same path as the screen, from a moving test pattern (works without mirscreencast).
            self.mir = None
            self.cap = Gst.parse_launch(
                f'videotestsrc is-live=true pattern=ball '
                f'! video/x-raw,format=RGBA,width={self.w},height={self.h},framerate={a.fps}/1 '
                f'! identity name=parse ! queue max-size-buffers=2 max-size-bytes=0 max-size-time=0 '
                f'! videoconvert n-threads=1 ! video/x-raw,format=NV12 '
                f'! appsink name=raw sync=false max-buffers=2 drop=false')
            self.cap.get_by_name('parse').get_static_pad('src').add_probe(
                Gst.PadProbeType.BUFFER, self._on_captured)
            self.appsink = self.cap.get_by_name('raw')
            self.cap.get_bus().add_signal_watch()
            self.cap.get_bus().connect('message', self._bus_message)
            return
        args = ['mirscreencast', '-m', MIR_SOCKET, '--stdout', '--cap-interval', str(self.cap_interval)]
        if (self.w, self.h) != self.screen:
            args += ['-s', str(self.w), str(self.h)]
        self.mir = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                    env=mir_env(), pass_fds=())
        fd = self.mir.stdout.fileno()
        self.cap = Gst.parse_launch(
            f'fdsrc fd={fd} blocksize={self.w * self.h * 4} '
            f'! rawvideoparse name=parse format=rgba width={self.w} height={self.h} framerate={a.fps}/1 '
            f'! queue max-size-buffers=2 max-size-bytes=0 max-size-time=0 '
            f'! videoconvert n-threads=1 ! video/x-raw,format=NV12 '
            f'! appsink name=raw sync=false max-buffers=2 drop=false')
        self.cap.get_by_name('parse').get_static_pad('src').add_probe(
            Gst.PadProbeType.BUFFER, self._on_captured)
        self.appsink = self.cap.get_by_name('raw')
        self.cap.get_bus().add_signal_watch()
        self.cap.get_bus().connect('message', self._bus_message)

    def _on_captured(self, pad, info):
        # The moment a whole frame has arrived from mirscreencast: the frame's capture time.
        self.times.append((time.monotonic_ns(), time.time()))
        self.stats['captured'] += 1
        return Gst.PadProbeReturn.OK

    def _stamp(self, wall):
        n = self.frame_no & 0xffff
        ms = int(wall * 1000) & 0xffffffff
        bits = (n << 32) | ms
        line = bytearray(STAMP_BITS * STAMP_BLOCK)
        for i in range(STAMP_BITS):
            v = 235 if (bits >> (STAMP_BITS - 1 - i)) & 1 else 16
            line[i * STAMP_BLOCK:(i + 1) * STAMP_BLOCK] = bytes([v]) * STAMP_BLOCK

        def draw(m, stride):
            for r in range(STAMP_BLOCK):
                m[r * stride:r * stride + len(line)] = line
        return draw

    # ---- threads ----

    def _feed(self):
        """appsink -> encoder."""
        base = 0
        info = None
        while not self.stop_event.is_set():
            sample = self.appsink.try_pull_sample(Gst.SECOND // 2)
            if sample is None:
                if self.appsink.is_eos():
                    break
                continue
            if info is None:
                info = GstVideo.VideoInfo.new_from_caps(sample.get_caps())
            mono, wall = self.times.popleft() if self.times else (time.monotonic_ns(), time.time())
            if not base:
                base = self.out.get_base_time()
            ts_us = max(0, (mono - base) // 1000)  # running time of the output pipeline
            pulled = time.monotonic_ns()
            buf = sample.get_buffer()
            ok, m = buf.map(Gst.MapFlags.READ)
            if not ok:
                continue
            try:
                stamp = self._stamp(wall) if self.a.stamp else None
                if self.enc.put(m.data, info.stride[0], info.offset[1], ts_us, stamp):
                    self.frame_no += 1
                    if self.a.timing:
                        self.t_in[ts_us] = (mono, pulled, time.monotonic_ns())
                else:
                    self.stats['dropped'] += 1
            finally:
                buf.unmap(m)

    def _drain(self):
        """encoder -> appsrc."""
        frame = int(Gst.SECOND / self.a.fps)
        while True:
            r = self.enc.get(timeout=0.5)
            if r is None:
                break
            if r == ():
                continue
            data, ts_us, key = r
            t = self.t_in.pop(ts_us, None) if self.a.timing else None
            if t:
                now = time.monotonic_ns()
                self.timing['capture->converted'].append((t[1] - t[0]) / 1e6)
                self.timing['converted->queued'].append((t[2] - t[1]) / 1e6)
                self.timing['queued->coded'].append((now - t[2]) / 1e6)
            buf = Gst.Buffer.new_wrapped(data)
            buf.pts = buf.dts = ts_us * 1000
            buf.duration = frame
            if not key:
                buf.set_flags(Gst.BufferFlags.DELTA_UNIT)
            if self.a.timing:
                self.pushed.append(time.monotonic_ns())
            self.appsrc.emit('push-buffer', buf)
            self.stats['encoded'] += 1
            self.stats['bytes'] += len(data)
        self.appsrc.emit('end-of-stream')

    def _report(self):
        last = dict(self.stats)
        t0 = time.monotonic()
        while not self.stop_event.wait(self.a.stats_interval):
            t = time.monotonic()
            s = dict(self.stats)
            dt = t - t0
            log(f'capture {(s["captured"] - last["captured"]) / dt:5.1f} fps, '
                f'encode {(s["encoded"] - last["encoded"]) / dt:5.1f} fps, '
                f'{(s["bytes"] - last["bytes"]) * 8 / dt / 1e6:5.1f} Mbit/s, '
                f'dropped {s["dropped"]}, viewers {s["clients"]}')
            last, t0 = s, t
            if self.a.timing and self.timing:
                parts = []
                for k in ('capture->converted', 'converted->queued', 'queued->coded', 'pushed->tcp'):
                    v = sorted(self.timing.get(k) or [0])
                    parts.append(f'{k} {v[len(v) // 2]:.1f}')
                log('median ms: ' + ', '.join(parts))
                self.timing.clear()

    def _bus_message(self, bus, msg):
        if msg.type == Gst.MessageType.ERROR:
            err, dbg = msg.parse_error()
            log(f'error from {msg.src.get_name()}: {err.message} ({dbg})')
            self.loop.quit()
        elif msg.type == Gst.MessageType.WARNING:
            w, _ = msg.parse_warning()
            log(f'warning from {msg.src.get_name()}: {w.message}')

    def _watch_stdin(self):
        # pc/utcapture keeps our stdin open; when the adb connection goes away, stop.
        try:
            while sys.stdin.buffer.read(1):
                pass
        except (OSError, ValueError):
            pass
        log('connection to the PC closed')
        GLib.idle_add(self.loop.quit)

    def run(self):
        self.loop = GLib.MainLoop()
        for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, s, self.loop.quit)
        if backlight_on() is False:
            log('the screen is off: it captures as black until you turn it on')
        keeper = DisplayKeeper()

        self.out.set_state(Gst.State.PLAYING)  # binds the TCP port
        self.cap.set_state(Gst.State.PLAYING)
        threads = [threading.Thread(target=f, daemon=True)
                   for f in (self._feed, self._drain, self._report)]
        for t in threads:
            t.start()
        if self.a.exit_on_stdin_eof:
            threading.Thread(target=self._watch_stdin, daemon=True).start()
        print(f'READY port={self.a.port} size={self.w}x{self.h} codec={self.a.codec}', flush=True)
        try:
            self.loop.run()
        finally:
            log('stopping')
            self.stop_event.set()
            if self.mir:
                self.mir.terminate()
            self.cap.set_state(Gst.State.NULL)
            threads[0].join(2)
            try:
                self.enc.stop()
            except OSError:
                pass
            threads[1].join(2)
            self.out.set_state(Gst.State.NULL)
            self.enc.close()
            keeper.release()
            try:
                if self.mir:
                    self.mir.wait(2)
            except subprocess.TimeoutExpired:
                self.mir.kill()
            log(f'done: {self.stats["captured"]} frames captured, {self.stats["encoded"]} encoded, '
                f'{self.stats["dropped"]} dropped')


def main():
    ap = argparse.ArgumentParser(description='UTCapture phone server')
    ap.add_argument('--size', default='1080', help="'full', a width (keeps the aspect ratio) or WxH")
    ap.add_argument('--fps', type=int, default=60)
    ap.add_argument('--bitrate', type=float, default=16, help='Mbit/s')
    ap.add_argument('--codec', choices=['h264', 'hevc'], default='h264')
    ap.add_argument('--gop', type=float, default=1.0, help='seconds between keyframes')
    ap.add_argument('--listen', default='127.0.0.1', help='0.0.0.0 to accept viewers over Wi-Fi')
    ap.add_argument('--port', type=int, default=27183)
    ap.add_argument('--stamp', action='store_true', help='draw a measurement stamp (latency tests)')
    ap.add_argument('--stats-interval', type=float, default=2.0)
    ap.add_argument('--source', choices=['screen', 'test'], default='screen',
                    help='the screen, or a moving test pattern (tests without screen capture)')
    ap.add_argument('--container', choices=['ts', 'raw'], default='ts',
                    help='MPEG-TS (default) or the raw H.264/HEVC stream (tests)')
    ap.add_argument('--ts-alignment', type=int, default=0,
                    help='MPEG-TS packets per write: 0 sends each frame at once (lowest delay), 7 suits UDP')
    ap.add_argument('--timing', action='store_true', help='log how long each stage takes')
    ap.add_argument('--exit-on-stdin-eof', action='store_true')
    a = ap.parse_args()
    a.bitrate = int(a.bitrate * 1_000_000)
    Gst.init(None)
    Server(a).run()


if __name__ == '__main__':
    main()
