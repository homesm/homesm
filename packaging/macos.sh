#!/bin/sh
# Builds HomeSM's program for macOS, on a Mac, into out/macos/: homesm.aarch64
# (Apple silicon) and homesm.x86_64 (Intel), where packaging/dist.sh packs them
# with the web UI as homesm-<version>-macos-<arch>.tar.gz. Linking for macOS
# needs Apple's SDK, which only a Mac has, so this is not built in the builder
# image. Needs Xcode's command line tools and rustup (rust-toolchain.toml
# names the compiler); the release runs it on GitHub's macOS machine
# (.github/workflows/release.yml).
#   sh packaging/macos.sh
#   sh packaging/macos.sh aarch64                    only one: aarch64 or x86_64
#   HOMESM_PROFILE=hub-check sh packaging/macos.sh    a quick test build
set -eu
cd "$(dirname "$0")/.."
if [ "$(uname -s)" != Darwin ]; then
    echo "macos.sh: this builds on a Mac only; linking for macOS needs Apple's SDK" >&2
    exit 1
fi
profile="${HOMESM_PROFILE:-release}"
case "${1:-}" in
"") arches="aarch64 x86_64" ;;
aarch64 | x86_64) arches=$1 ;;
*)
    echo "macos.sh: $1 is neither aarch64 nor x86_64" >&2
    exit 1
    ;;
esac
# The oldest macOS the programs run on: macOS 11 Big Sur, the first with Apple silicon.
export MACOSX_DEPLOYMENT_TARGET=11.0
# The commit, for Settings > About, as packaging/run.sh gives it to builds in the builder image.
HOMESM_COMMIT=$(git rev-parse --short=7 HEAD 2>/dev/null || true)
HOMESM_MODIFIED=""
if [ -n "$HOMESM_COMMIT" ] && [ -n "$(git status --porcelain --untracked-files=no 2>/dev/null)" ]; then
    HOMESM_MODIFIED=1
fi
# And the number, a release's own when its jobs give it (packaging/version.sh).
HOMESM_VERSION=$(sh packaging/version.sh)
export HOMESM_COMMIT HOMESM_MODIFIED HOMESM_VERSION
target_dir="${CARGO_TARGET_DIR:-target}"
rm -rf out/macos
mkdir -p out/macos
for arch in $arches; do
    target="$arch-apple-darwin"
    rustup target add "$target"
    echo "== macOS ($target, profile $profile)"
    cargo build --locked --profile "$profile" --target "$target" -p homesm
    cp "$target_dir/$target/$profile/homesm" "out/macos/homesm.$arch"
done
(cd out/macos && shasum -a 256 homesm.* > SHA256SUMS)
ls -l out/macos
