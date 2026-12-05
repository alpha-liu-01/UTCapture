// SPDX-License-Identifier: GPL-3.0-or-later
//! V4L2 stateful (memory-to-memory) H.264/HEVC encoder that takes imported dma-bufs on both queues.
//!
//! Qualcomm's msm_vidc encoder supports neither MMAP, EXPBUF nor USERPTR buffers, so GStreamer's
//! v4l2h264enc cannot drive it (docs/m0/02-encoder.md). The raw (OUTPUT) queue takes the NV12
//! buffers the GPU has drawn (by their dma-buf fds); the coded (CAPTURE) queue gets buffers from a
//! DMA heap, mapped for reading. Ported from phone/v4l2enc.py (M0, M1), with the same structure
//! offsets (64-bit Linux).
//!
//! The raw side is used by one thread, the coded side by another; V4L2 serialises its queues.

use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;

use anyhow::{Context, Result, bail};

const fn ioc(dir: u64, ty: u8, nr: u64, size: u64) -> u64 {
    (dir << 30) | (size << 16) | ((ty as u64) << 8) | nr
}
const fn iow(ty: u8, nr: u64, size: u64) -> u64 {
    ioc(1, ty, nr, size)
}
const fn iowr(ty: u8, nr: u64, size: u64) -> u64 {
    ioc(3, ty, nr, size)
}

const FMT_SIZE: usize = 208;
const REQBUFS_SIZE: usize = 20;
const BUF_SIZE: usize = 88;
const PLANE_SIZE: usize = 64;
const PARM_SIZE: usize = 204;
const CTRL_SIZE: usize = 8;
const ENC_CMD_SIZE: usize = 40;

const VIDIOC_G_FMT: u64 = iowr(b'V', 4, FMT_SIZE as u64);
const VIDIOC_S_FMT: u64 = iowr(b'V', 5, FMT_SIZE as u64);
const VIDIOC_REQBUFS: u64 = iowr(b'V', 8, REQBUFS_SIZE as u64);
const VIDIOC_QBUF: u64 = iowr(b'V', 15, BUF_SIZE as u64);
const VIDIOC_DQBUF: u64 = iowr(b'V', 17, BUF_SIZE as u64);
const VIDIOC_STREAMON: u64 = iow(b'V', 18, 4);
const VIDIOC_STREAMOFF: u64 = iow(b'V', 19, 4);
const VIDIOC_S_PARM: u64 = iowr(b'V', 22, PARM_SIZE as u64);
const VIDIOC_S_CTRL: u64 = iowr(b'V', 28, CTRL_SIZE as u64);
const VIDIOC_ENCODER_CMD: u64 = iowr(b'V', 77, ENC_CMD_SIZE as u64);
const DMA_HEAP_IOCTL_ALLOC: u64 = iowr(b'H', 0, 24);
const DMA_BUF_IOCTL_SYNC: u64 = iow(b'b', 0, 8);
const DMA_BUF_SYNC_READ: u64 = 1;
const DMA_BUF_SYNC_END: u64 = 4;

const CAPTURE_MPLANE: u32 = 9;
const OUTPUT_MPLANE: u32 = 10;
const MEMORY_USERPTR: u32 = 2;
const MEMORY_DMABUF: u32 = 4;
const BUF_FLAG_KEYFRAME: u32 = 0x0000_0008;
const BUF_FLAG_LAST: u32 = 0x0010_0000;
const ENC_CMD_STOP: u32 = 1;

const CID_GOP_SIZE: u32 = 0x0099_09cb;
const CID_B_FRAMES: u32 = 0x0099_09ca;
const CID_BITRATE_MODE: u32 = 0x0099_09ce; // 0 VBR, 1 CBR
const CID_BITRATE: u32 = 0x0099_09cf;
const CID_FORCE_KEY_FRAME: u32 = 0x0099_09e5;
const CID_H264_PROFILE: u32 = 0x0099_0a6b; // 4 = high

