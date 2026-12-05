// SPDX-License-Identifier: GPL-3.0-or-later
//! scrcpy's device protocol, so scrcpy's own PC client (window, recording, V4L2 sink) can show the
//! phone (docs/m3/). The client starts "its" server through adb; pc/utcapture-adb turns that into
//! `utcapture-server --scrcpy VERSION key=value...`. The protocol is internal to scrcpy and changes
//! between versions; two stream formats are supported:
//!
//! - **v3** (scrcpy 2.x and 3.x): codec id, width, height; packets with a 12-byte header whose
//!   bit 63 marks a config packet and bit 62 a keyframe.
//! - **v4** (scrcpy 4.0 to at least 5.0.1): codec id, then a "session" header (bit 63 set) with the
//!   size; packets with bit 62 config, bit 61 keyframe.
//!
//! Sockets (abstract Unix sockets "scrcpy_SCID"): video, audio, control, in that order, for those
//! enabled. With `adb reverse` (default) the server connects to them; with `adb forward`
//! (`tunnel_forward=true`) it listens and writes one dummy byte on the first. The first socket starts
//! with the device name (64 bytes).

use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};

use crate::v4l2::Codec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    V3,
    V4,
}

/// The parameters the client passes (`key=value`), the ones we use.
#[derive(Debug)]
pub struct Params {
    pub version: String,
    pub format: Format,
    pub scid: Option<u32>,
    pub video: bool,
    pub audio: bool,
    pub control: bool,
    pub tunnel_forward: bool,
    pub send_device_meta: bool,
    pub send_frame_meta: bool,
    pub send_dummy_byte: bool,
    pub send_codec_meta: bool,
    pub max_size: u32,
    pub max_fps: Option<f64>,
    pub video_bit_rate: Option<u32>,
    pub codec: Codec,
    /// Degrees clockwise, from `capture_orientation` (flips ignored).
    pub rotate: Option<u32>,
    /// A `list_*` request: answer and stop.
    pub list: Option<String>,
}

impl Params {
    pub fn parse(version: &str, args: &[String]) -> Result<Params> {
        let major: u32 = version.split('.').next().and_then(|m| m.parse().ok()).context("bad scrcpy version")?;
        let format = match major {
            0 | 1 => bail!("scrcpy {version} is too old; UTCapture supports scrcpy 2.0 and later"),
            2 | 3 => Format::V3,
            _ => Format::V4,
        };
        if major > 5 {
            crate::log!("scrcpy {version} is newer than UTCapture knows (5.0.1); trying its 4.x/5.x format");
        }
        let mut p = Params {
            version: version.to_string(),
            format,
            scid: None,
            video: true,
            audio: true,
            control: true,
            tunnel_forward: false,
            send_device_meta: true,
            send_frame_meta: true,
            send_dummy_byte: true,
            send_codec_meta: true,
            max_size: 0,
            max_fps: None,
            video_bit_rate: None,
            codec: Codec::H264,
            rotate: None,
            list: None,
        };
        let mut ignored = Vec::new();
        for a in args {
            let Some((k, v)) = a.split_once('=') else {
                ignored.push(a.clone());
                continue;
            };
            let b = v == "true";
            match k {
                "scid" => p.scid = u32::from_str_radix(v, 16).ok(),
                "video" => p.video = b,
                "audio" => p.audio = b,
                "control" => p.control = b,
                "tunnel_forward" => p.tunnel_forward = b,
                "send_device_meta" => p.send_device_meta = b,
                "send_frame_meta" => p.send_frame_meta = b,
                "send_dummy_byte" => p.send_dummy_byte = b,
                "send_codec_meta" => p.send_codec_meta = b,
                "raw_stream" if b => {
                    p.send_device_meta = false;
                    p.send_frame_meta = false;
                    p.send_dummy_byte = false;
                    p.send_codec_meta = false;
                }
                "max_size" => p.max_size = v.parse().unwrap_or(0),
                "max_fps" => p.max_fps = v.parse().ok().filter(|f: &f64| *f > 0.0),
                "video_bit_rate" => p.video_bit_rate = v.parse().ok(),
                "video_codec" => {
                    p.codec = match v {
                        "h264" => Codec::H264,
                        "h265" => Codec::Hevc,
                        _ => bail!("UTCapture's server encodes h264 or h265, not {v} (use --video-codec=h264 or h265)"),
                    }
                }
                "capture_orientation" => {
                    let o = v.trim_start_matches('@');
                    p.rotate = o.trim_start_matches("flip").parse().ok().filter(|r| [0, 90, 180, 270].contains(r));
                    if o.starts_with("flip") {
                        crate::log!("scrcpy: capture_orientation {v}: flips are not supported, turning only");
                    }
                }
                k if k.starts_with("list_") && b => p.list = Some(k.to_string()),
                "log_level" | "cleanup" | "power_on" | "clipboard_autosync" | "downsize_on_error" | "stay_awake" => {}
                _ => ignored.push(a.clone()),
            }
        }
        if !ignored.is_empty() {
            crate::log!("scrcpy: options UTCapture does not support, ignored: {}", ignored.join(" "));
        }
        Ok(p)
    }

