# M4: Sound (version 0.4)

Goal from the [roadmap](../roadmap.md): the phone's sound (what its speaker plays), recorded from
PulseAudio, encoded to Opus, sent as scrcpy's audio stream and as a second MPEG-TS track, on the same
clock as the picture.

**Done when:** a recording made with M3 has sound in sync with the picture over 10 minutes.

Started and done 2026-12-05, on Stone. **Status: done.**
- **10 minutes with scrcpy:** all 609 flashes of a test app matched their beeps. The sound was 6 to
  16 ms ahead of the picture (within one capture interval), with no drift.
- **MPEG-TS:** in sync too (4 ms ahead).
- **Delay:** the sound adds none to the picture.

| Stage | Document | Result |
| --- | --- | --- |
| 1 | [The phone's sound, with the picture](01-sound.md) | PulseAudio's monitor of the default sink, Opus (or AAC, PCM), on the video's monotonic clock; scrcpy's audio stream and an MPEG-TS track; sync measured with a flash-and-beep app |

## Left for later

- **The Ace 5:** not tried yet. Its sound setup may differ from Stone's (PulseAudio's sinks there); the
  probe could list the PulseAudio sinks.
- **The microphone:** scrcpy's `--audio-source=mic` gives a disabled stream for now.
- **FLAC:** not offered (`flacenc` is not on the phone).
