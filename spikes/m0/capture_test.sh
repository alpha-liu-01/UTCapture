#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# M0 spike: screen -> RGBA (mirscreencast) -> NV12 (GStreamer videoconvert) -> H.264/HEVC (v4l2_dmabuf_enc.py)
# Runs on the phone. Prints frame rate, CPU time and GPU load for one run.
#
# usage: [CAPINT=2] [THREADS=1] capture_test.sh WIDTH|full HEIGHT FRAMES BITRATE [CODEC] [OUTFILE]
# CAPINT=2 captures every second display refresh (60 fps on a 120 Hz screen).
set -u
W=$1; H=$2; N=$3; BR=$4; CODEC=${5:-H264}; OUT=${6:-/dev/null}
HERE=$(cd "$(dirname "$0")" && pwd)
GST=${GST:-$HERE/tools/gst-launch-1.0}
export GLIBC_TUNABLES=glibc.rtld.optional_static_tls=4096000
# The system compositor's socket. Lomiri's own socket (mir_socket_trusted) gives black frames,
# because Lomiri is nested inside lomiri-system-compositor.
MIR=${MIR:-/run/mir_socket}

SIZE=""
[ "$W" != "full" ] && SIZE="-s $W $H"
[ "$W" = "full" ] && W=1264 && H=2780

cpu() { awk '/^cpu /{print $2+$3+$4+$7+$8, $5+$6}' /proc/stat; }  # busy idle (jiffies)
gpu_samples=()
sample_gpu() { while :; do cat /sys/class/kgsl/kgsl-3d0/gpu_busy_percentage 2>/dev/null | tr -dc 0-9; echo; sleep 0.5; done; }

sample_gpu > /tmp/utc_gpu.txt & GPID=$!
read B0 I0 < <(cpu)
T0=$(date +%s.%N)
TIMEFORMAT="pipeline cpu: user %U s, sys %S s"
time {
mirscreencast -m "$MIR" --stdout -n "$N" --cap-interval "${CAPINT:-1}" $SIZE 2>/dev/null \
  | "$GST" -q fdsrc blocksize=$((W*H*4)) \
      ! rawvideoparse format=rgba width=$W height=$H framerate=60/1 ! queue max-size-buffers=3 \
      ! videoconvert n-threads=${THREADS:-1} ! video/x-raw,format=NV12 ! queue max-size-buffers=3 ! fdsink fd=1 2>/dev/null \
  | python3 "$HERE/v4l2_dmabuf_enc.py" --codec "$CODEC" --width $W --height $H --fps 60 \
      --bitrate "$BR" --frames 1000000 --input - --output "$OUT" 2>&1 | grep -E "^done|failed"
}
T1=$(date +%s.%N)
read B1 I1 < <(cpu)
kill $GPID 2>/dev/null
awk -v t0=$T0 -v t1=$T1 -v n=$N 'BEGIN{printf "wall %.2f s, %.1f fps\n", t1-t0, n/(t1-t0)}'
awk -v b=$((B1-B0)) -v i=$((I1-I0)) -v c=$(nproc) 'BEGIN{printf "system cpu busy %.0f%% of %d cores (= %.2f cores)\n", 100*b/(b+i), c, c*b/(b+i)}'
awk 'NF{s+=$1;n++} END{if(n) printf "gpu busy avg %.0f%% (%d samples)\n", s/n, n}' /tmp/utc_gpu.txt
