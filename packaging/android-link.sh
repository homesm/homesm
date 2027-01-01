#!/bin/sh
# Builds the Android app's end of the app's link (crates/homesm-link-android) as the shared
# library the app loads, libhomesm_link_android.so, for 64-bit and 32-bit ARM, into
# out/android-link/jniLibs/<abi>/, where the app's build takes it (homesm-android: its
# packaging/run.sh mounts the folder HOMESM_LINK_LIBS names). Also builds it for Linux x86-64
# into out/android-link/linux-x86_64/, for the app's JVM tests of its JNI functions (with the
# feature loopback-for-tests, so that it pairs with a core on this machine). The licence texts of
# the libraries built into it go beside them, in THIRD-PARTY-LICENCES.txt (packaging/licences.py),
# which the app's build takes into the app. Run in the builder image, which has the Android NDK:
#
#   sh packaging/run.sh sh packaging/android-link.sh
#
# The library is built for Android 8.0 (API level 26) and newer, the app's minSdk, with the
# NDK's clang the image names for each target.
set -eu
cd /src
out=/src/out/android-link
target_dir="${CARGO_TARGET_DIR:-/target}"
for pair in "aarch64-linux-android arm64-v8a" "armv7-linux-androideabi armeabi-v7a"; do
    # shellcheck disable=SC2086
    set -- $pair
    cargo build --release --locked -p homesm-link-android --lib --target "$1" --target-dir "$target_dir"
    mkdir -p "$out/jniLibs/$2"
    install -m 0644 "$target_dir/$1/release/libhomesm_link_android.so" "$out/jniLibs/$2/libhomesm_link_android.so"
done
# The test build alone lets the loopback address pass for the home network when pairing, so the
# JVM test pairs with a core on this machine; a phone's build never does.
cargo build --release --locked -p homesm-link-android --lib --features loopback-for-tests --target-dir "$target_dir"
mkdir -p "$out/linux-x86_64"
install -m 0644 "$target_dir/release/libhomesm_link_android.so" "$out/linux-x86_64/libhomesm_link_android.so"
python3 -B packaging/licences.py collect --title "HomeSM's link library" --package homesm-link-android \
    --targets "aarch64-linux-android armv7-linux-androideabi" --out "$out/THIRD-PARTY-LICENCES.txt"
ls -l "$out/jniLibs/"* "$out/linux-x86_64"
