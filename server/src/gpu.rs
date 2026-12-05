// SPDX-License-Identifier: GPL-3.0-or-later
//! Colour conversion on the GPU: the captured RGBA buffer is sampled as a texture and drawn into the
//! encoder's NV12 buffers through GL_EXT_YUV_target (the shader writes Y'CbCr, the driver lays it
//! out as NV12). Both buffers are Android buffers imported as EGLImages, so no pixel is copied by
//! the CPU. The same shader draws the measurement stamp and the test pattern.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};

use anyhow::{Result, anyhow, bail};

use crate::dl::dl_table;

type P = *mut c_void;

dl_table!(Egl, "libEGL.so.1", {
    fn eglGetDisplay(P) -> P;
    fn eglInitialize(P, *mut c_int, *mut c_int) -> c_uint;
    fn eglTerminate(P) -> c_uint;
    fn eglBindAPI(c_uint) -> c_uint;
    fn eglChooseConfig(P, *const c_int, *mut P, c_int, *mut c_int) -> c_uint;
    fn eglCreateContext(P, P, P, *const c_int) -> P;
    fn eglDestroyContext(P, P) -> c_uint;
    fn eglMakeCurrent(P, P, P, P) -> c_uint;
    fn eglGetProcAddress(*const c_char) -> P;
    fn eglGetError() -> c_int;
    fn eglQueryString(P, c_int) -> *const c_char;
});

dl_table!(Gles, "libGLESv2.so.2", {
    fn glGetString(c_uint) -> *const c_char;
    fn glGetError() -> c_uint;
    fn glGenTextures(c_int, *mut c_uint);
    fn glDeleteTextures(c_int, *const c_uint);
    fn glBindTexture(c_uint, c_uint);
    fn glActiveTexture(c_uint);
    fn glTexParameteri(c_uint, c_uint, c_int);
    fn glGenFramebuffers(c_int, *mut c_uint);
    fn glDeleteFramebuffers(c_int, *const c_uint);
    fn glBindFramebuffer(c_uint, c_uint);
    fn glFramebufferTexture2D(c_uint, c_uint, c_uint, c_uint, c_int);
    fn glCheckFramebufferStatus(c_uint) -> c_uint;
    fn glCreateShader(c_uint) -> c_uint;
    fn glShaderSource(c_uint, c_int, *const *const c_char, *const c_int);
    fn glCompileShader(c_uint);
    fn glGetShaderiv(c_uint, c_uint, *mut c_int);
    fn glGetShaderInfoLog(c_uint, c_int, *mut c_int, *mut c_char);
    fn glDeleteShader(c_uint);
    fn glCreateProgram() -> c_uint;
    fn glAttachShader(c_uint, c_uint);
    fn glLinkProgram(c_uint);
    fn glGetProgramiv(c_uint, c_uint, *mut c_int);
    fn glGetProgramInfoLog(c_uint, c_int, *mut c_int, *mut c_char);
    fn glDeleteProgram(c_uint);
    fn glUseProgram(c_uint);
    fn glGetUniformLocation(c_uint, *const c_char) -> c_int;
    fn glUniform1i(c_int, c_int);
    fn glUniform1f(c_int, f32);
    fn glUniform2f(c_int, f32, f32);
    fn glUniform2ui(c_int, c_uint, c_uint);
    fn glViewport(c_int, c_int, c_int, c_int);
    fn glDrawArrays(c_uint, c_int, c_int);
    fn glFinish();
});

const EGL_NONE: c_int = 0x3038;
const EGL_RENDERABLE_TYPE: c_int = 0x3040;
const EGL_OPENGL_ES3_BIT: c_int = 0x40;
const EGL_CONTEXT_CLIENT_VERSION: c_int = 0x3098;
const EGL_OPENGL_ES_API: c_uint = 0x30A0;
const EGL_EXTENSIONS: c_int = 0x3055;
const EGL_NATIVE_BUFFER_ANDROID: c_uint = 0x3140;
const EGL_IMAGE_PRESERVED_KHR: c_int = 0x30D2;

