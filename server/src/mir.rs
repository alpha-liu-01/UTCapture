// SPDX-License-Identifier: GPL-3.0-or-later
//! Screen capture through Mir 1's client library (libmirclient.so.9), on the system compositor's
//! socket. The compositor draws the screen into buffers we allocate
//! (`mir_screencast_capture_to_buffer_sync`), so a frame never leaves the GPU: the buffers are
//! Android (gralloc) buffers, which our own EGL context imports as EGLImages (docs/m2/).

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::os::fd::RawFd;

use anyhow::{Result, anyhow, bail};

use crate::dl::dl_table;

type P = *mut c_void;

#[repr(C)]
pub struct MirRectangle {
    left: c_int,
    top: c_int,
    width: c_uint,
    height: c_uint,
}

dl_table!(MirLib, "libmirclient.so.9", {
    fn mir_connect_sync(*const c_char, *const c_char) -> P;
    fn mir_connection_is_valid(P) -> bool;
    fn mir_connection_get_error_message(P) -> *const c_char;
    fn mir_connection_release(P);
    fn mir_connection_request_extension(P, *const c_char, c_int) -> P;
    fn mir_connection_create_display_configuration(P) -> P;
    fn mir_display_config_release(P);
    fn mir_display_config_get_num_outputs(P) -> c_int;
    fn mir_display_config_get_output(P, usize) -> P;
    fn mir_output_get_connection_state(P) -> c_int;
    fn mir_output_is_enabled(P) -> bool;
    fn mir_output_get_current_mode(P) -> P;
    fn mir_output_get_position_x(P) -> c_int;
    fn mir_output_get_position_y(P) -> c_int;
    fn mir_output_get_orientation(P) -> c_int;
    fn mir_output_mode_get_width(P) -> c_int;
    fn mir_output_mode_get_height(P) -> c_int;
    fn mir_output_mode_get_refresh_rate(P) -> f64;
    fn mir_create_screencast_spec(P) -> P;
    fn mir_screencast_spec_set_width(P, c_uint);
    fn mir_screencast_spec_set_height(P, c_uint);
    fn mir_screencast_spec_set_pixel_format(P, c_int);
    fn mir_screencast_spec_set_capture_region(P, *const MirRectangle);
    fn mir_screencast_spec_set_number_of_buffers(P, c_uint);
    fn mir_screencast_spec_release(P);
    fn mir_screencast_create_sync(P) -> P;
    fn mir_screencast_is_valid(P) -> bool;
    fn mir_screencast_get_error_message(P) -> *const c_char;
    fn mir_screencast_release_sync(P);
    fn mir_screencast_capture_to_buffer_sync(P, P) -> c_int;
    fn mir_connection_allocate_buffer_sync(P, c_int, c_int, c_int) -> P;
    fn mir_buffer_is_valid(P) -> bool;
    fn mir_buffer_get_error_message(P) -> *const c_char;
    fn mir_buffer_release(P);
});

/// `MirExtensionAndroidBufferV2` (mir_toolkit/extensions/android_buffer.h).
#[repr(C)]
struct AndroidBufferV2 {
    allocate_buffer_android: P,
    allocate_buffer_android_sync: unsafe extern "C" fn(P, c_int, c_int, c_uint, c_uint) -> P,
    is_android_compatible: unsafe extern "C" fn(P) -> bool,
    native_handle: unsafe extern "C" fn(P, *mut c_int, *mut *const c_int, *mut c_int, *mut *const c_int),
    hal_pixel_format: unsafe extern "C" fn(P) -> c_uint,
    gralloc_usage: unsafe extern "C" fn(P) -> c_uint,
    stride: unsafe extern "C" fn(P) -> c_uint,
    inc_ref: P,
    dec_ref: P,
}

/// `MirExtensionAndroidEGLV1` (mir_toolkit/extensions/android_egl.h).
#[repr(C)]
struct AndroidEglV1 {
    to_display: P,
    create_window: P,
    destroy_window: P,
    create_buffer: unsafe extern "C" fn(P) -> P,
    destroy_buffer: unsafe extern "C" fn(P),
}

const MIR_PIXEL_FORMAT_ABGR_8888: c_int = 1; // R, G, B, A bytes in memory
const MIR_OUTPUT_CONNECTED: c_int = 1;

/// Android's HAL_PIXEL_FORMAT_RGBA_8888.
pub const HAL_RGBA_8888: u32 = 1;
/// Qualcomm's HAL_PIXEL_FORMAT_YCbCr_420_SP_VENUS: NV12 in the layout the Venus/Iris video
/// hardware uses (luma stride aligned to 128, chroma after the luma plane padded to 32 lines).
pub const HAL_NV12_VENUS: u32 = 0x7FA3_0C04;
/// Android's HAL_PIXEL_FORMAT_BLOB: plain bytes (width = size, height = 1).
pub const HAL_BLOB: u32 = 0x21;
pub const GRALLOC_USAGE_SW_READ_OFTEN: u32 = 0x3;
pub const GRALLOC_USAGE_HW_TEXTURE: u32 = 0x100;
pub const GRALLOC_USAGE_HW_RENDER: u32 = 0x200;
pub const GRALLOC_USAGE_HW_VIDEO_ENCODER: u32 = 0x1_0000;