    fn socket_name(&self) -> String {
        match self.scid {
            Some(s) => format!("scrcpy_{s:08x}"),
            None => "scrcpy".to_string(),
        }
    }
}

/// The connection to the client: the video socket we write, the others kept open.
pub struct Stream {
    format: Format,
    codec: Codec,
    frame_meta: bool,
    video: Mutex<UnixStream>,
    _audio: Option<UnixStream>,
}

fn connect(name: &str) -> Result<UnixStream> {
    let addr = SocketAddr::from_abstract_name(name.as_bytes())?;
    UnixStream::connect_addr(&addr).with_context(|| format!("cannot connect to the client's tunnel @{name}"))
}

/// The phone's name for the client's window title: the Android model if the vendor partition has
/// it, else the device tree's model.
fn device_name() -> String {
    for f in ["/vendor/build.prop", "/system/build.prop", "/odm/etc/build.prop"] {
        if let Ok(s) = std::fs::read_to_string(f) {
            for key in ["ro.product.vendor.model=", "ro.product.model=", "ro.product.odm.model="] {
                if let Some(v) = s.lines().find_map(|l| l.strip_prefix(key))
                    && !v.trim().is_empty() {
                        return format!("{} (Ubuntu Touch)", v.trim());
                    }
            }
        }
    }
    let m = std::fs::read_to_string("/proc/device-tree/model").unwrap_or_default();
    let m = m.trim_end_matches('\0').trim();
    if m.is_empty() { "Ubuntu Touch".to_string() } else { format!("{m} (Ubuntu Touch)") }
}

