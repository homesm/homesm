#!/bin/sh
# The side of the chat bench that runs where the core runs: it starts and
# stops a core and reads its process from /proc. Nothing but POSIX sh and
# what a hub's busybox has (readlink, wget or curl, sleep); it prints
# `key=value` lines that bench.mjs reads (README.md says what each is).
#
#   sh core.sh clean <data folder>         empties a data folder of the bench's own
#   sh core.sh start <program> <data folder> <listen address>   prints pid=… ready_ms=…
#   sh core.sh stop <pid>
#   sh core.sh end                         ends this core.sh's readings (during) still running
#   sh core.sh snap <pid>                  one reading of the process
#   sh core.sh during <pid> <seconds> [<folder>]   what the process did over that time, and
#                                          the flash that holds the folder
#   sh core.sh closed <pid> <seconds>      seconds until no chat file is open, at most that long
#   sh core.sh smaps <pid>                 where its own memory is, by mapping
#   sh core.sh disk <folder>               the block device that holds the folder, its sectors written
#   sh core.sh files <data folder>         the chat files on the disk, with their sizes
#   sh core.sh size <program>...           the programs' sizes in bytes, and the machine each is for
#   sh core.sh tests <test program> <data folder> <test>   one of the core's measurement tests there
#   sh core.sh machine                     the machine: processor, memory, kernel
#   sh core.sh busy                        how busy the machine was in the 5 s before
#   sh core.sh load                        the machine's load average and clock now
#   sh core.sh alloc <pid> <data folder>   a probe's count of what Rust and SQLite hold (probe/)
#
# A count the kernel does not keep reads "not kept by this kernel", never 0: an
# SMHUB's kernel keeps neither /proc/<pid>/io nor /proc/<pid>/smaps. One it keeps
# but this user may not read reads "not readable here".
set -u

# Where /proc and /sys are read: themselves, but for core-test.sh, which points
# them at folders that stand for them without the files a hub's kernel lacks.
P=${CHAT_BENCH_PROC:-/proc}
S=${CHAT_BENCH_SYS:-/sys}
NOT_KEPT='not kept by this kernel'
NOT_READABLE='not readable here'

die() { echo "error=$*"; exit 1; }

# Hundredths of a second since boot.
now_cs() {
  read -r up _ < "$P/uptime"
  echo "${up%.*}${up#*.}" | sed 's/^0*//;s/^$/0/'
}

# Whether $1 is a count (digits alone).
is_count() {
  case $1 in '' | *[!0-9]*) return 1 ;; esac
}

# $2 less $1 when both are counts; else what the reading said instead of a count.
less() {
  is_count "$1" || { echo "${1:-$NOT_KEPT}"; return; }
  is_count "$2" || { echo "${2:-$NOT_KEPT}"; return; }
  echo $(($2 - $1))
}

# The line of /proc/<pid>/status that starts with $2, its first number: a field
# the kernel does not keep is not there; a file this user may not read is no
# kernel's limit.
status_kib() {
  [ -e "$P/$1/status" ] && [ ! -r "$P/$1/status" ] && { echo "$NOT_READABLE"; return; }
  v=$(sed -n "s/^$2:[[:space:]]*\([0-9]*\).*/\1/p" "$P/$1/status" 2>/dev/null)
  echo "${v:-$NOT_KEPT}"
}

# Each thread's name and its context switches, one a line: each one is the
# process giving up or losing the processor, so the change over an idle
# stretch counts its wake-ups. "-" where the kernel keeps no count.
ctx_threads() {
  for t in "$P/$1"/task/*; do
    [ -r "$t/status" ] || continue
    name=$(sed -n 's/^Name:[[:space:]]*//p' "$t/status" | tr ' ' '_')
    v=$(sed -n 's/^voluntary_ctxt_switches:[[:space:]]*//p' "$t/status")
    n=$(sed -n 's/^nonvoluntary_ctxt_switches:[[:space:]]*//p' "$t/status")
    if is_count "$v" && is_count "$n"; then echo "${t##*/} $name $((v + n))"; else echo "${t##*/} $name -"; fi
  done
}

# Voluntary and involuntary context switches of every thread of $1, added.
ctx_sum() {
  ctx_threads "$1" | awk -v none="$NOT_KEPT" '$3 == "-" { gone = 1 } { s += $3 } END { if (gone) print none; else print s + 0 }'
}

