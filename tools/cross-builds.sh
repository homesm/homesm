#!/bin/sh
# The programs of tools/check.sh for other machines, inside the builder image, into out/bin/:
#
#   sh tools/cross-builds.sh          the SMHUB's (RISC-V) in the profile hub-check
#   sh tools/cross-builds.sh release  release builds (full link-time optimisation) for RISC-V,
#                                     x86-64, ARM 64-bit, ARM 32-bit and Android
set -eu
cd "$(dirname "$0")/.."
profile=hub-check; targets="riscv64gc-unknown-linux-musl"; android=""
if [ "${1:-}" = release ]; then
  profile=release; targets="riscv64gc-unknown-linux-musl x86_64-unknown-linux-musl aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf"
  android="aarch64-linux-android armv7-linux-androideabi"
fi
mkdir -p out/bin
for target in $targets; do
  cargo zigbuild --profile "$profile" --locked --target "$target" -p homesm
  arch="${target%%-*}"; arch="${arch%gc}"
  cp "${CARGO_TARGET_DIR:-target}/$target/$profile/homesm" "out/bin/homesm.$arch"
done
# Android with the NDK's clang, which the builder image names for these targets.
for target in $android; do
  cargo build --profile "$profile" --locked --target "$target" -p homesm
  cp "${CARGO_TARGET_DIR:-target}/$target/$profile/homesm" "out/bin/homesm.android-${target%%-*}"
done
ls -l out/bin
