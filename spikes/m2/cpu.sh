#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# CPU used by the capture chain over a while, on the phone (no root needed): UTCapture's server
# (M2's utcapture-server, or M1's utcapture_server.py and its mirscreencast), the system
# compositor, which does the capture work, and the whole system.
#   cpu.sh [SECONDS]     default 20
set -u
T=${1:-20}
HZ=$(getconf CLK_TCK)
LSC=$(pgrep -f '^lomiri-system-compositor' | head -1)
P="$(pgrep -f 'utcapture-server|utcapture_server.py|^mirscreencast') $LSC"
ticks() { awk '{print $14 + $15}' "/proc/$1/stat" 2>/dev/null || echo 0; }
sys() { awk '/^cpu /{print $2+$3+$4+$5+$6+$7+$8, $5+$6}' /proc/stat; }
name() { if [ "$1" = "$LSC" ]; then echo lomiri-system-compositor; else tr '\0' ' ' </proc/$1/cmdline | cut -c1-40; fi; }
for p in $P; do eval "a$p=$(ticks "$p")"; done
set -- $(sys); s0=$1; i0=$2
sleep "$T"
set -- $(sys); s1=$1; i1=$2
for p in $P; do
	eval "b=\$a$p"
	awk -v n="$(name "$p")" -v d="$(( $(ticks "$p") - b ))" -v hz="$HZ" -v t="$T" \
		'BEGIN { printf "%-42s %6.1f%% of one core\n", n, d * 100 / hz / t }'
done
awk -v d="$(( s1 - s0 - (i1 - i0) ))" -v hz="$HZ" -v t="$T" -v n="$(nproc)" \
	'BEGIN { printf "%-42s %6.1f%% of one core (%d cores)\n", "whole system (busy)", d * 100 / hz / t, n }'