# Processor time of $1 in ticks: utime and stime of /proc/<pid>/stat, read
# after the program's name, which is in parentheses.
cpu_ticks() {
  read -r line < "$P/$1/stat"
  set -- ${line##*) }
  # utime and stime are fields 14 and 15; the state, field 3, is $1 here.
  echo $((${12} + ${13}))
}

# A field of /proc/<pid>/io: a kernel without task io accounting (an SMHUB's)
# has no such file.
io_field() {
  [ -e "$P/$1/io" ] || { echo "$NOT_KEPT"; return; }
  v=$(sed -n "s/^$2:[[:space:]]*//p" "$P/$1/io" 2>/dev/null)
  echo "${v:-$NOT_READABLE}"
}

hz() {
  h=$(getconf CLK_TCK 2>/dev/null)
  echo "${h:-100}"
}

# The lowest and the highest of the numbers on standard input, as "a" or
# "a-b"; "not readable here" when there are none.
span() {
  sort -n | awk -v none="$NOT_READABLE" 'NR == 1 { lo = $1 } { hi = $1 } END { if (NR == 0) print none; else if (lo == hi) print lo; else print lo "-" hi }'
}

# The processor's clock in MHz, where it can be read: /proc/cpuinfo's "cpu MHz"
# (the figure the processor or its hypervisor gives) and each processor's
# cpufreq (where the kernel has a cpufreq driver), lowest and highest.
clock() {
  echo "clock_cpuinfo_mhz=$(sed -n 's/^cpu MHz[[:space:]]*:[[:space:]]*\([0-9]*\).*/\1/p' "$P/cpuinfo" 2>/dev/null | span)"
  echo "clock_cpufreq_mhz=$(cat "$S"/devices/system/cpu/cpu*/cpufreq/scaling_cur_freq 2>/dev/null | awk '{ print int($1 / 1000) }' | span)"
}

# The machine's state, written beside every timed figure, since another
# program's work on the same machine, or a processor that runs slower, moves
# processor times and delays: the load average over 1, 5 and 15 minutes, the
# processors, and their clock.
loadavg() {
  read -r l1 l5 l15 _ < "$P/loadavg"
  echo "load1=$l1"
  echo "load5=$l5"
  echo "load15=$l15"
  echo "cpus=$(grep -c '^processor' "$P/cpuinfo")"
  clock
}

# The block device that holds the folder $1 (the major:minor of its mount, in
# mountinfo) and its sectors written (/proc/diskstats): the device's own
# count, every process's writes to it, which a kernel without per-process
# io (an SMHUB's) keeps too; and the disk it is a partition of, if it is one.
disk() {
  d=$1
  while [ ! -d "$d" ]; do d=$(dirname "$d"); done
  d=$(cd "$d" && pwd -P)
  mm=$(awk -v d="$d" '
    { mp = $5; gsub(/\\040/, " ", mp)
      if (mp == "/" || d == mp || index(d, mp "/") == 1) if (length(mp) >= best) { best = length(mp); m = $3; fs = $(NF - 2) } }
    END { print m, fs }' "$P/self/mountinfo")
  fs=${mm#* }
  mm=${mm%% *}
  line=$(awk -v mm="$mm" '$1 ":" $2 == mm { print $3, $10 }' "$P/diskstats")
  if [ -z "$line" ]; then
    echo "disk=not a block device here ($fs)"
    return
  fi
  echo "disk=${line% *}"
  echo "disk_sectors=${line#* }"
  # A partition's folder in /sys/dev/block holds a file "partition"; the
  # folder above it is its disk's.
  dev=$(readlink -f "$S/dev/block/$mm" 2>/dev/null)
  if [ -n "$dev" ] && [ -e "$dev/partition" ] && [ -r "${dev%/*}/dev" ]; then
    wm=$(cat "${dev%/*}/dev")
    w=$(awk -v mm="$wm" '$1 ":" $2 == mm { print $3, $10 }' "$P/diskstats")
    [ -n "$w" ] && { echo "disk_whole=${w% *}"; echo "disk_whole_sectors=${w#* }"; }
  fi
}

# The chat files $1 has open (chat/<home>/chat.db), counted once each: a
# file read apart from the writer may be open twice, since SQLite keeps a
# closed connection's descriptor while another holds a lock on the file.
# With "names", the homes; with "fds", the descriptors.
chat_fds() {
  for f in "$P/$1"/fd/*; do
    l=$(readlink "$f" 2>/dev/null) || continue
    case "$l" in
      */chat/*/chat.db)
        h=${l%/chat.db}
        echo "${h##*/}"
        ;;
    esac
  done > "/tmp/chat-bench-fds.$$"
  case "${2:-}" in
    names) sort -u "/tmp/chat-bench-fds.$$" | tr '\n' ' ' | sed 's/ $//'; echo ;;
    fds) wc -l < "/tmp/chat-bench-fds.$$" | tr -d ' ' ;;
    *) sort -u "/tmp/chat-bench-fds.$$" | wc -l | tr -d ' ' ;;
  esac
  rm -f "/tmp/chat-bench-fds.$$"
}

