// SPDX-License-Identifier: GPL-3.0-or-later
//! The stream: coded frames -> h264parse/h265parse -> MPEG-TS -> TCP, in GStreamer, as in M1
//! (docs/m1/01-design.md). New viewers start at a keyframe (one is asked for when they connect).

use anyhow::{Context, Result, anyhow};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

use crate::v4l2::Codec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Container {
    /// MPEG-TS, for any player
    Ts,
    /// the bare H.264/HEVC stream (tests)
    Raw,
}

pub struct Output {
    pub pipeline: gst::Pipeline,
    appsrc: gst_app::AppSrc,
    pub sink: gst::Element,
}

impl Output {
    pub fn new(codec: Codec, container: Container, ts_alignment: u32, listen: &str, port: u16) -> Result<Output> {
        let (caps, parser) = match codec {
            Codec::H264 => ("video/x-h264", "h264parse"),
            Codec::Hevc => ("video/x-h265", "h265parse"),
        };
        let mux = match container {
            Container::Ts => format!("mpegtsmux alignment={ts_alignment} latency=0"),
            Container::Raw => "identity".to_string(),
        };
        let desc = format!(
            "appsrc name=src is-live=true format=time do-timestamp=false \
             caps=\"{caps},stream-format=byte-stream,alignment=au\" \
             ! {parser} config-interval=-1 ! {mux} \
             ! tcpserversink name=sink host={listen} port={port} sync=false \
               sync-method=next-keyframe recover-policy=keyframe"
        );
        let pipeline = gst::parse::launch(&desc)
            .context("cannot build the GStreamer pipeline")?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("not a pipeline"))?;
        let appsrc = pipeline
            .by_name("src")
            .and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
            .ok_or_else(|| anyhow!("no appsrc"))?;
        let sink = pipeline.by_name("sink").ok_or_else(|| anyhow!("no tcpserversink"))?;
        Ok(Output { pipeline, appsrc, sink })
    }

    /// Starts the pipeline (binds the TCP port). Returns its base time on the monotonic clock, in
    /// ns: frames are timestamped against it.
    pub fn start(&self) -> Result<u64> {
        self.pipeline.set_state(gst::State::Playing).context("cannot start the stream (is the port free?)")?;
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
    }
}