// Colour description of the raw frames, so the encoder writes it into the stream (VUI).
const COLORSPACE_REC709: u32 = 3;
const COLORSPACE_SMPTE170M: u32 = 1;
const YCBCR_ENC_601: u8 = 1;
const YCBCR_ENC_709: u8 = 2;
const QUANTIZATION_LIM_RANGE: u8 = 2;
const XFER_FUNC_709: u8 = 1;

const VIDIOC_QUERYCAP: u64 = ioc(2, b'V', 0, 104);
const VIDIOC_ENUM_FMT: u64 = iowr(b'V', 2, 64);
const CAP_VIDEO_M2M_MPLANE: u32 = 0x0000_4000;
const CAP_VIDEO_CAPTURE_MPLANE: u32 = 0x0000_1000;
const CAP_VIDEO_OUTPUT_MPLANE: u32 = 0x0000_2000;

const VIDIOC_QUERYCTRL: u64 = iowr(b'V', 36, 68);
const CTRL_FLAG_NEXT_CTRL: u32 = 0x8000_0000;
const CTRL_TYPE_CLASS: u32 = 6;

#[derive(Debug)]
pub struct EncoderInfo {
    pub path: String,
    /// The driver and card names (VIDIOC_QUERYCAP).
    pub driver: String,
    pub codecs: Vec<Codec>,
    /// The raw formats it takes (fourccs).
    pub raw_formats: Vec<String>,
}

fn formats(fd: RawFd, buftype: u32) -> Vec<u32> {
    let mut v = Vec::new();
    for i in 0..64 {
        let mut d = [0u8; 64];
        put32(&mut d, 0, i);
        put32(&mut d, 4, buftype);
        if ioctl(fd, VIDIOC_ENUM_FMT, d.as_mut_ptr()).is_err() {
            break;
        }
        v.push(get32(&d, 44));
    }
    v
}

fn fourcc_str(f: u32) -> String {
    String::from_utf8_lossy(&f.to_le_bytes()).into_owned()
}

/// The controls of a device: (id, name, maximum). Older msm_vidc (kernel 5.4) cannot enumerate
/// (no V4L2_CTRL_FLAG_NEXT_CTRL), so then the codec range and msm_vidc's vendor range are asked id
/// by id.
fn controls(fd: RawFd) -> Vec<(u32, String, i32)> {
    let query = |id: u32| {
        let mut q = [0u8; 68];
        put32(&mut q, 0, id);
        ioctl(fd, VIDIOC_QUERYCTRL, q.as_mut_ptr()).ok().map(|()| q)
    };
    let entry = |q: &[u8; 68]| {
        let name = String::from_utf8_lossy(&q[8..40]).trim_end_matches('\0').to_string();
        (get32(q, 0), name, get32(q, 44) as i32)
    };
    let mut v = Vec::new();
    let mut id = 0;
    while let Some(q) = query(id | CTRL_FLAG_NEXT_CTRL) {
        id = get32(&q, 0);
        if get32(&q, 4) != CTRL_TYPE_CLASS {
            v.push(entry(&q));
        }
    }
    if v.is_empty() {
        for id in (0x0099_0900..0x0099_0c00).chain(0x0099_2000..0x0099_2200) {
            if let Some(q) = query(id).filter(|q| get32(q, 4) != CTRL_TYPE_CLASS && get32(q, 64) & 1 == 0) {
                v.push(entry(&q));
            }
        }
    }
    v
}

