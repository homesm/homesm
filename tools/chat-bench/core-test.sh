#!/bin/sh
# The test of core.sh on a kernel that keeps neither /proc/<pid>/io nor
# /proc/<pid>/smaps (an SMHUB's), on any Linux: core.sh is pointed at a folder
# that stands for /proc, holding /proc's own files but those two, and at a
# folder that stands for /sys without cpufreq; at stand-ins for processors
# whose clocks differ and for a data folder on a partition of a flash; then at
# the real /proc and /sys. A process of the test's own stands for the core;
# with a program, a core of it is started too, and a second start on its
# address is refused.
# Prints each check, and ends 1 if any failed.
#
#   sh tools/chat-bench/core-test.sh [<folder on a disk> [<program>]]
set -u
here=$(cd "$(dirname "$0")" && pwd)
core="$here/core.sh"
t=$(mktemp -d "${TMPDIR:-/tmp}/chat-bench-test.XXXXXX")
folder=${1:-$t}
program=${2:-}
failed=0

# check <what> <output> <pattern, grep -E>: the output holds a line that matches.
check() {
  if printf '%s\n' "$2" | grep -Eq "$3"; then
    echo "ok      $1: $(printf '%s\n' "$2" | grep -E "$3" | head -1)"
  else
    echo "FAILED  $1: no line /$3/ in"
    printf '%s\n' "$2" | sed 's/^/          /'
    failed=1
  fi
}
# lacks <what> <output> <pattern>: no line matches.
lacks() {
  if printf '%s\n' "$2" | grep -Eq "$3"; then
    echo "FAILED  $1: a line /$3/ in"
    printf '%s\n' "$2" | sed 's/^/          /'
    failed=1
  else
    echo "ok      $1"
  fi
}
# counts <output>: its lines but the homes with a chat file open, which may be none.
counts() {
  printf '%s\n' "$1" | grep -v '^chat_homes='
}

sleep 600 &
pid=$!
trap 'kill "$pid" 2>/dev/null; rm -rf "$t"' EXIT

# The folder that stands for a hub's /proc: the process's own files but io
# and smaps, the machine's files, and /proc/cpuinfo without its clock.
fake="$t/proc"
mkdir -p "$fake/$pid" "$t/sys"
for f in status stat task fd; do ln -s "/proc/$pid/$f" "$fake/$pid/$f"; done
for f in loadavg uptime stat meminfo diskstats self; do ln -s "/proc/$f" "$fake/$f"; done
grep -v '^cpu MHz' /proc/cpuinfo > "$fake/cpuinfo"
# And one whose status keeps no RssAnon either.
fake2="$t/proc2"
mkdir -p "$fake2/$pid"
for f in stat task fd; do ln -s "/proc/$pid/$f" "$fake2/$pid/$f"; done
for f in loadavg uptime stat meminfo diskstats self cpuinfo; do ln -s "/proc/$f" "$fake2/$f"; done
grep -v '^RssAnon:' "/proc/$pid/status" > "$fake2/$pid/status"

echo "== a kernel without /proc/<pid>/io and /proc/<pid>/smaps (CHAT_BENCH_PROC=$fake)"
out=$(CHAT_BENCH_PROC="$fake" CHAT_BENCH_SYS="$t/sys" sh "$core" snap "$pid")
for k in write_bytes cancelled_write_bytes read_bytes syscw syscr rchar; do
  check "snap: $k" "$out" "^$k=not kept by this kernel$"
done
check "snap: RssAnon" "$out" '^rss_anon_kib=[0-9]+$'
check "snap: wake-ups so far" "$out" '^ctx=[0-9]+$'
check "snap: the clock from /proc/cpuinfo" "$out" '^clock_cpuinfo_mhz=not readable here$'
check "snap: the clock from cpufreq" "$out" '^clock_cpufreq_mhz=not readable here$'
lacks "snap: no count read as nothing" "$(counts "$out")" '=$'
out=$(CHAT_BENCH_PROC="$fake" CHAT_BENCH_SYS="$t/sys" sh "$core" during "$pid" 1 "$folder")
for k in write_bytes cancelled_write_bytes syscw syscr rchar; do
  check "during: $k" "$out" "^$k=not kept by this kernel$"
