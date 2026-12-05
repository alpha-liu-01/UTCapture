// SPDX-License-Identifier: GPL-3.0-or-later
//! utcapture-server: UTCapture's phone side. Captures the screen through the system compositor
//! (Mir 1), converts it to NV12 on the GPU, encodes it with the hardware encoder (V4L2) and serves
//! it as MPEG-TS over TCP. The CPU never touches a pixel: see docs/m2/.
//!
//! Started by pc/utcapture over adb; prints `READY port=... size=WxH codec=...` when it listens.

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { eprintln!("[utcapture] {}", format_args!($($t)*)) };
}

mod audio;
mod dl;
mod display;
mod gpu;
mod mir;
mod output;
mod scrcpy;
mod v4l2;

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::Parser;
use gstreamer as gst;
use gstreamer::glib;
use gstreamer::prelude::*;

use gpu::{Gpu, Matrix, Mode, Source};
use mir::Mir;
use output::{Container, Output};
use v4l2::{Codec, Encoder};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const STATIC_TLS: &str = "glibc.rtld.optional_static_tls";
const STATIC_TLS_VALUE: &str = "glibc.rtld.optional_static_tls=4096";

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum SourceArg {
    /// the phone's screen
    Screen,
    /// a moving test pattern drawn on the GPU (no capture session)
    Test,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum ConvertArg {
    /// yuv if the phone can, else packed
    Auto,
    /// GL_EXT_YUV_target into Qualcomm NV12 buffers
    Yuv,
    /// portable: the shader packs NV12 bytes into RGBA buffers
    Packed,
}

#[derive(Parser, Debug)]
#[command(version, about = "UTCapture phone server: streams the screen of an Ubuntu Touch phone")]
struct Args {
    /// 'full', the short edge in pixels (keeps the aspect ratio), or WxH as encoded
    #[arg(long, default_value = "1080")]
    size: String,
    #[arg(long, default_value_t = 60)]
    fps: u32,
    /// Mbit/s
    #[arg(long, default_value_t = 16.0)]
    bitrate: f64,
    #[arg(long, value_enum, default_value = "h264")]
    codec: Codec,
    /// seconds between keyframes
    #[arg(long, default_value_t = 1.0)]
    gop: f64,
    /// 0.0.0.0 to accept viewers over Wi-Fi
    #[arg(long, default_value = "127.0.0.1")]
    listen: String,
    #[arg(long, default_value_t = 27183)]
    port: u16,
    /// draw a measurement stamp (latency tests, spikes/m1/latency.py)
    #[arg(long)]
    stamp: bool,
    /// seconds between status lines
    #[arg(long, default_value_t = 2.0)]
    stats_interval: f64,
    #[arg(long, value_enum, default_value = "screen")]
    source: SourceArg,
    #[arg(long, value_enum, default_value = "ts")]
    container: Container,
    /// MPEG-TS packets per write: 0 sends each frame at once (lowest delay), 7 suits UDP
    #[arg(long, default_value_t = 0)]
    ts_alignment: u32,
    /// log how long each stage takes
    #[arg(long)]
    timing: bool,
    /// stop when standard input closes (pc/utcapture keeps it open through adb)
    #[arg(long)]
    exit_on_stdin_eof: bool,
    /// Y'CbCr matrix (written into the stream)
    #[arg(long, value_enum, default_value = "bt709")]
    matrix: Matrix,
    #[arg(long, default_value = "/run/mir_socket")]
    mir_socket: String,
    /// V4L2 encoder device (default: the first video device whose name says encoder)
    #[arg(long)]
    encoder: Option<String>,
    /// where the encoder's coded buffers come from ('none': gralloc, through the compositor)
    #[arg(long, default_value = "/dev/dma_heap/system")]
    dma_heap: String,
    /// frames in flight between the GPU and the encoder
    #[arg(long, default_value_t = 4)]
    buffers: u32,
    /// no sound (by default what the phone's speaker plays is sent too)
    #[arg(long)]
    no_audio: bool,
    #[arg(long, value_enum, default_value = "opus")]
    audio_codec: audio::AudioCodec,
    /// kbit/s
    #[arg(long, default_value_t = 128)]
    audio_bitrate: u32,
    /// PulseAudio source to record (default: the monitor of the default sink, what it plays)
    #[arg(long, default_value = "@DEFAULT_MONITOR@")]
    audio_device: String,
    /// how the GPU writes the encoder's frames
    #[arg(long, value_enum, default_value = "auto")]
    convert: ConvertArg,
    /// leave the encoder's low-latency mode off
    #[arg(long)]
    no_low_latency: bool,
    /// print what this phone supports (for bug reports) and exit
    #[arg(long)]
    probe: bool,
    /// turn the picture clockwise by this many degrees (0, 90, 180, 270), e.g. 90 or 270 for a phone
    /// used in landscape
    #[arg(long, default_value_t = 0, value_parser = parse_rotation)]
    rotate: u32,
    /// speak scrcpy's protocol to scrcpy's client, which passes its version and key=value options
    /// (started by pc/utcapture-adb in place of scrcpy's own server)
    #[arg(long, value_name = "VERSION")]
    scrcpy: Option<String>,
    /// the scrcpy client's key=value options (with --scrcpy)
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
    scrcpy_options: Vec<String>,
    /// set an encoder control, ID=VALUE (ID in hex as 0x..., repeatable; spikes/m2/v4l2_ctrls.py lists them)
    #[arg(long, value_parser = parse_ctrl)]
    encoder_ctrl: Vec<(u32, i32)>,
}

fn parse_rotation(s: &str) -> Result<u32, String> {
    match s.parse::<u32>() {
        Ok(r @ (0 | 90 | 180 | 270)) => Ok(r),
        _ => Err("one of 0, 90, 180, 270".into()),
    }
}

fn parse_ctrl(s: &str) -> Result<(u32, i32), String> {
    let (id, v) = s.split_once('=').ok_or("expected ID=VALUE")?;
    let id = match id.strip_prefix("0x") {
        Some(h) => u32::from_str_radix(h, 16),
        None => id.parse(),
    }
    .map_err(|e| e.to_string())?;
    Ok((id, v.parse().map_err(|e: std::num::ParseIntError| e.to_string())?))
}

#[derive(Default)]
struct Stats {
    captured: AtomicU64,
    encoded: AtomicU64,
    dropped: AtomicU64,
    bytes: AtomicU64,
    clients: AtomicI64,
}

#[derive(Default)]
struct Timing {
    capture: Vec<f64>,
    convert: Vec<f64>,
    encode: Vec<f64>,
    queued: Vec<(u64, Instant)>,
    /// pushed to the stream -> first bytes at the TCP sink
    sent: Vec<f64>,
    pushed: std::collections::VecDeque<Instant>,
}

/// Set by a signal or by the PC going away; the main loop checks it.
static STOP: AtomicBool = AtomicBool::new(false);
/// Set once the main loop runs; before that, a stop request ends the process at once.
static RUNNING: AtomicBool = AtomicBool::new(false);

fn request_stop(why: &str) {
    log!("{why}");
    STOP.store(true, Relaxed);
    if !RUNNING.load(Relaxed) {
        log!("stopped while starting");
        std::process::exit(1);
    }
}

/// Watches for SIGINT/SIGTERM/SIGHUP (blocked in every thread) and, with --exit-on-stdin-eof, for
/// the PC closing our standard input. Started before anything else, so a server that is still
/// starting can be stopped too.
fn start_watchers(stdin: bool) -> Result<()> {
    thread::Builder::new().name("signals".into()).spawn(|| {
        let mut sig = 0;
        // SAFETY: a valid signal set; the signals are blocked in every thread.
        unsafe { libc::sigwait(&stop_signals(), &mut sig) };
        request_stop(&format!("signal {sig}"));
    })?;
    if stdin {
        thread::Builder::new().name("stdin".into()).spawn(|| {
            let mut b = [0u8; 64];
            let mut stdin = std::io::stdin();
            while matches!(stdin.read(&mut b), Ok(n) if n > 0) {}
            request_stop("connection to the PC closed");
        })?;
    }
    Ok(())
}

fn mono_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: valid timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

/// libhybris (behind EGL) needs static TLS room, which glibc only takes from the environment at
/// start. adb's non-interactive shell does not set it on every port (UTCapture's
/// docs/port-items-for-giuliac-ut.md, C2), so restart ourselves with it.
fn ensure_static_tls() {
    let cur = std::env::var("GLIBC_TUNABLES").unwrap_or_default();
    if cur.contains(STATIC_TLS) {
        return;
    }
    let new = if cur.is_empty() { STATIC_TLS_VALUE.to_string() } else { format!("{cur}:{STATIC_TLS_VALUE}") };
    let mut args = std::env::args_os();
    let argv0 = args.next().unwrap_or_default();
    // The real path, not /proc/self/exe, so the process keeps its name (pkill -x, ps).
    let exe = std::env::current_exe().unwrap_or_else(|_| "/proc/self/exe".into());
    let err = std::process::Command::new(exe).arg0(argv0).args(args).env("GLIBC_TUNABLES", new).exec();
    log!("cannot restart with {STATIC_TLS_VALUE}: {err}");
}

/// The capture size (in the panel's orientation, even) and the encoded size (turned by `rotate`).
/// `spec`: 'full', the short edge (keeps the aspect ratio) or WxH as encoded.
fn parse_size(spec: &str, sw: u32, sh: u32, rotate: u32) -> Result<((u32, u32), (u32, u32))> {
    let turned = rotate % 180 == 90;
    let (cw, ch) = if spec == "full" {
        (sw, sh)
    } else if let Some((w, h)) = spec.split_once('x') {
        let (w, h): (u32, u32) = (w.parse()?, h.parse()?);
        if turned { (h, w) } else { (w, h) }
    } else {
        let n: u32 = spec.parse().with_context(|| format!("bad --size {spec}"))?;
        if sw <= sh {
            (n, (sh as f64 * n as f64 / sw as f64).round() as u32)
        } else {
            ((sw as f64 * n as f64 / sh as f64).round() as u32, n)
        }
    };
    if cw < 64 || ch < 64 {
        bail!("--size {spec} is too small");
    }
    let c = (cw - cw % 2, ch - ch % 2);
    Ok((c, if turned { (c.1, c.0) } else { c }))
}

/// The first V4L2 encoder that offers the codec.
fn find_encoder(codec: Codec) -> Result<String> {
    let all = v4l2::find_encoders();
    all.iter()
        .find(|e| e.codecs.contains(&codec))
        .map(|e| e.path.clone())
        .with_context(|| format!("no V4L2 {codec:?} encoder found (encoders: {all:?}); give one with --encoder"))
}

struct Capture {
    mir: Mir,
    gpu: Gpu,
    source: Option<mir::Buffer>,
    targets: Vec<mir::Buffer>,
}

// SAFETY: the Mir buffers are used by the capture thread only, then handed back.
unsafe impl Send for Capture {}

struct Shared {
    args: Args,
    enc: Encoder,
    stats: Stats,
    timing: Mutex<Timing>,
    finishing: AtomicBool,
    base_ns: AtomicU64,
}

fn capture_loop(sh: &Shared, cap: Capture) -> Result<Capture> {
    let a = &sh.args;
    cap.gpu.make_current()?;
    let period = Duration::from_secs_f64(1.0 / a.fps as f64);
    let start = Instant::now();
    let mut next = start;
    let mut free: Vec<u32> = (0..cap.targets.len() as u32).rev().collect();
    let mut frame_no: u32 = 0;
    let base = sh.base_ns.load(Relaxed);
    let result = (|| -> Result<()> {
        while !STOP.load(Relaxed) {
            next += period;
            let now = Instant::now();
            if next > now {
                thread::sleep(next - now);
            } else if now - next > period {
                next = now; // fell behind: carry on from now rather than catch up in a burst
            }
            while let Some(i) = sh.enc.reclaim_raw()? {
                free.push(i);
            }
            let Some(k) = free.pop() else {
                sh.stats.dropped.fetch_add(1, Relaxed);
                continue;
            };
            let t0 = Instant::now();
            if let Some(src) = &cap.source {
                cap.mir.capture(src)?;
            }
            let captured = mono_ns();
            let wall_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u32;
            let t1 = Instant::now();
            let stamp = a.stamp.then_some((frame_no as u16, wall_ms));
            cap.gpu.convert(k as usize, (t1 - start).as_secs_f32(), stamp);
            let t2 = Instant::now();
            let ts_us = captured.saturating_sub(base) / 1000;
            let t = &cap.targets[k as usize];
            sh.enc.queue_raw(k, t.fd, t.size as u32, ts_us).context("encoder: queue a frame")?;
            if a.timing {
                let mut tm = sh.timing.lock().unwrap();
                tm.capture.push((t1 - t0).as_secs_f64() * 1e3);
                tm.convert.push((t2 - t1).as_secs_f64() * 1e3);
                tm.queued.push((ts_us, Instant::now()));
            }
            sh.stats.captured.fetch_add(1, Relaxed);
            frame_no = frame_no.wrapping_add(1);
        }
        Ok(())
    })();
    cap.gpu.release_current();
    result.map(|()| cap)
}

/// Where coded frames go: the MPEG-TS server, or a scrcpy client.
enum Sink {
    Ts(Output),
    Scrcpy(scrcpy::Stream),
}

impl Sink {
    fn push(&self, data: Vec<u8>, ts_us: u64, frame_ns: u64, key: bool) -> Result<()> {
        match self {
            Sink::Ts(o) => o.push(data, ts_us * 1000, frame_ns, key),
            Sink::Scrcpy(s) => s.push(&data, ts_us, key).context("the scrcpy client has gone")?,
        }
        Ok(())
    }

    fn end(&self) {
        match self {
            Sink::Ts(o) => o.end(),
            Sink::Scrcpy(s) => s.close(),
        }
    }

    fn stop(&self) {
        match self {
            Sink::Ts(o) => o.stop(),
            Sink::Scrcpy(s) => s.close(),
        }
    }
}

fn drain_loop(sh: &Shared, out: &Sink) -> Result<()> {
    let frame_ns = 1_000_000_000 / sh.args.fps as u64;
    let mut deadline: Option<Instant> = None;
    let result = (|| -> Result<()> {
        loop {
            match sh.enc.next_coded()? {
                Some(c) => {
                    if sh.args.timing {
                        let mut tm = sh.timing.lock().unwrap();
                        if let Some(p) = tm.queued.iter().position(|q| q.0 == c.ts_us) {
                            let (_, t) = tm.queued.swap_remove(p);
                            tm.encode.push(t.elapsed().as_secs_f64() * 1e3);
                        }
                    }
                    if !c.data.is_empty() {
                        sh.stats.encoded.fetch_add(1, Relaxed);
                        sh.stats.bytes.fetch_add(c.data.len() as u64, Relaxed);
                        if sh.args.timing {
                            sh.timing.lock().unwrap().pushed.push_back(Instant::now());
                        }
                        out.push(c.data, c.ts_us, frame_ns, c.key)?;
                    }
                    if c.last {
                        return Ok(());
                    }
                }
                None => {
                    if sh.finishing.load(Relaxed) {
                        let d = *deadline.get_or_insert_with(|| Instant::now() + Duration::from_secs(2));
                        if Instant::now() > d {
                            return Ok(());
                        }
                    }
                    sh.enc.wait(true, 200);
                }
            }
        }
    })();
    out.end();
    result
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn report_loop(sh: &Shared) {
    let interval = Duration::from_secs_f64(sh.args.stats_interval.max(0.2));
    let s = &sh.stats;
    let mut last = (0, 0, 0);
    let mut t0 = Instant::now();
    while !STOP.load(Relaxed) {
        thread::sleep(interval);
        let now = Instant::now();
        let dt = (now - t0).as_secs_f64();
        let cur = (s.captured.load(Relaxed), s.encoded.load(Relaxed), s.bytes.load(Relaxed));
        log!(
            "capture {:5.1} fps, encode {:5.1} fps, {:5.1} Mbit/s, dropped {}, viewers {}",
            (cur.0 - last.0) as f64 / dt,
            (cur.1 - last.1) as f64 / dt,
            (cur.2 - last.2) as f64 * 8.0 / dt / 1e6,
            s.dropped.load(Relaxed),
            s.clients.load(Relaxed)
        );
        if sh.args.timing {
            let mut tm = sh.timing.lock().unwrap();
            log!(
                "median ms: capture {:.2}, convert {:.2}, queued->coded {:.2}, pushed->tcp {:.2}",
                median(&mut tm.capture),
                median(&mut tm.convert),
                median(&mut tm.encode),
                median(&mut tm.sent)
            );
            tm.sent.clear();
            tm.capture.clear();
            tm.convert.clear();
            tm.encode.clear();
            let stale = Instant::now() - Duration::from_secs(5);
            tm.queued.retain(|q| q.1 > stale);
        }
        last = cur;
        t0 = now;
    }
}

/// Opens the encoder. Its coded buffers come from the DMA heap, or, where there is none (older
/// kernels with ION) or `--dma-heap none`, from gralloc through the compositor (BLOB buffers).
fn open_encoder(args: &Args, mir: &mut Mir, device: &str, w: u32, h: u32, buffers: u32) -> Result<Encoder> {
    let heap = if args.dma_heap == "none" {
        log!("coded buffers from gralloc (--dma-heap none)");
        None
    } else {
        match std::fs::File::open(&args.dma_heap) {
            Ok(f) => Some(f),
            Err(e) => {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| log!("no DMA heap {} ({e}); coded buffers from gralloc", args.dma_heap));
                None
            }
        }
    };
    let mut alloc = |size: usize| -> Result<std::os::fd::OwnedFd> {
        use std::os::fd::AsRawFd;
        match &heap {
            Some(f) => v4l2::heap_alloc(f.as_raw_fd(), size),
            None => {
                let b = mir.alloc_android_buffer(
                    size as u32,
                    1,
                    mir::HAL_BLOB,
                    mir::GRALLOC_USAGE_SW_READ_OFTEN | mir::GRALLOC_USAGE_HW_VIDEO_ENCODER,
                )?;
                if b.size < size as u64 {
                    bail!("gralloc gave a {}-byte buffer for {size} bytes", b.size);
                }
                // SAFETY: the buffer's fd stays open while Mir holds the buffer; we keep a duplicate.
                let fd = unsafe { libc::fcntl(b.fd, libc::F_DUPFD_CLOEXEC, 3) };
                if fd < 0 {
                    bail!("cannot duplicate a buffer's fd: {}", std::io::Error::last_os_error());
                }
                // SAFETY: a new fd we own.
                Ok(unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd) })
            }
        }
    };
    Encoder::open(
        device,
        &v4l2::Config {
            width: w,
            height: h,
            fps: args.fps,
            bitrate: (args.bitrate * 1e6) as u32,
            codec: args.codec,
            gop_frames: (args.fps as f64 * args.gop).round() as u32,
            bt709: args.matrix == Matrix::Bt709,
            raw_buffers: buffers,
            coded_buffers: 8,
            low_latency: !args.no_low_latency,
            extra_controls: args.encoder_ctrl.clone(),
        },
        &mut alloc,
    )
}