fd_count() {
  c=0
  for f in "$P/$1"/fd/*; do [ -e "$f" ] && c=$((c + 1)); done
  echo "$c"
}

thread_count() {
  c=0
  for t in "$P/$1"/task/*; do [ -d "$t" ] && c=$((c + 1)); done
  echo "$c"
}

# Whether $1 runs: there, and not a process that ended and waits to be
# reaped (state Z).
alive() {
  [ -r "$P/$1/stat" ] || return 1
  read -r line < "$P/$1/stat" 2>/dev/null || return 1
  set -- ${line##*) }
  [ "$1" != Z ]
}

snap() {
  pid=$1
  alive "$pid" || die "no process $pid"
  echo "rss_anon_kib=$(status_kib "$pid" RssAnon)"
  echo "rss_kib=$(status_kib "$pid" VmRSS)"
  echo "hwm_kib=$(status_kib "$pid" VmHWM)"
  # Own memory moved out to swap, which RssAnon no longer counts: a hub has
  # zram swap, a PC under WSL2 a swap file.
  echo "swap_kib=$(status_kib "$pid" VmSwap)"
  echo "fds=$(fd_count "$pid")"
  echo "chat_files=$(chat_fds "$pid")"
  echo "chat_fds=$(chat_fds "$pid" fds)"
  echo "chat_homes=$(chat_fds "$pid" names)"
  echo "threads=$(thread_count "$pid")"
  echo "ctx=$(ctx_sum "$pid")"
  echo "cpu_ticks=$(cpu_ticks "$pid")"
  echo "hz=$(hz)"
  echo "write_bytes=$(io_field "$pid" write_bytes)"
  echo "cancelled_write_bytes=$(io_field "$pid" cancelled_write_bytes)"
  echo "read_bytes=$(io_field "$pid" read_bytes)"
  echo "syscw=$(io_field "$pid" syscw)"
  echo "syscr=$(io_field "$pid" syscr)"
  echo "rchar=$(io_field "$pid" rchar)"
  loadavg
}

# The readings of the core.sh at $1 that still run (`sh $1 during …`, by their
# command lines in /proc), on one line, and on the next the processes each
# started (the sleep it waits on): their pids. A reading is a shell whose first
# word after its own is that core.sh and the next `during`; a command line that
# only holds those words (a shell's -c, say) is no reading, nor its children.
readings() {
  self=$1
  mine=
  for d in "$P"/[0-9]*; do
    c=$(tr '\0' ' ' 2>/dev/null < "$d/cmdline") || continue
    case "$c" in "${c%% *} $self during "*) mine="$mine ${d##*/}" ;; esac
  done
  [ -n "$mine" ] || return 0
  kids=
  for d in "$P"/[0-9]*; do
    read -r line 2>/dev/null < "$d/stat" || continue
    set -- ${line##*) }
    # The parent is field 4, the second after the name.
    case "$mine " in *" $2 "*) kids="$kids ${d##*/}" ;; esac
  done
  echo $mine
  echo $kids
}

health() {
  url="http://$1/api/v1/health"
  case "$1" in 0.0.0.0:*) url="http://127.0.0.1:${1#0.0.0.0:}/api/v1/health" ;; esac
  if command -v curl >/dev/null 2>&1; then
    curl -sf -o /dev/null "$url"
  else
    wget -q -O /dev/null "$url"
  fi
}

# A data folder of the bench's own: its last part starts with chat-bench-,
# so that no command here ever touches a home's own data folder.
own() {
  case "${1##*/}" in
    chat-bench-*) ;;
    *) die "$1 is not a data folder of the bench (chat-bench-…)" ;;
  esac
}

