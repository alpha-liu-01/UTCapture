// SPDX-License-Identifier: GPL-3.0-or-later
//! Colour conversion on the GPU: the captured RGBA buffer is sampled as a texture and drawn into the
//! encoder's raw buffers, which the encoder then reads by their dma-bufs (docs/m2/). Two ways:
//!
//! - `Yuv`: the target is an NV12 buffer (a vendor HAL format laid out like the encoder's) and the
//!   shader writes Y'CbCr through GL_EXT_YUV_target; the driver lays out the planes.
//! - `Packed`: portable. The target is a plain RGBA buffer whose lines are the encoder's lines; each
//!   pixel the shader writes is 4 bytes of the NV12 frame (4 luma samples, or 2 Cb/Cr pairs), with
//!   the conversion and the 2x2 chroma averaging done in the shader.
//!
//! Both paths share the picture: the captured screen or a test pattern, with the measurement stamp.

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
    fn glUniform1ui(c_int, c_uint);
    fn glViewport(c_int, c_int, c_int, c_int);
    fn glDrawArrays(c_uint, c_int, c_int);
    fn glFinish();
});

const EGL_NONE: c_int = 0x3038;
const EGL_RENDERABLE_TYPE: c_int = 0x3040;
const EGL_OPENGL_ES3_BIT: c_int = 0x40;
const EGL_CONTEXT_CLIENT_VERSION: c_int = 0x3098;
const EGL_OPENGL_ES_API: c_uint = 0x30A0;
const EGL_VENDOR: c_int = 0x3053;
const EGL_VERSION: c_int = 0x3054;
const EGL_EXTENSIONS: c_int = 0x3055;
const EGL_NATIVE_BUFFER_ANDROID: c_uint = 0x3140;
const EGL_IMAGE_PRESERVED_KHR: c_int = 0x30D2;

const GL_TEXTURE_2D: c_uint = 0x0DE1;
const GL_TEXTURE_EXTERNAL_OES: c_uint = 0x8D65;
const GL_TEXTURE0: c_uint = 0x84C0;
const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
const GL_NEAREST: c_int = 0x2600;
const GL_FRAMEBUFFER: c_uint = 0x8D40;
const GL_COLOR_ATTACHMENT0: c_uint = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: c_uint = 0x8CD5;
const GL_VERTEX_SHADER: c_uint = 0x8B31;
const GL_FRAGMENT_SHADER: c_uint = 0x8B30;
const GL_COMPILE_STATUS: c_uint = 0x8B81;
const GL_LINK_STATUS: c_uint = 0x8B82;
const GL_TRIANGLES: c_uint = 4;
const GL_RENDERER: c_uint = 0x1F01;
const GL_VERSION: c_uint = 0x1F02;
const GL_EXTENSIONS: c_uint = 0x1F03;

type CreateImage = unsafe extern "C" fn(P, P, c_uint, P, *const c_int) -> P;
type DestroyImage = unsafe extern "C" fn(P, P) -> c_uint;
type ImageTargetTexture = unsafe extern "C" fn(c_uint, P);

/// Which Y'CbCr matrix the conversion uses (written into the stream too).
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

/// How the GPU writes the encoder's NV12 (see the module comment).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Yuv,
    /// The encoder's layout (bytes per line, the line where the chroma plane starts) and the RGBA
    /// buffer's bytes per line (gralloc may pad lines more than the encoder does).
    Packed { stride: u32, uv_row: u32, line: u32 },
}