/// Opens the encoder at the encoded size (w, h), or, if it does not take that size (Stone's takes
/// at most 1920 either way), at the same picture smaller. Returns the encoder, the capture size and
/// the encoded size.
type Fitted = (Encoder, (u32, u32), (u32, u32));
fn open_fitting(args: &Args, mir: &mut Mir, device: &str, (w, h): (u32, u32), buffers: u32) -> Result<Fitted> {
    let mut sizes = vec![(w, h)];
    for limit in [3840, 2560, 1920, 1600, 1280] {
        let long = w.max(h);
        if long > limit {
            let f = limit as f64 / long as f64;
            let even = |v: u32| ((v as f64 * f / 2.0).round() as u32) * 2;
            sizes.push((even(w), even(h)));
        }
    }
    let mut first_err = None;
    for (i, &(tw, th)) in sizes.iter().enumerate() {
        match open_encoder(args, mir, device, tw, th, buffers) {
            Ok(e) => {
                if i > 0 {
                    log!("the encoder does not take {w}x{h}; using {tw}x{th}");
                }
                let captured = if args.rotate % 180 == 90 { (th, tw) } else { (tw, th) };
                return Ok((e, captured, (tw, th)));
            }
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    Err(first_err.unwrap())
}

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Yuv => "yuv (GL_EXT_YUV_target into NV12 buffers)",
        Mode::Packed { .. } => "packed (NV12 bytes in RGBA buffers)",
    }
}