#[derive(Clone, Copy, Debug)]
pub struct Output {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub refresh: f64,
    pub orientation: i32,
}

/// One buffer the compositor can draw into, allocated by the compositor (gralloc) for us.
pub struct Buffer {
    ptr: P,
    /// The ANativeWindowBuffer for EGL_NATIVE_BUFFER_ANDROID, owned by Mir's client library.
    pub anwb: *mut c_void,
    /// The dma-buf of the buffer's memory (owned by Mir's client library; do not close).
    pub fd: RawFd,
    /// Stride in pixels, as gralloc laid the buffer out.
    pub stride: u32,
    /// Size of the dma-buf in bytes.
    pub size: u64,
}

pub struct Mir {
    lib: MirLib,
    conn: P,
    abuf: *const AndroidBufferV2,
    aegl: *const AndroidEglV1,
    screencast: P,
    buffers: Vec<P>,
}

// The client library may be called from any thread; we use it from one at a time.
unsafe impl Send for Mir {}

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        // SAFETY: Mir returns NUL-terminated strings that live as long as the object.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

impl Mir {
    pub fn connect(socket: &str) -> Result<Mir> {
        let lib = MirLib::load()?;
        let s = CString::new(socket)?;
        // SAFETY: plain C calls on the objects the library returns.
        unsafe {
            let conn = (lib.mir_connect_sync)(s.as_ptr(), c"utcapture".as_ptr());
            if conn.is_null() || !(lib.mir_connection_is_valid)(conn) {
                let msg = cstr((lib.mir_connection_get_error_message)(conn));
                if !conn.is_null() {
                    (lib.mir_connection_release)(conn);
                }
                bail!("cannot connect to the compositor at {socket}: {msg}");
            }
            let abuf = (lib.mir_connection_request_extension)(conn, c"mir_extension_android_buffer".as_ptr(), 2)
                as *const AndroidBufferV2;
            let aegl = (lib.mir_connection_request_extension)(conn, c"mir_extension_android_egl".as_ptr(), 1)
                as *const AndroidEglV1;
            let mir = Mir { lib, conn, abuf, aegl, screencast: std::ptr::null_mut(), buffers: Vec::new() };
            if abuf.is_null() || aegl.is_null() {
                bail!("the compositor's graphics platform is not Android (libhybris): no android buffer extensions");
            }
            Ok(mir)
        }
    }

    /// The first connected, enabled output.
    pub fn output(&self) -> Result<Output> {
        let l = &self.lib;
        // SAFETY: the configuration is released before returning; outputs and modes belong to it.
        unsafe {
            let dc = (l.mir_connection_create_display_configuration)(self.conn);
            if dc.is_null() {
                bail!("no display configuration from the compositor");
            }
            let mut found = None;
            for i in 0..(l.mir_display_config_get_num_outputs)(dc).max(0) as usize {
                let o = (l.mir_display_config_get_output)(dc, i);
                if (l.mir_output_get_connection_state)(o) != MIR_OUTPUT_CONNECTED || !(l.mir_output_is_enabled)(o) {
                    continue;
                }
                let m = (l.mir_output_get_current_mode)(o);
                if m.is_null() {
                    continue;
                }
                found = Some(Output {
                    x: (l.mir_output_get_position_x)(o),
                    y: (l.mir_output_get_position_y)(o),
                    width: (l.mir_output_mode_get_width)(m) as u32,
                    height: (l.mir_output_mode_get_height)(m) as u32,
                    refresh: (l.mir_output_mode_get_refresh_rate)(m),
                    orientation: (l.mir_output_get_orientation)(o),
                });
                break;
            }
            (l.mir_display_config_release)(dc);
            found.ok_or_else(|| anyhow!("the compositor reports no screen that is on"))
        }
    }

    /// Starts a capture session of `output`, scaled to `width` x `height`. The session has no
    /// buffers of its own: frames are drawn into ours with [`Mir::capture`].
    pub fn start_screencast(&mut self, output: &Output, width: u32, height: u32) -> Result<()> {
        let l = &self.lib;
        // SAFETY: the spec is released after use; the screencast is kept until Drop.
        unsafe {
            let spec = (l.mir_create_screencast_spec)(self.conn);
            (l.mir_screencast_spec_set_width)(spec, width);
            (l.mir_screencast_spec_set_height)(spec, height);
            (l.mir_screencast_spec_set_pixel_format)(spec, MIR_PIXEL_FORMAT_ABGR_8888);
            let region =
                MirRectangle { left: output.x, top: output.y, width: output.width, height: output.height };
            (l.mir_screencast_spec_set_capture_region)(spec, &region);
            (l.mir_screencast_spec_set_number_of_buffers)(spec, 0);
            let sc = (l.mir_screencast_create_sync)(spec);
            (l.mir_screencast_spec_release)(spec);
            if sc.is_null() || !(l.mir_screencast_is_valid)(sc) {
                let msg = if sc.is_null() { String::new() } else { cstr((l.mir_screencast_get_error_message)(sc)) };
                if !sc.is_null() {
                    (l.mir_screencast_release_sync)(sc);
                }
                bail!("the compositor refused a screen capture: {msg}");
            }
            self.screencast = sc;
        }
        Ok(())
    }