const GL_TEXTURE_EXTERNAL_OES: c_uint = 0x8D65;
const GL_TEXTURE0: c_uint = 0x84C0;
const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
const GL_NEAREST: c_int = 0x2600;
const GL_LINEAR: c_int = 0x2601;
const GL_FRAMEBUFFER: c_uint = 0x8D40;
const GL_COLOR_ATTACHMENT0: c_uint = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: c_uint = 0x8CD5;
const GL_VERTEX_SHADER: c_uint = 0x8B31;
const GL_FRAGMENT_SHADER: c_uint = 0x8B30;
const GL_COMPILE_STATUS: c_uint = 0x8B81;
const GL_LINK_STATUS: c_uint = 0x8B82;
const GL_TRIANGLES: c_uint = 4;
const GL_RENDERER: c_uint = 0x1F01;
const GL_EXTENSIONS: c_uint = 0x1F03;

type CreateImage = unsafe extern "C" fn(P, P, c_uint, P, *const c_int) -> P;
type DestroyImage = unsafe extern "C" fn(P, P) -> c_uint;
type ImageTargetTexture = unsafe extern "C" fn(c_uint, P);

/// Which Y'CbCr matrix the shader converts with (GL_EXT_YUV_target's yuvCscStandardEXT).
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Matrix {
    /// BT.601, limited range
    Bt601,
    /// BT.709, limited range
    Bt709,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Screen,
    TestPattern,
}