/// Allocates `n` raw buffers the GPU draws into and the encoder reads, in the encoder's layout, and
/// builds the matching shader. `yuv` when it works (and is allowed), else `packed`.
#[derive(Clone, Copy)]
struct Picture {
    source: Source,
    matrix: Matrix,
    rotate: u32,
    captured: (u32, u32),
}

#[allow(clippy::too_many_arguments)]
fn setup_conversion(
    mir: &mut Mir,
    gpu: &mut Gpu,
    enc: &Encoder,
    n: u32,
    w: u32,
    h: u32,
    want: ConvertArg,
    pic: Picture,
) -> Result<(Vec<mir::Buffer>, Mode)> {
    if want != ConvertArg::Packed {
        let mut bufs = Vec::new();
        let r = (|| -> Result<()> {
            gpu.build(Mode::Yuv, pic.source, pic.matrix, pic.rotate, pic.captured)?;
            for _ in 0..n {
                let b = mir.alloc_android_buffer(
                    w,
                    h,
                    mir::HAL_NV12_VENUS,
                    mir::GRALLOC_USAGE_HW_RENDER | mir::GRALLOC_USAGE_HW_VIDEO_ENCODER,
                )?;
                let fits = b.stride == enc.stride && b.size >= enc.raw_size as u64;
                let (stride, size) = (b.stride, b.size);
                bufs.push(b);
                if !fits {
                    bail!(
                        "Qualcomm NV12 buffers do not fit the encoder (stride {stride} for {}, {size} bytes for {})",
                        enc.stride,
                        enc.raw_size
                    );
                }
                gpu.add_target(bufs.last().unwrap().anwb, w, h)?;
            }
            Ok(())
        })();
        match r {
            Ok(()) => return Ok((bufs, Mode::Yuv)),
            Err(e) => {
                gpu.clear_targets();
                for b in bufs {
                    mir.release(b);
                }
                if want == ConvertArg::Yuv {
                    return Err(e);
                }
                log!("conversion: no yuv path ({e:#}); using the portable one");
            }
        }
    }
    // Packed: RGBA buffers holding the encoder's bytes. Gralloc may pad their lines; allocate one to
    // learn its stride, then make the buffers exactly that wide.
    if !enc.stride.is_multiple_of(4) || !enc.uv_offset.is_multiple_of(enc.stride) {
        bail!("the encoder's layout (stride {}, chroma at {}) does not suit the portable conversion", enc.stride, enc.uv_offset);
    }
    let usage = mir::GRALLOC_USAGE_HW_RENDER | mir::GRALLOC_USAGE_HW_TEXTURE;
    let first = mir.alloc_android_buffer(enc.stride / 4, enc.raw_size.div_ceil(enc.stride), mir::HAL_RGBA_8888, usage)?;
    let pw = first.stride;
    mir.release(first);
    let line = pw * 4;
    let rows = enc.raw_size.div_ceil(line);
    let mode = Mode::Packed { stride: enc.stride, uv_row: enc.uv_offset / enc.stride, line };
    gpu.build(mode, pic.source, pic.matrix, pic.rotate, pic.captured)?;
    let mut bufs = Vec::new();
    for _ in 0..n {
        let b = mir.alloc_android_buffer(pw, rows, mir::HAL_RGBA_8888, usage)?;
        if b.stride != pw || b.size < enc.raw_size as u64 {
            bail!(
                "gralloc lays out a {pw}x{rows} RGBA buffer with lines of {} pixels ({} bytes in all); {} bytes needed",
                b.stride,
                b.size,
                enc.raw_size
            );
        }
        gpu.add_target(b.anwb, pw, rows)?;
        bufs.push(b);
    }
    Ok((bufs, mode))
}

