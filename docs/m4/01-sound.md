# M4 stage 1: the phone's sound, with the picture

Date: 2026-12-05. Phone: Stone (SM4375, Ubuntu Touch 24.04, PulseAudio 16.1). PC: scrcpy 5.0.1
(official Linux build), ffmpeg.

**Result: the server sends what the phone's speaker plays.**
- **With scrcpy's client:** as its audio stream. Opus by default; AAC and raw PCM on request.
- **With MPEG-TS:** as a second track, Opus or AAC.
- **Sync:** on the same clock as the picture. A 10-minute scrcpy recording is in sync: the sound comes
  6 to 16 ms before the picture, with no drift.

## Where the sound comes from

Ubuntu Touch runs PulseAudio in the user's session. Stone's speaker sink is `sink.primary` (48 kHz
stereo), and its monitor source `sink.primary.monitor` is a copy of everything the sink plays.
Recorded from adb's shell with `parec` while `paplay` played ALSA's "Front left" sample, the monitor
had the sample (peaks around 16,000), and silence before and after.

adb's shell has no `XDG_RUNTIME_DIR`, so PulseAudio's clients cannot find the server by themselves; the
server names the socket (`unix:/run/user/<uid>/pulse/native`). The source is
`@DEFAULT_MONITOR@`, the monitor of whatever the default sink is (`--audio-device` to choose another).

The phone's GStreamer has everything needed: `pulsesrc`, `opusenc`, `voaacenc` (AAC), `audioconvert`,
`audioresample`, `mpegtsmux`.

## How the server records it ([`audio.rs`](../../server/src/audio.rs))

```
pulsesrc server=unix:/run/user/<uid>/pulse/native device=@DEFAULT_MONITOR@ provide-clock=false
         buffer-time=40000 latency-time=10000
  ! audioconvert ! audioresample ! audio/x-raw,format=S16LE,rate=48000,channels=2
  ! opusenc bitrate=128000 frame-size=10        (or voaacenc ! aacparse, or nothing for PCM)
```

The pipeline runs on GStreamer's system clock, which is `CLOCK_MONOTONIC`: the same clock the video
frames are stamped with at capture. PulseAudio's own clock is not used (`provide-clock=false`); GStreamer
keeps the sound on the system clock. A buffer's running time plus the pipeline's base time is when its
first sample was captured, so sound and picture share one timeline, with no drift between two clocks.

**For scrcpy's client:**
- **The audio socket:** it now carries the codec id (`opus`, `aac` or `raw`), one config packet, then
  the packets, with the same 12-byte headers as the video, in the client's stream format.
