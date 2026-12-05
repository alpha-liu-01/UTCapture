#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# M2 spike: the whole picture path without the CPU touching a pixel.
#
#   Mir screencast -> our RGBA buffer (mir_screencast_capture_to_buffer)
#   -> EGLImage -> texture -> shader (GL_EXT_YUV_target, rgb_2_yuv) -> NV12 Android buffer
#   -> its dma-buf fd queued straight into the V4L2 encoder (/dev/video33)
#
# Runs on the phone as phablet, next to spikes/m1/v4l2enc.py (M1's encoder module); needs the libhybris static TLS tunable.
#   python3 gpu_nv12_probe.py [--size W H] [--frames N] [--hal FORMAT] [--usage FLAGS]
#                             [--dump-nv12 FILE] [--out FILE.h264]
import argparse
import ctypes as C
import mmap
import os
import sys
import time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'm1'))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import v4l2enc  # noqa: E402

ap = argparse.ArgumentParser()
ap.add_argument('--size', nargs=2, type=int, default=[1080, 2376])
ap.add_argument('--frames', type=int, default=300)
ap.add_argument('--fps', type=int, default=60)
ap.add_argument('--hal', type=lambda s: int(s, 0), default=0x7FA30C04,
                help='HAL pixel format of the NV12 buffers (default YCbCr_420_SP_VENUS)')
ap.add_argument('--usage', type=lambda s: int(s, 0), default=0x10200,
                help='gralloc usage (default HW_RENDER | HW_VIDEO_ENCODER)')
ap.add_argument('--buffers', type=int, default=4)
ap.add_argument('--standard', default='itu_709', choices=['itu_601', 'itu_601_full_range', 'itu_709'])
ap.add_argument('--dump-nv12')
ap.add_argument('--out')
a = ap.parse_args()
W, H = a.size
P = C.c_void_p


def fn(lib, name, res, *argtypes):
    f = getattr(lib, name)
    f.restype = res
    f.argtypes = list(argtypes)
    return f


class Rect(C.Structure):
    _fields_ = [('left', C.c_int), ('top', C.c_int), ('width', C.c_uint), ('height', C.c_uint)]


mir = C.CDLL('libmirclient.so.9')
connect = fn(mir, 'mir_connect_sync', P, C.c_char_p, C.c_char_p)
conn_valid = fn(mir, 'mir_connection_is_valid', C.c_bool, P)
dc_create = fn(mir, 'mir_connection_create_display_configuration', P, P)
dc_out = fn(mir, 'mir_display_config_get_output', P, P, C.c_size_t)
out_mode = fn(mir, 'mir_output_get_current_mode', P, P)
mode_w = fn(mir, 'mir_output_mode_get_width', C.c_int, P)
mode_h = fn(mir, 'mir_output_mode_get_height', C.c_int, P)
spec_new = fn(mir, 'mir_create_screencast_spec', P, P)
spec_w = fn(mir, 'mir_screencast_spec_set_width', None, P, C.c_uint)
spec_h = fn(mir, 'mir_screencast_spec_set_height', None, P, C.c_uint)
spec_fmt = fn(mir, 'mir_screencast_spec_set_pixel_format', None, P, C.c_int)
spec_region = fn(mir, 'mir_screencast_spec_set_capture_region', None, P, C.POINTER(Rect))
spec_nbuf = fn(mir, 'mir_screencast_spec_set_number_of_buffers', None, P, C.c_uint)
sc_create = fn(mir, 'mir_screencast_create_sync', P, P)
sc_valid = fn(mir, 'mir_screencast_is_valid', C.c_bool, P)
sc_err = fn(mir, 'mir_screencast_get_error_message', C.c_char_p, P)
sc_release = fn(mir, 'mir_screencast_release_sync', None, P)
capture = fn(mir, 'mir_screencast_capture_to_buffer_sync', C.c_int, P, P)
alloc = fn(mir, 'mir_connection_allocate_buffer_sync', P, P, C.c_int, C.c_int, C.c_int)
buf_valid = fn(mir, 'mir_buffer_is_valid', C.c_bool, P)
buf_err = fn(mir, 'mir_buffer_get_error_message', C.c_char_p, P)
ext = fn(mir, 'mir_connection_request_extension', P, P, C.c_char_p, C.c_int)

conn = connect(b'/run/mir_socket', b'utcapture-probe')
assert conn_valid(conn)
dc = dc_create(conn)
m = out_mode(dc_out(dc, 0))
SW, SH = mode_w(m), mode_h(m)

