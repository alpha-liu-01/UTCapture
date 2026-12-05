#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Sound and picture sync in a recording of spikes/m4/avsync.qml (a white flash and a beep once a
second).

    avsync.py RECORDING          the offset of each beep from its flash, and how it changes over time
    avsync.py --make-beep FILE   writes the 50 ms, 1 kHz beep the app plays (48 kHz mono WAV)

Flashes: frames whose middle row turns bright (their timestamps). Beeps: where the sound's level
rises past a threshold (sample position, from the track's first timestamp). Offset = beep - flash;
positive means the sound comes late.
"""
import math
import statistics
import struct
import subprocess
import sys
import wave


def make_beep(path):
    with wave.open(path, 'wb') as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(48000)
        n = 2400  # 50 ms
        w.writeframes(b''.join(struct.pack('<h', int(20000 * math.sin(2 * math.pi * 1000 * i / 48000)))
                               for i in range(n)))


def flashes(path):
    """Times (s) at which the picture turns white."""
    probe = subprocess.run(['ffprobe', '-v', 'error', '-select_streams', 'v:0', '-show_entries',
                            'stream=width,height', '-of', 'csv=p=0', path], capture_output=True, text=True).stdout
    w, h = next(tuple(map(int, l.split(','))) for l in probe.splitlines() if l.count(',') == 1)
    # Frame timestamps and the middle row's mean luma, in one pass.
    p = subprocess.Popen(['ffmpeg', '-v', 'info', '-i', path, '-map', '0:v:0', '-vf',
                          f'crop={w}:2:0:{h // 2},showinfo', '-pix_fmt', 'gray', '-fps_mode', 'passthrough',
                          '-f', 'rawvideo', '-'], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    out, err = p.communicate()
    times = [float(l.split('pts_time:')[1].split()[0]) for l in err.decode().splitlines() if 'pts_time:' in l]
    size = w * 2
    rows = [out[i * size:(i + 1) * size] for i in range(len(out) // size)]
    bright = [sum(r) / len(r) > 128 for r in rows]
    onsets = [times[i] for i in range(1, min(len(times), len(bright))) if bright[i] and not bright[i - 1]]
    return onsets, times


def beeps(path):
    """Times (s) at which a beep starts, on the recording's timeline."""
    probe = subprocess.run(['ffprobe', '-v', 'error', '-select_streams', 'a:0', '-show_entries',
                            'packet=pts_time', '-read_intervals', '%+#1', '-of', 'csv=p=0', path],
                           capture_output=True, text=True).stdout.split()
    start = float(probe[0]) if probe else 0.0
    raw = subprocess.run(['ffmpeg', '-v', 'error', '-i', path, '-map', '0:a:0', '-f', 's16le', '-ac', '1',
                          '-ar', '48000', '-'], capture_output=True).stdout
    n = len(raw) // 2
    a = struct.unpack(f'<{n}h', raw[:n * 2])
    onsets, i, block = [], 0, 48  # 1 ms blocks
    quiet = True
    while i + block <= n:
        level = max(abs(x) for x in a[i:i + block])
        if quiet and level > 2000:
            onsets.append(start + i / 48000)
            quiet = False
            i += 48000 // 4  # one beep a second: skip its tail
            continue
        if level < 500:
            quiet = True
        i += block
    return onsets


def main():
    if sys.argv[1:2] == ['--make-beep']:
        make_beep(sys.argv[2])
        return
    path = sys.argv[1]
    fl, frame_times = flashes(path)
    bp = beeps(path)
    pairs = []
    for f in fl:
        near = [b for b in bp if abs(b - f) < 0.4]
        if near:
            b = min(near, key=lambda b: abs(b - f))
            pairs.append((f, (b - f) * 1000))
    print(f'{len(frame_times)} frames, {len(fl)} flashes, {len(bp)} beeps, {len(pairs)} pairs')
    if not pairs:
        return
    offs = [o for _, o in pairs]
    print(f'offset beep - flash: median {statistics.median(offs):+.1f} ms, min {min(offs):+.1f}, '
          f'max {max(offs):+.1f}, stdev {statistics.pstdev(offs):.1f}')
    # Drift: least squares slope of the offset over time, and per-minute medians.
    t = [f for f, _ in pairs]
    mt, mo = statistics.mean(t), statistics.mean(offs)
    var = sum((x - mt) ** 2 for x in t)
    slope = sum((x - mt) * (y - mo) for x, y in zip(t, offs)) / var if var else 0
    print(f'drift: {slope * 60:+.2f} ms per minute over {t[-1] - t[0]:.0f} s')
    minutes = {}
    for f, o in pairs:
        minutes.setdefault(int(f // 60), []).append(o)
    print('median per minute: ' + ', '.join(f'{m}: {statistics.median(v):+.1f}' for m, v in sorted(minutes.items())))


if __name__ == '__main__':
    main()
