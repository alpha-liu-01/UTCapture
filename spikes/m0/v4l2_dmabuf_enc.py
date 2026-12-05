#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""M0 spike: drive a V4L2 stateful H.264/HEVC encoder with DMABUF buffers on both queues.

Qualcomm's downstream msm_vidc driver (as on the OnePlus Ace 5) supports neither MMAP, EXPBUF nor
USERPTR, so GStreamer's v4l2h264enc cannot use it. Android's Codec2 allocates buffers from a DMA heap
and imports them; this script does the same with /dev/dma_heap/system.

Input: raw NV12 frames on stdin (--input -), or a generated test pattern.
Output: H.264 / HEVC Annex B byte stream to a file or stdout.

Standard library only, so it runs on a stock Ubuntu Touch phone.
"""
import argparse
import errno
import fcntl
import mmap
import os
import select
import struct
import sys
import time

# ---- ioctl helpers (Linux, 64-bit) ------------------------------------------------------------

def _IOC(d, t, nr, size):
    return (d << 30) | (size << 16) | (ord(t) << 8) | nr

def _IOW(t, nr, size):
    return _IOC(1, t, nr, size)

def _IOWR(t, nr, size):
    return _IOC(3, t, nr, size)

FMT_SIZE = 208          # struct v4l2_format
REQBUFS_SIZE = 20       # struct v4l2_requestbuffers
BUF_SIZE = 88           # struct v4l2_buffer
PLANE_SIZE = 64         # struct v4l2_plane
PARM_SIZE = 204         # struct v4l2_streamparm
CTRL_SIZE = 8           # struct v4l2_control
ENC_CMD_SIZE = 40       # struct v4l2_encoder_cmd

VIDIOC_G_FMT = _IOWR('V', 4, FMT_SIZE)
VIDIOC_S_FMT = _IOWR('V', 5, FMT_SIZE)
VIDIOC_REQBUFS = _IOWR('V', 8, REQBUFS_SIZE)
VIDIOC_QBUF = _IOWR('V', 15, BUF_SIZE)
VIDIOC_DQBUF = _IOWR('V', 17, BUF_SIZE)
VIDIOC_STREAMON = _IOW('V', 18, 4)
VIDIOC_STREAMOFF = _IOW('V', 19, 4)
VIDIOC_S_PARM = _IOWR('V', 22, PARM_SIZE)
VIDIOC_S_CTRL = _IOWR('V', 28, CTRL_SIZE)
VIDIOC_ENCODER_CMD = _IOWR('V', 77, ENC_CMD_SIZE)

DMA_HEAP_IOCTL_ALLOC = _IOWR('H', 0, 24)
DMA_BUF_IOCTL_SYNC = _IOW('b', 0, 8)
DMA_BUF_SYNC_READ, DMA_BUF_SYNC_WRITE, DMA_BUF_SYNC_END = 1, 2, 4

CAPTURE_MPLANE, OUTPUT_MPLANE = 9, 10
MEMORY_DMABUF = 4
BUF_FLAG_LAST = 0x00100000
BUF_FLAG_KEYFRAME = 0x00000008
ENC_CMD_STOP = 1

CID_BITRATE_MODE = 0x009909ce   # 0 VBR, 1 CBR
CID_BITRATE = 0x009909cf
CID_GOP_SIZE = 0x009909cb
CID_B_FRAMES = 0x009909ca
CID_H264_PROFILE = 0x00990a6b   # 4 = high
CID_H264_LEVEL = 0x00990a67     # 15 = 5.1

def fourcc(s):
    return struct.unpack('<I', s.encode())[0]

def ioctl(fd, req, buf):
    fcntl.ioctl(fd, req, buf, True)
    return buf

def align(v, a):
    return (v + a - 1) // a * a

# ---- V4L2 structures ---------------------------------------------------------------------------

def fmt_mplane(buftype, width, height, pixfmt, sizeimage=0):
    b = bytearray(FMT_SIZE)
    struct.pack_into('<I', b, 0, buftype)
    # struct v4l2_pix_format_mplane at offset 8 (union is 8-aligned)
    struct.pack_into('<IIIII', b, 8, width, height, pixfmt, 1, 0)  # field = NONE
    struct.pack_into('<I', b, 8 + 20, sizeimage)  # plane_fmt[0].sizeimage
    b[8 + 180] = 1  # num_planes
    return b

def parse_fmt(b):
    w, h, pf = struct.unpack_from('<III', b, 8)
    sizeimage, bpl = struct.unpack_from('<II', b, 8 + 20)
    nplanes = b[8 + 180]
    return dict(width=w, height=h, pixfmt=struct.pack('<I', pf).decode(errors='replace'),
                sizeimage=sizeimage, bytesperline=bpl, num_planes=nplanes)

def reqbufs(fd, buftype, count):
    b = bytearray(REQBUFS_SIZE)
    struct.pack_into('<III', b, 0, count, buftype, MEMORY_DMABUF)
    ioctl(fd, VIDIOC_REQBUFS, b)
    return struct.unpack_from('<I', b, 0)[0]

class Buf:
    """One single-plane V4L2 buffer backed by a dma-heap allocation."""
    def __init__(self, heap_fd, index, buftype, size):
        a = bytearray(24)
        struct.pack_into('<QIIQ', a, 0, size, 0, os.O_RDWR | os.O_CLOEXEC, 0)
        ioctl(heap_fd, DMA_HEAP_IOCTL_ALLOC, a)
        self.fd = struct.unpack_from('<I', a, 8)[0]
        self.size = size
        self.index = index
        self.type = buftype
        self.map = mmap.mmap(self.fd, size, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE)
        self.plane = bytearray(PLANE_SIZE)
        self.v4l2 = bytearray(BUF_SIZE)

    def sync(self, flags):
        ioctl(self.fd, DMA_BUF_IOCTL_SYNC, bytearray(struct.pack('<Q', flags)))

    def queue(self, vfd, bytesused=0, ts_us=0):
        p = self.plane
        p[:] = bytes(PLANE_SIZE)
        struct.pack_into('<IIi', p, 0, bytesused, self.size, 0)
        struct.pack_into('<i', p, 8, self.fd)  # m.fd
        b = self.v4l2
        b[:] = bytes(BUF_SIZE)
        struct.pack_into('<II', b, 0, self.index, self.type)
        struct.pack_into('<qq', b, 24, ts_us // 1_000_000, ts_us % 1_000_000)
        struct.pack_into('<I', b, 60, MEMORY_DMABUF)
        pbuf = (ctypes_addr(p))
        struct.pack_into('<Q', b, 64, pbuf)
        struct.pack_into('<I', b, 72, 1)  # length = number of planes
        ioctl(vfd, VIDIOC_QBUF, b)

def ctypes_addr(buf):
    import ctypes
    return ctypes.addressof((ctypes.c_char * len(buf)).from_buffer(buf))

def dqbuf(vfd, buftype):
    """Returns (index, bytesused, data_offset, flags, ts_us) or None if nothing ready."""
    import ctypes
    plane = bytearray(PLANE_SIZE)
    b = bytearray(BUF_SIZE)
    struct.pack_into('<II', b, 0, 0, buftype)
    struct.pack_into('<I', b, 60, MEMORY_DMABUF)
    struct.pack_into('<Q', b, 64, ctypes_addr(plane))
    struct.pack_into('<I', b, 72, 1)
    try:
        fcntl.ioctl(vfd, VIDIOC_DQBUF, b, True)
    except OSError as e:
        if e.errno in (errno.EAGAIN, errno.EPIPE):
            return None
        raise
    index, _, _, flags = struct.unpack_from('<IIII', b, 0)
    sec, usec = struct.unpack_from('<qq', b, 24)
    bytesused, _ = struct.unpack_from('<II', plane, 0)
    data_offset = struct.unpack_from('<I', plane, 16)[0]
    return index, bytesused, data_offset, flags, sec * 1_000_000 + usec

def s_ctrl(fd, cid, value, name):
    b = bytearray(struct.pack('<Ii', cid, value))
    try:
        ioctl(fd, VIDIOC_S_CTRL, b)
        log(f'control {name} = {value}')
    except OSError as e:
        log(f'control {name} = {value} failed: {e}')

def log(*a):
    print(*a, file=sys.stderr, flush=True)

# ---- test pattern --------------------------------------------------------------------------------

def make_pattern(width, height, stride, uv_offset, frame):
    """NV12: luma gradient that scrolls, plus a white bar that moves across."""
    y = bytearray(stride * height)
    bar_x = (frame * 8) % max(1, width - 64)
    for row in range(height):
        v = (row + frame * 4) & 0xff
        line = bytearray([v]) * width
        line[bar_x:bar_x + 64] = b'\xeb' * 64
        y[row * stride:row * stride + width] = line
    uv = bytes([128]) * (stride * (height // 2))
    return y, uv_offset, uv

# ---- main ----------------------------------------------------------------------------------------

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--device', default='/dev/video33')
    ap.add_argument('--heap', default='/dev/dma_heap/system')
    ap.add_argument('--codec', choices=['H264', 'HEVC'], default='H264')
    ap.add_argument('--width', type=int, default=1280)
    ap.add_argument('--height', type=int, default=720)
    ap.add_argument('--fps', type=int, default=60)
    ap.add_argument('--bitrate', type=int, default=8_000_000)
    ap.add_argument('--frames', type=int, default=300)
    ap.add_argument('--input', help="raw NV12 frames (tightly packed, width x height) from file or '-'")
    ap.add_argument('--output', default='-')
    ap.add_argument('--out-bufs', type=int, default=8)
    ap.add_argument('--cap-bufs', type=int, default=8)
    args = ap.parse_args()

    vfd = os.open(args.device, os.O_RDWR | os.O_NONBLOCK)
    heap = os.open(args.heap, os.O_RDONLY | os.O_CLOEXEC)
    W, H = args.width, args.height

    # Coded format first, then raw format (stateful encoder spec order).
    f = ioctl(vfd, VIDIOC_S_FMT, fmt_mplane(CAPTURE_MPLANE, W, H, fourcc(args.codec), 4 * 1024 * 1024))
    log('capture S_FMT ->', parse_fmt(f))
    f = ioctl(vfd, VIDIOC_S_FMT, fmt_mplane(OUTPUT_MPLANE, W, H, fourcc('NV12')))
    out_fmt = parse_fmt(f)
    log('output  S_FMT ->', out_fmt)
    cap_fmt = parse_fmt(ioctl(vfd, VIDIOC_G_FMT, fmt_mplane(CAPTURE_MPLANE, 0, 0, 0)))
    log('capture G_FMT ->', cap_fmt)

    parm = bytearray(PARM_SIZE)
    struct.pack_into('<I', parm, 0, OUTPUT_MPLANE)
    struct.pack_into('<II', parm, 4 + 8, 1, args.fps)  # timeperframe = 1/fps
    try:
        ioctl(vfd, VIDIOC_S_PARM, parm)
        log('S_PARM fps ->', struct.unpack_from('<II', parm, 12))
    except OSError as e:
        log('S_PARM failed:', e)

    s_ctrl(vfd, CID_BITRATE_MODE, 0, 'bitrate_mode(VBR)')
    s_ctrl(vfd, CID_BITRATE, args.bitrate, 'bitrate')
    s_ctrl(vfd, CID_GOP_SIZE, args.fps * 2, 'gop_size')
    s_ctrl(vfd, CID_B_FRAMES, 0, 'b_frames')
    if args.codec == 'H264':
        s_ctrl(vfd, CID_H264_PROFILE, 4, 'h264_profile(high)')

    n_out = reqbufs(vfd, OUTPUT_MPLANE, args.out_bufs)
    n_cap = reqbufs(vfd, CAPTURE_MPLANE, args.cap_bufs)
    log(f'buffers: output {n_out}, capture {n_cap}')
    outs = [Buf(heap, i, OUTPUT_MPLANE, out_fmt['sizeimage']) for i in range(n_out)]
    caps = [Buf(heap, i, CAPTURE_MPLANE, cap_fmt['sizeimage']) for i in range(n_cap)]
    for c in caps:
        c.queue(vfd)

    ioctl(vfd, VIDIOC_STREAMON, bytearray(struct.pack('<I', OUTPUT_MPLANE)))
    ioctl(vfd, VIDIOC_STREAMON, bytearray(struct.pack('<I', CAPTURE_MPLANE)))

    stride = out_fmt['bytesperline'] or W
    # Qualcomm NV12: UV plane follows the luma plane padded to 32 lines (venus alignment).
    uv_offset = stride * align(H, 32)
    src = None
    if args.input:
        src = sys.stdin.buffer if args.input == '-' else open(args.input, 'rb')
    out = sys.stdout.buffer if args.output == '-' else open(args.output, 'wb')

    free_out = list(range(n_out))
    queued = 0
    encoded = 0
    total_bytes = 0
    keyframes = 0
    eos_sent = False
    t0 = time.monotonic()
    frame_period_us = 1_000_000 // args.fps
    poller = select.poll()
    poller.register(vfd, select.POLLIN | select.POLLOUT | select.POLLPRI)
    in_frame = W * H * 3 // 2

    while True:
        # Feed input.
        while free_out and queued < args.frames and not eos_sent:
            i = free_out.pop()
            b = outs[i]
            b.sync(DMA_BUF_SYNC_WRITE)
            if src:
                raw = src.read(in_frame)
                if len(raw) < in_frame:
                    free_out.append(i)
                    b.sync(DMA_BUF_SYNC_WRITE | DMA_BUF_SYNC_END)
                    args.frames = queued
                    break
                if stride == W:
                    b.map[0:W * H] = raw[:W * H]
                    b.map[uv_offset:uv_offset + W * H // 2] = raw[W * H:]
                else:
                    mv = memoryview(raw)
                    for row in range(H):
                        b.map[row * stride:row * stride + W] = mv[row * W:(row + 1) * W]
                    for row in range(H // 2):
                        o = uv_offset + row * stride
                        s = W * H + row * W
                        b.map[o:o + W] = mv[s:s + W]
            else:
                y, uvo, uv = make_pattern(W, H, stride, uv_offset, queued)
                b.map[0:len(y)] = y
                b.map[uvo:uvo + len(uv)] = uv
            b.sync(DMA_BUF_SYNC_WRITE | DMA_BUF_SYNC_END)
            b.queue(vfd, bytesused=out_fmt['sizeimage'], ts_us=queued * frame_period_us)
            queued += 1
        if queued >= args.frames and not eos_sent:
            cmd = bytearray(ENC_CMD_SIZE)
            struct.pack_into('<I', cmd, 0, ENC_CMD_STOP)
            try:
                ioctl(vfd, VIDIOC_ENCODER_CMD, cmd)
                log('ENCODER_CMD STOP sent')
            except OSError as e:
                log('ENCODER_CMD STOP failed:', e)
            eos_sent = True

        ev = poller.poll(2000)
        if not ev:
            log('timeout waiting for the encoder')
            break
        # Reclaim input buffers.
        while True:
            r = dqbuf(vfd, OUTPUT_MPLANE)
            if r is None:
                break
            free_out.append(r[0])
        # Collect output.
        last = False
        while True:
            r = dqbuf(vfd, CAPTURE_MPLANE)
            if r is None:
                break
            idx, used, off, flags, ts = r
            c = caps[idx]
            if used > off:
                c.sync(DMA_BUF_SYNC_READ)
                out.write(c.map[off:used])
                c.sync(DMA_BUF_SYNC_READ | DMA_BUF_SYNC_END)
                encoded += 1
                total_bytes += used - off
                if flags & BUF_FLAG_KEYFRAME:
                    keyframes += 1
            if flags & BUF_FLAG_LAST:
                last = True
                break
            c.queue(vfd)
        if last:
            break

    dt = time.monotonic() - t0
    out.flush()
    for t in (OUTPUT_MPLANE, CAPTURE_MPLANE):
        try:
            ioctl(vfd, VIDIOC_STREAMOFF, bytearray(struct.pack('<I', t)))
        except OSError:
            pass
    log(f'done: queued {queued}, encoded packets {encoded}, keyframes {keyframes}, '
        f'{total_bytes / 1e6:.2f} MB in {dt:.2f} s ({encoded / dt:.1f} packets/s, '
        f'{total_bytes * 8 / dt / 1e6:.2f} Mbit/s)')

if __name__ == '__main__':
    main()
