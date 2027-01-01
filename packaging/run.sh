#!/bin/sh
# Runs a command inside the builder image with the repository mounted at /src.
# The Rust target directory, the cargo registry and node_modules live in Docker
# volumes, which is much faster than a Windows bind mount.
#
# One build at a time uses the main cache, `homesm-target`. Builds that run side
# by side each name another with HOMESM_TARGET, from a pool kept between tasks
# (`homesm-target-1` to `homesm-target-8`), and get node_modules volumes of their
# own, so that they neither wait for nor disturb each other (the check's npm ci
# empties node_modules first). A cache that does not exist yet starts as a copy
# of the main cache's development and check builds, not empty: a first check then
# compiles only what changed.
# Usage: packaging/run.sh <command> [arguments]
set -eu
here=$(cd "$(dirname "$0")/.." && pwd -W 2>/dev/null || pwd)
tty=""
cache="${HOMESM_TARGET:-homesm-target}"
modules=homesm
[ -n "${HOMESM_TARGET:-}" ] && modules="$HOMESM_TARGET"
[ -t 0 ] && tty="-it"
if [ "$cache" != homesm-target ] && ! docker volume inspect "$cache" >/dev/null 2>&1 \
  && docker volume inspect homesm-target >/dev/null 2>&1; then
  echo "run.sh: a new build cache, $cache, starts as a copy of homesm-target's development and hub-check builds" >&2
  docker volume create "$cache" >/dev/null
  MSYS_NO_PATHCONV=1 docker run --rm -v homesm-target:/from:ro -v "$cache:/to" homesm-build:4 sh -c '
    cd /from || exit 0
    for d in debug riscv64gc-unknown-linux-musl/hub-check; do
      [ -d "$d" ] || continue
      mkdir -p "/to/$(dirname "$d")" && cp -a "$d" "/to/$d"
    done
    for f in CACHEDIR.TAG .rustc_info.json; do [ -f "$f" ] && cp -a "$f" /to/; done
    true'
fi
# The commit a build is made from, for Settings > About: read here, since a worktree's .git
# names a folder outside the container. A tree with changes not committed says so.
commit=$(git -C "$here" rev-parse --short=7 HEAD 2>/dev/null || true)
modified=""
if [ -n "$commit" ] && [ -n "$(git -C "$here" status --porcelain --untracked-files=no 2>/dev/null)" ]; then
  modified=1
fi
# HOMESM_VERSION is a release's number, given by its jobs (packaging/version.sh).
MSYS_NO_PATHCONV=1 exec docker run --rm $tty \
  -v "$here:/src" \
  -e HOMESM_COMMIT="$commit" \
  -e HOMESM_MODIFIED="$modified" \
  -e HOMESM_VERSION="${HOMESM_VERSION:-}" \
  -v homesm-cargo-registry:/usr/local/cargo/registry \
  -v homesm-cargo-git:/usr/local/cargo/git \
  -v "$cache:/target" \
  -v "$modules-ui-modules:/src/ui/node_modules" \
  -v "$modules-tools-modules:/src/tools/contracts/node_modules" \
  -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-24}" \
  -e HOMESM_PROFILE="${HOMESM_PROFILE:-release}" \
  -w /src \
  homesm-build:4 "$@"