/// The encoders among /dev/video*: memory-to-memory devices whose coded (CAPTURE) queue offers
/// H.264 or HEVC.
pub fn find_encoders() -> Vec<EncoderInfo> {
    let mut found = Vec::new();
    let Ok(dir) = std::fs::read_dir("/dev") else { return found };
    let mut devs: Vec<String> = dir
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("video") && n[5..].parse::<u32>().is_ok())
        .collect();
    devs.sort_by_key(|n| n[5..].parse::<u32>().unwrap_or(0));
    for n in devs {
        let path = format!("/dev/{n}");
        let Ok(file) = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&path)
        else {
            continue;
        };
        let fd = file.as_raw_fd();
        let mut cap = [0u8; 104];
        if ioctl(fd, VIDIOC_QUERYCAP, cap.as_mut_ptr()).is_err() {
            continue;
        }
        // Newer msm_vidc says memory-to-memory; the 5.4 one has the two queues as separate flags.
        let caps = get32(&cap, 88);
        let both = CAP_VIDEO_CAPTURE_MPLANE | CAP_VIDEO_OUTPUT_MPLANE;
        if caps & CAP_VIDEO_M2M_MPLANE == 0 && caps & both != both {
            continue;
        }
        let text = |b: &[u8]| String::from_utf8_lossy(b).trim_end_matches('\0').to_string();
        let driver = format!("{} ({})", text(&cap[..16]), text(&cap[16..48]));
        let coded = formats(fd, CAPTURE_MPLANE);
        let codecs: Vec<Codec> = [Codec::H264, Codec::Hevc].into_iter().filter(|c| coded.contains(&c.fourcc())).collect();
        if !codecs.is_empty() {
            let raw_formats = formats(fd, OUTPUT_MPLANE).into_iter().map(fourcc_str).collect();
            found.push(EncoderInfo { path, driver, codecs, raw_formats });
        }
    }
    found
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Codec {
    H264,
    Hevc,
}

impl Codec {
    fn fourcc(self) -> u32 {
        u32::from_le_bytes(*match self {
            Codec::H264 => b"H264",
            Codec::Hevc => b"HEVC",
        })
    }
}

pub struct Config {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub codec: Codec,
    pub gop_frames: u32,
    pub bt709: bool,
    pub raw_buffers: u32,
    pub coded_buffers: u32,
    /// Switch on the driver's low-latency mode if it has one (found by name; vendor control).
    pub low_latency: bool,
    /// Driver controls set after ours (id, value).
    pub extra_controls: Vec<(u32, i32)>,
}

fn put32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
fn get32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}
fn get64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

