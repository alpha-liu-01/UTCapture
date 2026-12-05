#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Does the system compositor (lomiri-system-compositor, Mir 1.8 + mir-android2-platform) leak GPU memory
# per screen capture (screencast) session? Runs on the phone as phablet, no root needed.
#
# It reads the compositor's /proc status and the Adreno driver's per-process GPU counters
# (/sys/class/kgsl/kgsl/proc/PID/, readable by every user) around batches of sessions.
#
# usage: leak_test.sh [SESSIONS_PER_KIND] [KINDS...]
#   kinds: normal (3 frames, ends normally)  term (SIGTERM after 1 s)  kill (SIGKILL after 1 s)
#          query (mirscreencast --query, which is a full-size session too)  full (3 frames, full size)
#   default: 5 sessions each of: normal term kill query
#
# Every session costs GPU memory until the compositor restarts, and after roughly 30 to 60 sessions
# (fewer when they are full size) every new capture fails with "Failed to obtain buffer stream from
# screencast" (EGL_BAD_ALLOC inside the compositor). The script stops at the first failed session,
# because a failed session leaks nothing and would look like a fix.
#
# Fixed on the OnePlus Ace 5 by giuliac-ut (2026-12-04): there the compositor holds at most two
# sessions' worth, and egl_image stays flat. See docs/port-items-for-giuliac-ut.md, Outcome.
set -u
N=${1:-5}; shift || true
KINDS=${*:-normal term kill query}
export GLIBC_TUNABLES=glibc.rtld.optional_static_tls=4096000
MIR=/run/mir_socket
SMALL="-s 320 704"
P=$(pgrep -f '^lomiri-system-compositor' | head -1)
K=/sys/class/kgsl/kgsl/proc/$P

mt() { cat "$K/memtype/$1" 2>/dev/null || echo 0; }

snap() {
  printf '%-14s VmRSS %6d kB  gpu.kernel %10d  mapped %10d  imported %10d  renderbuffer %10d  egl_image %10d  gl %9d  command %9d\n' \
    "$1" "$(awk '/VmRSS/{print $2}' /proc/$P/status)" \
    "$(cat $K/kernel)" "$(cat $K/gpumem_mapped)" "$(cat $K/imported_mem)" \
    "$(mt renderbuffer)" "$(mt egl_image)" "$(mt gl)" "$(mt command)"
}

# Returns 0 if the session really started (mirscreencast's error text, not its exit status, tells:
# a session stopped by a signal exits non-zero although it ran).
session() {
  local err
  err=$(mktemp)
  case $1 in
    normal) mirscreencast -m $MIR -n 3 $SMALL --stdout >/dev/null 2>"$err" ;;
    full)   mirscreencast -m $MIR -n 3 --stdout >/dev/null 2>"$err" ;;
    query)  mirscreencast -m $MIR --query >/dev/null 2>"$err" ;;
    term|kill)
      mirscreencast -m $MIR $SMALL --stdout >/dev/null 2>"$err" &
      local pid=$!
      sleep 1
      if [ "$1" = term ]; then kill -TERM $pid 2>/dev/null; else kill -KILL $pid 2>/dev/null; fi
      wait $pid 2>/dev/null ;;
  esac
  if grep -q 'Failed\|rror' "$err"; then
    echo "session ($1) FAILED: $(head -1 "$err")"
    rm -f "$err"
    return 1
  fi
  rm -f "$err"
  return 0
}

echo "compositor pid $P (running since $(ps -o lstart= -p $P)), $N sessions per kind: $KINDS"
snap start
for kind in $KINDS; do
  for i in $(seq 1 "$N"); do
    if ! session "$kind"; then
      snap "at failure"
      echo "The compositor refuses new captures now; restart it (or the phone) before testing again."
      exit 1
    fi
    sleep 0.5
  done
  sleep 3
  snap "after $kind"
done
