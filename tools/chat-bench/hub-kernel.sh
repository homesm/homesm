#!/bin/sh
# core.sh as on a hub's kernel, for trying the bench on a PC: every reading is
# taken from a folder that stands for /proc without /proc/<pid>/io and
# /proc/<pid>/smaps and without the processor's clock, and from a /sys without
# cpufreq, as an SMHUB's kernel has them; starting and stopping a core, and
# ending the readings of a figure that failed, act on the real processes.
# bench.mjs runs it in core.sh's place:
#
#   node tools/chat-bench/bench.mjs <figure> --core-sh tools/chat-bench/hub-kernel.sh ...
#
# The folder is made under TMPDIR (CHAT_BENCH_HUB_PROC names another), the
# process's own files in it as links to its own in /proc, but those two.
set -u
here=$(cd "$(dirname "$0")" && pwd)
root=${CHAT_BENCH_HUB_PROC:-${TMPDIR:-/tmp}/chat-bench-hub-proc}
case "${1:-}" in
  start | stop | end) exec sh "$here/core.sh" "$@" ;;
  # The commands that read a process name it by the word after their own.
  snap | during | closed | smaps | alloc | sites) pid=${2:-} ;;
  *) pid= ;;
esac
if [ ! -d "$root/sys" ]; then
  mkdir -p "$root/sys"
  for f in loadavg uptime stat meminfo diskstats self; do ln -sf "/proc/$f" "$root/$f"; done
  grep -v '^cpu MHz' /proc/cpuinfo > "$root/cpuinfo"
fi
# The process read, as a hub's kernel shows it. Links by number: a later process with the same
# number is read through them as well. The bench's first reading of a core comes alone, before
# any taken beside it.
case $pid in
  '' | *[!0-9]*) ;;
  *)
    if [ -d "/proc/$pid" ] && [ ! -d "$root/$pid" ] && mkdir "$root/$pid" 2>/dev/null; then
      for f in status stat task fd exe; do ln -s "/proc/$pid/$f" "$root/$pid/$f"; done
    fi
    ;;
esac
CHAT_BENCH_PROC=$root CHAT_BENCH_SYS=$root/sys exec sh "$here/core.sh" "$@"