spec = spec_new(conn)
spec_w(spec, W); spec_h(spec, H); spec_fmt(spec, 1)   # abgr_8888 (RGBA bytes)
spec_region(spec, C.byref(Rect(0, 0, SW, SH)))
spec_nbuf(spec, 0)
sc = sc_create(spec)
if not sc or not sc_valid(sc):
    sys.exit('screencast: %s' % sc_err(sc).decode())
src = alloc(conn, W, H, 1)
assert buf_valid(src), buf_err(src)

ab = C.cast(ext(conn, b'mir_extension_android_buffer', 2), C.POINTER(P * 9)).contents
alloc_android = C.CFUNCTYPE(P, P, C.c_int, C.c_int, C.c_uint, C.c_uint)(ab[1])
native_handle = C.CFUNCTYPE(None, P, C.POINTER(C.c_int), C.POINTER(C.POINTER(C.c_int)),
                            C.POINTER(C.c_int), C.POINTER(C.POINTER(C.c_int)))(ab[3])
a_stride = C.CFUNCTYPE(C.c_uint, P)(ab[6])
a_hal = C.CFUNCTYPE(C.c_uint, P)(ab[4])
eg = C.cast(ext(conn, b'mir_extension_android_egl', 1), C.POINTER(P * 5)).contents
create_anwb = C.CFUNCTYPE(P, P)(eg[3])

targets = []
for i in range(a.buffers):
    b = alloc_android(conn, W, H, a.hal, a.usage)
    if not b or not buf_valid(b):
        sys.exit('android buffer (hal %#x, usage %#x): %s' % (a.hal, a.usage, buf_err(b).decode() if b else 'NULL'))
    nf, fds, nd, data = C.c_int(), C.POINTER(C.c_int)(), C.c_int(), C.POINTER(C.c_int)()
    native_handle(b, C.byref(nf), C.byref(fds), C.byref(nd), C.byref(data))
    fd = fds[0]
    size = os.lseek(fd, 0, os.SEEK_END)
    targets.append(dict(buf=b, fd=fd, size=size))
    if i == 0:
        print('NV12 buffer: hal %#x, stride %d, fds %s, dma-buf size %d, ints %s'
              % (a_hal(b), a_stride(b), [fds[k] for k in range(nf.value)], size,
                 [data[k] for k in range(nd.value)]))

# EGL + GLES, no surface
egl = C.CDLL('libEGL.so.1')
gl = C.CDLL('libGLESv2.so.2')
eglGetDisplay = fn(egl, 'eglGetDisplay', P, P)
eglInitialize = fn(egl, 'eglInitialize', C.c_uint, P, P, P)
eglChooseConfig = fn(egl, 'eglChooseConfig', C.c_uint, P, P, P, C.c_int, P)
eglCreateContext = fn(egl, 'eglCreateContext', P, P, P, P, P)
eglMakeCurrent = fn(egl, 'eglMakeCurrent', C.c_uint, P, P, P, P)
eglGetProcAddress = fn(egl, 'eglGetProcAddress', P, C.c_char_p)
eglGetError = fn(egl, 'eglGetError', C.c_int)
eglBindAPI = fn(egl, 'eglBindAPI', C.c_uint, C.c_uint)
dpy = eglGetDisplay(None)
eglInitialize(dpy, None, None)
eglBindAPI(0x30A0)
cfg = P(); n = C.c_int()
eglChooseConfig(dpy, (C.c_int * 3)(0x3040, 0x40, 0x3038), C.byref(cfg), 1, C.byref(n))
ctx = eglCreateContext(dpy, cfg, None, (C.c_int * 3)(0x3098, 3, 0x3038))
assert eglMakeCurrent(dpy, None, None, ctx)
eglCreateImageKHR = C.CFUNCTYPE(P, P, P, C.c_uint, P, P)(eglGetProcAddress(b'eglCreateImageKHR'))
glEGLImageTargetTexture2DOES = C.CFUNCTYPE(None, C.c_uint, P)(eglGetProcAddress(b'glEGLImageTargetTexture2DOES'))
IMG_ATTRS = (C.c_int * 3)(0x30D2, 1, 0x3038)


