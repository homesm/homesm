#!/bin/sh
# Builds HomeSM Server for Android, out/dist/homesm-server-<version>-android.apk: one app for
# 64-bit and 32-bit ARM tablets and phones (Android 8.0 and newer) that carries HomeSM and its
# five modules and runs them as the home's hub (packaging/android-server/). Run on the host (Git
# Bash or a Linux shell) after packaging/dist.sh, whose Android archives it takes the programs and
# the web UI from:
#
#   HOMESM_ANDROID_SIGNING=<keystore.properties> sh packaging/android-server.sh
#       signed with HomeSM's key: the properties file names storeFile (beside it), storePassword,
#       keyAlias and keyPassword. Keep the key and the file out of every repository: an update
#       installs over the app only when it is signed with the same key.
#   HOMESM_ANDROID_SIGNING=debug sh packaging/android-server.sh
#       a test build, out/homesm-server-<version>-android-debug.apk, signed with the builder's
#       throwaway debug key; never one for people.
#   HOMESM_ANDROID_SIGNING=none sh packaging/android-server.sh
#       the app of a release without a signature, out/homesm-server-<version>-android-unsigned.apk:
#       a release's build has no key, and packaging/android-sign.sh signs it in a job of its own
#       (.github/workflows/release.yml).
#
# The build runs in the Android app's builder image (homesm-android/packaging: Gradle, a JDK and
# the Android SDK in the volume homesm-android-sdk, whose licence was accepted when it was
# installed there; HOMESM_ANDROID_SDK names a folder that holds one instead, as GitHub's machines
# have). The programs go in as lib<name>.so, the one way an app may carry programs it
# starts; the web UI as the asset ui.zip. The version code is the commit's time in minutes, so a
# later build installs over an earlier one.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd -W 2>/dev/null || pwd)
version=$(sh "$here/packaging/version.sh")
image="${HOMESM_ANDROID_BUILDER:-homesm-android-build:1}"
signing="${HOMESM_ANDROID_SIGNING:-}"
sdk="${HOMESM_ANDROID_SDK:-homesm-android-sdk}"
code=$(( $(git -C "$here" log -1 --format=%ct HEAD) / 60 ))

if [ -z "$signing" ]; then
    echo "android-server.sh: HOMESM_ANDROID_SIGNING names the signing key's properties file, or is debug for a test build or none for an unsigned one" >&2
    exit 1
fi
for arch in aarch64 armv7; do
    if [ ! -f "$here/out/dist/homesm-$version-android-$arch.tar.gz" ]; then
        echo "android-server.sh: out/dist/ holds no homesm-$version-android-$arch.tar.gz; packaging/dist.sh android builds it" >&2
        exit 1
    fi
done
if ! docker image inspect "$image" >/dev/null 2>&1; then
    echo "android-server.sh: the builder image $image is not there; the Android app's packaging/run.sh makes it" >&2
    exit 1
fi

keys=""
property=""
task=assembleRelease
variant=release
built=homesm-server-release.apk
out="out/dist/homesm-server-$version-android.apk"
if [ "$signing" = debug ]; then
    task=assembleDebug
    variant=debug
    built=homesm-server-debug.apk
    out="out/homesm-server-$version-android-debug.apk"
elif [ "$signing" = none ]; then
    built=homesm-server-release-unsigned.apk
    out="out/homesm-server-$version-android-unsigned.apk"
else
    if [ ! -f "$signing" ]; then
        echo "android-server.sh: $signing is not there" >&2
        exit 1
    fi
    keydir=$(cd "$(dirname "$signing")" && pwd -W 2>/dev/null || pwd)
    keys="-v $keydir:/keys:ro"
    property="-Phomesm.signing=/keys/$(basename "$signing")"
fi

echo "== HomeSM Server $version (version code $code), $task"
# shellcheck disable=SC2086
MSYS_NO_PATHCONV=1 docker run --rm \
    -v "$here:/src" $keys \
    -v "$sdk:/sdk" -e ANDROID_HOME=/sdk \
    -v homesm-android-gradle:/cache/gradle \
    -e GRADLE_USER_HOME=/cache/gradle \
    -w /src "$image" sh -c '
set -eu
version="$1"; shift
stage=/src/out/android-server
rm -rf "$stage" && mkdir -p "$stage/assets"
for pair in "aarch64 arm64-v8a" "armv7 armeabi-v7a"; do
    set -- $pair "$@"
    work=$(mktemp -d)
    tar -xzf "/src/out/dist/homesm-$version-android-$1.tar.gz" -C "$work"
    from="$work/homesm-$version-android-$1"
    mkdir -p "$stage/jniLibs/$2"
    for program in homesm zeesm zwsm mtsm thsm tssm; do
        if [ -f "$from/$program" ]; then install -m 0755 "$from/$program" "$stage/jniLibs/$2/lib$program.so"; fi
    done
    if [ ! -f "$stage/jniLibs/$2/libhomesm.so" ]; then echo "no homesm in the $1 archive" >&2; exit 1; fi
    # The web UI and the licence texts are the same in both archives.
    if [ ! -f "$stage/assets/ui.zip" ]; then (cd "$from/ui" && jar --create --no-manifest --file "$stage/assets/ui.zip" .); fi
    cp "$from/LICENSE" "$from/NOTICE" "$from/THIRD-PARTY-LICENCES.txt" "$from/LICENSES/GPL-3.0.txt" "$stage/assets/"
    shift 2
    rm -rf "$work"
done
ls -l "$stage/jniLibs/"* "$stage/assets"
gradle --no-daemon --quiet -p /src/packaging/android-server "$@"
' sh "$version" "$task" "-Phomesm.version=$version" "-Phomesm.versionCode=$code" "-Phomesm.programs=/src/out/android-server" $property

cp "$here/packaging/android-server/build/outputs/apk/$variant/$built" "$here/$out"
ls -l "$here/$out"
