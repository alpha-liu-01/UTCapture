#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""M1: measure delay and lost frames of a running UTCapture stream.

Start the stream with the measurement stamp:   pc/utcapture --stamp --no-display
then run:                                       spikes/m1/latency.py --seconds 30

The phone server draws, into every frame, 48 blocks of 16x16 pixels in the top-left corner: a 16-bit
frame number and the phone's wall clock (ms, 32 bits) at the moment the frame arrived from mirscreencast.
This script decodes the stream with ffmpeg, reads the blocks back, and compares with this PC's clock.
The clock difference between phone and PC is measured over adb first.

Measured: capture (frame read from mirscreencast) -> conversion -> encoding -> MPEG-TS -> TCP ->
decoding on the PC. Not measured: compositor to mirscreencast, and showing the picture on the PC.
"""
import argparse
import statistics
import subprocess
import sys
import time

BITS, BLOCK = 48, 16


def clock_offset_ms(adb, samples=40):
    """phone clock - PC clock, in ms, from the round trip with the smallest delay."""
    p = subprocess.Popen(adb + ['shell', 'while read x; do date +%s%N; done'], stdin=subprocess.PIPE,
                         stdout=subprocess.PIPE, text=True, bufsize=1)
    best = None
    try:
        for _ in range(samples):
            t0 = time.time_ns()
            p.stdin.write('x\n')
            p.stdin.flush()
            phone = int(p.stdout.readline())
            t1 = time.time_ns()
            rtt = t1 - t0
            if best is None or rtt < best[0]:
                best = (rtt, phone - (t0 + t1) // 2)
            time.sleep(0.02)
    finally:
        p.stdin.close()
        p.terminate()
    return best[1] / 1e6, best[0] / 1e6


def decode(row):
    bits = 0
    for i in range(BITS):
        v = row[i * BLOCK + BLOCK // 2]
        bits = (bits << 1) | (1 if v >= 128 else 0)
    return bits >> 32, bits & 0xffffffff


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--url', default='tcp://127.0.0.1:27183')
    ap.add_argument('--seconds', type=float, default=30)
    ap.add_argument('-s', '--serial')
    ap.add_argument('--format', help="ffmpeg input format, e.g. h264 for a raw stream")
    a = ap.parse_args()
    adb = ['adb'] + (['-s', a.serial] if a.serial else [])

    offset, rtt = clock_offset_ms(adb)
    print(f'clock: phone - PC = {offset:+.1f} ms (best adb round trip {rtt:.1f} ms, '
          f'so +-{rtt / 2:.1f} ms)')

    w = BITS * BLOCK
    ff = subprocess.Popen(
        ['ffmpeg', '-hide_banner', '-loglevel', 'error', '-flags', 'low_delay',
         '-probesize', '32', '-analyzeduration', '0', '-threads', '1']
        + (['-f', a.format] if a.format else []) + ['-i', a.url,
         '-vf', f'crop={w}:{BLOCK}:0:0', '-pix_fmt', 'gray', '-fps_mode', 'passthrough', '-flush_packets', '1', '-f', 'rawvideo', '-'],
        stdout=subprocess.PIPE)
    frame_bytes = w * BLOCK
    lat, gaps, bad, last_n, received = [], 0, 0, None, 0
    arrivals, captures = [], []
    end = time.monotonic() + a.seconds
    try:
        while time.monotonic() < end:
            data = ff.stdout.read(frame_bytes)
            if len(data) < frame_bytes:
                break
            pc_ms = time.time_ns() / 1e6
            received += 1
            n, ms32 = decode(data[(BLOCK // 2) * w:(BLOCK // 2 + 1) * w])
            # Rebuild the full phone time from its low 32 bits, near the expected value.
            expect = pc_ms + offset
            full = ms32 + round((expect - ms32) / 2**32) * 2**32
            d = pc_ms - (full - offset)
            if not -50 < d < 10_000:
                bad += 1
                continue
            lat.append(d)
            arrivals.append(pc_ms)
            captures.append(full)
            if last_n is not None:
                step = (n - last_n) & 0xffff
                if step > 1:
                    gaps += step - 1
            last_n = n
    finally:
        ff.terminate()

    if not lat:
        sys.exit('no stamped frames read: is the server running with --stamp?')
    lat.sort()
    q = lambda p: lat[min(len(lat) - 1, int(p * len(lat)))]
    span = (arrivals[-1] - arrivals[0]) / 1000 if len(arrivals) > 1 else 0
    iv = [b - c for b, c in zip(arrivals[1:], arrivals)]
    print(f'frames: {received} read, {len(lat)} with a valid stamp, {bad} unreadable, '
          f'{gaps} missing (gaps in frame numbers)')
    if span:
        print(f'rate: {(len(arrivals) - 1) / span:.1f} fps over {span:.1f} s; '
              f'interval between frames: median {statistics.median(iv):.1f} ms, max {max(iv):.1f} ms')
        # How regularly the phone captured (its stamps have millisecond resolution).
        civ = sorted(b - c for b, c in zip(captures[1:], captures))
        cq = lambda p: civ[min(len(civ) - 1, int(p * len(civ)))]
        print(f'capture intervals on the phone: p1 {cq(0.01):.0f}, p5 {cq(0.05):.0f}, median {cq(0.5):.0f}, '
              f'p95 {cq(0.95):.0f}, p99 {cq(0.99):.0f}, max {civ[-1]:.0f} ms')
    print(f'delay (capture to decoded on PC): min {lat[0]:.1f}, median {q(0.5):.1f}, '
          f'p95 {q(0.95):.1f}, max {lat[-1]:.1f} ms')
    print(f'(the first 1 s included: {sum(1 for x in lat if x > 200)} frames over 200 ms)')


if __name__ == '__main__':
    main()
