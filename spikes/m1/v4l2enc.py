# SPDX-License-Identifier: GPL-3.0-or-later
"""V4L2 stateful encoder (H.264 / HEVC) using DMA-heap buffers on both queues.

Qualcomm's downstream msm_vidc driver supports neither MMAP, EXPBUF nor USERPTR, so GStreamer's
v4l2h264enc cannot use it (docs/m0/02-encoder.md). Like Android's Codec2, we allocate the buffers from a
DMA heap and import them.

Standard library only. Linux, 64-bit.
"""
import ctypes
import errno
import fcntl
import mmap
import os
import select
import struct


def _IOC(d, t, nr, size):
    return (d << 30) | (size << 16) | (ord(t) << 8) | nr


def _IOW(t, nr, size):
    return _IOC(1, t, nr, size)


def _IOWR(t, nr, size):
    return _IOC(3, t, nr, size)


_FMT_SIZE, _REQBUFS_SIZE, _BUF_SIZE, _PLANE_SIZE = 208, 20, 88, 64
_PARM_SIZE, _CTRL_SIZE, _ENC_CMD_SIZE = 204, 8, 40

VIDIOC_G_FMT = _IOWR('V', 4, _FMT_SIZE)
VIDIOC_S_FMT = _IOWR('V', 5, _FMT_SIZE)
VIDIOC_REQBUFS = _IOWR('V', 8, _REQBUFS_SIZE)
VIDIOC_QBUF = _IOWR('V', 15, _BUF_SIZE)
VIDIOC_DQBUF = _IOWR('V', 17, _BUF_SIZE)
VIDIOC_STREAMON = _IOW('V', 18, 4)
VIDIOC_STREAMOFF = _IOW('V', 19, 4)
VIDIOC_S_PARM = _IOWR('V', 22, _PARM_SIZE)
VIDIOC_S_CTRL = _IOWR('V', 28, _CTRL_SIZE)
VIDIOC_ENCODER_CMD = _IOWR('V', 77, _ENC_CMD_SIZE)

DMA_HEAP_IOCTL_ALLOC = _IOWR('H', 0, 24)
DMA_BUF_IOCTL_SYNC = _IOW('b', 0, 8)
_SYNC_READ, _SYNC_WRITE, _SYNC_END = 1, 2, 4

CAPTURE_MPLANE, OUTPUT_MPLANE = 9, 10
MEMORY_DMABUF = 4
BUF_FLAG_KEYFRAME = 0x00000008
BUF_FLAG_LAST = 0x00100000
ENC_CMD_STOP = 1

CID_GOP_SIZE = 0x009909cb
CID_B_FRAMES = 0x009909ca
CID_BITRATE_MODE = 0x009909ce   # 0 VBR, 1 CBR
CID_BITRATE = 0x009909cf
CID_FORCE_KEY_FRAME = 0x009909e5
CID_H264_PROFILE = 0x00990a6b   # 4 = high
CID_HEVC_PROFILE = 0x00990b67   # 0 = main

CODECS = {'h264': 'H264', 'hevc': 'HEVC'}


def _fourcc(s):
    return struct.unpack('<I', s.encode())[0]


def _ioctl(fd, req, buf):
    fcntl.ioctl(fd, req, buf, True)
    return buf


def _addr(buf):
    return ctypes.addressof((ctypes.c_char * len(buf)).from_buffer(buf))


def _align(v, a):
    return (v + a - 1) // a * a


def _fmt(buftype, width, height, pixfmt, sizeimage=0):
    b = bytearray(_FMT_SIZE)
    struct.pack_into('<I', b, 0, buftype)
    struct.pack_into('<IIIII', b, 8, width, height, pixfmt, 1, 0)
    struct.pack_into('<I', b, 8 + 20, sizeimage)
    b[8 + 180] = 1
    return b


def _parse_fmt(b):
    w, h, pf = struct.unpack_from('<III', b, 8)
    sizeimage, bpl = struct.unpack_from('<II', b, 8 + 20)
    return dict(width=w, height=h, pixfmt=struct.pack('<I', pf).decode(errors='replace'),
                sizeimage=sizeimage, bytesperline=bpl)


