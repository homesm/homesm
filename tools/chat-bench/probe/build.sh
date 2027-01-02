#!/bin/sh
# Builds the bench's probe: the program as crates/homesm makes it, with a
# global allocator that counts what Rust holds and says it, with what SQLite
# holds, at each SIGUSR1 (alloc.rs). Never shipped: it is built apart from
# the workspace, in the build cache, and lands in /target/chat-bench/bin.
# In the builder image, from the repository's root:
#   sh packaging/run.sh sh tools/chat-bench/probe/build.sh <name> [x86_64-unknown-linux-musl]
set -eu
name=${1:?the name of the probe program in /target/chat-bench/bin}
target=${2:-x86_64-unknown-linux-musl}
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
# Each probe in folders of its own: the build before chat has one too.
src=/target/chat-bench/probe-src/$name
out=/target/chat-bench/probe-target/$name
rm -rf "$src"
mkdir -p "$src/src" /target/chat-bench/bin
# The program's own allocator of the musl builds (its cfg, the attribute and the static) gives way
# to the probe's, which counts over the system's: what Rust holds is the program's, whichever
# allocator serves it.
sed -e 's/^fn main() -> ExitCode {$/fn real_main() -> ExitCode {/' \
  -e '/^#\[cfg(all(target_env = "musl", not(target_arch = "arm")))\]$/{N;N;/\n#\[global_allocator\]\nstatic ALLOCATOR: /d;}' \
  "$root/crates/homesm/src/main.rs" > "$src/src/main.rs"
grep -q '^fn real_main() -> ExitCode {$' "$src/src/main.rs" || { echo "build.sh: no main() to rename" >&2; exit 1; }
! grep -q 'global_allocator' "$src/src/main.rs" || { echo "build.sh: the program's allocator is still in main.rs" >&2; exit 1; }
cat "$here/alloc.rs" >> "$src/src/main.rs"
node "$here/manifest.mjs" "$root" > "$src/Cargo.toml"
cp "$root/Cargo.lock" "$root/rust-toolchain.toml" "$src/"
cd "$src"
CARGO_TARGET_DIR=$out cargo zigbuild --offline --release --target "$target"
cp "$out/$target/release/homesm-probe" "/target/chat-bench/bin/$name"
echo "probe=/target/chat-bench/bin/$name"
