#!/bin/sh
# A hub's run of the chat bench from a PC (README.md, "On a hub"): copies the programs and
# core.sh into a scratch folder on the hub's flash, checks that neither the home's core nor a
# core of the bench runs there, takes the figures with bench.mjs from this PC, fetches the
# cores' own logs, and removes the folder. Run from the repository's root, in a shell with sh,
# ssh and Node 22 (Git Bash on Windows). Every address, user and folder comes from these
# variables, set by the person who runs it; none is written into the repository or the log:
#
#   HUB_REMOTE    a script that runs one shell command on the hub, `sh $HUB_REMOTE '<command>'`,
#                 with its standard input passed on (smhub-docs' scripts/hub-ssh.sh is one); or
#   HUB_SSH       <user>@<address>, for ssh with a key
#   HUB_URL       how this PC reaches the bench's core on the hub: http://<address>:18390
#   HUB_LISTEN    what the bench's core listens on there (default 0.0.0.0:18390)
#   HUB_HOME_PORT the port the home's own core answers on there (default 8090)
#   HUB_DIR       the scratch folder on the hub's flash (default /opt/chat-bench); its last
#                 part begins with chat-bench, and it is never the home's own data folder
#   CHAT_PROGRAM, BASE_PROGRAM, TESTS_PROGRAM   the RISC-V programs on this PC, for put
#   HUB_STATE     on this PC: the bench's people and sessions (default out/hub-state)
#   HUB_LOG       on this PC: the log the figures are written to (default out/hub.log)
#   HUB_FETCH     on this PC: where fetch puts the cores' logs (default out/hub-logs)
#   BENCH_OPTS    more options for bench.mjs, as words (--rounds 1 --starts 3 ...)
#
#   sh tools/chat-bench/hub.sh put             the programs and core.sh into HUB_DIR
#   sh tools/chat-bench/hub.sh check           before: nothing answers on either port, no core of HUB_DIR runs
#   sh tools/chat-bench/hub.sh run <figure>... the figures, in order (bench.mjs; `all` for every one)
#   sh tools/chat-bench/hub.sh fetch           the cores' own logs and the tests' output, into HUB_FETCH
#   sh tools/chat-bench/hub.sh clean           removes HUB_DIR
#   sh tools/chat-bench/hub.sh after           after: the home's core answers again, HUB_DIR is gone
#   sh tools/chat-bench/hub.sh '<command>'     one command on the hub (bench.mjs's --remote)
set -u
# Git Bash turns an argument such as /opt/chat-bench into a Windows path when it starts a
# Windows program (node); the hub's paths must reach bench.mjs as they are.
export MSYS_NO_PATHCONV=1
# This folder as node on this PC reads it (Git Bash: D:/...).
here=$(cd "$(dirname "$0")" && { pwd -W 2>/dev/null || pwd; })
dir=${HUB_DIR:-/opt/chat-bench}
listen=${HUB_LISTEN:-0.0.0.0:18390}
home_port=${HUB_HOME_PORT:-8090}
state=${HUB_STATE:-out/hub-state}
log=${HUB_LOG:-out/hub.log}
fetched=${HUB_FETCH:-out/hub-logs}

say() { echo "hub.sh: $*" >&2; }
case "${dir##*/}" in
  chat-bench*) ;;
  *) say "HUB_DIR ($dir) must end in a folder whose name begins with chat-bench"; exit 2 ;;
