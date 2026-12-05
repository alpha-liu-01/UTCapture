// SPDX-License-Identifier: GPL-3.0-or-later
//! The phone's sound: what the speaker plays, recorded from PulseAudio's monitor of the default sink
//! and encoded (Opus, AAC) or left as PCM, with GStreamer (docs/m4/).
//!
//! Timestamps: the pipeline runs on the monotonic system clock (the same clock the video frames are
//! stamped with), so a buffer's running time plus the pipeline's base time is the moment its first
//! sample was captured, in CLOCK_MONOTONIC nanoseconds.

use anyhow::{Context, Result, anyhow};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum AudioCodec {
    Opus,
    Aac,
    /// 16-bit PCM, 48 kHz stereo (scrcpy's "raw")
    Raw,
}

/// PulseAudio's socket for this user: adb's shell has no XDG_RUNTIME_DIR.
pub fn pulse_server() -> String {
    // SAFETY: plain query.
    let uid = unsafe { libc::getuid() };
    format!("unix:/run/user/{uid}/pulse/native")
}

/// The GStreamer description of the capture: PulseAudio source to 48 kHz stereo S16LE, then the
/// encoder. `device` "@DEFAULT_MONITOR@" is what the default sink plays.
pub fn source_description(device: &str, codec: AudioCodec, bitrate: u32) -> String {
    source_description_for(device, codec, bitrate, false)
}

/// As [`source_description`]; `ts`: for MPEG-TS, which carries AAC as ADTS.
pub fn source_description_for(device: &str, codec: AudioCodec, bitrate: u32, ts: bool) -> String {
    let src = format!(
        "pulsesrc server={} device={device} client-name=UTCapture provide-clock=false \
         buffer-time=40000 latency-time=10000 \
         ! audioconvert ! audioresample ! audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved",
        pulse_server()
    );
    match codec {
        AudioCodec::Opus => format!("{src} ! opusenc bitrate={bitrate} frame-size=10 audio-type=generic"),
        AudioCodec::Aac => {
            let format = if ts { "adts" } else { "raw" };
            format!("{src} ! voaacenc bitrate={bitrate} ! aacparse ! audio/mpeg,stream-format={format}")
        }
        AudioCodec::Raw => src,
    }
}

pub struct Audio {
    pipeline: gst::Pipeline,
}

impl Audio {
    /// Starts capturing. `on_config` gets the codec's setup data once (Opus: its `OpusHead`; AAC:
    /// its AudioSpecificConfig; nothing for PCM), before the first packet. `on_packet` gets each
    /// packet with its capture time (CLOCK_MONOTONIC, ns).
    pub fn start(
        device: &str,
        codec: AudioCodec,
        bitrate: u32,
        on_config: impl Fn(Vec<u8>) + Send + 'static,
        on_packet: impl Fn(Vec<u8>, u64) + Send + Sync + 'static,
    ) -> Result<Audio> {
        let desc = format!("{} ! appsink name=out sync=false", source_description(device, codec, bitrate));
        let pipeline = gst::parse::launch(&desc)
            .context("cannot build the audio pipeline")?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("not a pipeline"))?;
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        let sink = pipeline
            .by_name("out")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| anyhow!("no appsink"))?;
        let base = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let config_sent = std::sync::Mutex::new(Some(on_config));
        // opusenc timestamps its first packet without the encoder delay its later packets have
        // (103, 106, 116, ... ms): that packet overlaps the next. It is dropped (10 ms at the start).
        let skip_first = std::sync::atomic::AtomicBool::new(codec == AudioCodec::Opus);
        {
            let base = base.clone();
            let pipeline_weak = pipeline.downgrade();
            sink.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |s| {
                        let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        if let Some(cfg) = config_sent.lock().unwrap().take() {
                            cfg(config_data(codec, sample.caps()));
                        }
                        let Some(buf) = sample.buffer() else { return Ok(gst::FlowSuccess::Ok) };
                        // opusenc also sends its headers (OpusHead, OpusTags) in the stream; they
                        // are the setup data above, not packets.
                        if buf.flags().contains(gst::BufferFlags::HEADER)
                            || skip_first.swap(false, std::sync::atomic::Ordering::Relaxed)
                        {
                            return Ok(gst::FlowSuccess::Ok);
                        }
                        let mut b = base.load(std::sync::atomic::Ordering::Relaxed);
                        if b == 0 {
                            b = pipeline_weak
                                .upgrade()
                                .and_then(|p| p.base_time())
                                .map(|t| t.nseconds())
                                .unwrap_or(0);
                            base.store(b, std::sync::atomic::Ordering::Relaxed);
                        }
                        let pts = buf.pts().map(|t| t.nseconds()).unwrap_or(0);
                        let map = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                        on_packet(map.to_vec(), b + pts);
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
        }
        pipeline.set_state(gst::State::Playing).context("cannot start the audio capture (PulseAudio?)")?;
        Ok(Audio { pipeline })
    }

    pub fn stop(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// The codec's setup data from the encoder's caps.
fn config_data(codec: AudioCodec, caps: Option<&gst::CapsRef>) -> Vec<u8> {
    let Some(s) = caps.and_then(|c| c.structure(0)) else { return Vec::new() };
    let buf = match codec {
        // opusenc puts OpusHead and OpusTags in "streamheader"; scrcpy wants OpusHead alone.
        AudioCodec::Opus => s
            .get::<gst::Array>("streamheader")
            .ok()
            .and_then(|a| a.iter().next().and_then(|v| v.get::<gst::Buffer>().ok())),
        AudioCodec::Aac => s.get::<gst::Buffer>("codec_data").ok(),
        AudioCodec::Raw => None,
    };
    buf.and_then(|b| b.map_readable().ok().map(|m| m.to_vec())).unwrap_or_default()
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop();
    }
}
