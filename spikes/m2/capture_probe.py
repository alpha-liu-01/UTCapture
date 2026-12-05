#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# M2 spike: capture the screen inside our own process with Mir 1.8's client API, into buffers we
# allocate (mir_screencast_capture_to_buffer), and check that our own EGL context can use them as
# textures (mir_extension_android_egl -> ANativeWindowBuffer -> EGLImage). Runs on the phone as
# phablet; needs GLIBC_TUNABLES=glibc.rtld.optional_static_tls=4096 (libhybris).
#
#   python3 capture_probe.py [WIDTH HEIGHT] [--frames N] [--dump FILE]
import ctypes as C
import sys
import time

SOCKET = b'/run/mir_socket'
args = sys.argv[1:]
frames = 60
dump = None
if '--frames' in args:
    i = args.index('--frames'); frames = int(args[i + 1]); del args[i:i + 2]
if '--dump' in args:
    i = args.index('--dump'); dump = args[i + 1]; del args[i:i + 2]

mir = C.CDLL('libmirclient.so.9')
P = C.c_void_p


def fn(lib, name, res, *argtypes):
    f = getattr(lib, name)
    f.restype = res
    f.argtypes = list(argtypes)
    return f


class Rect(C.Structure):
    _fields_ = [('left', C.c_int), ('top', C.c_int), ('width', C.c_uint), ('height', C.c_uint)]


class Region(C.Structure):
    _fields_ = [('width', C.c_int), ('height', C.c_int), ('stride', C.c_int),
                ('pixel_format', C.c_int), ('vaddr', P)]


connect = fn(mir, 'mir_connect_sync', P, C.c_char_p, C.c_char_p)
conn_valid = fn(mir, 'mir_connection_is_valid', C.c_bool, P)
conn_err = fn(mir, 'mir_connection_get_error_message', C.c_char_p, P)
formats = fn(mir, 'mir_connection_get_available_surface_formats', None, P, P, C.c_uint, P)
dc_create = fn(mir, 'mir_connection_create_display_configuration', P, P)
dc_n = fn(mir, 'mir_display_config_get_num_outputs', C.c_int, P)
dc_out = fn(mir, 'mir_display_config_get_output', P, P, C.c_size_t)
out_state = fn(mir, 'mir_output_get_connection_state', C.c_int, P)
out_enabled = fn(mir, 'mir_output_is_enabled', C.c_bool, P)
out_mode = fn(mir, 'mir_output_get_current_mode', P, P)
out_x = fn(mir, 'mir_output_get_position_x', C.c_int, P)
out_y = fn(mir, 'mir_output_get_position_y', C.c_int, P)
out_orient = fn(mir, 'mir_output_get_orientation', C.c_int, P)
mode_w = fn(mir, 'mir_output_mode_get_width', C.c_int, P)
mode_h = fn(mir, 'mir_output_mode_get_height', C.c_int, P)
mode_rate = fn(mir, 'mir_output_mode_get_refresh_rate', C.c_double, P)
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
buf_map = fn(mir, 'mir_buffer_map', C.c_bool, P, C.POINTER(Region), C.POINTER(C.c_int))
buf_unmap = fn(mir, 'mir_buffer_unmap', None, P)
buf_release = fn(mir, 'mir_buffer_release', None, P)
ext = fn(mir, 'mir_connection_request_extension', P, P, C.c_char_p, C.c_int)

t0 = time.monotonic()
conn = connect(SOCKET, b'utcapture-probe')
if not conn_valid(conn):
    sys.exit('connect: %s' % conn_err(conn).decode())
print('connected in %.1f ms' % ((time.monotonic() - t0) * 1e3))

dc = dc_create(conn)
for i in range(dc_n(dc)):
    o = dc_out(dc, i)
    if out_state(o) == 1 and out_enabled(o):   # mir_output_connection_state_connected
        m = out_mode(o)
        sx, sy, sw, sh = out_x(o), out_y(o), mode_w(m), mode_h(m)
        print('output %d: %dx%d at %d,%d, %.1f Hz, orientation %d'
              % (i, sw, sh, sx, sy, mode_rate(m), out_orient(o)))
        break
w, h = (int(args[0]), int(args[1])) if len(args) >= 2 else (sw, sh)

fmts = (C.c_int * 8)()
nfmt = C.c_uint()
formats(conn, fmts, 8, C.byref(nfmt))
print('surface formats:', list(fmts[:nfmt.value]))
fmt = fmts[0]

spec = spec_new(conn)
spec_w(spec, w); spec_h(spec, h); spec_fmt(spec, fmt)
r = Rect(sx, sy, sw, sh)
spec_region(spec, C.byref(r))
spec_nbuf(spec, 0)          # no stream buffers: we capture into our own
sc = sc_create(spec)
if not sc or not sc_valid(sc):
    sys.exit('screencast: %s' % (sc_err(sc).decode() if sc else 'NULL'))
print('screencast %dx%d of %dx%d, format %d' % (w, h, sw, sh, fmt))