case "${1:-}" in
  clean)
    [ $# -eq 2 ] || die "clean <data folder>"
    own "$2"
    rm -rf "$2" && mkdir -p "$2" && echo "clean=1"
    ;;
  start)
    [ $# -eq 4 ] || die "start <program> <data folder> <listen address>"
    own "$3"
    mkdir -p "$3" || die "no data folder $3"
    # Whatever answers there already would be measured in the core's place: a
    # core a figure left running, or a home's own.
    health "$4" && die "something already answers on $4: a core left running? Stop it first"
    t0=$(now_cs)
    # The core's own log beside its data, not in the bench's logs: it
    # names the people. Started apart from this shell, so that it runs on
    # when the shell (or the ssh session that ran it) ends.
    nohup "$2" core --data "$3" --listen "$4" --updates "" >> "$3/core.log" 2>&1 < /dev/null &
    pid=$!
    i=0
    until health "$4"; do
      alive "$pid" || die "the core stopped; see $3/core.log"
      i=$((i + 1))
      if [ "$i" -gt 600 ]; then
        kill -KILL "$pid" 2>/dev/null
        die "the core did not answer within 60 s, and was stopped"
      fi
      sleep 0.1
    done
    echo "pid=$pid"
    echo "ready_ms=$((($(now_cs) - t0) * 10))"
    ;;
  stop)
    [ $# -eq 2 ] || die "stop <pid>"
    alive "$2" || { echo "stopped=1"; exit 0; }
    kill -TERM "$2" 2>/dev/null
    i=0
    while alive "$2"; do
      i=$((i + 1))
      if [ "$i" -gt 300 ]; then kill -KILL "$2" 2>/dev/null; echo "killed=1"; fi
      [ "$i" -gt 320 ] && break
      sleep 0.1
      # A child of this shell is reaped by wait; one started by another
      # shell is gone once /proc says so.
      wait "$2" 2>/dev/null || true
    done
    echo "stopped=1"
    ;;
  end)
    # A figure that failed ends the readings it was taking: here, where they run, since
    # ending the shell or ssh that started one ends neither the reading on a hub nor the
    # sleep it waits on. Only this core.sh's own readings, by its path as it was started.
    [ $# -eq 1 ] || die "end"
    r=$(readings "$0")
    # The readings first: a sleep ended before its reading would let that reading go on.
    n=0
    for p in $(printf '%s\n' "$r" | sed -n 1p); do kill -TERM "$p" 2>/dev/null && n=$((n + 1)); done
    c=0
    for p in $(printf '%s\n' "$r" | sed -n 2p); do kill -TERM "$p" 2>/dev/null && c=$((c + 1)); done
    # A reading ended so leaves the threads it kept (during's files, named by its pid): removed
    # here, as during removes them itself.
    for p in $(printf '%s\n' "$r" | sed -n 1p); do rm -f "/tmp/chat-bench-threads.$p" "/tmp/chat-bench-threads.$p.after"; done
    echo "ended=$n"
    echo "children=$c"
    ;;
  snap)
    [ $# -eq 2 ] || die "snap <pid>"
    snap "$2"
    ;;
  during)
    [ $# -eq 3 ] || [ $# -eq 4 ] || die "during <pid> <seconds> [<folder>]"
    pid=$2
    alive "$pid" || die "no process $pid"
    # The flash that holds the folder, every process's writes to it.
    [ $# -eq 4 ] && d0=$(disk "$4")
    u0=$(cpu_ticks "$pid")
    w0=$(io_field "$pid" write_bytes); x0=$(io_field "$pid" cancelled_write_bytes)
    s0=$(io_field "$pid" syscw); r0=$(io_field "$pid" syscr); c0=$(io_field "$pid" rchar)
    before="/tmp/chat-bench-threads.$$"
    ctx_threads "$pid" > "$before"
    t0=$(now_cs)
    sleep "$3"
    t1=$(now_cs)
    alive "$pid" || { rm -f "$before"; die "the process ended meanwhile"; }
    u1=$(cpu_ticks "$pid")
    w1=$(io_field "$pid" write_bytes); x1=$(io_field "$pid" cancelled_write_bytes)
    s1=$(io_field "$pid" syscw); r1=$(io_field "$pid" syscr); c1=$(io_field "$pid" rchar)
    after="/tmp/chat-bench-threads.$$.after"
    ctx_threads "$pid" > "$after"
    [ $# -eq 4 ] && d1=$(disk "$4")
    echo "seconds=$(((t1 - t0) / 100)).$(((t1 - t0) % 100 / 10))"
    # Each thread's switches since the start of the stretch; a thread that
    # started meanwhile counts from none. One that ended took its count
    # along, which /proc no longer shows: they are counted apart (ended).
    total=0
    while read -r tid name n; do
      [ "$n" = - ] && { total=$NOT_KEPT; break; }
      b=$(sed -n "s/^$tid [^ ]* //p" "$before")
      d=$((n - ${b:-0}))
      total=$((total + d))
      [ "$d" -gt 0 ] && echo "woke=$name:$d"
    done < "$after"
    ended=0
    while read -r tid name n; do
      grep -q "^$tid " "$after" || ended=$((ended + 1))
    done < "$before"
    echo "wakeups=$total"
    echo "threads_ended=$ended"
    echo "cpu_ms=$(((u1 - u0) * 1000 / $(hz)))"
    echo "write_bytes=$(less "$w0" "$w1")"
    echo "cancelled_write_bytes=$(less "$x0" "$x1")"
    echo "syscw=$(less "$s0" "$s1")"
    # Reads, from the disk or the system's cache: a file read past its own cache
    # shows here first.
    echo "syscr=$(less "$r0" "$r1")"
    echo "rchar=$(less "$c0" "$c1")"
    echo "threads=$(thread_count "$pid")"
    if [ $# -eq 4 ]; then
      dev0=$(echo "$d0" | sed -n 's/^disk=//p')
      echo "disk=$dev0"
      sec0=$(echo "$d0" | sed -n 's/^disk_sectors=//p')
      sec1=$(echo "$d1" | sed -n 's/^disk_sectors=//p')
      # Sectors of 512 B, whatever the device's own.
      if is_count "$sec0" && is_count "$sec1"; then echo "disk_written=$(((sec1 - sec0) * 512))"; else echo "disk_written=$dev0"; fi
    fi
    # The load at the stretch's end: its 1-minute average covers the last
    # minute of it.
    loadavg
    rm -f "$before" "$after"
    ;;
  closed)
    [ $# -eq 3 ] || die "closed <pid> <seconds>"
    i=0
    while [ "$(chat_fds "$2")" -gt 0 ]; do
      i=$((i + 1))
      [ "$i" -gt "$3" ] && { echo "closed_after_s=none"; exit 0; }
      sleep 1
    done
    echo "closed_after_s=$i"
    ;;
  smaps)
    # Where the process's own memory is: the anonymous kB of each kind of
    # mapping (the program's file, written at start; the heap; the rest).
    [ $# -eq 2 ] || die "smaps <pid>"
    alive "$2" || die "no process $2"
    # A kernel without CONFIG_PROC_PAGE_MONITOR (an SMHUB's) keeps no smaps.
    [ -e "$P/$2/smaps" ] || { echo "smaps=$NOT_KEPT"; exit 0; }
    [ -r "$P/$2/smaps" ] || { echo "smaps=$NOT_READABLE"; exit 0; }
    awk '
      /^[0-9a-f]+-[0-9a-f]+ / { name = ($6 == "") ? "anonymous" : $6; sub(/.*\//, "", name); next }
      /^Anonymous:/ { a[name] += $2 }
      END { for (n in a) if (a[n] > 0) print "anon=" n ":" a[n] }
    ' "$P/$2/smaps"
    ;;
  disk)
    [ $# -eq 2 ] || die "disk <folder>"
    disk "$2"
    ;;
  files)
    [ $# -eq 2 ] || die "files <data folder>"
    if [ -d "$2/chat" ]; then echo "chat_folder=1"; else echo "chat_folder=0"; fi
    for f in "$2"/chat/*/chat.db "$2"/chat/*/chat.db-wal; do
      [ -f "$f" ] || continue
      h=${f%/chat.db*}
      echo "file=${h##*/}/${f##*/}:$(wc -c < "$f" | tr -d ' ')"
    done
    ;;
  size)
    shift
    for p in "$@"; do
      echo "size=$p:$(wc -c < "$p" | tr -d ' ')"
      # The machine the program is for, from its ELF header (e_machine, at byte 18).
      case "$(od -An -tx1 -j18 -N2 "$p" | tr -d ' \n')" in
        3e00) a=x86-64 ;;
        f300) a=RISC-V ;;
        b700) a=AArch64 ;;
        *) a=unknown ;;
      esac
      echo "arch=$p:$a"
    done
    ;;
  tests)
    # One of the core's measurement tests (crates/homesm-core; README.md), from a test
    # program built for this machine, in a data folder of the bench's own: each test makes
    # its home in TMPDIR, so that what it writes lands on that folder's disk. The test's own
    # key=value lines are passed on, and its line of words as said=.
    [ $# -eq 4 ] || die "tests <test program> <data folder> <test>"
    own "$3"
    rm -rf "$3" && mkdir -p "$3" || die "no data folder $3"
    TMPDIR="$3" "$2" --include-ignored --exact --nocapture --test-threads 1 "$4" > "$3/test.out" 2>&1
    rc=$?
    name=${4##*::}
    grep -E '^[a-z_0-9]+=[^ ]*$' "$3/test.out"
    # The test's own line begins after the harness's "test <path> ... ".
    sed -n "s/^.*\($name (.*\)$/said=\1/p" "$3/test.out"
    if [ "$rc" -ne 0 ] || ! grep -q '^test result: ok. 1 passed' "$3/test.out"; then
      echo "error=the test $name failed: $(tail -n 5 "$3/test.out" | tr '\n' ' ')"
      exit 1
    fi
    echo "passed=1"
    ;;
  machine)
    echo "cpu=$(sed -n 's/^model name[[:space:]]*:[[:space:]]*//p;s/^uarch[[:space:]]*:[[:space:]]*//p' "$P/cpuinfo" | head -1)"
    echo "cpus=$(grep -c '^processor' "$P/cpuinfo")"
    echo "memory_kib=$(sed -n 's/^MemTotal:[[:space:]]*\([0-9]*\).*/\1/p' "$P/meminfo")"
    echo "kernel=$(uname -r)"
    ;;
  busy)
    set -- $(head -1 "$P/stat")
    a=$(($2 + $3 + $4 + $7 + $8)); ai=$(($5 + $6))
    sleep 5
    set -- $(head -1 "$P/stat")
    b=$(($2 + $3 + $4 + $7 + $8)); bi=$(($5 + $6))
    echo "busy_pct=$(((b - a) * 100 / (b - a + bi - ai)))"
    loadavg
    ;;
  load)
    loadavg
    ;;
  alloc)
    # A probe (probe/alloc.rs) says what Rust and SQLite hold in its log at
    # SIGUSR1; any other program would end at it, so only a probe is asked.
    [ $# -eq 3 ] || die "alloc <pid> <data folder>"
    own "$3"
    alive "$2" || die "no process $2"
    readlink "$P/$2/exe" | grep -q 'probe' || die "$2 is no probe"
    n0=$(grep -c '^alloc_probe ' "$3/core.log" 2>/dev/null || true)
    kill -USR1 "$2"
    i=0
    while [ "$(grep -c '^alloc_probe ' "$3/core.log" 2>/dev/null || true)" -le "${n0:-0}" ]; do
      i=$((i + 1))
      [ "$i" -gt 50 ] && die "the probe did not answer"
      sleep 0.1
    done
    grep '^alloc_probe ' "$3/core.log" | tail -1 | tr ' ' '\n' | sed -n 's/^\([a-z_]*=\)/alloc_\1/p'
    ;;
  sites)
    # A probe records where blocks are taken from "start"; at "stop" it says
    # what of them is still held, by where they were taken.
    [ $# -eq 4 ] || die "sites <pid> <data folder> start|stop"
    own "$3"
    alive "$2" || die "no process $2"
    readlink "$P/$2/exe" | grep -q 'probe' || die "$2 is no probe"
    case "$4" in start) mark='alloc_sites recording' ;; stop) mark='alloc_sites end' ;; *) die "start or stop" ;; esac
    n0=$(grep -c "^$mark" "$3/core.log" 2>/dev/null || true)
    kill -USR2 "$2"
    i=0
    while [ "$(grep -c "^$mark" "$3/core.log" 2>/dev/null || true)" -le "${n0:-0}" ]; do
      i=$((i + 1))
      [ "$i" -gt 1200 ] && die "the probe did not answer"
      sleep 0.1
    done
    if [ "$4" = stop ]; then
      awk '/^alloc_sites total/ { n = 0; delete l } /^alloc_site(s total)? / { l[n++] = $0 } END { for (i = 0; i < n; i++) print "site=" l[i] }' "$3/core.log"
    fi
    echo "sites=$4"
    ;;
  *)
    sed -n '2,/^set -u/p' "$0" | sed '$d'
    exit 2
    ;;
esac