done
check "during: processor time" "$out" '^cpu_ms=[0-9]+$'
check "during: wake-ups" "$out" '^wakeups=[0-9]+$'
check "during: the flash that holds $folder" "$out" '^disk_written=([0-9]+|not a block device here.*)$'
lacks "during: no count read as nothing" "$out" '=$'
out=$(CHAT_BENCH_PROC="$fake" CHAT_BENCH_SYS="$t/sys" sh "$core" smaps "$pid")
rc=$?
check "smaps: said, and not failed (exit $rc)" "$out$([ $rc -eq 0 ] || echo ' failed')" '^smaps=not kept by this kernel$'
lacks "smaps: no mapping read" "$out" '^anon='
out=$(CHAT_BENCH_PROC="$fake" CHAT_BENCH_SYS="$t/sys" sh "$core" load)
check "load: the load average" "$out" '^load1=[0-9.]+$'
check "load: the clock" "$out" '^clock_cpuinfo_mhz=not readable here$'
out=$(CHAT_BENCH_PROC="$fake2" sh "$core" snap "$pid")
check "snap, a status without RssAnon" "$out" '^rss_anon_kib=not kept by this kernel$'
# And one whose status is there but may not be read: no kernel's limit.
fake4="$t/proc4"
mkdir -p "$fake4/$pid"
for f in stat task fd; do ln -s "/proc/$pid/$f" "$fake4/$pid/$f"; done
for f in loadavg uptime stat meminfo diskstats self cpuinfo; do ln -s "/proc/$f" "$fake4/$f"; done
cp "/proc/$pid/status" "$fake4/$pid/status"
chmod 000 "$fake4/$pid/status"
if [ -r "$fake4/$pid/status" ]; then
  echo "skipped snap, a status that may not be read: this user reads every file (root)"
else
  out=$(CHAT_BENCH_PROC="$fake4" sh "$core" snap "$pid")
  check "snap, a status that may not be read" "$out" '^rss_anon_kib=not readable here$'
  check "snap, a status that may not be read: the swap too" "$out" '^swap_kib=not readable here$'
fi

# hub-kernel.sh links the process a command reads, the word after the command's name, and no
# other number: the seconds of `during` (1) name a process too, the first.
echo "== hub-kernel.sh"
hk="$t/hub-proc"
out=$(CHAT_BENCH_HUB_PROC="$hk" sh "$here/hub-kernel.sh" during "$pid" 1)
check "during: the process's own count, as on a hub" "$out" '^write_bytes=not kept by this kernel$'
check "during: the clock, as on a hub" "$out" '^clock_cpuinfo_mhz=not readable here$'
if [ -d "$hk/$pid" ]; then echo "ok      the process read is linked ($pid)"; else echo "FAILED  the process read ($pid) is not linked in $hk"; failed=1; fi
if [ -e "$hk/1" ]; then echo "FAILED  the seconds of during (1) were linked as a process"; failed=1; else echo "ok      the seconds of during are no process"; fi

