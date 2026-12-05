#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Long run of utcapture-server (already on the phone in ~/utcapture): streams for MINUTES with the
# measurement stamp while spikes/m1/latency.py reads every frame on the PC, and every minute logs the
# server's memory, threads and open files and the compositor's GPU memory by type.
#   long_run.sh [MINUTES] [SERVER OPTIONS...]          (run on the PC, from the repository)
set -u
M=${1:-10}; shift 2>/dev/null || true
HERE=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
adb forward tcp:27183 tcp:27183 >/dev/null
adb shell "cd ~/utcapture && exec ./utcapture-server --stamp --stats-interval 60 $*" 2>&1 | grep -v gralloc.default &
sleep 3
python3 "$HERE/spikes/m1/latency.py" --seconds $((M * 60)) &
LAT=$!
for i in $(seq 0 "$M"); do
	adb shell 'S=$(pgrep -x utcapture-serve); L=$(pgrep -f "^lomiri-system-compositor" | head -1); K=/sys/class/kgsl/kgsl/proc/$L/memtype
		echo "[monitor] server VmRSS $(awk "/VmRSS/{print \$2}" /proc/$S/status) kB, threads $(ls /proc/$S/task | wc -l), fds $(ls /proc/$S/fd | wc -l); compositor VmRSS $(awk "/VmRSS/{print \$2}" /proc/$L/status) kB, egl_image $(cat $K/egl_image) renderbuffer $(cat $K/renderbuffer 2>/dev/null || echo 0) gl $(cat $K/gl)"'
	[ "$i" -lt "$M" ] && sleep 60
done
wait $LAT
adb shell 'pkill -INT -x utcapture-serve'
sleep 2
adb forward --remove tcp:27183
