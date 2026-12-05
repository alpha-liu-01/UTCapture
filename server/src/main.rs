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

mod dl;
mod display;
mod gpu;
mod mir;
mod output;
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

use gpu::{Gpu, Matrix, Source};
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

#[derive(Parser, Debug)]
#[command(version, about = "UTCapture phone server: streams the screen of an Ubuntu Touch phone")]
struct Args {
    /// 'full', a width (keeps the aspect ratio) or WxH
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
    #[arg(long, default_value = "/dev/dma_heap/system")]
    dma_heap: String,
    /// frames in flight between the GPU and the encoder
    #[arg(long, default_value_t = 4)]
    buffers: u32,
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
    let err = std::process::Command::new("/proc/self/exe").arg0(argv0).args(args).env("GLIBC_TUNABLES", new).exec();
    log!("cannot restart with {STATIC_TLS_VALUE}: {err}");
}

fn parse_size(spec: &str, sw: u32, sh: u32) -> Result<(u32, u32)> {
    let (w, h) = if spec == "full" {
        (sw, sh)
    } else if let Some((w, h)) = spec.split_once('x') {
        (w.parse()?, h.parse()?)
    } else {
        let w: u32 = spec.parse().with_context(|| format!("bad --size {spec}"))?;
        (w, (sh as f64 * w as f64 / sw as f64).round() as u32)
    };
    if w < 64 || h < 64 {
        bail!("--size {spec} is too small");
    }
    Ok((w - w % 2, h - h % 2))
}

/// The first V4L2 encoder that offers the codec.
fn find_encoder(codec: Codec) -> Result<String> {
    let all = v4l2::find_encoders();
    all.iter()
        .find(|e| e.2.contains(&codec))
        .map(|e| e.0.clone())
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

fn drain_loop(sh: &Shared, out: &Output) -> Result<()> {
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
                        out.push(c.data, c.ts_us * 1000, frame_ns, c.key);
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
                "median ms: capture {:.2}, convert {:.2}, queued->coded {:.2}",
                median(&mut tm.capture),
                median(&mut tm.convert),
                median(&mut tm.encode)
            );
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
    let args = Args::parse();
    // Blocked here, before any thread starts, so every thread inherits it and the signals thread
    // receives them with sigwait.
    // SAFETY: valid signal set.
    unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &stop_signals(), std::ptr::null_mut()) };
    start_watchers(args.exit_on_stdin_eof)?;
    gst::init()?;

    let mut mir = Mir::connect(&args.mir_socket)?;
    let screen = mir.output()?;
    let (w, h) = parse_size(&args.size, screen.width, screen.height)?;
    let device = match &args.encoder {
        Some(d) => d.clone(),
        None => find_encoder(args.codec)?,
    };
    log!(
        "UTCapture server {VERSION}; screen {}x{} at {:.0} Hz; capturing {w}x{h} at {} fps; encoder {device}",
        screen.width,
        screen.height,
        screen.refresh,
        args.fps
    );

    let enc = Encoder::open(
        &device,
        &args.dma_heap,
        &v4l2::Config {
            width: w,
            height: h,
            fps: args.fps,
            bitrate: (args.bitrate * 1e6) as u32,
            codec: args.codec,
            gop_frames: (args.fps as f64 * args.gop).round() as u32,
            bt709: args.matrix == Matrix::Bt709,
            raw_buffers: args.buffers,
            coded_buffers: 8,
        },
    )?;

    // The encoder's NV12 buffers: drawn by the GPU, read by the encoder.
    let n = args.buffers.min(enc.raw_slots).max(2);
    let mut targets = Vec::new();
    for _ in 0..n {
        let b = mir.alloc_android_buffer(
            w,
            h,
            mir::HAL_NV12_VENUS,
            mir::GRALLOC_USAGE_HW_RENDER | mir::GRALLOC_USAGE_HW_VIDEO_ENCODER,
        )?;
        if b.stride != enc.stride || b.size < enc.raw_size as u64 {
            bail!(
                "the NV12 buffers do not fit the encoder (stride {} for {}, {} bytes for {})",
                b.stride,
                enc.stride,
                b.size,
                enc.raw_size
            );
        }
        targets.push(b);
    }

    let source_kind = if args.source == SourceArg::Test { Source::TestPattern } else { Source::Screen };
    let source = if source_kind == Source::Screen {
        mir.start_screencast(&screen, w, h)?;
        Some(mir.alloc_capture_buffer(w, h)?)
    } else {
        None
    };
    let mut gpu = Gpu::new(w, h, source_kind, args.matrix)?;
    if let Some(s) = &source {
        gpu.set_source(s.anwb)?;
    }
    for t in &targets {
        gpu.add_target(t.anwb)?;
    }
    log!(
        "GPU {}: {} NV12 buffers of {} bytes (stride {}, chroma at {}), {:?}; screen orientation {}",
        gpu.renderer,
        targets.len(),
        enc.raw_size,
        enc.stride,
        enc.uv_offset,
        args.matrix,
        screen.orientation
    );
    gpu.release_current();
    let cap = Capture { mir, gpu, source, targets };

    let out = Arc::new(Output::new(args.codec, args.container, args.ts_alignment, &args.listen, args.port)?);
    let sh = Arc::new(Shared {
        args,
        enc,
        stats: Stats::default(),
        timing: Mutex::new(Timing::default()),
        finishing: AtomicBool::new(false),
        base_ns: AtomicU64::new(0),
    });
    {
        let s = sh.clone();
        out.sink.connect("client-added", false, move |_| {
            let n = s.stats.clients.fetch_add(1, Relaxed) + 1;
            log!("viewer connected ({n} now)");
            s.enc.request_keyframe();
            None
        });
        let s = sh.clone();
        out.sink.connect("client-socket-removed", false, move |_| {
            let n = (s.stats.clients.fetch_sub(1, Relaxed) - 1).max(0);
            log!("viewer left ({n} now)");
            None
        });
    }

    let main_loop = glib::MainLoop::new(None, false);
    let bus = out.pipeline.bus().context("no bus")?;
    let ml = main_loop.clone();
    let _watch = bus.add_watch(move |_, msg| {
        match msg.view() {
            gst::MessageView::Error(e) => {
                log!("stream error: {} ({:?})", e.error(), e.debug());
                ml.quit();
            }
            gst::MessageView::Warning(w) => log!("stream warning: {}", w.error()),
            _ => {}
        }
        glib::ControlFlow::Continue
    })?;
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

    sh.base_ns.store(out.start()?, Relaxed);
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
                log!("encoder stopped: {e:#}");
            }
        })?
    };
    {
        let s = sh.clone();
        thread::Builder::new().name("report".into()).spawn(move || report_loop(&s))?;
    }

    println!("READY port={} size={w}x{h} codec={}", sh.args.port, format!("{:?}", sh.args.codec).to_lowercase());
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

fn main() {
    ensure_static_tls();
    if let Err(e) = run() {
        log!("{e:#}");
        std::process::exit(1);
    }
}
