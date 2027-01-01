#!/bin/sh
# The Android part of a merge's build (.github/workflows/release.yml, the job `android`): the two
# Android archives and the app HomeSM Server, not signed yet, into out/android/. HomeSM's two
# programs are in out/programs/ already, each from a job of its own (.github/program-build.sh), and
# the app takes its programs from the two archives. It has no key and no token; the next job signs.
set -eu
cd "$(dirname "$0")/.."
version=$(sh packaging/version.sh)
# Gradle and a JDK, the base of the Android app's builder; the Android SDK is the machine's own.
gradle=gradle:8.14.6-jdk17-noble@sha256:2f977f0a5b95ade2eabcfcf4840ff4b29fc176c61ee56fd184df038f64b18f9e
if [ -z "${ANDROID_HOME:-}" ]; then
    echo "android-build.sh: ANDROID_HOME names no Android SDK" >&2
    exit 1
fi

# Made here first, so that they belong to this user and not to the builder's.
mkdir -p out/dist out/android
sh packaging/build-image.sh
CARGO_BUILD_JOBS="$(nproc)" sh packaging/run.sh env HOMESM_PROGRAMS=required \
    sh -c 'node tools/subsystems.mjs fetch && sh packaging/dist.sh android'
docker pull --quiet "$gradle"
HOMESM_ANDROID_SDK="$ANDROID_HOME" HOMESM_ANDROID_BUILDER="$gradle" HOMESM_ANDROID_SIGNING=none \
    sh packaging/android-server.sh
for arch in aarch64 armv7; do
    cp "out/dist/homesm-$version-android-$arch.tar.gz" out/android/
done
cp "out/homesm-server-$version-android-unsigned.apk" out/android/
ls -l out/android
