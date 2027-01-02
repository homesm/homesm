#!/bin/sh
# One machine's HomeSM program for a release, in the builder image, into out/programs/:
#   HOMESM_VERSION=<the release's number> sh .github/program-build.sh <target>
# .github/workflows/release.yml runs it once for each target, side by side on a machine each: one
# after another the seven took the longest part of a release. packaging/dist.sh packs what they
# made (HOMESM_PROGRAMS=required). Without the web UI and the subsystems, which come in there.
set -eu
cd "$(dirname "$0")/.."
target="${1:-}"
how=zigbuild
ending=""
case "$target" in
  *-windows-gnu) ending=.exe ;;
  *-linux-musl*) ;;
  # As in packaging/dist.sh: the builder image names the NDK's own tools for Android.
  *-linux-android*) how=build ;;
  *)
    echo "program-build.sh: \"$target\" is not a target of packaging/dist.sh that is built here" >&2
    exit 1
    ;;
esac
# Made here first, so that it belongs to this user and not to the builder's.
mkdir -p out/programs
sh packaging/build-image.sh
CARGO_BUILD_JOBS="$(nproc)" sh packaging/run.sh sh -ec '
  cargo "$3" --locked --profile release --target "$1" -p homesm
  cp "${CARGO_TARGET_DIR:-target}/$1/release/homesm$2" "out/programs/homesm-$1$2"' sh "$target" "$ending" "$how"
ls -l out/programs