const VERTEX_SHADER: &str = r#"#version 300 es
void main() {
    // One triangle covering the target; no vertex buffers.
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

// The picture at a pixel centre `p` of the WxH frame. Row 0 (the top of the screen) is
// gl_FragCoord.y 0..1: both the captured buffer and the targets are Android buffers in memory
// order, so nothing is flipped.
const PICTURE: &str = r#"
precision highp float;
precision highp int;
uniform samplerExternalOES u_src;
uniform vec2 u_size;      // frame size in pixels (as encoded)
uniform vec2 u_src_size;  // captured size in pixels (the panel's orientation)
uniform int u_rotate;     // degrees clockwise the picture is turned: 0, 90, 180, 270
uniform float u_time;     // seconds, for the test pattern
uniform uvec2 u_stamp;    // x: frame number (16 bits), y: wall clock in ms (32 bits)
uniform int u_stamp_on;

vec3 test_pattern(vec2 uv) {
    vec2 c = vec2(0.5 + 0.35 * cos(u_time * 1.3), 0.5 + 0.4 * sin(u_time * 0.9));
    if (length((uv - c) * u_size) < 0.08 * u_size.x) return vec3(1.0);
    int bar = int(uv.x * 8.0);
    return vec3(bar & 1, (bar >> 1) & 1, (bar >> 2) & 1) * (0.25 + 0.75 * uv.y);
}

// The captured pixel shown at frame position p.
vec2 to_source(vec2 p) {
    if (u_rotate == 90) return vec2(p.y, u_src_size.y - p.x);
    if (u_rotate == 180) return u_src_size - p;
    if (u_rotate == 270) return vec2(u_src_size.x - p.y, p.x);
    return p;
}

vec3 picture(vec2 p) {
    // Measurement stamp: 48 blocks of 16x16 in the top-left corner, most significant bit first
    // (spikes/m1/latency.py reads it).
    if (u_stamp_on != 0 && p.y < 16.0 && p.x < 768.0) {
        int i = int(p.x) / 16;
        uint bit = i < 16 ? (u_stamp.x >> uint(15 - i)) & 1u : (u_stamp.y >> uint(47 - i)) & 1u;
        return vec3(float(bit));
    }
#ifdef TEST_PATTERN
    return test_pattern(p / u_size);
#else
    return texture(u_src, to_source(p) / u_src_size).rgb;
#endif
}
"#;

const MAIN_YUV: &str = r#"
layout(yuv) out vec4 color;
void main() {
    color = vec4(rgb_2_yuv(picture(gl_FragCoord.xy), MATRIX), 1.0);
}
"#;

// Each output pixel is 4 bytes of the encoder's buffer. The RGBA buffer is taken as a run of bytes
// (its own lines may be longer than the encoder's): the pixel's byte offset gives the encoder's line
// and the column of its first byte.
const MAIN_PACKED: &str = r#"
uniform float u_uv_row;   // first line of the chroma plane
uniform uint u_stride;    // the encoder's bytes per line
uniform uint u_line;      // the RGBA buffer's bytes per line
out vec4 color;
const float KR = KR_VALUE;
const float KB = KB_VALUE;

float luma(vec3 c) {
    return (16.0 + 219.0 * dot(c, vec3(KR, 1.0 - KR - KB, KB))) / 255.0;
}
vec2 chroma(vec3 c) {
    float y = dot(c, vec3(KR, 1.0 - KR - KB, KB));
    return (128.0 + 224.0 * vec2((c.b - y) / (2.0 * (1.0 - KB)), (c.r - y) / (2.0 * (1.0 - KR)))) / 255.0;
}
void main() {
    uint offset = uint(gl_FragCoord.y) * u_line + uint(gl_FragCoord.x) * 4u;
    float row = float(offset / u_stride);
    float col = float(offset % u_stride);   // first byte of this pixel in the encoder's line
    vec4 o = vec4(16.0 / 255.0);
    if (row < u_size.y) {
        for (int i = 0; i < 4; i++) {
            float x = col + float(i);
            if (x < u_size.x) o[i] = luma(picture(vec2(x + 0.5, row + 0.5)));
        }
    } else if (row >= u_uv_row) {
        o = vec4(128.0 / 255.0);
        float r = row - u_uv_row;
        if (r < u_size.y * 0.5) {
            for (int j = 0; j < 2; j++) {
                vec2 c = vec2(col + 2.0 * float(j), 2.0 * r);   // top-left pixel of the 2x2 block
                if (c.x < u_size.x) {
                    vec3 avg = (picture(c + vec2(0.5, 0.5)) + picture(c + vec2(1.5, 0.5)) +
                                picture(c + vec2(0.5, 1.5)) + picture(c + vec2(1.5, 1.5))) * 0.25;
                    vec2 cc = chroma(avg);
                    o[2 * j] = cc.x;
                    o[2 * j + 1] = cc.y;
                }
            }
        }
    }
    color = o;
}
"#;

struct Target {
    image: P,
    tex: c_uint,
    fbo: c_uint,
    width: u32,
    height: u32,
}

/// What the probe reports about EGL and GL.
pub struct Info {
    pub egl: String,
    pub renderer: String,
    pub version: String,
    pub yuv_target: bool,
    pub egl_extensions: Vec<String>,
    pub gl_extensions: Vec<String>,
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
    mode: Mode,
    u_time: c_int,
    u_stamp: c_int,
    u_stamp_on: c_int,
    src_image: P,
    src_tex: c_uint,
    targets: Vec<Target>,
    width: u32,
    height: u32,
    pub info: Info,
}

// EGL and GL objects are used by one thread at a time; the context is released before handing over.
unsafe impl Send for Gpu {}

fn has(list: &[String], e: &str) -> bool {
    list.iter().any(|x| x == e)
}

impl Gpu {
    /// An OpenGL ES 3 context without a surface, current on this thread.
    pub fn new(width: u32, height: u32) -> Result<Gpu> {
        let egl = Egl::load()?;
        let gl = Gles::load()?;
        // SAFETY: EGL/GL calls with checked results; the context is current on this thread after.
        unsafe {
            let dpy = (egl.eglGetDisplay)(std::ptr::null_mut());
            if dpy.is_null() || (egl.eglInitialize)(dpy, std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
                bail!("cannot open the EGL display (error {:#x})", (egl.eglGetError)());
            }
            let s = |p: *const c_char| CStr::from_ptr(p).to_string_lossy().into_owned();
            let egl_extensions: Vec<String> =
                s((egl.eglQueryString)(dpy, EGL_EXTENSIONS)).split_whitespace().map(String::from).collect();
            for e in ["EGL_KHR_image_base", "EGL_ANDROID_image_native_buffer", "EGL_KHR_surfaceless_context"] {
                if !has(&egl_extensions, e) {
                    bail!("EGL lacks {e}");
                }
            }
            let egl_name = format!("{} {}", s((egl.eglQueryString)(dpy, EGL_VENDOR)), s((egl.eglQueryString)(dpy, EGL_VERSION)));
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

            let gl_extensions: Vec<String> =
                s((gl.glGetString)(GL_EXTENSIONS)).split_whitespace().map(String::from).collect();
            if !has(&gl_extensions, "GL_OES_EGL_image_external_essl3") {
                bail!("the GPU lacks GL_OES_EGL_image_external_essl3, needed to read the captured screen");
            }
            let info = Info {
                egl: egl_name,
                renderer: s((gl.glGetString)(GL_RENDERER)),
                version: s((gl.glGetString)(GL_VERSION)),
                yuv_target: has(&gl_extensions, "GL_EXT_YUV_target"),
                egl_extensions,
                gl_extensions,
            };
            Ok(Gpu {
                egl,
                gl,
                create_image,
                destroy_image,
                image_target_texture,
                dpy,
                ctx,
                prog: 0,
                mode: Mode::Yuv,
                u_time: -1,
                u_stamp: -1,
                u_stamp_on: -1,
                src_image: std::ptr::null_mut(),
                src_tex: 0,
                targets: Vec::new(),
                width,
                height,
                info,
            })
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
                (gl.glDeleteShader)(s);
                bail!("shader: {}", CStr::from_ptr(log.as_ptr()).to_string_lossy());
            }
            Ok(s)
        }
    }

    /// Builds the shader for `mode`; call before adding targets.
    /// `rotate`: degrees clockwise the picture is turned (0, 90, 180, 270); `src`: the captured size.
    pub fn build(&mut self, mode: Mode, source: Source, matrix: Matrix, rotate: u32, src: (u32, u32)) -> Result<()> {
        if mode == Mode::Yuv && !self.info.yuv_target {
            bail!("the GPU lacks GL_EXT_YUV_target");
        }
        let mut fs = String::from("#version 300 es\n#extension GL_OES_EGL_image_external_essl3 : require\n");
        if mode == Mode::Yuv {
            fs += "#extension GL_EXT_YUV_target : require\n";
        }
        if source == Source::TestPattern {
            fs += "#define TEST_PATTERN 1\n";
        }
        fs += PICTURE;
        let (kr, kb, std) = match matrix {
            Matrix::Bt601 => ("0.299", "0.114", "itu_601"),
            Matrix::Bt709 => ("0.2126", "0.0722", "itu_709"),
        };
        fs += &match mode {
            Mode::Yuv => MAIN_YUV.replace("MATRIX", std),
            Mode::Packed { .. } => MAIN_PACKED.replace("KR_VALUE", kr).replace("KB_VALUE", kb),
        };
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
                (gl.glDeleteProgram)(prog);
                bail!("shader program: {}", CStr::from_ptr(log.as_ptr()).to_string_lossy());
            }
            if self.prog != 0 {
                (gl.glDeleteProgram)(self.prog);
            }
            (gl.glUseProgram)(prog);
            let loc = |n: &CStr| (gl.glGetUniformLocation)(prog, n.as_ptr());
            (gl.glUniform1i)(loc(c"u_src"), 0);
            (gl.glUniform2f)(loc(c"u_size"), self.width as f32, self.height as f32);
            (gl.glUniform2f)(loc(c"u_src_size"), src.0 as f32, src.1 as f32);
            (gl.glUniform1i)(loc(c"u_rotate"), rotate as c_int);
            if let Mode::Packed { stride, uv_row, line } = mode {
                (gl.glUniform1f)(loc(c"u_uv_row"), uv_row as f32);
                (gl.glUniform1ui)(loc(c"u_stride"), stride);
                (gl.glUniform1ui)(loc(c"u_line"), line);
            }
            self.u_time = loc(c"u_time");
            self.u_stamp = loc(c"u_stamp");
            self.u_stamp_on = loc(c"u_stamp_on");
            (gl.glUniform1i)(self.u_stamp_on, 0);
            self.prog = prog;
            self.mode = mode;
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

    /// The buffer the compositor captures into (it has the frame's size).
    pub fn set_source(&mut self, anwb: P) -> Result<()> {
        let img = self.image(anwb)?;
        // SAFETY: GL calls with the context current.
        unsafe {
            let gl = &self.gl;
            let mut tex = 0;
            (gl.glGenTextures)(1, &mut tex);
            (gl.glActiveTexture)(GL_TEXTURE0);
            (gl.glBindTexture)(GL_TEXTURE_EXTERNAL_OES, tex);
            // Sampled at texel centres only: exact values, and the packed path averages chroma itself.
            (gl.glTexParameteri)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.glTexParameteri)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            (self.image_target_texture)(GL_TEXTURE_EXTERNAL_OES, img);
            self.src_image = img;
            self.src_tex = tex;
        }
        Ok(())
    }

    /// One of the encoder's raw buffers (`width` x `height` pixels of the buffer's own format), as a
    /// framebuffer to draw into. Returns its index.
    pub fn add_target(&mut self, anwb: P, width: u32, height: u32) -> Result<usize> {
        let img = self.image(anwb)?;
        // A YUV image can only be an external texture; an RGBA one is an ordinary 2D texture.
        let target = if self.mode == Mode::Yuv { GL_TEXTURE_EXTERNAL_OES } else { GL_TEXTURE_2D };
        // SAFETY: GL calls with the context current.
        unsafe {
            let gl = &self.gl;
            let (mut tex, mut fbo) = (0, 0);
            (gl.glActiveTexture)(GL_TEXTURE0 + 1);
            (gl.glGenTextures)(1, &mut tex);
            (gl.glBindTexture)(target, tex);
            (self.image_target_texture)(target, img);
            (gl.glGenFramebuffers)(1, &mut fbo);
            (gl.glBindFramebuffer)(GL_FRAMEBUFFER, fbo);
            (gl.glFramebufferTexture2D)(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, target, tex, 0);
            let st = (gl.glCheckFramebufferStatus)(GL_FRAMEBUFFER);
            (gl.glBindTexture)(target, 0);
            (gl.glActiveTexture)(GL_TEXTURE0);
            let t = Target { image: img, tex, fbo, width, height };
            if st != GL_FRAMEBUFFER_COMPLETE {
                self.delete_target(t);
                bail!("the GPU cannot draw into the encoder's buffer (framebuffer status {st:#x})");
            }
            self.targets.push(t);
        }
        Ok(self.targets.len() - 1)
    }

    fn delete_target(&self, t: Target) {
        // SAFETY: objects of this context.
        unsafe {
            (self.gl.glDeleteFramebuffers)(1, &t.fbo);
            (self.gl.glDeleteTextures)(1, &t.tex);
            (self.destroy_image)(self.dpy, t.image);
        }
    }

    /// Drops every target (to start over with another mode).
    pub fn clear_targets(&mut self) {
        for t in std::mem::take(&mut self.targets) {
            self.delete_target(t);
        }
    }

    /// Converts the captured frame (or draws the test pattern) into target `index` and waits until
    /// the GPU is done, so the encoder can take the buffer.
    pub fn convert(&self, index: usize, time: f32, stamp: Option<(u16, u32)>) {
        let t = &self.targets[index];
        // SAFETY: GL calls with the context current.
        unsafe {
            let gl = &self.gl;
            (gl.glBindFramebuffer)(GL_FRAMEBUFFER, t.fbo);
            (gl.glViewport)(0, 0, t.width as c_int, t.height as c_int);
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
                self.clear_targets();
                let gl = &self.gl;
                if self.src_tex != 0 {
                    (gl.glDeleteTextures)(1, &self.src_tex);
                    (self.destroy_image)(self.dpy, self.src_image);
                }
                if self.prog != 0 {
                    (gl.glDeleteProgram)(self.prog);
                }
                (gl.glGetError)();
            }
            self.release_current();
            (self.egl.eglDestroyContext)(self.dpy, self.ctx);
            (self.egl.eglTerminate)(self.dpy);
        }
    }
}