fn ioctl(fd: RawFd, req: u64, arg: *mut u8) -> io::Result<()> {
    // SAFETY: arg points to a buffer of the size encoded in req.
    if unsafe { libc::ioctl(fd, req as _, arg) } < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// A coded-frame buffer: DMA-heap memory, mapped for reading.
struct CodedBuf {
    fd: OwnedFd,
    map: *mut u8,
    size: usize,
}

/// A dma-buf from a DMA heap (`/dev/dma_heap/system` on recent kernels).
pub fn heap_alloc(heap: RawFd, size: usize) -> Result<OwnedFd> {
    let mut a = [0u8; 24];
    put64(&mut a, 0, size as u64);
    put32(&mut a, 12, (libc::O_RDWR | libc::O_CLOEXEC) as u32);
    ioctl(heap, DMA_HEAP_IOCTL_ALLOC, a.as_mut_ptr()).context("cannot allocate from the DMA heap")?;
    // SAFETY: the ioctl returned a new fd we own.
    Ok(unsafe { OwnedFd::from_raw_fd(get32(&a, 8) as RawFd) })
}

/// A dequeued buffer: (index, bytesused, data_offset, flags, ts_us).
type Dequeued = (u32, u32, u32, u32, u64);

pub struct Coded {
    pub data: Vec<u8>,
    pub ts_us: u64,
    pub key: bool,
    pub last: bool,
}

pub struct Encoder {
    fd: OwnedFd,
    /// Bytes per luma line the encoder expects.
    pub stride: u32,
    /// Offset of the chroma plane.
    pub uv_offset: u32,
    /// Bytes of one raw frame.
    pub raw_size: u32,
    /// Raw buffer slots the driver set up (at least the number asked for).
    pub raw_slots: u32,
    /// The name of the low-latency control, if one was switched on.
    pub low_latency: Option<String>,
    /// How buffers are imported: MEMORY_DMABUF, or MEMORY_USERPTR the msm_vidc 5.4 way.
    memory: u32,
    coded: Vec<CodedBuf>,
}

// The mapped coded buffers are only read by the thread that dequeues them.
unsafe impl Send for Encoder {}
unsafe impl Sync for Encoder {}

impl Encoder {
    /// `alloc` gives a dma-buf of at least the size asked for, for the coded frames (see
    /// [`heap_alloc`]); the encoder writes into it and we map it for reading.
    pub fn open(device: &str, c: &Config, alloc: &mut dyn FnMut(usize) -> Result<OwnedFd>) -> Result<Encoder> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(device)
            .with_context(|| format!("cannot open the encoder {device}"))?;
        let fd: OwnedFd = file.into();
        let v = fd.as_raw_fd();

        let mut f = [0u8; FMT_SIZE];
        Self::fmt(&mut f, CAPTURE_MPLANE, c.width, c.height, c.codec.fourcc(), 4 << 20);
        ioctl(v, VIDIOC_S_FMT, f.as_mut_ptr()).context("encoder: coded format")?;

        let mut f = [0u8; FMT_SIZE];
        Self::fmt(&mut f, OUTPUT_MPLANE, c.width, c.height, u32::from_le_bytes(*b"NV12"), 0);
        if c.bt709 {
            put32(&mut f, 8 + 16, COLORSPACE_REC709);
            f[8 + 182] = YCBCR_ENC_709;
        } else {
            put32(&mut f, 8 + 16, COLORSPACE_SMPTE170M);
            f[8 + 182] = YCBCR_ENC_601;
        }
        f[8 + 183] = QUANTIZATION_LIM_RANGE;
        f[8 + 184] = XFER_FUNC_709;
        ioctl(v, VIDIOC_S_FMT, f.as_mut_ptr()).context("encoder: raw format")?;
        let (w, h) = (get32(&f, 8), get32(&f, 12));
        if (w, h) != (c.width, c.height) {
            bail!("the encoder refused {}x{} (offered {w}x{h})", c.width, c.height);
        }
        let raw_size = get32(&f, 8 + 20);
        let stride = match get32(&f, 8 + 24) {
            0 => c.width,
            s => s,
        };
        // Qualcomm's NV12: the chroma plane follows the luma plane, padded. msm_vidc reports the
        // padded line count in plane_fmt[0].reserved[0] (VENUS_Y_SCANLINES; 2048 for 1920 lines on
        // Stone, whose kernel 5.4 driver aligns to 512); without it, assume 32 lines.
        let scanlines = u16::from_le_bytes([f[8 + 28], f[8 + 29]]) as u32;
        let scanlines = if scanlines >= c.height { scanlines } else { c.height.div_ceil(32) * 32 };
        let uv_offset = stride * scanlines;

        let mut f = [0u8; FMT_SIZE];
        put32(&mut f, 0, CAPTURE_MPLANE);
        ioctl(v, VIDIOC_G_FMT, f.as_mut_ptr()).context("encoder: coded format")?;
        // Buffer lengths in 4 KiB pages (msm_vidc on kernel 5.4 refuses others).
        let coded_size = (get32(&f, 8 + 20) as usize).div_ceil(4096) * 4096;

        let mut p = [0u8; PARM_SIZE];
        put32(&mut p, 0, OUTPUT_MPLANE);
        put32(&mut p, 12, 1);
        put32(&mut p, 16, c.fps);
        let parm = ioctl(v, VIDIOC_S_PARM, p.as_mut_ptr());

        let mut enc = Encoder {
            fd,
            stride,
            uv_offset,
            raw_size,
            raw_slots: 0,
            low_latency: None,
            memory: MEMORY_DMABUF,
            coded: Vec::new(),
        };
        if let Err(e) = parm {
            // The kernel 5.4 msm_vidc has no S_PARM; it takes the frame rate and the operating rate
            // (which sets the clocks) as controls, in 16.16 fixed point:
            // V4L2_CID_MPEG_VIDC_VIDEO_FRAME_RATE (base + 119) and ..._OPERATING_RATE (base + 53),
            // techpack/video/include/uapi/vidc/media/msm_vidc_utils.h.
            let ctrls = controls(enc.fd.as_raw_fd());
            let has = |id: u32| ctrls.iter().any(|c| c.0 == id);
            if ctrls.iter().all(|c| c.1.is_empty()) && has(0x0099_2077) && has(0x0099_2035) {
                let q16 = (c.fps << 16) as i32;
                if !(enc.ctrl(0x0099_2077, q16) && enc.ctrl(0x0099_2035, q16)) {
                    bail!("encoder: cannot set the frame rate");
                }
            } else {
                return Err(e).context("encoder: frame rate");
            }
        }
        enc.ctrl(CID_BITRATE_MODE, 0);
        enc.ctrl(CID_BITRATE, c.bitrate as i32);
        enc.ctrl(CID_GOP_SIZE, c.gop_frames.max(1) as i32);
        enc.ctrl(CID_B_FRAMES, 0);
        if c.codec == Codec::H264 {
            enc.ctrl(CID_H264_PROFILE, 4);
        }
        {
            // The kernel 5.4 msm_vidc ignores the colour fields of the raw format; it takes the
            // stream's colour description (VUI codes) as controls: COLOR_SPACE (primaries),
            // FULL_RANGE, TRANSFER_CHARS, MATRIX_COEFFS = V4L2_CID_MPEG_MSM_VIDC_BASE + 60..63.
            let ctrls = controls(enc.fd.as_raw_fd());
            let ids = [0x0099_203c, 0x0099_203d, 0x0099_203e, 0x0099_203f];
            if ctrls.iter().all(|c| c.1.is_empty()) && ids.iter().all(|id| ctrls.iter().any(|c| c.0 == *id)) {
                let code = if c.bt709 { 1 } else { 6 }; // H.264/HEVC VUI: 1 BT.709, 6 BT.601 (525)
                enc.ctrl(0x0099_203c, code);
                enc.ctrl(0x0099_203d, 0);
                enc.ctrl(0x0099_203e, code);
                enc.ctrl(0x0099_203f, code);
            }
        }
        if c.low_latency {
            // msm_vidc calls it LOWLATENCY_MODE (SM8650) or "Low Latency Mode"; 0..1.
            let ctrls = controls(enc.fd.as_raw_fd());
            let mut found = ctrls.iter().find(|(_, name, max)| {
                let n = name.to_lowercase().replace(['_', ' '], "");
                *max == 1 && n.contains("lowlatency")
            });
            // The kernel 5.4 msm_vidc answers VIDIOC_QUERYCTRL without names; there the control is
            // V4L2_CID_MPEG_VIDC_VIDEO_LOWLATENCY_MODE, V4L2_CID_MPEG_MSM_VIDC_BASE + 56
            // (techpack/video/include/uapi/vidc/media/msm_vidc_utils.h).
            if found.is_none() && ctrls.iter().all(|c| c.1.is_empty()) {
                found = ctrls.iter().find(|c| c.0 == 0x0099_2038 && c.2 == 1);
            }
            match found {
                Some((id, name, _)) => {
                    if enc.ctrl(*id, 1) {
                        enc.low_latency = Some(if name.is_empty() { format!("{id:#x}") } else { name.clone() });
                    }
                }
                None => crate::log!("encoder: no low-latency mode"),
            }
        }
        for &(id, v) in &c.extra_controls {
            enc.ctrl(id, v);
        }

        enc.raw_slots = enc.reqbufs(OUTPUT_MPLANE, c.raw_buffers)?;
        let n_coded = enc.reqbufs(CAPTURE_MPLANE, c.coded_buffers)?;
        for _ in 0..n_coded {
            let fd = alloc(coded_size)?;
            // SAFETY: mapping the start of a dma-buf at least coded_size long.
            let map = unsafe {
                libc::mmap(std::ptr::null_mut(), coded_size, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0)
            };
            if map == libc::MAP_FAILED {
                bail!("cannot map a coded buffer: {}", io::Error::last_os_error());
            }
            enc.coded.push(CodedBuf { fd, map: map.cast(), size: coded_size });
        }
        for i in 0..n_coded {
            enc.queue_coded(i)?;
        }
        for t in [OUTPUT_MPLANE, CAPTURE_MPLANE] {
            let mut a = t.to_le_bytes();
            ioctl(v, VIDIOC_STREAMON, a.as_mut_ptr()).context("encoder: start")?;
        }
        Ok(enc)
    }

    fn fmt(b: &mut [u8; FMT_SIZE], buftype: u32, w: u32, h: u32, pixfmt: u32, sizeimage: u32) {
        put32(b, 0, buftype);
        put32(b, 8, w);
        put32(b, 12, h);
        put32(b, 16, pixfmt);
        put32(b, 20, 1); // V4L2_FIELD_NONE
        put32(b, 8 + 20, sizeimage);
        b[8 + 180] = 1; // one plane
    }

    fn ctrl(&self, id: u32, value: i32) -> bool {
        let mut b = [0u8; CTRL_SIZE];
        put32(&mut b, 0, id);
        put32(&mut b, 4, value as u32);
        match ioctl(self.fd.as_raw_fd(), VIDIOC_S_CTRL, b.as_mut_ptr()) {
            Ok(()) => true,
            Err(e) => {
                crate::log!("encoder: control {id:#x}={value} refused: {e}");
                false
            }
        }
    }

    fn reqbufs(&mut self, buftype: u32, count: u32) -> Result<u32> {
        let mut b = [0u8; REQBUFS_SIZE];
        put32(&mut b, 0, count);
        put32(&mut b, 4, buftype);
        put32(&mut b, 8, self.memory);
        let r = ioctl(self.fd.as_raw_fd(), VIDIOC_REQBUFS, b.as_mut_ptr());
        if r.is_err() && self.memory == MEMORY_DMABUF && buftype == OUTPUT_MPLANE {
            // The kernel 5.4 msm_vidc imports dma-bufs its own way: USERPTR queues, with each
            // buffer's fd in its plane's reserved[0] (see qbuf).
            self.memory = MEMORY_USERPTR;
            return self.reqbufs(buftype, count);
        }
        r.context("encoder: buffers")?;
        Ok(get32(&b, 0))
    }

    fn qbuf(&self, buftype: u32, index: u32, fd: RawFd, bytesused: u32, length: u32, ts_us: u64) -> io::Result<()> {
        let mut plane = [0u8; PLANE_SIZE];
        put32(&mut plane, 0, bytesused);
        put32(&mut plane, 4, length);
        put32(&mut plane, 8, fd as u32);
        if self.memory == MEMORY_USERPTR {
            // msm_vidc (kernel 5.4) reads the fd from reserved[MSM_VIDC_BUFFER_FD] and the offset
            // from reserved[MSM_VIDC_DATA_OFFSET] (msm_vidc_utils.h) into m.fd before vb2 sees
            // the buffer; m.userptr only has to be the same for the same buffer.
            put64(&mut plane, 8, fd as u64);
            put32(&mut plane, 20, fd as u32);
            put32(&mut plane, 24, 0);
        }
        let mut b = [0u8; BUF_SIZE];
        put32(&mut b, 0, index);
        put32(&mut b, 4, buftype);
        put64(&mut b, 24, ts_us / 1_000_000);
        put64(&mut b, 32, ts_us % 1_000_000);
        put32(&mut b, 60, self.memory);
        put64(&mut b, 64, plane.as_mut_ptr() as u64);
        put32(&mut b, 72, 1);
        ioctl(self.fd.as_raw_fd(), VIDIOC_QBUF, b.as_mut_ptr())
    }

    /// (index, bytesused, data_offset, flags, ts_us), or None if no buffer is done.
    fn dqbuf(&self, buftype: u32) -> io::Result<Option<Dequeued>> {
        let mut plane = [0u8; PLANE_SIZE];
        let mut b = [0u8; BUF_SIZE];
        put32(&mut b, 4, buftype);
        put32(&mut b, 60, self.memory);
        put64(&mut b, 64, plane.as_mut_ptr() as u64);
        put32(&mut b, 72, 1);
        match ioctl(self.fd.as_raw_fd(), VIDIOC_DQBUF, b.as_mut_ptr()) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => return Ok(None),
            Err(e) => return Err(e),
        }
        let ts = get64(&b, 24) * 1_000_000 + get64(&b, 32);
        Ok(Some((get32(&b, 0), get32(&plane, 0), get32(&plane, 16), get32(&b, 12), ts)))
    }

    fn queue_coded(&self, i: u32) -> Result<()> {
        let c = &self.coded[i as usize];
        self.qbuf(CAPTURE_MPLANE, i, c.fd.as_raw_fd(), 0, c.size as u32, 0).context("encoder: queue a coded buffer")
    }

    /// Queues raw slot `index`, holding the NV12 frame in dma-buf `fd` (`length` bytes).
    pub fn queue_raw(&self, index: u32, fd: RawFd, length: u32, ts_us: u64) -> io::Result<()> {
        self.qbuf(OUTPUT_MPLANE, index, fd, self.raw_size, length, ts_us)
    }

    /// A raw slot the encoder has finished with, if any.
    pub fn reclaim_raw(&self) -> io::Result<Option<u32>> {
        Ok(self.dqbuf(OUTPUT_MPLANE)?.map(|r| r.0))
    }

    /// Waits up to `timeout_ms` for a raw slot (`coded` false) or a coded frame (`coded` true).
    pub fn wait(&self, coded: bool, timeout_ms: i32) {
        let events = if coded { libc::POLLIN } else { libc::POLLOUT };
        let mut p = libc::pollfd { fd: self.fd.as_raw_fd(), events, revents: 0 };
        // SAFETY: one valid pollfd.
        unsafe { libc::poll(&mut p, 1, timeout_ms) };
    }

    /// The next coded frame, or None if none is ready.
    pub fn next_coded(&self) -> Result<Option<Coded>> {
        let r = match self.dqbuf(CAPTURE_MPLANE) {
            Ok(r) => r,
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => {
                return Ok(Some(Coded { data: Vec::new(), ts_us: 0, key: false, last: true }));
            }
            Err(e) => return Err(e).context("encoder: coded frame"),
        };
        let Some((idx, used, off, flags, ts_us)) = r else { return Ok(None) };
        let c = &self.coded[idx as usize];
        let mut data = Vec::new();
        if used > off && (used as usize) <= c.size {
            let sync = |f: u64| {
                let mut a = f.to_le_bytes();
                let _ = ioctl(c.fd.as_raw_fd(), DMA_BUF_IOCTL_SYNC, a.as_mut_ptr());
            };
            sync(DMA_BUF_SYNC_READ);
            // SAFETY: within the mapping; the encoder is done with this buffer until requeued.
            data.extend_from_slice(unsafe {
                std::slice::from_raw_parts(c.map.add(off as usize), (used - off) as usize)
            });
            sync(DMA_BUF_SYNC_READ | DMA_BUF_SYNC_END);
        }
        let last = flags & BUF_FLAG_LAST != 0;
        if !last {
            self.queue_coded(idx)?;
        }
        Ok(Some(Coded { data, ts_us, key: flags & BUF_FLAG_KEYFRAME != 0, last }))
    }

    /// How the encoder takes buffers, for the log.
    pub fn import(&self) -> &'static str {
        if self.memory == MEMORY_DMABUF { "dma-buf" } else { "dma-buf fds in USERPTR planes (msm_vidc 5.4)" }
    }

    pub fn request_keyframe(&self) {
        self.ctrl(CID_FORCE_KEY_FRAME, 1);
    }

    /// Asks the encoder to finish: the last coded frame then comes with `last` set.
    pub fn stop(&self) {
        let mut cmd = [0u8; ENC_CMD_SIZE];
        put32(&mut cmd, 0, ENC_CMD_STOP);
        let _ = ioctl(self.fd.as_raw_fd(), VIDIOC_ENCODER_CMD, cmd.as_mut_ptr());
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        for t in [OUTPUT_MPLANE, CAPTURE_MPLANE] {
            let mut a = t.to_le_bytes();
            let _ = ioctl(self.fd.as_raw_fd(), VIDIOC_STREAMOFF, a.as_mut_ptr());
        }
        for c in &self.coded {
            // SAFETY: the mapping made in alloc().
            unsafe { libc::munmap(c.map.cast(), c.size) };
        }
    }
}
