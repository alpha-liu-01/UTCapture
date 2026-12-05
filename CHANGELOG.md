# Changes

## 1.0.0 (2026-12-05)

The first public release.
- **Packages:** a Debian package (`utcapture_1.0.0_all.deb`) and a tarball that runs from wherever it
  is unpacked.
- **Documents:** a user guide, a list of phones, issue templates that ask for `utcapture --probe`.
- **Continuous integration:** the phone server and the packages are built, and the tests run, on
  every change.
- **`--probe`** also checks the sound.
- `utcapture` and `utcapture-adb` find their files both installed and in the repository.

## 0.4.0: sound

- **Sound:** the phone's sound, what its speaker plays, comes with the picture. It is scrcpy's audio
  stream (Opus by default; AAC and raw PCM on request) and a second MPEG-TS track (Opus or AAC), on
  the same clock: in sync over 10 minutes. `--no-audio` turns it off.
- **Fix:** the launcher no longer reports the port as in use right after a previous run.

## 0.3.0: scrcpy's client

- **scrcpy:** its client (2.0 or later; 3.1 to 5.0.1 tested) shows, records and makes a webcam of the
  phone. The server speaks both of scrcpy's stream formats; `utcapture-adb` makes scrcpy start it.
- **The default:** `utcapture` uses scrcpy when it is installed; `--client ffplay` keeps MPEG-TS.

## 0.2.0: the native phone server

- **The server:** `utcapture-server` (Rust) replaces the Python server. It captures through Mir's
  client API, converts colours on the GPU straight into the encoder's buffers, and uses the hardware
  encoder: about 30% of one core where 0.1 needed 170%.
- **Other phones:** two encoder generations, a portable conversion, `--probe`, `--rotate`.

## 0.1.0: first stream

- **The first version:** a Python phone server (mirscreencast, GStreamer, the V4L2 encoder) and a PC
  launcher with ffplay and MPEG-TS, over USB and Wi-Fi.
