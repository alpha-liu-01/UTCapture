#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# Reads spikes/m2/pacing.qml's frame counter from a recording (any file ffmpeg reads) and prints how
# far it moved between captured frames. With content at the panel's 120 Hz and captures at 60 fps,
# every step should be 2; steps of 1 and 3 are judder (a capture landed on the wrong side of the
# content's frame boundary).
#   pacing.py FILE [--rotate DEG]
import collections
import subprocess
import sys

path = sys.argv[1]
probe = subprocess.run(['ffprobe', '-v', 'error', '-select_streams', 'v:0', '-show_entries', 'stream=width,height',
                        '-of', 'csv=p=0', path], capture_output=True, text=True).stdout
w, h = next(tuple(map(int, l.split(','))) for l in probe.splitlines() if l.count(',') == 1)
ff = subprocess.Popen(['ffmpeg', '-v', 'error', '-i', path, '-vf', f'crop={w}:2:0:{h // 2}', '-pix_fmt', 'gray',
                       '-fps_mode', 'passthrough', '-f', 'rawvideo', '-'], stdout=subprocess.PIPE)
values = []
while True:
    row = ff.stdout.read(w * 2)
    if len(row) < w * 2:
        break
    v = 0
    for i in range(8):
        v = (v << 1) | (1 if row[int((i + 0.5) * w / 8)] >= 128 else 0)
    values.append(v)
steps = collections.Counter((b - a) % 256 for a, b in zip(values, values[1:]))
n = sum(steps.values())
print(f'{len(values)} frames; counter steps between captured frames:')
for s, c in sorted(steps.items()):
    print(f'  {s:3d}: {c:6d}  ({100 * c / n:5.1f}%)')
# Runs: where judder happens (steps other than the most common one), as frame positions.
common = steps.most_common(1)[0][0]
odd = [i for i, (a, b) in enumerate(zip(values, values[1:])) if (b - a) % 256 != common]
if odd:
    print(f'other steps at frames {odd[:20]}{" ..." if len(odd) > 20 else ""}')