# core.sh end: the readings of this core.sh still running end, with the sleep each waits on, one
# of them started through hub-kernel.sh (which runs this core.sh); a copy's at another path runs
# on. A process that ended and waits to be reaped (state Z) has ended.
echo "== core.sh end"
running() {
  s=$(sed -n 's/^.*) \(.\) .*$/\1/p' "/proc/$1/stat" 2>/dev/null)
  [ -n "$s" ] && [ "$s" != Z ]
}
# The sleep the reading $1 waits on, once it has begun it: at most 5 s. None where the shell
# sleeps itself (a busybox whose ash has sleep built in).
sleep_of() {
  i=0
  while [ "$i" -lt 50 ]; do
    for d in /proc/[0-9]*; do
      read -r line 2>/dev/null < "$d/stat" || continue
      case "$line" in *" (sleep) "*) ;; *) continue ;; esac
      set -- "$1" ${line##*) }
      [ "$3" = "$1" ] && { echo "${d##*/}"; return; }
    done
    i=$((i + 1))
    sleep 0.1
  done
}
mkdir -p "$t/copy"
cp "$core" "$t/copy/core.sh"
sh "$core" during "$pid" 600 > /dev/null &
ra=$!
CHAT_BENCH_HUB_PROC="$hk" sh "$here/hub-kernel.sh" during "$pid" 600 > /dev/null &
rb=$!
sh "$t/copy/core.sh" during "$pid" 600 > /dev/null &
rx=$!
# A shell whose command line only holds the words of a reading (its -c) is none: neither it nor
# what it waits on is ended.
sh -c "sleep 600; : $core during $pid 600" &
rd=$!
sa=$(sleep_of "$ra")
sb=$(sleep_of "$rb")
sx=$(sleep_of "$rx")
sd=$(sleep_of "$rd")
kids=$(echo $sa $sb | wc -w | tr -d ' ')
echo "ok      three readings ($ra, $rb, $rx) wait on their sleeps (${sa:-none}, ${sb:-none}, ${sx:-none}); a shell holding their words ($rd) on its own (${sd:-none})"
out=$(CHAT_BENCH_HUB_PROC="$hk" sh "$here/hub-kernel.sh" end)
check "end: this core.sh's two readings" "$out" '^ended=2$'
check "end: the sleeps they waited on" "$out" "^children=$kids$"
for p in $ra $sa $rb $sb; do
  if running "$p"; then echo "FAILED  end: $p still runs"; failed=1; else echo "ok      end: $p ended"; fi
done
for p in $ra $rb; do
  if [ -e "/tmp/chat-bench-threads.$p" ] || [ -e "/tmp/chat-bench-threads.$p.after" ]; then
    echo "FAILED  end: the threads kept by the reading $p are left in /tmp"; failed=1
  else
    echo "ok      end: no file of the reading $p left in /tmp"
  fi
done
if running "$rx" && { [ -z "$sx" ] || running "$sx"; }; then echo "ok      end: the copy's reading at another path runs on"; else echo "FAILED  end: the copy's reading at another path ended"; failed=1; fi
if running "$rd" && { [ -z "$sd" ] || running "$sd"; }; then echo "ok      end: a shell that only holds a reading's words runs on"; else echo "FAILED  end: a shell that only holds a reading's words ended"; failed=1; fi
kill "$rx" $sx "$rd" $sd 2>/dev/null
wait "$ra" "$rb" "$rx" "$rd" 2>/dev/null
rm -f "/tmp/chat-bench-threads.$rx"
out=$(sh "$core" end)
check "end: none left" "$out" '^ended=0$'