    /// Gives a buffer back to the compositor (its EGLImage must be gone).
    pub fn release(&mut self, buf: Buffer) {
        if let Some(i) = self.buffers.iter().position(|&b| b == buf.ptr) {
            self.buffers.swap_remove(i);
            // SAFETY: a buffer of this connection, released once.
            unsafe { (self.lib.mir_buffer_release)(buf.ptr) };
        }
    }

    /// Has the compositor draw the screen into `buf` now; returns when it is done.
    pub fn capture(&self, buf: &Buffer) -> Result<()> {
        // SAFETY: both objects are alive (owned by self).
        let r = unsafe { (self.lib.mir_screencast_capture_to_buffer_sync)(self.screencast, buf.ptr) };
        if r != 0 {
            bail!("screen capture failed ({r})");
        }
        Ok(())
    }

    /// A buffer the compositor draws the screen into (RGBA).
    pub fn alloc_capture_buffer(&mut self, width: u32, height: u32) -> Result<Buffer> {
        // SAFETY: C call; the buffer is checked and kept until Drop.
        let ptr = unsafe {
            (self.lib.mir_connection_allocate_buffer_sync)(
                self.conn,
                width as c_int,
                height as c_int,
                MIR_PIXEL_FORMAT_ABGR_8888,
            )
        };
        self.describe(ptr, width, height, None)
    }

    /// An Android buffer of any HAL format and gralloc usage (we draw the encoder's NV12 into these).
    pub fn alloc_android_buffer(&mut self, width: u32, height: u32, hal_format: u32, usage: u32) -> Result<Buffer> {
        // SAFETY: the extension table was checked in connect().
        let ptr = unsafe {
            ((*self.abuf).allocate_buffer_android_sync)(self.conn, width as c_int, height as c_int, hal_format, usage)
        };
        self.describe(ptr, width, height, Some(hal_format))
    }

    fn describe(&mut self, ptr: P, width: u32, height: u32, hal_format: Option<u32>) -> Result<Buffer> {
        let l = &self.lib;
        // SAFETY: C calls on the buffer just allocated; the ANativeWindowBuffer is Android's struct.
        unsafe {
            if ptr.is_null() || !(l.mir_buffer_is_valid)(ptr) {
                let msg = if ptr.is_null() { String::new() } else { cstr((l.mir_buffer_get_error_message)(ptr)) };
                if !ptr.is_null() {
                    (l.mir_buffer_release)(ptr);
                }
                bail!("the compositor could not allocate a {width}x{height} buffer: {msg}");
            }
            self.buffers.push(ptr);
            let ab = &*self.abuf;
            if !(ab.is_android_compatible)(ptr) {
                bail!("the compositor's buffer is not an Android buffer");
            }
            let (mut nfds, mut fds, mut nints, mut ints) = (0, std::ptr::null(), 0, std::ptr::null());
            (ab.native_handle)(ptr, &mut nfds, &mut fds, &mut nints, &mut ints);
            if nfds < 1 {
                bail!("the buffer has no file descriptor");
            }
            let fd = *fds;
            let size = libc::lseek(fd, 0, libc::SEEK_END);
            if size <= 0 {
                bail!("the buffer's memory is not a dma-buf");
            }
            let anwb = ((*self.aegl).create_buffer)(ptr);
            if anwb.is_null() {
                bail!("no ANativeWindowBuffer for the buffer");
            }
            if let Some(hal) = hal_format {
                // Mir's Android client knows only its own RGB formats and leaves format 0 in the
                // ANativeWindowBuffer of a YUV buffer, which EGL then refuses. Android's
                // ANativeWindowBuffer: android_native_base_t (56 bytes on 64-bit), then
                // int width, height, stride, format. Checked before writing.
                let fields = anwb.cast::<u8>().add(56).cast::<c_int>();
                let (w, h) = (*fields, *fields.add(1));
                if (w as u32, h as u32) != (width, height) {
                    bail!("unexpected ANativeWindowBuffer layout ({w}x{h} where {width}x{height} was expected)");
                }
                if *fields.add(3) == 0 {
                    *fields.add(3) = hal as c_int;
                }
            }
            Ok(Buffer { ptr, anwb, fd, stride: (ab.stride)(ptr), size: size as u64 })
        }
    }
}

impl Drop for Mir {
    fn drop(&mut self) {
        let l = &self.lib;
        // SAFETY: objects created by this connection, released once.
        unsafe {
            if !self.screencast.is_null() {
                (l.mir_screencast_release_sync)(self.screencast);
            }
            for b in self.buffers.drain(..) {
                (l.mir_buffer_release)(b);
            }
            (l.mir_connection_release)(self.conn);
        }
    }
}