fn stop_signals() -> libc::sigset_t {
    // SAFETY: sigset_t is plain data, initialised by sigemptyset.
    unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::sigaddset(&mut set, s);
        }
        set
    }
}

fn run() -> Result<()> {
    let mut args = Args::parse();
    let scrcpy = match &args.scrcpy {
        Some(v) => Some(scrcpy::Params::parse(v, &args.scrcpy_options)?),
        None => None,
    };
    if let Some(p) = &scrcpy {
        if let Some(l) = &p.list {
            println!("UTCapture's server stands in for scrcpy's: {l} is Android's, not available on Ubuntu Touch.");
            println!("For what this phone supports: utcapture --probe");
            return Ok(());
        }
        args.codec = p.codec;
        if let Some(b) = p.video_bit_rate {
            args.bitrate = b as f64 / 1e6;
        }
        if let Some(f) = p.max_fps {
            args.fps = (f.round() as u32).clamp(1, args.fps.max(1));
        }
        if let Some(r) = p.rotate {
            args.rotate = r;
        }
        log!("scrcpy {} client ({:?} stream format)", p.version, p.format);
    }
    // Blocked here, before any thread starts, so every thread inherits it and the signals thread
    // receives them with sigwait.
    // SAFETY: valid signal set.
    unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &stop_signals(), std::ptr::null_mut()) };
    start_watchers(args.exit_on_stdin_eof)?;
    gst::init()?;

    if args.probe {
        return probe(&args);
    }

    let mut mir = Mir::connect(&args.mir_socket)?;
    let screen = mir.output()?;
    let ((mut cw, mut ch), (mut w, mut h)) = parse_size(&args.size, screen.width, screen.height, args.rotate)?;
    if let Some(m) = scrcpy.as_ref().map(|p| p.max_size).filter(|&m| m > 0 && w.max(h) > m) {
        // scrcpy's --max-size: the long edge.
        let f = m as f64 / w.max(h) as f64;
        let even = |v: u32| ((v as f64 * f / 2.0).floor() as u32) * 2;
        (w, h, cw, ch) = (even(w), even(h), even(cw), even(ch));
    }
    let device = match &args.encoder {
        Some(d) => d.clone(),
        None => find_encoder(args.codec)?,
    };
    log!(
        "UTCapture server {VERSION}; screen {}x{} at {:.0} Hz; capturing {cw}x{ch}, turned {} degrees, {w}x{h} at {} fps; encoder {device}",
        screen.width,
        screen.height,
        screen.refresh,
        args.rotate,
        args.fps
    );
    let (enc, (cw, ch), (w, h)) = open_fitting(&args, &mut mir, &device, (w, h), args.buffers)?;

    let source_kind = if args.source == SourceArg::Test { Source::TestPattern } else { Source::Screen };
    let mut gpu = Gpu::new(w, h)?;
    let n = args.buffers.min(enc.raw_slots).max(2);
    let pic = Picture { source: source_kind, matrix: args.matrix, rotate: args.rotate, captured: (cw, ch) };
    let (targets, mode) = setup_conversion(&mut mir, &mut gpu, &enc, n, w, h, args.convert, pic)?;
    let source = if source_kind == Source::Screen {
        mir.start_screencast(&screen, cw, ch)?;
        let b = mir.alloc_capture_buffer(cw, ch)?;
        gpu.set_source(b.anwb)?;
        Some(b)
    } else {
        None
    };
    log!(
        "GPU {}: {} raw buffers of {} bytes (stride {}, chroma at {}), conversion {}, {:?}; encoder takes {}, low latency: {}; screen orientation {}",
        gpu.info.renderer,
        targets.len(),
        enc.raw_size,
        enc.stride,
        enc.uv_offset,
        mode_name(mode),
        args.matrix,
        enc.import(),
        enc.low_latency.as_deref().unwrap_or("no"),
        screen.orientation
    );
    gpu.release_current();
    let cap = Capture { mir, gpu, source, targets };

    let sh = Arc::new(Shared {
        args,
        enc,
        stats: Stats::default(),
        timing: Mutex::new(Timing::default()),
        finishing: AtomicBool::new(false),
        base_ns: AtomicU64::new(0),
    });
    let out = Arc::new(if let Some(p) = &scrcpy {
        Sink::Scrcpy(scrcpy::Stream::open(p, w, h, || request_stop("the scrcpy client has gone"))?)
    } else {
        let (s1, s2) = (sh.clone(), sh.clone());
        let a = &sh.args;
        Sink::Ts(Output::new(
            a.codec,
            a.container,
            a.ts_alignment,
            (!a.no_audio && a.container == Container::Ts).then_some((
                a.audio_device.as_str(),
                a.audio_codec,
                a.audio_bitrate * 1000,
            )),
            &a.listen,
            a.port,
            move |joined, n| {
                s1.stats.clients.store(n as i64, Relaxed);
                if joined {
                    log!("viewer connected ({n} now)");
                    s1.enc.request_keyframe();
                } else {
                    log!("viewer left ({n} now)");
                }
            },
            // With --timing: how long the parser and the muxer held the frames pushed since.
            move || {
                if s2.args.timing {
                    let mut tm = s2.timing.lock().unwrap();
                    let now = Instant::now();
                    while let Some(t) = tm.pushed.pop_front() {
                        tm.sent.push((now - t).as_secs_f64() * 1e3);
                    }
                }
            },
        )?)
    });

    let main_loop = glib::MainLoop::new(None, false);
    let _watch = match &*out {
        Sink::Ts(o) => {
            let ml = main_loop.clone();
            Some(o.pipeline.bus().context("no bus")?.add_watch(move |_, msg| {
                match msg.view() {
                    gst::MessageView::Error(e) => {
                        log!("stream error: {} ({:?})", e.error(), e.debug());
                        ml.quit();
                    }
                    gst::MessageView::Warning(w) => log!(
                        "stream warning from {}: {} ({})",
                        w.src().map(|e| e.name().to_string()).unwrap_or_default(),
                        w.error(),
                        w.debug().unwrap_or_default()
                    ),
                    _ => {}
                }
                glib::ControlFlow::Continue
            })?)
        }
        Sink::Scrcpy(_) => None,
    };
    {
        let ml = main_loop.clone();
        glib::timeout_add(Duration::from_millis(100), move || {
            if STOP.load(Relaxed) {
                ml.quit();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    sh.base_ns.store(
        match &*out {
            Sink::Ts(o) => o.start()?,
            // scrcpy's timestamps count from the stream's start, in microseconds.
            Sink::Scrcpy(_) => mono_ns(),
        },
        Relaxed,
    );
    // scrcpy's sound goes on its own socket, from its own capture on the same clock.
    let _audio = match (&*out, &scrcpy) {
        (Sink::Scrcpy(st), Some(p)) if st.wants_audio() => {
            let (o1, o2, s) = (out.clone(), out.clone(), sh.clone());
            let codec = p.audio_codec.unwrap_or(audio::AudioCodec::Opus);
            let bitrate = p.audio_bit_rate.unwrap_or(sh.args.audio_bitrate * 1000);
            log!("sound: {} as {codec:?} at {} kbit/s", sh.args.audio_device, bitrate / 1000);
            Some(audio::Audio::start(
                &sh.args.audio_device,
                codec,
                bitrate,
                move |cfg| {
                    if let Sink::Scrcpy(st) = &*o1 {
                        let _ = st.push_audio_config(&cfg);
                    }
                },
                move |data, mono| {
                    let base = s.base_ns.load(Relaxed);
                    if let (Sink::Scrcpy(st), Some(t)) = (&*o2, mono.checked_sub(base))
                        && st.push_audio(&data, t / 1000).is_err() {
                            request_stop("the scrcpy client has gone");
                        }
                },
            )?)
        }
        _ => None,
    };
    if display::backlight_on() == Some(false) {
        log!("the screen is off: turning it on");
    }
    let mut keeper = display::DisplayKeeper::new();

    let capture = {
        let s = sh.clone();
        let ml = main_loop.clone();
        thread::Builder::new().name("capture".into()).spawn(move || {
            let r = capture_loop(&s, cap);
            if let Err(e) = &r {
                log!("capture stopped: {e:#}");
            }
            STOP.store(true, Relaxed);
            ml.quit();
            r
        })?
    };
    let drain = {
        let (s, o) = (sh.clone(), out.clone());
        thread::Builder::new().name("drain".into()).spawn(move || {
            if let Err(e) = drain_loop(&s, &o) {
                // A failed encoder, or the scrcpy client gone (its video socket closed): stop.
                request_stop(&format!("stream stopped: {e:#}"));
            }
        })?
    };
    {
        let s = sh.clone();
        thread::Builder::new().name("report".into()).spawn(move || report_loop(&s))?;
    }

    if scrcpy.is_none() {
        println!("READY port={} size={w}x{h} codec={}", sh.args.port, format!("{:?}", sh.args.codec).to_lowercase());
    } else {
        log!("streaming {w}x{h} {:?} to the scrcpy client", sh.args.codec);
    }
    std::io::stdout().flush()?;
    RUNNING.store(true, Relaxed);
    if !STOP.load(Relaxed) {
        main_loop.run();
    }

    log!("stopping");
    STOP.store(true, Relaxed);
    let cap = capture.join().ok().and_then(|r| r.ok());
    sh.enc.stop();
    sh.finishing.store(true, Relaxed);
    let _ = drain.join();
    out.stop();
    keeper.release();
    let s = &sh.stats;
    log!(
        "done: {} frames captured, {} encoded, {} dropped",
        s.captured.load(Relaxed),
        s.encoded.load(Relaxed),
        s.dropped.load(Relaxed)
    );
    // The GL objects go before the Mir buffers they were made from.
    if let Some(c) = cap {
        drop(c.gpu);
        drop(c.mir);
    }
    Ok(())
}

/// --probe: what this phone offers, step by step, for bug reports. Each step reports its own error and
/// the next one still runs.
fn probe(args: &Args) -> Result<()> {
    let mut uname: libc::utsname = unsafe { std::mem::zeroed() };
    // SAFETY: valid struct.
    unsafe { libc::uname(&mut uname) };
    let f = |b: &[libc::c_char]| unsafe { std::ffi::CStr::from_ptr(b.as_ptr()) }.to_string_lossy().into_owned();
    let os = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let osname = os.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).unwrap_or("?").trim_matches('"').to_string();
    let model = std::fs::read_to_string("/proc/device-tree/model").unwrap_or_default();
    println!("utcapture-server {VERSION} --probe");
    println!("system: {osname}; kernel {} {}; {}", f(&uname.release), f(&uname.machine), model.trim_end_matches('\0'));
    println!("GLIBC_TUNABLES: {}", std::env::var("GLIBC_TUNABLES").unwrap_or_default());

    let mut mir = match Mir::connect(&args.mir_socket) {
        Ok(m) => Some(m),
        Err(e) => {
            println!("mir: {e:#}");
            None
        }
    };
    let mut screen = None;
    if let Some(m) = &mir {
        match m.output() {
            Ok(o) => {
                println!(
                    "mir: {} connected; screen {}x{} at {},{} {:.1} Hz, orientation {}",
                    args.mir_socket, o.width, o.height, o.x, o.y, o.refresh, o.orientation
                );
                screen = Some(o);
            }
            Err(e) => println!("mir: {e:#}"),
        }
    }
    let (sw, sh) = screen.map(|o| (o.width, o.height)).unwrap_or((1080, 2400));
    let ((cw, ch), (w, h)) = parse_size(&args.size, sw, sh, args.rotate)?;

    let heaps: Vec<String> = std::fs::read_dir("/dev/dma_heap")
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    println!("dma heaps: {}", if heaps.is_empty() { "none".to_string() } else { heaps.join(" ") });

    let encoders = v4l2::find_encoders();
    if encoders.is_empty() {
        println!("encoders: none found");
    }
    for e in &encoders {
        println!("encoder: {} {}: {:?}, raw {}", e.path, e.driver, e.codecs, e.raw_formats.join(" "));
    }
    let device = args.encoder.clone().or_else(|| encoders.iter().find(|e| e.codecs.contains(&args.codec)).map(|e| e.path.clone()));
    let (mut cw, mut ch, mut w, mut h) = (cw, ch, w, h);
    let enc = device.as_deref().zip(mir.as_mut()).and_then(|(d, m)| match open_fitting(args, m, d, (w, h), 2) {
        Ok((e, c, o)) => {
            (cw, ch, w, h) = (c.0, c.1, o.0, o.1);
            println!(
                "encoder {d} at {w}x{h} {:?}: opens; takes {}; raw stride {}, chroma at {}, {} bytes, {} raw slots; low latency: {}",
                args.codec,
                e.import(),
                e.stride,
                e.uv_offset,
                e.raw_size,
                e.raw_slots,
                e.low_latency.as_deref().unwrap_or("no")
            );
            Some(e)
        }
        Err(err) => {
            println!("encoder {d} at {w}x{h}: {err:#}");
            None
        }
    });

    let mut gpu = match Gpu::new(w, h) {
        Ok(g) => {
            let i = &g.info;
            println!("egl: {}", i.egl);
            println!("gl: {}; {}", i.renderer, i.version);
            for e in ["EGL_EXT_image_dma_buf_import", "EGL_ANDROID_native_fence_sync", "EGL_ANDROID_get_native_client_buffer"] {
                println!("  {e}: {}", if i.egl_extensions.iter().any(|x| x == e) { "yes" } else { "no" });
            }
            for e in ["GL_EXT_YUV_target", "GL_OES_EGL_image_external_essl3"] {
                println!("  {e}: {}", if i.gl_extensions.iter().any(|x| x == e) { "yes" } else { "no" });
            }
            Some(g)
        }
        Err(e) => {
            println!("gpu: {e:#}");
            None
        }
    };

    if let (Some(m), Some(g), Some(e)) = (mir.as_mut(), gpu.as_mut(), enc.as_ref()) {
        for want in [ConvertArg::Yuv, ConvertArg::Packed] {
            let pic = Picture { source: Source::TestPattern, matrix: args.matrix, rotate: args.rotate, captured: (cw, ch) };
            match setup_conversion(m, g, e, 1, w, h, want, pic) {
                Ok((bufs, mode)) => {
                    println!("conversion {:?}: works ({})", want, mode_name(mode));
                    g.clear_targets();
                    for b in bufs {
                        m.release(b);
                    }
                }
                Err(err) => println!("conversion {want:?}: {err:#}"),
            }
        }
    }
    if let (Some(m), Some(o)) = (mir.as_mut(), screen) {
        let r = m.start_screencast(&o, cw, ch).and_then(|()| {
            let b = m.alloc_capture_buffer(cw, ch)?;
            let t = Instant::now();
            for _ in 0..10 {
                m.capture(&b)?;
            }
            Ok(t.elapsed().as_secs_f64() * 100.0)
        });
        match r {
            Ok(ms) => println!("capture {cw}x{ch}: works, {ms:.1} ms a frame"),
            Err(e) => println!("capture {cw}x{ch}: {e:#}"),
        }
    }
    if !args.no_audio {
        // One second from PulseAudio's monitor of the default sink: the sound path works if PCM
        // arrives (silence counts; nothing needs to play).
        let bytes = Arc::new(AtomicU64::new(0));
        let b = bytes.clone();
        let r = audio::Audio::start(&args.audio_device, audio::AudioCodec::Raw, 0, |_| {}, move |d, _| {
            b.fetch_add(d.len() as u64, Relaxed);
        });
        match r {
            Ok(a) => {
                thread::sleep(Duration::from_secs(1));
                a.stop();
                let n = bytes.load(Relaxed);
                if n > 0 {
                    println!("sound: {} via {}: works ({n} bytes of 48 kHz stereo in 1 s)", args.audio_device, audio::pulse_server());
                } else {
                    println!("sound: {} via {}: no samples in 1 s", args.audio_device, audio::pulse_server());
                }
            }
            Err(e) => println!("sound: {e:#}"),
        }
    }
    drop(gpu);
    drop(enc);
    drop(mir);
    Ok(())
}

fn main() {
    ensure_static_tls();
    if let Err(e) = run() {
        log!("{e:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::parse_size;

    #[test]
    fn sizes() {
        // The short edge, keeping the aspect ratio, even.
        assert_eq!(parse_size("1080", 1264, 2780, 0).unwrap(), ((1080, 2374), (1080, 2374)));
        assert_eq!(parse_size("full", 1264, 2780, 0).unwrap(), ((1264, 2780), (1264, 2780)));
        // Turned: the encoded size is turned, the capture stays in the panel's orientation.
        assert_eq!(parse_size("1080", 1264, 2780, 90).unwrap(), ((1080, 2374), (2374, 1080)));
        // WxH is the size as encoded.
        assert_eq!(parse_size("1920x864", 1080, 2400, 270).unwrap(), ((864, 1920), (1920, 864)));
        assert!(parse_size("32", 1080, 2400, 0).is_err());
        assert!(parse_size("big", 1080, 2400, 0).is_err());
    }
}