# The readings neither this PC nor a hub gives: processors whose clocks differ, by /proc/cpuinfo
# and by cpufreq; and a data folder on a partition of a flash (a hub's /opt on mmcblk0p3), the
# longest mount that holds it found in mountinfo, its disk beside it.
echo "== clocks that differ, and a folder on a partition (stand-ins)"
fake3="$t/proc3"
fsys="$t/sys3"
mkdir -p "$fake3/self" "$t/flash/chat-bench-x"
ln -s /proc/loadavg "$fake3/loadavg"
printf 'processor\t: 0\ncpu MHz\t\t: 3686.400\n\nprocessor\t: 1\ncpu MHz\t\t: 800.000\n' > "$fake3/cpuinfo"
for c in 0 1; do mkdir -p "$fsys/devices/system/cpu/cpu$c/cpufreq"; done
echo 1200000 > "$fsys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq"
echo 800000 > "$fsys/devices/system/cpu/cpu1/cpufreq/scaling_cur_freq"
out=$(CHAT_BENCH_PROC="$fake3" CHAT_BENCH_SYS="$fsys" sh "$core" load)
check "load: the processors" "$out" '^cpus=2$'
check "load: the clock from /proc/cpuinfo, lowest to highest" "$out" '^clock_cpuinfo_mhz=800-3686$'
check "load: the clock from cpufreq, lowest to highest" "$out" '^clock_cpufreq_mhz=800-1200$'
flash=$(cd "$t/flash" && pwd -P)
printf '20 1 179:2 / / rw,relatime - f2fs /dev/root rw\n30 20 179:3 / %s rw,relatime - f2fs /dev/mmcblk0p3 rw\n31 20 0:5 / %s/chat-bench rw - tmpfs tmpfs rw\n' "$flash" "$flash" > "$fake3/self/mountinfo"
printf ' 179       0 mmcblk0 200 0 5000 80 600 0 9000 90 0 100 170\n 179       2 mmcblk0p2 50 0 1000 20 100 0 2000 30 0 40 50\n 179       3 mmcblk0p3 100 0 2000 50 300 0 4000 60 0 70 110\n' > "$fake3/diskstats"
mkdir -p "$fsys/devices/mmc/block/mmcblk0/mmcblk0p3" "$fsys/dev/block"
echo 179:0 > "$fsys/devices/mmc/block/mmcblk0/dev"
echo 3 > "$fsys/devices/mmc/block/mmcblk0/mmcblk0p3/partition"
ln -s "$fsys/devices/mmc/block/mmcblk0/mmcblk0p3" "$fsys/dev/block/179:3"
out=$(CHAT_BENCH_PROC="$fake3" CHAT_BENCH_SYS="$fsys" sh "$core" disk "$t/flash/chat-bench-x/data")
check "disk: the partition that holds the folder" "$out" '^disk=mmcblk0p3$'
check "disk: its sectors written" "$out" '^disk_sectors=4000$'
check "disk: the disk it is a partition of" "$out" '^disk_whole=mmcblk0$'
check "disk: that disk's sectors written" "$out" '^disk_whole_sectors=9000$'

echo "== the real /proc"
out=$(sh "$core" snap "$pid")
for k in write_bytes syscw rchar; do check "snap: $k" "$out" "^$k=[0-9]+$"; done
check "snap: RssAnon" "$out" '^rss_anon_kib=[0-9]+$'
check "snap: the clock from /proc/cpuinfo" "$out" '^clock_cpuinfo_mhz=([0-9]+(-[0-9]+)?|not readable here)$'
check "snap: the clock from cpufreq" "$out" '^clock_cpufreq_mhz=([0-9]+(-[0-9]+)?|not readable here)$'
lacks "snap: no count read as nothing" "$(counts "$out")" '=$'
out=$(sh "$core" during "$pid" 1 "$folder")
for k in write_bytes syscw syscr rchar; do check "during: $k" "$out" "^$k=[0-9]+$"; done
check "during: the flash that holds $folder" "$out" '^disk_written=([0-9]+|not a block device here.*)$'
out=$(sh "$core" smaps "$pid")
check "smaps: own memory by mapping" "$out" '^anon=[^:]+:[0-9]+$'
out=$(sh "$core" disk "$folder")
check "disk: the device that holds $folder" "$out" '^disk=.+$'
if printf '%s\n' "$out" | grep -q '^disk_sectors='; then
  check "disk: its sectors written" "$out" '^disk_sectors=[0-9]+$'
fi
if [ -d /dev/shm ]; then
  out=$(sh "$core" disk /dev/shm)
  check "disk: a folder in memory" "$out" '^disk=not a block device here \(tmpfs\)$'
fi

if [ -n "$program" ]; then
  echo "== a core of $program"
  data="$t/chat-bench-core-test"
  out=$(sh "$core" start "$program" "$data" 127.0.0.1:18397)
  check "start" "$out" '^pid=[0-9]+$'
  cpid=$(printf '%s\n' "$out" | sed -n 's/^pid=//p')
  out=$(sh "$core" start "$program" "$t/chat-bench-core-test-2" 127.0.0.1:18397)
  check "a second start where a core answers: refused" "$out" '^error=something already answers on 127.0.0.1:18397'
  if [ -n "$cpid" ]; then
    out=$(sh "$core" stop "$cpid")
    check "stop" "$out" '^stopped=1$'
  fi
fi

if [ "$failed" -eq 0 ]; then echo "core-test: all ok"; else echo "core-test: FAILED"; fi
exit "$failed"
