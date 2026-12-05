#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# Lists a V4L2 device's controls (VIDIOC_QUERYCTRL with V4L2_CTRL_FLAG_NEXT_CTRL), with their range and
# current value, and the raw formats of its OUTPUT queue. Standard library only; run on the phone.
#   python3 v4l2_ctrls.py [/dev/video33]
import fcntl
import os
import struct
import sys

dev = sys.argv[1] if len(sys.argv) > 1 else '/dev/video33'


def iowr(t, nr, size):
    return (3 << 30) | (size << 16) | (ord(t) << 8) | nr


QUERYCTRL = iowr('V', 36, 68)
G_CTRL = iowr('V', 27, 8)
ENUM_FMT = iowr('V', 2, 64)
QUERYMENU = iowr('V', 37, 44)
NEXT = 0x80000000
TYPES = {1: 'int', 2: 'bool', 3: 'menu', 4: 'button', 5: 'int64', 6: 'class', 7: 'string', 8: 'bitmask', 9: 'intmenu'}

fd = os.open(dev, os.O_RDWR | os.O_NONBLOCK)
for t, name in ((10, 'OUTPUT (raw)'), (9, 'CAPTURE (coded)')):
    fmts = []
    for i in range(64):
        b = bytearray(64)
        struct.pack_into('<II', b, 0, i, t)
        try:
            fcntl.ioctl(fd, ENUM_FMT, b, True)
        except OSError:
            break
        fmts.append(b[44:48].decode(errors='replace'))
    print(f'{name}: {" ".join(fmts)}')

def query(cid):
    b = bytearray(68)
    struct.pack_into('<I', b, 0, cid)
    try:
        fcntl.ioctl(fd, QUERYCTRL, b, True)
        return b
    except OSError:
        return None


def ids():
    # Enumerate; older msm_vidc (kernel 5.4) cannot, so then ask the codec and vendor ranges id by id.
    cid, n = 0, 0
    while True:
        b = query(cid | NEXT)
        if b is None:
            break
        cid = struct.unpack_from('<I', b, 0)[0]
        n += 1
        yield b
    if n == 0:
        for cid in list(range(0x00990900, 0x00990c00)) + list(range(0x00992000, 0x00992200)):
            b = query(cid)
            if b is not None and not struct.unpack_from('<I', b, 64)[0] & 1:   # not disabled
                yield b


for b in ids():
    cid, typ = struct.unpack_from('<II', b, 0)
    name = b[8:40].split(b'\0')[0].decode(errors='replace')
    mn, mx, step, default, flags = struct.unpack_from('<iiiiI', b, 40)
    if typ == 6:
        print(f'--- {name}')
        continue
    cur = ''
    g = bytearray(8)
    struct.pack_into('<I', g, 0, cid)
    try:
        fcntl.ioctl(fd, G_CTRL, g, True)
        cur = struct.unpack_from('<i', g, 4)[0]
    except OSError:
        pass
    menu = ''
    if typ == 3:
        items = []
        for i in range(mn, mx + 1):
            m = bytearray(44)
            struct.pack_into('<II', m, 0, cid, i)
            try:
                fcntl.ioctl(fd, QUERYMENU, m, True)
                items.append(f'{i}={m[8:40].split(b"\0")[0].decode(errors="replace")}')
            except OSError:
                pass
        menu = ' [' + ', '.join(items) + ']'
    print(f'{cid:#010x} {TYPES.get(typ, typ):7} {name:40} {mn}..{mx} default {default} now {cur}{menu}')