buf = alloc(conn, w, h, fmt)
if not buf_valid(buf):
    sys.exit('allocate: %s' % buf_err(buf).decode())

times = []
for i in range(frames):
    t = time.monotonic()
    res = capture(sc, buf)
    times.append((time.monotonic() - t) * 1e3)
    if res != 0:
        sys.exit('capture %d failed: %d' % (i, res))
    time.sleep(max(0, 1 / 60 - (time.monotonic() - t)))
times.sort()
print('capture_to_buffer_sync: median %.2f ms, max %.2f ms over %d' % (times[len(times) // 2], times[-1], frames))

region = Region()
layout = C.c_int()
if buf_map(buf, C.byref(region), C.byref(layout)):
    row = C.string_at(region.vaddr + region.stride * (region.height // 2), region.width * 4)
    print('mapped: %dx%d stride %d format %d layout %d; middle row non-zero bytes: %d'
          % (region.width, region.height, region.stride, region.pixel_format, layout.value,
             sum(1 for b in row if b)))
    if dump:
        with open(dump, 'wb') as f:
            for y in range(region.height):
                f.write(C.string_at(region.vaddr + region.stride * y, region.width * 4))
        print('wrote', dump, '(raw, %dx%d, 4 bytes a pixel)' % (region.width, region.height))
    buf_unmap(buf)

egl_ext = ext(conn, b'mir_extension_android_egl', 1)
abuf_ext = ext(conn, b'mir_extension_android_buffer', 2)
print('android_egl v1:', bool(egl_ext), ' android_buffer v2:', bool(abuf_ext))
if abuf_ext:
    # MirExtensionAndroidBufferV2: 9 function pointers
    fps = C.cast(abuf_ext, C.POINTER(P * 9)).contents
    native_handle = C.CFUNCTYPE(None, P, C.POINTER(C.c_int), C.POINTER(C.POINTER(C.c_int)),
                                C.POINTER(C.c_int), C.POINTER(C.POINTER(C.c_int)))(fps[3])
    hal_fmt = C.CFUNCTYPE(C.c_uint, P)(fps[4])
    usage = C.CFUNCTYPE(C.c_uint, P)(fps[5])
    stride = C.CFUNCTYPE(C.c_uint, P)(fps[6])
    nf, fds, nd, data = C.c_int(), C.POINTER(C.c_int)(), C.c_int(), C.POINTER(C.c_int)()
    native_handle(buf, C.byref(nf), C.byref(fds), C.byref(nd), C.byref(data))
    print('android buffer: hal format %d, usage 0x%x, stride %d, fds %s, %d ints'
          % (hal_fmt(buf), usage(buf), stride(buf), [fds[k] for k in range(nf.value)], nd.value))

# Our own EGL display (libhybris), and the captured buffer as an EGLImage in it.
egl = C.CDLL('libEGL.so.1')
gles = C.CDLL('libGLESv2.so.2')
eglGetDisplay = fn(egl, 'eglGetDisplay', P, P)
eglInitialize = fn(egl, 'eglInitialize', C.c_uint, P, P, P)
eglQueryString = fn(egl, 'eglQueryString', C.c_char_p, P, C.c_int)
eglGetProcAddress = fn(egl, 'eglGetProcAddress', P, C.c_char_p)
eglGetError = fn(egl, 'eglGetError', C.c_int)
dpy = eglGetDisplay(None)
ok = eglInitialize(dpy, None, None)
print('eglInitialize:', ok, 'vendor', eglQueryString(dpy, 0x3053), 'version', eglQueryString(dpy, 0x3054))
exts = eglQueryString(dpy, 0x3055).decode().split()
for e in ('EGL_KHR_image_base', 'EGL_ANDROID_image_native_buffer', 'EGL_EXT_image_dma_buf_import',
          'EGL_KHR_surfaceless_context', 'EGL_KHR_fence_sync', 'EGL_ANDROID_native_fence_sync',
          'EGL_KHR_wait_sync', 'EGL_ANDROID_get_native_client_buffer', 'EGL_ANDROID_presentation_time'):
    print('  %-40s %s' % (e, e in exts))
if egl_ext:
    efp = C.cast(egl_ext, C.POINTER(P * 5)).contents
    create_anwb = C.CFUNCTYPE(P, P)(efp[3])
    anwb = create_anwb(buf)
    eglCreateImageKHR = C.CFUNCTYPE(P, P, P, C.c_uint, P, P)(eglGetProcAddress(b'eglCreateImageKHR'))
    attrs = (C.c_int * 3)(0x30D2, 1, 0x3038)     # EGL_IMAGE_PRESERVED_KHR, TRUE, EGL_NONE
    img = eglCreateImageKHR(dpy, None, 0x3140, anwb, attrs)   # EGL_NATIVE_BUFFER_ANDROID
    print('ANativeWindowBuffer %s, EGLImage %s, egl error 0x%x' % (hex(anwb or 0), hex(img or 0), eglGetError()))

sc_release(sc)
buf_release(buf)
