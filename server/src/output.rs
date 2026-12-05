// SPDX-License-Identifier: GPL-3.0-or-later
//! The stream: coded frames -> h264parse/h265parse -> MPEG-TS (GStreamer) -> our own TCP server.
//!
//! M1 used GStreamer's tcpserversink. The muxer hands it a frame as many small buffers, and each one
//! crosses GLib's main context separately: on Stone (SM4375) that alone took 36 to 48% of a core
//! at 4.5 Mbit/s (docs/m2/05-stone.md). Here an appsink takes the muxer's output and a frame's
//! packets go to each viewer in one non-blocking write. What tcpserversink did is kept: several
//! viewers, a new viewer starts at a keyframe after the stream headers (PAT/PMT), a viewer that
//! falls too far behind is resynchronised at the next keyframe.

use std::io::{ErrorKind, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

use crate::audio::{AudioCodec, source_description_for};
use crate::v4l2::Codec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Container {
    /// MPEG-TS, for any player
    Ts,
    /// the bare H.264/HEVC stream (tests)
    Raw,
}

/// Bytes kept for a slow viewer before it is resynchronised at the next keyframe.
const BACKLOG_LIMIT: usize = 8 << 20;

struct Viewer {
    stream: TcpStream,
    /// Waiting for a keyframe (just connected, or fell behind).
    waiting: bool,
    /// Bytes not yet taken by the socket.
    backlog: Vec<u8>,
}

impl Viewer {
    /// Sends the backlog and `data`; false if the viewer is gone.
    fn send(&mut self, data: &[u8]) -> bool {
        self.backlog.extend_from_slice(data);
        let mut sent = 0;
        while sent < self.backlog.len() {
            match self.stream.write(&self.backlog[sent..]) {
                Ok(0) => return false,
                Ok(n) => sent += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return false,
            }
        }
        self.backlog.drain(..sent);
        if self.backlog.len() > BACKLOG_LIMIT {
            self.backlog.clear();
            self.waiting = true;
        }
        true
    }
}

pub struct Output {
    pub pipeline: gst::Pipeline,
    appsrc: gst_app::AppSrc,
    viewers: Arc<Mutex<Vec<Viewer>>>,
}

impl Output {
    /// `on_viewer(true)` when a viewer connects (ask the encoder for a keyframe), `on_viewer(false)`
    /// when one leaves; `on_sent()` after a frame's bytes went out (timing).
    /// `audio`: the phone's sound as a second track (PulseAudio device, codec, bit/s); MPEG-TS
    /// only, Opus or AAC.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        codec: Codec,
        container: Container,
        ts_alignment: u32,
        audio: Option<(&str, AudioCodec, u32)>,
        listen: &str,
        port: u16,
        on_viewer: impl Fn(bool, usize) + Send + Sync + 'static,
        on_sent: impl Fn() + Send + Sync + 'static,
    ) -> Result<Output> {
        let (caps, parser) = match codec {
            Codec::H264 => ("video/x-h264", "h264parse"),
            Codec::Hevc => ("video/x-h265", "h265parse"),
        };
        let mux = match container {
            Container::Ts => format!("mpegtsmux name=mux alignment={ts_alignment} latency=0"),
            Container::Raw => "identity name=mux".to_string(),
        };
        let mut desc = format!(
            "appsrc name=src is-live=true format=time do-timestamp=false \
             caps=\"{caps},stream-format=byte-stream,alignment=au\" \
             ! {parser} config-interval=-1 \
             ! queue max-size-buffers=0 max-size-bytes=0 max-size-time=2000000000 ! {mux} \
             ! appsink name=out sync=false emit-signals=false max-buffers=0 drop=false buffer-list=true"
        );
        if let (Container::Ts, Some((device, acodec, bitrate))) = (container, audio) {
            if acodec == AudioCodec::Raw {
                anyhow::bail!("MPEG-TS carries Opus or AAC sound, not raw PCM");
            }
            // The muxer takes no sound before the first video frame: room for the start.
            desc += &format!(
                " {} ! queue max-size-buffers=0 max-size-bytes=0 max-size-time=5000000000 ! mux.",
                source_description_for(device, acodec, bitrate, true)
            );
        }
        let pipeline = gst::parse::launch(&desc)
            .context("cannot build the GStreamer pipeline")?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("not a pipeline"))?;
        // The video's timestamps are CLOCK_MONOTONIC minus the base time: the sound must run on
        // the same clock (not PulseAudio's).
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        let appsrc = pipeline
            .by_name("src")
            .and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
            .ok_or_else(|| anyhow!("no appsrc"))?;
        let appsink = pipeline
            .by_name("out")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| anyhow!("no appsink"))?;

        let listener = TcpListener::bind((listen, port))
            .with_context(|| format!("cannot listen on {listen}:{port} (is the port free?)"))?;
        let viewers: Arc<Mutex<Vec<Viewer>>> = Arc::new(Mutex::new(Vec::new()));
        let on_viewer = Arc::new(on_viewer);

        // The muxer's output: to every viewer that is in step, in one write each.
        {
            let viewers = viewers.clone();
            let on_viewer = on_viewer.clone();
            appsink.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        // A list (all of a frame's packets, if the muxer sends them so) or one buffer.
                        let bufs: Vec<&gst::BufferRef> = match (sample.buffer_list(), sample.buffer()) {
                            (Some(l), _) => l.iter().collect(),
                            (None, Some(b)) => vec![b],
                            _ => return Ok(gst::FlowSuccess::Ok),
                        };
                        let Some(first) = bufs.first() else { return Ok(gst::FlowSuccess::Ok) };
                        let key = !first.flags().contains(gst::BufferFlags::DELTA_UNIT);
                        let mut map = Vec::new();
                        for b in &bufs {
                            map.extend_from_slice(&b.map_readable().map_err(|_| gst::FlowError::Error)?);
                        }
                        let mut vs = viewers.lock().unwrap();
                        let before = vs.len();
                        vs.retain_mut(|v| {
                            if v.waiting {
                                if !key {
                                    return true;
                                }
                                v.waiting = false;
                            }
                            v.send(&map)
                        });
                        let left = before - vs.len();
                        let now = vs.len();
                        drop(vs);
                        for _ in 0..left {
                            on_viewer(false, now);
                        }
                        on_sent();
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
        }

        // New viewers: the stream headers first (the muxer's PAT and PMT, from its caps), then
        // the stream from the next keyframe.
        {
            let viewers = viewers.clone();
            let appsink = appsink.clone();
            std::thread::Builder::new().name("viewers".into()).spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let _ = stream.set_nodelay(true);
                    if stream.set_nonblocking(true).is_err() {
                        continue;
                    }
                    let mut v = Viewer { stream, waiting: true, backlog: Vec::new() };
                    let headers: Vec<u8> = appsink
                        .sink_pads()
                        .first()
                        .and_then(|p| p.current_caps())
                        .and_then(|c| c.structure(0).and_then(|s| s.get::<gst::Array>("streamheader").ok()))
                        .map(|a| {
                            a.iter()
                                .filter_map(|b| b.get::<gst::Buffer>().ok())
                                .flat_map(|b| b.map_readable().map(|m| m.to_vec()).unwrap_or_default())
                                .collect()
                        })
                        .unwrap_or_default();
                    if !v.send(&headers) {
                        continue;
                    }
                    let n = {
                        let mut vs = viewers.lock().unwrap();
                        vs.push(v);
                        vs.len()
                    };
                    on_viewer(true, n);
                }
            })?;
        }
        Ok(Output { pipeline, appsrc, viewers })
    }

    /// Starts the pipeline. Returns its base time on the monotonic clock, in ns: frames are
    /// timestamped against it.
    pub fn start(&self) -> Result<u64> {
        self.pipeline.set_state(gst::State::Playing).context("cannot start the stream")?;
        // The state change of a live pipeline completes asynchronously; the base time is set once
        // it is PLAYING.
        let _ = self.pipeline.state(gst::ClockTime::from_seconds(2));
        Ok(self.pipeline.base_time().map(|t| t.nseconds()).unwrap_or(0))
    }

    pub fn push(&self, data: Vec<u8>, pts_ns: u64, duration_ns: u64, key: bool) {
        let mut buf = gst::Buffer::from_mut_slice(data);
        {
            let b = buf.get_mut().unwrap();
            b.set_pts(gst::ClockTime::from_nseconds(pts_ns));
            b.set_dts(gst::ClockTime::from_nseconds(pts_ns));
            b.set_duration(gst::ClockTime::from_nseconds(duration_ns));
            if !key {
                b.set_flags(gst::BufferFlags::DELTA_UNIT);
            }
        }
        let _ = self.appsrc.push_buffer(buf);
    }

    pub fn end(&self) {
        let _ = self.appsrc.end_of_stream();
    }

    pub fn stop(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
        self.viewers.lock().unwrap().clear();
    }
}