class _Buf:
    """One single-plane V4L2 buffer backed by a DMA-heap allocation, mapped for the CPU."""

    def __init__(self, heap_fd, index, buftype, size):
        a = bytearray(24)
        struct.pack_into('<QIIQ', a, 0, size, 0, os.O_RDWR | os.O_CLOEXEC, 0)
        _ioctl(heap_fd, DMA_HEAP_IOCTL_ALLOC, a)
        self.fd = struct.unpack_from('<I', a, 8)[0]
        self.size, self.index, self.type = size, index, buftype
        self.map = mmap.mmap(self.fd, size, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE)
        self._plane = bytearray(_PLANE_SIZE)
        self._v4l2 = bytearray(_BUF_SIZE)

    def sync(self, write, end):
        flags = (_SYNC_WRITE if write else _SYNC_READ) | (_SYNC_END if end else 0)
        _ioctl(self.fd, DMA_BUF_IOCTL_SYNC, bytearray(struct.pack('<Q', flags)))

    def queue(self, vfd, bytesused=0, ts_us=0):
        p, b = self._plane, self._v4l2
        p[:] = bytes(_PLANE_SIZE)
        struct.pack_into('<II', p, 0, bytesused, self.size)
        struct.pack_into('<i', p, 8, self.fd)
        b[:] = bytes(_BUF_SIZE)
        struct.pack_into('<II', b, 0, self.index, self.type)
        struct.pack_into('<qq', b, 24, ts_us // 1_000_000, ts_us % 1_000_000)
        struct.pack_into('<I', b, 60, MEMORY_DMABUF)
        struct.pack_into('<Q', b, 64, _addr(p))
        struct.pack_into('<I', b, 72, 1)
        _ioctl(vfd, VIDIOC_QBUF, b)

    def close(self):
        self.map.close()
        os.close(self.fd)


def _dqbuf(vfd, buftype):
    """(index, bytesused, data_offset, flags, ts_us), or None if nothing is ready."""
    plane = bytearray(_PLANE_SIZE)
    b = bytearray(_BUF_SIZE)
    struct.pack_into('<II', b, 0, 0, buftype)
    struct.pack_into('<I', b, 60, MEMORY_DMABUF)
    struct.pack_into('<Q', b, 64, _addr(plane))
    struct.pack_into('<I', b, 72, 1)
    try:
        fcntl.ioctl(vfd, VIDIOC_DQBUF, b, True)
    except OSError as e:
        if e.errno in (errno.EAGAIN, errno.EPIPE):
            return None
        raise
    index, _, _, flags = struct.unpack_from('<IIII', b, 0)
    sec, usec = struct.unpack_from('<qq', b, 24)
    bytesused = struct.unpack_from('<I', plane, 0)[0]
    data_offset = struct.unpack_from('<I', plane, 16)[0]
    return index, bytesused, data_offset, flags, sec * 1_000_000 + usec


class Encoder:
    """Feed NV12 frames with put(), collect coded frames with get().

    put() and get() may run in different threads: put() only touches the raw (OUTPUT) queue and
    get() only the coded (CAPTURE) queue.
    """

    def __init__(self, width, height, fps=60, bitrate=16_000_000, codec='h264', gop_seconds=1,
                 device='/dev/video33', heap='/dev/dma_heap/system', n_raw=6, n_coded=8, log=print):
        self.width, self.height, self.codec = width, height, codec
        self.log = log
        self.vfd = os.open(device, os.O_RDWR | os.O_NONBLOCK)
        heap_fd = os.open(heap, os.O_RDONLY | os.O_CLOEXEC)
        try:
            _ioctl(self.vfd, VIDIOC_S_FMT, _fmt(CAPTURE_MPLANE, width, height,
                                                 _fourcc(CODECS[codec]), 4 * 1024 * 1024))
            raw = _parse_fmt(_ioctl(self.vfd, VIDIOC_S_FMT,
                                    _fmt(OUTPUT_MPLANE, width, height, _fourcc('NV12'))))
            coded = _parse_fmt(_ioctl(self.vfd, VIDIOC_G_FMT, _fmt(CAPTURE_MPLANE, 0, 0, 0)))
            if (raw['width'], raw['height']) != (width, height):
                raise OSError(f'encoder refused {width}x{height}, offered {raw["width"]}x{raw["height"]}')
            self.stride = raw['bytesperline'] or width
            # Qualcomm NV12: the colour plane follows the luma plane padded to 32 lines.
            self.uv_offset = self.stride * _align(height, 32)
            self.raw_size = raw['sizeimage']

            parm = bytearray(_PARM_SIZE)
            struct.pack_into('<I', parm, 0, OUTPUT_MPLANE)
            struct.pack_into('<II', parm, 12, 1, fps)
            _ioctl(self.vfd, VIDIOC_S_PARM, parm)
            self._ctrl(CID_BITRATE_MODE, 0)
            self._ctrl(CID_BITRATE, bitrate)
            self._ctrl(CID_GOP_SIZE, max(1, int(fps * gop_seconds)))
            self._ctrl(CID_B_FRAMES, 0)
            if codec == 'h264':
                self._ctrl(CID_H264_PROFILE, 4)

            n_raw = self._reqbufs(OUTPUT_MPLANE, n_raw)
            n_coded = self._reqbufs(CAPTURE_MPLANE, n_coded)
            self.raw = [_Buf(heap_fd, i, OUTPUT_MPLANE, self.raw_size) for i in range(n_raw)]
            self.coded = [_Buf(heap_fd, i, CAPTURE_MPLANE, coded['sizeimage']) for i in range(n_coded)]
        finally:
            os.close(heap_fd)
        for c in self.coded:
            c.queue(self.vfd)
        for t in (OUTPUT_MPLANE, CAPTURE_MPLANE):
            _ioctl(self.vfd, VIDIOC_STREAMON, bytearray(struct.pack('<I', t)))
        self.free_raw = list(range(len(self.raw)))
        self.eos = False
        log(f'encoder: {codec} {width}x{height} at {fps} fps, {bitrate / 1e6:.1f} Mbit/s, '
            f'stride {self.stride}, raw buffer {self.raw_size} bytes')

    def _ctrl(self, cid, value):
        try:
            _ioctl(self.vfd, VIDIOC_S_CTRL, bytearray(struct.pack('<Ii', cid, value)))
            return True
        except OSError as e:
            self.log(f'encoder: control {cid:#x}={value} refused: {e}')
            return False

    def _reqbufs(self, buftype, count):
        b = bytearray(_REQBUFS_SIZE)
        struct.pack_into('<III', b, 0, count, buftype, MEMORY_DMABUF)
        _ioctl(self.vfd, VIDIOC_REQBUFS, b)
        return struct.unpack_from('<I', b, 0)[0]

    def request_keyframe(self):
        return self._ctrl(CID_FORCE_KEY_FRAME, 1)

    def _reclaim_raw(self):
        while True:
            r = _dqbuf(self.vfd, OUTPUT_MPLANE)
            if r is None:
                return
            self.free_raw.append(r[0])

    def put(self, data, src_stride, src_uv_offset, ts_us, stamp=None, timeout=1.0):
        """Copy one NV12 frame (any stride) into a free raw buffer and queue it.

        stamp, if given, is called with (map, stride) to draw into the luma plane before queueing.
        Returns False if no buffer became free within the timeout (the frame is dropped).
        """
        self._reclaim_raw()
        if not self.free_raw:
            select.select([], [self.vfd], [], timeout)
            self._reclaim_raw()
            if not self.free_raw:
                return False
        b = self.raw[self.free_raw.pop()]
        W, H, S = self.width, self.height, self.stride
        mv = memoryview(data)
        b.sync(write=True, end=False)
        m = b.map
        if src_stride == S and src_uv_offset == self.uv_offset:
            n = min(len(mv), self.raw_size)
            m[0:n] = mv[0:n]
        else:
            for r in range(H):
                s = r * src_stride
                m[r * S:r * S + W] = mv[s:s + W]
            for r in range(H // 2):
                s = src_uv_offset + r * src_stride
                d = self.uv_offset + r * S
                m[d:d + W] = mv[s:s + W]
        if stamp:
            stamp(m, S)
        b.sync(write=True, end=True)
        b.queue(self.vfd, bytesused=self.raw_size, ts_us=ts_us)
        return True

    def stop(self):
        """Ask the encoder to drain; get() then returns the remaining frames and finally None."""
        cmd = bytearray(_ENC_CMD_SIZE)
        struct.pack_into('<I', cmd, 0, ENC_CMD_STOP)
        _ioctl(self.vfd, VIDIOC_ENCODER_CMD, cmd)

    def get(self, timeout=1.0):
        """Wait for one coded frame: (bytes, ts_us, keyframe), () on timeout, None at end of stream."""
        if self.eos:
            return None
        while True:
            r = _dqbuf(self.vfd, CAPTURE_MPLANE)
            if r is None:
                ready, _, _ = select.select([self.vfd], [], [], timeout)
                if not ready:
                    return ()
                continue
            idx, used, off, flags, ts = r
            c = self.coded[idx]
            data = b''
            if used > off:
                c.sync(write=False, end=False)
                data = c.map[off:used]
                c.sync(write=False, end=True)
            if flags & BUF_FLAG_LAST:
                self.eos = True
                return (data, ts, bool(flags & BUF_FLAG_KEYFRAME)) if data else None
            c.queue(self.vfd)
            if data:
                return data, ts, bool(flags & BUF_FLAG_KEYFRAME)

    def close(self):
        for t in (OUTPUT_MPLANE, CAPTURE_MPLANE):
            try:
                _ioctl(self.vfd, VIDIOC_STREAMOFF, bytearray(struct.pack('<I', t)))
            except OSError:
                pass
        for b in self.raw + self.coded:
            b.close()
        os.close(self.vfd)