- **The config packet:** what scrcpy's Android server sends and the client uses as the codec's
  extradata. For Opus that is the 19-byte `OpusHead` (from `opusenc`'s `streamheader`), for AAC the
  AudioSpecificConfig (`codec_data`).
- **The client's options:** `audio_codec` (opus, aac, raw) and `audio_bit_rate` apply. Other codecs
  (flac) and other sources (the microphone) give a disabled stream and a note in the log. `--no-audio`
  leaves the stream out.

**For MPEG-TS:**
- **The track:** the same capture becomes a branch of the stream's pipeline into `mpegtsmux`. Opus, or
  AAC as ADTS; raw PCM is refused.
- **The video branch now has a queue.** Without one the muxer reported "Impossible to configure
  latency: max 0 < min 50 ms": the sound branch declares 50 ms, and the video branch allowed none.
- **The sound branch's queue holds up to 5 s.** The muxer takes no sound before the first video
  frame, and with GStreamer's default queue (1 s) PulseAudio dropped 840 ms of samples at the start.

`pc/utcapture` (0.4.0) no longer passes `--no-audio` to scrcpy. Its own `--no-audio` turns the sound off
in both modes. scrcpy's options `--audio-codec`, `--audio-bit-rate` pass through.

## Two of GStreamer's Opus quirks

- **Headers in the stream:** `opusenc` sends its two headers (`OpusHead`, `OpusTags`) in the stream
  as well, as buffers marked `HEADER`. They are the config packet, not audio, and are skipped.
- **The first packet's timestamp:** packets came at 103, 106, 116, 126, ... ms. `opusenc` gives every
  packet after the first a timestamp shifted by its encoder delay (pre-skip, 6.5 ms), but not the
  first. That packet overlapped the next, and ffmpeg's decoder complained ("non monotonically
  increasing dts"). The first packet (10 ms, at the very start) is dropped; the rest run on at even
  10 ms steps, and the decoder applies the pre-skip.

ffmpeg prints "Error parsing Opus packet header" at the end of every Opus recording, also for an Opus
file made by ffmpeg itself (`libopus`, 10 ms frames): its parser at the end of the file, not our data.

## Checked (Stone)

| Case | Result |
| --- | --- |
| scrcpy 5.0.1, `--record`, a sample played on the phone | an Opus track (48 kHz stereo) next to the video; the sample's three words at the right times; no decoder warnings |
| `pc/utcapture --client ffplay --record` (MPEG-TS), a sample played | H.264 and Opus tracks, the sample in it; no GStreamer warnings (two runs) |
| Delay through MPEG-TS with and without sound (`latency.py`, 12 s each) | median 80.9 ms both times: the sound adds no delay to the picture |

## Sound and picture in sync

The test app [`spikes/m4/avsync.qml`](../../spikes/m4/avsync.qml) turns the screen white for 100 ms
and plays a 50 ms, 1 kHz beep at the same moment, once a second (Qt's `SoundEffect`, through
PulseAudio). [`spikes/m4/avsync.py`](../../spikes/m4/avsync.py) finds each flash in the recording's
video (by frame timestamp) and each beep in its sound (by sample position), and pairs them. The app
runs on the phone with `qmlscene` (with `GLIBC_TUNABLES` set: Stone's adb has no static TLS setting,
stone-ut's S3).

| Recording | Pairs | Offset, beep minus flash | Per minute |
| --- | --- | --- | --- |
| scrcpy 5.0.1 `--record`, 30 s | 31 of 31 | median −8.0 ms, min −17, max −6, stdev 2.3 | |
| **scrcpy 5.0.1 `--record`, 10 min (609 s)** | **609 of 609** | **median −16.0 ms, min −37, max −4, stdev 5.2** | −7, −8, then −16 for every minute from 2 to 10 |
| MPEG-TS (`--client ffplay --record`), 30 s | 32 of 32 | median −4.0 ms, min −14, max −4, stdev 2.0 | |

Negative: the sound is ahead. The offsets come in steps:
- **The two pairs:** −6 and −16, about 10 ms apart, and −22 and −32, a video frame (16.7 ms) below
  them.
- **Why the steps:** a flash shows in the recording only at the next capture, and the server's 60 Hz
  captures are not locked to the panel's refresh (M2 stage 4). So the detected flash time depends on
  where the app's flash falls between two captures.
- **The change in minute 2:** that phase drifts slowly. Between 85 and 125 s the values move from
  around −6 to around −16, as the phase crosses a boundary; after that they stay there for 8 minutes.

So the change after minute 1 is the measurement's one-frame resolution, not a change in the sound,
and there is no drift: both are on the same monotonic clock. The sound is 4 to 16 ms early, also
counting what the app itself adds (Qt's sound path to PulseAudio, against its picture's path to the
compositor). Broadcast guidance puts the edge of what viewers notice at sound 45 ms early or 125 ms
late (ITU-R BT.1359).

**The roadmap's condition is met:** a recording made with M3 (scrcpy) has sound in sync with the
picture over 10 minutes.

## The Ace 5

The Ace 5 plays through Android's audio HAL (PulseAudio's `module-droid-card`, sink
`sink.primary_output`, 48 kHz stereo) where Stone uses ALSA directly. Its monitor works the same way.
The 30 s sync test with scrcpy 5.0.1 gave 33 of 33 pairs; the sound was ahead by a median of 22 ms
(min −27, max +5, stdev 5.6).