def image(buf, hal=None):
    anwb = create_anwb(buf)
    if hal is not None:
        # Mir's client knows only its own (RGB) pixel formats and leaves format 0 in the
        # ANativeWindowBuffer of a YUV buffer. ANativeWindowBuffer: android_native_base_t (56 bytes),
        # then int width, height, stride, format.
        w_, h_, s_, f_ = (C.c_int * 4).from_address(anwb + 56)
        if (w_, h_) != (W, H):
            sys.exit('unexpected ANativeWindowBuffer layout: %d %d %d %d' % (w_, h_, s_, f_))
        C.c_int.from_address(anwb + 68).value = hal
    img = eglCreateImageKHR(dpy, None, 0x3140, anwb, IMG_ATTRS)
    if not img:
        sys.exit('eglCreateImageKHR: %#x' % eglGetError())
    return img


u = C.c_uint
for name, res, args in [
        ('glGenTextures', None, [C.c_int, C.POINTER(u)]), ('glBindTexture', None, [u, u]),
        ('glTexParameteri', None, [u, u, C.c_int]), ('glGenFramebuffers', None, [C.c_int, C.POINTER(u)]),
        ('glBindFramebuffer', None, [u, u]), ('glFramebufferTexture2D', None, [u, u, u, u, C.c_int]),
        ('glCheckFramebufferStatus', u, [u]), ('glCreateShader', u, [u]),
        ('glShaderSource', None, [u, C.c_int, C.POINTER(C.c_char_p), P]), ('glCompileShader', None, [u]),
        ('glGetShaderiv', None, [u, u, C.POINTER(C.c_int)]),
        ('glGetShaderInfoLog', None, [u, C.c_int, P, C.c_char_p]), ('glCreateProgram', u, []),
        ('glAttachShader', None, [u, u]), ('glLinkProgram', None, [u]),
        ('glGetProgramiv', None, [u, u, C.POINTER(C.c_int)]),
        ('glGetProgramInfoLog', None, [u, C.c_int, P, C.c_char_p]), ('glUseProgram', None, [u]),
        ('glViewport', None, [C.c_int] * 4), ('glDrawArrays', None, [u, C.c_int, C.c_int]),
        ('glFinish', None, []), ('glGetError', u, []), ('glActiveTexture', None, [u]),
        ('glGetUniformLocation', C.c_int, [u, C.c_char_p]), ('glUniform1i', None, [C.c_int, C.c_int])]:
    fn(gl, name, res, *args)

VS = b'''#version 300 es
out vec2 v_uv;
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    v_uv = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
'''
FS = b'''#version 300 es
#extension GL_OES_EGL_image_external_essl3 : require
#extension GL_EXT_YUV_target : require
precision highp float;
uniform samplerExternalOES tex;
in vec2 v_uv;
layout(yuv) out vec4 color;
void main() {
    color = vec4(rgb_2_yuv(texture(tex, v_uv).rgb, STD), 1.0);
}
'''.replace(b'STD', a.standard.encode())


def shader(kind, srcs):
    s = gl.glCreateShader(kind)
    gl.glShaderSource(s, 1, (C.c_char_p * 1)(srcs), None)
    gl.glCompileShader(s)
    ok = C.c_int(); gl.glGetShaderiv(s, 0x8B81, C.byref(ok))
    if not ok.value:
        log = C.create_string_buffer(4096); gl.glGetShaderInfoLog(s, 4096, None, log)
        sys.exit('shader: %s' % log.value.decode())
    return s


prog = gl.glCreateProgram()
gl.glAttachShader(prog, shader(0x8B31, VS))
gl.glAttachShader(prog, shader(0x8B30, FS))
gl.glLinkProgram(prog)
ok = C.c_int(); gl.glGetProgramiv(prog, 0x8B82, C.byref(ok))
if not ok.value:
    log = C.create_string_buffer(4096); gl.glGetProgramInfoLog(prog, 4096, None, log)
    sys.exit('link: %s' % log.value.decode())
gl.glUseProgram(prog)
gl.glUniform1i(gl.glGetUniformLocation(prog, b'tex'), 0)

EXT = 0x8D65   # GL_TEXTURE_EXTERNAL_OES
t = u(); gl.glGenTextures(1, C.byref(t)); src_tex = t.value
gl.glActiveTexture(0x84C0)
gl.glBindTexture(EXT, src_tex)
for p_, v in ((0x2801, 0x2600), (0x2800, 0x2600)):   # MIN/MAG filter NEAREST: 1:1
    gl.glTexParameteri(EXT, p_, v)