impl Stream {
    /// Opens the sockets the client expects and writes the stream headers for a `width` x `height`
    /// video. `on_closed` runs when the client closes the control socket (it has gone).
    pub fn open(p: &Params, width: u32, height: u32, on_closed: impl FnOnce() + Send + 'static) -> Result<Stream> {
        if !p.video {
            bail!("scrcpy without video (--no-video) is not supported yet");
        }
        let name = p.socket_name();
        let (mut video, audio, control) = if p.tunnel_forward {
            let addr = SocketAddr::from_abstract_name(name.as_bytes())?;
            let l = UnixListener::bind_addr(&addr).with_context(|| format!("cannot listen on @{name}"))?;
            let mut v = l.accept()?.0;
            if p.send_dummy_byte {
                v.write_all(&[0])?;
            }
            let a = if p.audio { Some(l.accept()?.0) } else { None };
            let c = if p.control { Some(l.accept()?.0) } else { None };
            (v, a, c)
        } else {
            let v = connect(&name)?;
            let a = if p.audio { Some(connect(&name)?) } else { None };
            let c = if p.control { Some(connect(&name)?) } else { None };
            (v, a, c)
        };
        if p.send_device_meta {
            let mut meta = [0u8; 64];
            let n = device_name();
            let mut len = n.len().min(63);
            while !n.is_char_boundary(len) {
                len -= 1;
            }
            meta[..len].copy_from_slice(&n.as_bytes()[..len]);
            video.write_all(&meta)?;
        }
        let codec_id: u32 = match p.codec {
            Codec::H264 => 0x6832_3634, // "h264"
            Codec::Hevc => 0x6832_3635, // "h265"
        };
        let mut audio = audio;
        if p.send_codec_meta {
            let mut h = codec_id.to_be_bytes().to_vec();
            match p.format {
                Format::V3 => {
                    h.extend_from_slice(&width.to_be_bytes());
                    h.extend_from_slice(&height.to_be_bytes());
                }
                Format::V4 => {
                    // Session header: bit 63 set, client-resized flag 0, then the size.
                    h.extend_from_slice(&0x8000_0000u32.to_be_bytes());
                    h.extend_from_slice(&width.to_be_bytes());
                    h.extend_from_slice(&height.to_be_bytes());
                }
            }
            video.write_all(&h)?;
            // No audio yet (M4): the stream is "explicitly disabled by the device".
            if let Some(a) = audio.as_mut() {
                a.write_all(&0u32.to_be_bytes())?;
            }
        }
        if let Some(mut c) = control {
            // Control messages (input from the PC) are not supported yet: read and drop them. The
            // client closing this socket means it has gone.
            std::thread::Builder::new().name("scrcpy-control".into()).spawn(move || {
                let mut buf = [0u8; 4096];
                while matches!(c.read(&mut buf), Ok(n) if n > 0) {}
                on_closed();
            })?;
        }
        Ok(Stream { format: p.format, codec: p.codec, frame_meta: p.send_frame_meta, video: Mutex::new(video), _audio: audio })
    }

    fn packet(&self, v: &mut UnixStream, data: &[u8], pts_us: u64, config: bool, key: bool) -> std::io::Result<()> {
        if self.frame_meta {
            let (cfg, kf) = match self.format {
                Format::V3 => (1u64 << 63, 1u64 << 62),
                Format::V4 => (1u64 << 62, 1u64 << 61),
            };
            let flags = if config { cfg } else { (pts_us & (kf - 1)) | if key { kf } else { 0 } };
            let mut h = [0u8; 12];
            h[..8].copy_from_slice(&flags.to_be_bytes());
            h[8..].copy_from_slice(&(data.len() as u32).to_be_bytes());
            v.write_all(&h)?;
        }
        v.write_all(data)
    }

    /// One coded frame. Parameter sets at its start (SPS/PPS, and VPS for HEVC) go first as a
    /// config packet, as Android's MediaCodec delivers them and the client expects.
    pub fn push(&self, data: &[u8], pts_us: u64, key: bool) -> std::io::Result<()> {
        let split = config_len(data, self.codec);
        let mut v = self.video.lock().unwrap();
        if split > 0 {
            self.packet(&mut v, &data[..split], 0, true, false)?;
        }
        if split < data.len() {
            self.packet(&mut v, &data[split..], pts_us, false, key)?;
        }
        Ok(())
    }

    pub fn close(&self) {
        let _ = self.video.lock().unwrap().shutdown(std::net::Shutdown::Both);
    }
}

/// Length of the leading parameter-set NAL units (and access unit delimiters) of an Annex B
/// buffer.
fn config_len(d: &[u8], codec: Codec) -> usize {
    let mut i = 0;
    // Start codes: positions of 00 00 01 (a 00 00 00 01 is the same with one more zero).
    let mut starts = Vec::new();
    while i + 3 <= d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            let s = if i > 0 && d[i - 1] == 0 { i - 1 } else { i };
            starts.push((s, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    for (n, &(_, payload)) in starts.iter().enumerate() {
        let Some(&h) = d.get(payload) else { break };
        let config = match codec {
            Codec::H264 => matches!(h & 0x1f, 7..=9),     // SPS, PPS, AUD
            Codec::Hevc => matches!((h >> 1) & 0x3f, 32..=35), // VPS, SPS, PPS, AUD
        };
        if !config {
            return if n == 0 { 0 } else { starts[n].0 };
        }
    }
    if starts.is_empty() { 0 } else { d.len() }
}