const VERTEX_SHADER: &str = r#"#version 300 es
out vec2 v_uv;
void main() {
    // One triangle covering the target; no vertex buffers.
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    v_uv = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

// Row 0 of a buffer (the top of the screen) is gl_FragCoord.y 0..1 here: both the captured buffer
// and the targets are Android buffers in memory order, so nothing is flipped.
const FRAGMENT_SHADER: &str = r#"#version 300 es
#extension GL_OES_EGL_image_external_essl3 : require
#extension GL_EXT_YUV_target : require
precision highp float;
precision highp int;
uniform samplerExternalOES u_src;
uniform vec2 u_size;      // target size in pixels
uniform float u_time;     // seconds, for the test pattern
uniform uvec2 u_stamp;    // x: frame number (16 bits), y: wall clock in ms (32 bits)
uniform int u_stamp_on;
in vec2 v_uv;
layout(yuv) out vec4 color;

vec3 test_pattern(vec2 uv) {
    vec2 c = vec2(0.5 + 0.35 * cos(u_time * 1.3), 0.5 + 0.4 * sin(u_time * 0.9));
    if (length((uv - c) * u_size) < 0.08 * u_size.x) return vec3(1.0);
    int bar = int(uv.x * 8.0);
    return vec3(bar & 1, (bar >> 1) & 1, (bar >> 2) & 1) * (0.25 + 0.75 * uv.y);
}

void main() {
    vec3 rgb;
#ifdef TEST_PATTERN
    rgb = test_pattern(v_uv);
#else
    rgb = texture(u_src, v_uv).rgb;
#endif
    // Measurement stamp: 48 blocks of 16x16 in the top-left corner, most significant bit first
    // (spikes/m1/latency.py reads it).
    if (u_stamp_on != 0 && gl_FragCoord.y < 16.0 && gl_FragCoord.x < 768.0) {
        int i = int(gl_FragCoord.x) / 16;
        uint bit = i < 16 ? (u_stamp.x >> uint(15 - i)) & 1u : (u_stamp.y >> uint(47 - i)) & 1u;
        rgb = vec3(float(bit));
    }
    color = vec4(rgb_2_yuv(rgb, MATRIX), 1.0);
}
"#;

struct Target {
    image: P,
    tex: c_uint,
    fbo: c_uint,
}

pub struct Gpu {
    egl: Egl,
    gl: Gles,
    create_image: CreateImage,
    destroy_image: DestroyImage,
    image_target_texture: ImageTargetTexture,
    dpy: P,
    ctx: P,
    prog: c_uint,
    u_size: c_int,
    u_time: c_int,
    u_stamp: c_int,
    u_stamp_on: c_int,
    src_image: P,
    src_tex: c_uint,
    targets: Vec<Target>,
    width: u32,
    height: u32,
    pub renderer: String,
}

// EGL and GL objects are used by one thread at a time; the context is released before handing over.
unsafe impl Send for Gpu {}

impl Gpu {
    pub fn new(width: u32, height: u32, source: Source, matrix: Matrix) -> Result<Gpu> {
        let egl = Egl::load()?;
        let gl = Gles::load()?;
        // SAFETY: EGL/GL calls with checked results; the context is current on this thread after.
        unsafe {
            let dpy = (egl.eglGetDisplay)(std::ptr::null_mut());
            if dpy.is_null() || (egl.eglInitialize)(dpy, std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
                bail!("cannot open the EGL display (error {:#x})", (egl.eglGetError)());
            }
            let exts = CStr::from_ptr((egl.eglQueryString)(dpy, EGL_EXTENSIONS)).to_string_lossy();
            for e in ["EGL_KHR_image_base", "EGL_ANDROID_image_native_buffer", "EGL_KHR_surfaceless_context"] {
                if !exts.split(' ').any(|x| x == e) {
                    bail!("EGL lacks {e}");
                }
            }
            (egl.eglBindAPI)(EGL_OPENGL_ES_API);
            let attrs = [EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT, EGL_NONE];
            let (mut cfg, mut n) = (std::ptr::null_mut(), 0);
            if (egl.eglChooseConfig)(dpy, attrs.as_ptr(), &mut cfg, 1, &mut n) == 0 || n < 1 {
                bail!("no OpenGL ES 3 configuration");
            }
            let cattrs = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
            let ctx = (egl.eglCreateContext)(dpy, cfg, std::ptr::null_mut(), cattrs.as_ptr());
            if ctx.is_null() {
                bail!("cannot create an OpenGL ES 3 context (error {:#x})", (egl.eglGetError)());
            }
            if (egl.eglMakeCurrent)(dpy, std::ptr::null_mut(), std::ptr::null_mut(), ctx) == 0 {
                bail!("cannot make the context current (error {:#x})", (egl.eglGetError)());
            }
            let proc = |name: &CStr| {
                let p = (egl.eglGetProcAddress)(name.as_ptr());
                if p.is_null() { Err(anyhow!("no {}", name.to_string_lossy())) } else { Ok(p) }
            };
            let create_image: CreateImage = std::mem::transmute(proc(c"eglCreateImageKHR")?);
            let destroy_image: DestroyImage = std::mem::transmute(proc(c"eglDestroyImageKHR")?);
            let image_target_texture: ImageTargetTexture =
                std::mem::transmute(proc(c"glEGLImageTargetTexture2DOES")?);

            let renderer = CStr::from_ptr((gl.glGetString)(GL_RENDERER)).to_string_lossy().into_owned();
            let glexts = CStr::from_ptr((gl.glGetString)(GL_EXTENSIONS)).to_string_lossy().into_owned();
            for e in ["GL_EXT_YUV_target", "GL_OES_EGL_image_external_essl3"] {
                if !glexts.split(' ').any(|x| x == e) {
                    bail!("the GPU ({renderer}) lacks {e}, needed to draw into the encoder's buffers");
                }
            }

            let mut gpu = Gpu {
                egl,
                gl,
                create_image,
                destroy_image,
                image_target_texture,
                dpy,
                ctx,
                prog: 0,
                u_size: -1,
                u_time: -1,
                u_stamp: -1,
                u_stamp_on: -1,
                src_image: std::ptr::null_mut(),
                src_tex: 0,
                targets: Vec::new(),
                width,
                height,
                renderer,
            };
            gpu.build_program(source, matrix)?;
            Ok(gpu)
        }
    }

    unsafe fn compile(&self, kind: c_uint, src: &str) -> Result<c_uint> {
        let gl = &self.gl;
        unsafe {
            let s = (gl.glCreateShader)(kind);
            let c = CString::new(src)?;
            let ptr = c.as_ptr();
            (gl.glShaderSource)(s, 1, &ptr, std::ptr::null());
            (gl.glCompileShader)(s);
            let mut ok = 0;
            (gl.glGetShaderiv)(s, GL_COMPILE_STATUS, &mut ok);
            if ok == 0 {
                let mut log = vec![0 as c_char; 4096];
                (gl.glGetShaderInfoLog)(s, log.len() as c_int, std::ptr::null_mut(), log.as_mut_ptr());
                bail!("shader: {}", CStr::from_ptr(log.as_ptr()).to_string_lossy());
            }
            Ok(s)
        }
    }

    fn build_program(&mut self, source: Source, matrix: Matrix) -> Result<()> {
        let matrix = match matrix {
            Matrix::Bt601 => "itu_601",
            Matrix::Bt709 => "itu_709",
        };
        let mut fs = FRAGMENT_SHADER.replace("MATRIX", matrix);
        if source == Source::TestPattern {
            fs = fs.replacen("precision highp float;", "precision highp float;\n#define TEST_PATTERN 1", 1);
        }
        // SAFETY: GL calls with the context current.
        unsafe {
            let gl = &self.gl;
            let vs = self.compile(GL_VERTEX_SHADER, VERTEX_SHADER)?;
            let fsh = self.compile(GL_FRAGMENT_SHADER, &fs)?;
            let prog = (gl.glCreateProgram)();
            (gl.glAttachShader)(prog, vs);
            (gl.glAttachShader)(prog, fsh);
            (gl.glLinkProgram)(prog);
            (gl.glDeleteShader)(vs);
            (gl.glDeleteShader)(fsh);
            let mut ok = 0;
            (gl.glGetProgramiv)(prog, GL_LINK_STATUS, &mut ok);
            if ok == 0 {
                let mut log = vec![0 as c_char; 4096];
                (gl.glGetProgramInfoLog)(prog, log.len() as c_int, std::ptr::null_mut(), log.as_mut_ptr());
                bail!("shader program: {}", CStr::from_ptr(log.as_ptr()).to_string_lossy());
            }
            (gl.glUseProgram)(prog);
            let loc = |n: &CStr| (gl.glGetUniformLocation)(prog, n.as_ptr());
            (gl.glUniform1i)(loc(c"u_src"), 0);
            self.u_size = loc(c"u_size");
            self.u_time = loc(c"u_time");
            self.u_stamp = loc(c"u_stamp");
            self.u_stamp_on = loc(c"u_stamp_on");
            (gl.glUniform2f)(self.u_size, self.width as f32, self.height as f32);
            (gl.glUniform1i)(self.u_stamp_on, 0);
            self.prog = prog;
        }
        Ok(())
    }

    fn image(&self, anwb: P) -> Result<P> {
        let attrs = [EGL_IMAGE_PRESERVED_KHR, 1, EGL_NONE];
        // SAFETY: anwb is a live ANativeWindowBuffer from Mir's client library.
        let img = unsafe {
            (self.create_image)(self.dpy, std::ptr::null_mut(), EGL_NATIVE_BUFFER_ANDROID, anwb, attrs.as_ptr())
        };
        if img.is_null() {
            // SAFETY: plain query.
            bail!("cannot import a buffer into EGL (error {:#x})", unsafe { (self.egl.eglGetError)() });
        }
        Ok(img)
    }

    /// The buffer the compositor captures into (sampled 1:1, it has the targets' size).
    pub fn set_source(&mut self, anwb: P) -> Result<()> {
        let img = self.image(anwb)?;
        // SAFETY: GL calls with the context current.
        unsafe {
            let gl = &self.gl;
            let mut tex = 0;
            (gl.glGenTextures)(1, &mut tex);
            (gl.glActiveTexture)(GL_TEXTURE0);
            (gl.glBindTexture)(GL_TEXTURE_EXTERNAL_OES, tex);
            (gl.glTexParameteri)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (gl.glTexParameteri)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            (self.image_target_texture)(GL_TEXTURE_EXTERNAL_OES, img);
            self.src_image = img;
            self.src_tex = tex;
        }
        Ok(())
    }

    /// One of the encoder's NV12 buffers, as a framebuffer to draw into. Returns its index.
    pub fn add_target(&mut self, anwb: P) -> Result<usize> {
        let img = self.image(anwb)?;
        // SAFETY: GL calls with the context current.
        unsafe {
            let gl = &self.gl;
            let (mut tex, mut fbo) = (0, 0);
            (gl.glGenTextures)(1, &mut tex);
            (gl.glBindTexture)(GL_TEXTURE_EXTERNAL_OES, tex);
            (self.image_target_texture)(GL_TEXTURE_EXTERNAL_OES, img);
            (gl.glGenFramebuffers)(1, &mut fbo);
            (gl.glBindFramebuffer)(GL_FRAMEBUFFER, fbo);
            (gl.glFramebufferTexture2D)(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_EXTERNAL_OES, tex, 0);
            let st = (gl.glCheckFramebufferStatus)(GL_FRAMEBUFFER);
            if st != GL_FRAMEBUFFER_COMPLETE {
                bail!("the GPU cannot draw into the encoder's buffer (framebuffer status {st:#x})");
            }
            (gl.glBindTexture)(GL_TEXTURE_EXTERNAL_OES, self.src_tex);
            self.targets.push(Target { image: img, tex, fbo });
        }
        Ok(self.targets.len() - 1)
    }

    /// Converts the captured frame (or draws the test pattern) into target `index` and waits until
    /// the GPU is done, so the encoder can take the buffer.
    pub fn convert(&self, index: usize, time: f32, stamp: Option<(u16, u32)>) {
        // SAFETY: GL calls with the context current.
        unsafe {
            let gl = &self.gl;
            (gl.glBindFramebuffer)(GL_FRAMEBUFFER, self.targets[index].fbo);
            (gl.glViewport)(0, 0, self.width as c_int, self.height as c_int);
            (gl.glUniform1f)(self.u_time, time);
            match stamp {
                Some((n, ms)) => {
                    (gl.glUniform1i)(self.u_stamp_on, 1);
                    (gl.glUniform2ui)(self.u_stamp, n as c_uint, ms);
                }
                None => (gl.glUniform1i)(self.u_stamp_on, 0),
            }
            (gl.glDrawArrays)(GL_TRIANGLES, 0, 3);
            (gl.glFinish)();
        }
    }

    pub fn make_current(&self) -> Result<()> {
        // SAFETY: our display and context.
        if unsafe { (self.egl.eglMakeCurrent)(self.dpy, std::ptr::null_mut(), std::ptr::null_mut(), self.ctx) } == 0 {
            bail!("cannot make the GL context current");
        }
        Ok(())
    }

    pub fn release_current(&self) {
        let n = std::ptr::null_mut();
        // SAFETY: our display.
        unsafe { (self.egl.eglMakeCurrent)(self.dpy, n, n, n) };
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: objects of this context, deleted once, with it current.
        unsafe {
            if self.make_current().is_ok() {
                let gl = &self.gl;
                for t in self.targets.drain(..) {
                    (gl.glDeleteFramebuffers)(1, &t.fbo);
                    (gl.glDeleteTextures)(1, &t.tex);
                    (self.destroy_image)(self.dpy, t.image);
                }
                if self.src_tex != 0 {
                    (gl.glDeleteTextures)(1, &self.src_tex);
                    (self.destroy_image)(self.dpy, self.src_image);
                }
                (gl.glDeleteProgram)(self.prog);
                (gl.glGetError)();
            }
            self.release_current();
            (self.egl.eglDestroyContext)(self.dpy, self.ctx);
            (self.egl.eglTerminate)(self.dpy);
        }
    }
}
