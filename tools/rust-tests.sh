#!/bin/sh
# The workspace's Rust tests, for tools/check.sh: every test program built once, then run side
# by side, each as `cargo test` runs it (in its package's folder, with CARGO_MANIFEST_DIR set).
# `cargo test` runs the programs one after another, and their tests mostly wait on timers and
# sockets: on a PC of 24 cores the 163 programs took 571 s that way, with 1.5 cores busy on
# average, and 111 s side by side (notes: check-speed, November 2026). Running several
# `cargo test` at once does not help: cargo holds the build folder's lock while its tests run.
#
# The largest programs start first (the core's own unit tests are the longest). Doc tests run
# beside them through cargo. Each program's "test result" line is printed with its time; a
# program that fails is printed whole at the end, and the script exits 1.
#
# A program that fails runs once more, alone, after all the others. Side by side on a busy
# machine a test now and then loses a race with time or finds its port taken, and that must not
# stop a release. What passes only then is named at the end with what the first run said: a test
# named there again and again needs mending. More than three programs that fail are no chance,
# and none of them runs again.
#
# HOMESM_TEST_PROGRAMS: programs at a time (default: a third of the cores, at least 2).
# RUST_TEST_THREADS: tests at a time in each program (default: twice the cores).
set -eu
cores=$(nproc 2>/dev/null || echo 4)
at_once="${HOMESM_TEST_PROGRAMS:-$(( cores / 3 > 2 ? cores / 3 : 2 ))}"
RUST_TEST_THREADS="${RUST_TEST_THREADS:-$(( cores * 2 ))}"
export RUST_TEST_THREADS
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Build every test program; compiler messages go to the terminal as cargo writes them.
cargo test --workspace --locked --no-run --message-format=json-render-diagnostics >"$work/build.json"
node -e '
const fs = require("fs");
const out = [];
for (const l of fs.readFileSync(process.argv[1], "utf8").split("\n")) {
  if (!l.startsWith("{")) continue;
  const m = JSON.parse(l);
  if (m.reason !== "compiler-artifact" || !m.profile || !m.profile.test || !m.executable) continue;
  const dir = m.manifest_path.replace(/\/Cargo\.toml$/, "");
  const kind = m.target.kind.includes("lib") ? "lib" : m.target.kind[0];
  out.push({ size: fs.statSync(m.executable).size, line: `${dir} ${m.executable} ${dir.split("/").pop()}(${kind}:${m.target.name})` });
}
out.sort((a, b) => b.size - a.size);
fs.writeFileSync(process.argv[2], out.map((x) => x.line).join("\n") + "\n");
' "$work/build.json" "$work/programs"
count=$(grep -c . "$work/programs" || true)
echo "$count test programs, $at_once at a time, $RUST_TEST_THREADS tests at a time in each"

start=$(date +%s)
cargo test --workspace --locked --doc >"$work/doc.log" 2>&1 &
doc=$!
n=0
while read -r dir exe name; do
  n=$((n + 1))
  printf '%s %s %s %s\n' "$n" "$dir" "$exe" "$name"
done <"$work/programs" | WORK="$work" xargs -P "$at_once" -L 1 sh -c '
  b=$(date +%s)
  if (cd "$1" && CARGO_MANIFEST_DIR="$1" "$2") >"$WORK/$0.log" 2>&1; then r=ok; else r=FAILED; fi
  printf "%s %s %s\n" "$(( $(date +%s) - b ))" "$r" "$3" >"$WORK/$0.result"
' || true
doc_ok=1
wait "$doc" || doc_ok=0

again=""
if [ "$(cat "$work"/*.result 2>/dev/null | grep -c ' FAILED ')" -le 3 ]; then
  n=0
  while read -r dir exe name; do
    n=$((n + 1))
    grep -q ' FAILED ' "$work/$n.result" 2>/dev/null || continue
    mv "$work/$n.log" "$work/$n.first"
    b=$(date +%s)
    if (cd "$dir" && CARGO_MANIFEST_DIR="$dir" "$exe") >"$work/$n.log" 2>&1 </dev/null; then
      printf '%s ok %s\n' "$(( $(date +%s) - b ))" "$name" >"$work/$n.result"
      again="$again $n"
    fi
  done <"$work/programs"
fi

for f in "$work"/*.result; do
  [ -e "$f" ] || continue
  read -r secs r name <"$f"
  line=$(grep -E '^test result: ' "${f%.result}.log" | tail -n 1 || true)
  printf '%5s s  %s: %s\n' "$secs" "$name" "${line:-no test result ($r)}"
done | sort -rn >"$work/summary"
cat "$work/summary"
ran=$(ls "$work"/*.result 2>/dev/null | wc -l)
passed=$(sed -n 's/.* \([0-9][0-9]*\) passed.*/\1/p' "$work/summary" | awk '{s += $1} END {print s + 0}')
docs=$(sed -n 's/^test result: .* \([0-9][0-9]*\) passed.*/\1/p' "$work/doc.log" | awk '{s += $1} END {print s + 0}')
echo "Rust: $ran of $count test programs ran, $passed tests passed, and $docs doc tests, in $(( $(date +%s) - start )) s"

for n in $again; do
  read -r secs r name <"$work/$n.result"
  printf '\n---- %s failed side by side and passed alone; the first run said ----\n' "$name"
  grep -aE '^thread .* panicked at' -A 6 "$work/$n.first" || tail -n 20 "$work/$n.first"
done
[ -z "$again" ] || echo "Rust: $(echo "$again" | wc -w) test programs passed only at the second try, named above"

bad=0
if [ "$ran" -ne "$count" ]; then
  echo "Rust: $(( count - ran )) test programs did not run" >&2
  bad=1
fi
for f in "$work"/*.result; do
  [ -e "$f" ] || continue
  read -r secs r name <"$f"
  [ "$r" = ok ] && continue
  printf '\n---- %s FAILED ----\n' "$name" >&2
  cat "${f%.result}.log" >&2
  bad=1
done
if [ "$doc_ok" -ne 1 ]; then
  printf '\n---- doc tests FAILED ----\n' >&2
  cat "$work/doc.log" >&2
  bad=1
fi
[ "$bad" -eq 0 ] || { echo "Rust: tests failed" >&2; exit 1; }