esac
case "$dir" in
  /*) ;;
  *) say "HUB_DIR ($dir) must be a full path on the hub"; exit 2 ;;
esac

# One command on the hub, its standard input passed on.
remote() {
  if [ -n "${HUB_REMOTE:-}" ]; then
    sh "$HUB_REMOTE" "$1"
  elif [ -n "${HUB_SSH:-}" ]; then
    ssh -o BatchMode=yes -o ConnectTimeout=10 "$HUB_SSH" "$1"
  else
    say "set HUB_REMOTE or HUB_SSH (README.md, \"On a hub\")"
    exit 2
  fi
}
# Whether something answers on the hub at the port $1.
answers() {
  remote "wget -q -T 5 -O /dev/null http://127.0.0.1:$1/api/v1/health 2>/dev/null || curl -sf -m 5 -o /dev/null http://127.0.0.1:$1/api/v1/health 2>/dev/null"
}
# The processes of programs in HUB_DIR that run on the hub: cores of the bench.
left() {
  remote "pgrep -f '^$dir/' || true"
}

case "${1:-}" in
  put)
    for v in CHAT_PROGRAM BASE_PROGRAM TESTS_PROGRAM; do
      eval "f=\${$v:-}"
      [ -n "$f" ] && [ -f "$f" ] || { say "$v names no program on this PC"; exit 2; }
    done
    remote "mkdir -p '$dir' && [ -w '$dir' ]" || {
      say "$dir cannot be made or written by the hub's user: make it as root and give it to that user (README.md)"
      exit 1
    }
    for p in "CHAT_PROGRAM homesm-chat" "BASE_PROGRAM homesm-base" "TESTS_PROGRAM homesm-core-tests"; do
      eval "f=\${${p% *}}"
      remote "cat > '$dir/${p#* }' && chmod +x '$dir/${p#* }'" < "$f" || exit 1
    done
    remote "cat > '$dir/core.sh'" < "$here/core.sh" || exit 1
    remote "ls -l '$dir'; sh '$dir/core.sh' size '$dir/homesm-chat' '$dir/homesm-base'"
    ;;
  check)
    # A hub that cannot be reached answers on no port and runs nothing: never "ready".
    remote true || { say "the hub cannot be reached (HUB_REMOTE or HUB_SSH)"; exit 1; }
    bad=0
    if answers "$home_port"; then say "the home's core answers on port $home_port: stop the home's services first (README.md)"; bad=1; fi
    if answers "${listen##*:}"; then say "something answers on port ${listen##*:}, where the bench's core listens"; bad=1; fi
    l=$(left)
    if [ -n "$l" ]; then say "programs of $dir run on the hub (pids $(echo $l)): stop them first"; bad=1; fi
    remote "df -h '$dir' 2>/dev/null | tail -1"
    [ "$bad" -eq 0 ] && say "the hub is ready: neither port answers, nothing of $dir runs"
    exit "$bad"
    ;;
  run)
    shift
    [ $# -gt 0 ] || { say "run <figure>..."; exit 2; }
    [ -n "${HUB_URL:-}" ] || { say "set HUB_URL (http://<the hub's address>:${listen##*:})"; exit 2; }
    # The commit the scripts are from, for the log's head (as packaging/run.sh gives it in the image).
    HOMESM_COMMIT=$(git rev-parse --short=8 HEAD 2>/dev/null || echo unknown)
    HOMESM_MODIFIED=$([ -n "$(git status --porcelain --untracked-files=no -- "$here" 2>/dev/null)" ] && echo 1)
    export HOMESM_COMMIT HOMESM_MODIFIED
    # shellcheck disable=SC2086
    node "$here/bench.mjs" "$@" --remote "$here/hub.sh" --core-sh "$dir/core.sh" \
      --program "$dir/homesm-chat" --base "$dir/homesm-base" --tests "$dir/homesm-core-tests" \
      --data "$dir" --state "$state" --listen "$listen" --url "$HUB_URL" --log "$log" ${BENCH_OPTS:-}
    rc=$?
    # bench.mjs stops every core it started and ends the readings of a figure that failed; what
    # is left all the same (the PC's side ended before it could) is ended here, so that the next
    # run meets none: core.sh's readings first, then the programs.
    e=$(remote "sh '$dir/core.sh' end" | sed -n 's/^ended=//p')
    [ "${e:-0}" -gt 0 ] 2>/dev/null && say "readings of $dir/core.sh still ran ($e): ended"
    l=$(left)
    if [ -n "$l" ]; then
      say "programs of $dir still ran (pids $(echo $l)): stopped"
      remote "kill $(echo $l) 2>/dev/null; sleep 3; kill -9 $(echo $l) 2>/dev/null; true"
    fi
    exit "$rc"
    ;;
  fetch)
    mkdir -p "$fetched"
    for f in $(remote "ls '$dir'/chat-bench-*/core.log '$dir'/chat-bench-*/test.out 2>/dev/null"); do
      d=${f%/*}
      remote "cat '$f'" > "$fetched/${d##*/}-${f##*/}"
    done
    ls -l "$fetched"
    ;;
  clean)
    [ -z "$(left)" ] || { say "programs of $dir still run: run check, stop them, then clean"; exit 1; }
    remote "rm -rf '$dir'"
    ;;
  after)
    remote true || { say "the hub cannot be reached (HUB_REMOTE or HUB_SSH)"; exit 1; }
    bad=0
    if answers "$home_port"; then say "the home's core answers on port $home_port"; else say "the home's core does not answer on port $home_port: start the home's services (README.md)"; bad=1; fi
    if remote "[ -e '$dir' ]"; then say "$dir is still there: hub.sh clean"; bad=1; fi
    exit "$bad"
    ;;
  '' | -h | --help)
    sed -n '2,/^set -u/p' "$0" | sed '$d'
    exit 2
    ;;
  *)
    [ $# -eq 1 ] || { say "one command on the hub, as one word: hub.sh '<command>'"; exit 2; }
    remote "$1"
    ;;
esac
