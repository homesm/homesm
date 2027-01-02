#!/bin/sh
# The build command of .github/workflows/release.yml. The organisation's
# shared release runs it at the tag it releases, named in RELEASE_TAG, with a
# checkout of that tag and no token; every file it leaves in out/dist/ is
# published.
#
# The tag is v and the release's number, which .github/release-plan.mjs made:
# v1.0.0-dev.1, v1.0.0-beta.1, v1.0.0. All three are built the
# same way, from the tag's commit, and differ in the number alone: the builder
# image, the subsystems' programs from their releases, then packaging/dist.sh.
# What other jobs built is in out/prebuilt/: the programs for macOS, Windows
# and Linux, which it packs, and the Android archives and app, which it
# publishes as they are.
# docs/development/ci.md, "A release"
set -eu
cd "$(dirname "$0")/.."

tag="${RELEASE_TAG:-}"
case "$tag" in
    "")
        echo "release-build.sh: RELEASE_TAG is not set; the shared release sets it to the tag it releases" >&2
        exit 1
        ;;
    v[0-9]*) ;;
    *)
        echo "::error::The tag $tag is not v and a number."
        exit 1
        ;;
esac
# Refused when the number does not belong to the version in Cargo.toml.
HOMESM_VERSION="${tag#v}"
export HOMESM_VERSION
number=$(sh packaging/version.sh)

# Without the other jobs' files the build stops rather than publish a release that lacks some.
programs="homesm-x86_64-pc-windows-gnu.exe homesm-x86_64-unknown-linux-musl
    homesm-aarch64-unknown-linux-musl homesm-armv7-unknown-linux-musleabihf
    homesm-riscv64gc-unknown-linux-musl"
for file in homesm.aarch64 homesm.x86_64 $programs \
    "homesm-$number-android-aarch64.tar.gz" "homesm-$number-android-armv7.tar.gz" \
    "homesm-server-$number-android.apk"; do
    if [ ! -f "out/prebuilt/$file" ]; then
        echo "::error::out/prebuilt/$file is not there: another job of the release builds it."
        exit 1
    fi
done
rm -rf out/macos out/programs out/dist
# Made here first, so that they belong to this user and not to the builder's.
mkdir -p out/macos out/programs out/dist
mv out/prebuilt/homesm.aarch64 out/prebuilt/homesm.x86_64 out/macos/
for file in $programs; do mv "out/prebuilt/$file" out/programs/; done
sh packaging/build-image.sh
CARGO_BUILD_JOBS="$(nproc)" sh packaging/run.sh env HOMESM_MACOS=required HOMESM_PROGRAMS=required \
    sh -c 'node tools/subsystems.mjs fetch && sh packaging/dist.sh windows linux smhub macos'
mv out/prebuilt/* out/dist/

# The program says the number it is released under: a home that installs it asks the same.
folder="homesm-$number-linux-x86_64"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xzf "out/dist/$folder.tar.gz" -C "$work" "$folder/homesm"
said=$("$work/$folder/homesm" version)
if [ "$said" != "homesm $number" ]; then
    echo "::error::The program of $tag says \"$said\", not \"homesm $number\"."
    exit 1
fi
echo "release-build.sh: $tag is built; its program says \"$said\""