glEGLImageTargetTexture2DOES(EXT, image(src))
for tg in targets:
    gl.glGenTextures(1, C.byref(t)); tg['tex'] = t.value
    gl.glBindTexture(EXT, tg['tex'])
    glEGLImageTargetTexture2DOES(EXT, image(tg['buf'], a.hal))
    f = u(); gl.glGenFramebuffers(1, C.byref(f)); tg['fbo'] = f.value
    gl.glBindFramebuffer(0x8D40, tg['fbo'])
    gl.glFramebufferTexture2D(0x8D40, 0x8CE0, EXT, tg['tex'], 0)
    st = gl.glCheckFramebufferStatus(0x8D40)
    if st != 0x8CD5:
        sys.exit('framebuffer incomplete: %#x, gl error %#x' % (st, gl.glGetError()))
gl.glBindTexture(EXT, src_tex)
print('GL ready: shader with %s, %d NV12 targets' % (a.standard, len(targets)))

enc = v4l2enc.Encoder(W, H, fps=a.fps, n_raw=len(targets), log=print)
print('encoder wants stride %d, uv offset %d, %d bytes' % (enc.stride, enc.uv_offset, enc.raw_size))
for i, tg in enumerate(targets):
    if tg['size'] < enc.raw_size:
        print('warning: buffer %d is %d bytes, the encoder asks for %d' % (i, tg['size'], enc.raw_size))
    enc.raw[i].fd = tg['fd']      # the encoder imports our GPU buffer instead of its own
enc.free_raw = list(range(len(targets)))   # the driver may have set up more slots than we have buffers

out = open(a.out, 'wb') if a.out else None
times = {'capture': [], 'convert': [], 'queue': []}
coded = 0
t_start = time.monotonic()
for i in range(a.frames):
    tick = t_start + i / a.fps
    time.sleep(max(0, tick - time.monotonic()))
    enc._reclaim_raw()
    while not enc.free_raw:
        import select
        select.select([], [enc.vfd], [], 1.0)
        enc._reclaim_raw()
    k = enc.free_raw.pop()
    t0 = time.monotonic()
    assert capture(sc, src) == 0
    t1 = time.monotonic()
    gl.glBindFramebuffer(0x8D40, targets[k]['fbo'])
    gl.glViewport(0, 0, W, H)
    gl.glDrawArrays(4, 0, 3)
    gl.glFinish()
    t2 = time.monotonic()
    enc.raw[k].queue(enc.vfd, bytesused=enc.raw_size, ts_us=int(t0 * 1e6))
    t3 = time.monotonic()
    times['capture'].append(t1 - t0); times['convert'].append(t2 - t1); times['queue'].append(t3 - t2)
    while True:
        r = enc.get(timeout=0)
        if not r:
            break
        coded += 1
        if out:
            out.write(r[0])
    if i == 0 and a.dump_nv12:
        tg = targets[k]
        mm = mmap.mmap(tg['fd'], tg['size'], mmap.MAP_SHARED, mmap.PROT_READ)
        with open(a.dump_nv12, 'wb') as f:
            for r_ in range(H):
                f.write(mm[r_ * enc.stride:r_ * enc.stride + W])
            for r_ in range(H // 2):
                o = enc.uv_offset + r_ * enc.stride
                f.write(mm[o:o + W])
        y = mm[(H // 2) * enc.stride:(H // 2) * enc.stride + W]
        uvrow = mm[enc.uv_offset + (H // 4) * enc.stride:enc.uv_offset + (H // 4) * enc.stride + W]
        print('frame 0, middle row: Y min %d max %d; UV min %d max %d' % (min(y), max(y), min(uvrow), max(uvrow)))
        mm.close()
elapsed = time.monotonic() - t_start
enc.stop()
while True:
    r = enc.get(timeout=1.0)
    if not r:
        break
    coded += 1
    if out:
        out.write(r[0])
if out:
    out.close()
for k_, v in times.items():
    v.sort()
    print('%-8s median %.2f ms  p95 %.2f ms  max %.2f ms' % (k_, v[len(v) // 2] * 1e3, v[int(len(v) * .95)] * 1e3, v[-1] * 1e3))
print('%d frames in %.2f s (%.1f fps), %d coded' % (a.frames, elapsed, a.frames / elapsed, coded))
print('process CPU time: %.2f s (%.0f%% of one core)' % (time.process_time(), 100 * time.process_time() / elapsed))
sc_release(sc)
