#!/bin/sh
# Tests of packaging/version.sh and .github/release-build.sh in a temporary
# folder. The builder is replaced by two small scripts, so nothing is built and
# nothing outside the temporary folder is touched. On Linux, as the project's
# check runs it:
#   sh packaging/run.sh sh .github/release-build.test.sh
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
unset HOMESM_VERSION
pass=0
fail=0
ok() {
    pass=$((pass + 1))
    echo "ok   $1"
}
bad() {
    fail=$((fail + 1))
    echo "FAIL $1"
}

mkdir -p "$T/tree/.github" "$T/tree/packaging/smhub/CONTROL"
cd "$T/tree"
printf '[workspace.package]\nversion = "0.90.9"\n' > Cargo.toml
printf 'Package: homesm\nVersion: 0.90.9-3\n' > packaging/smhub/CONTROL/control
cp "$root/.github/release-build.sh" .github/
cp "$root/packaging/version.sh" packaging/
# Stand-ins for the builder: what packaging/dist.sh leaves is one archive, with
# a program that says the number it was given, or the one in $T/says.
printf '#!/bin/sh\necho stub-build-image\n' > packaging/build-image.sh
cat > packaging/run.sh <<END
#!/bin/sh
echo "stub-run: \$*"
folder="homesm-\$HOMESM_VERSION-linux-x86_64"
mkdir -p "$T/stage/\$folder"
printf '#!/bin/sh\\necho "homesm %s"\\n' "\$(cat "$T/says" 2>/dev/null || echo "\$HOMESM_VERSION")" > "$T/stage/\$folder/homesm"
chmod 0755 "$T/stage/\$folder/homesm"
tar -C "$T/stage" -czf "out/dist/\$folder.tar.gz" "\$folder"
END

# number <HOMESM_VERSION> <what version.sh prints> <what it prints for the package>
number() {
    if [ "$(HOMESM_VERSION="$1" sh packaging/version.sh)" = "$2" ] && [ "$(HOMESM_VERSION="$1" sh packaging/version.sh package)" = "$3" ]; then
        ok "\"$1\" is $2, and the SMHUB package's version $3"
    else
        bad "the number \"$1\""
    fi
}
number "" 0.90.9 0.90.9-3
number 0.90.9 0.90.9 0.90.9-3
number 0.90.9-beta.1 0.90.9-beta.1 0.90.9~beta.1-3
number 0.90.9-beta.12 0.90.9-beta.12 0.90.9~beta.12-3
number 0.90.9-dev.1 0.90.9-dev.1 0.90.9~dev.1-3
number 0.90.10-dev.10 0.90.10-dev.10 0.90.10~dev.10-3
for wrong in 0.90.10 0.90.8 0.91.0-beta.1 0.90.10-beta.1 0.90.9-beta.0 0.90.9-beta.01 0.90.9-beta. 0.90.9-beta.1.2 0.90.9-beta.1-2 0.90.11-dev.1 0.91.0-dev.1 0.90.9-dev.0 0.90.9-dev.01 0.90.9-dev. 0.90.9-dev.1.2 0.90.9-dev 0.90.9-rc.1 0.90.9-; do
    if HOMESM_VERSION="$wrong" sh packaging/version.sh > "$T/log" 2>&1; then bad "$wrong is taken"; else ok "$wrong is refused"; fi
done

# expect <name> <wanted status> <text in the output> <tag>
expect() {
    status=0
    RELEASE_TAG="$4" sh .github/release-build.sh > "$T/log" 2>&1 || status=$?
    if [ "$status" = "$2" ] && grep -qF -- "$3" "$T/log"; then
        ok "$1"
    else
        bad "$1 (status $status)"
        sed 's/^/     /' "$T/log"
    fi
}
# What the release's other jobs hand to the build of a number.
prebuilt() {
    rm -rf out
    mkdir -p out/prebuilt out/dist
    echo mac > out/prebuilt/homesm.aarch64
    echo mac > out/prebuilt/homesm.x86_64
    for target in x86_64-pc-windows-gnu.exe x86_64-unknown-linux-musl aarch64-unknown-linux-musl \
        armv7-unknown-linux-musleabihf riscv64gc-unknown-linux-musl; do
        echo program > "out/prebuilt/homesm-$target"
    done
    echo archive > "out/prebuilt/homesm-$1-android-aarch64.tar.gz"
    echo archive > "out/prebuilt/homesm-$1-android-armv7.tar.gz"
    echo app > "out/prebuilt/homesm-server-$1-android.apk"
    echo old > out/dist/of-an-earlier-build
}

expect "no tag is refused" 1 "RELEASE_TAG is not set" ""
expect "a number without the v is refused" 1 "is not v and a number" 0.90.9
expect "a tag of another kind is refused" 1 "is not v and a number" dev-0123456789ab
expect "a number of another version is refused" 1 "with version 0.90.9 in Cargo.toml" v0.91.0-beta.1

for one in 0.90.10-dev.1 0.90.9-beta.2 0.90.9; do
    prebuilt "$one"
    expect "v$one takes the subsystems' programs and builds through the builder" 0 \
        "stub-run: env HOMESM_MACOS=required HOMESM_PROGRAMS=required sh -c node tools/subsystems.mjs fetch && sh packaging/dist.sh windows linux smhub macos" "v$one"
    if grep -q stub-build-image "$T/log" && [ -f out/macos/homesm.aarch64 ] \
        && [ "$(find out/programs -type f | wc -l)" = 5 ] \
        && [ "$(find out/dist -type f | wc -l)" = 4 ] && [ -f "out/dist/homesm-server-$one-android.apk" ]; then
        ok "its builder image is built first, and out/dist holds its archive and the three Android files alone"
    else
        bad "what the build of $one leaves"
    fi
done

prebuilt 0.90.9-beta.2
rm out/prebuilt/homesm-server-0.90.9-beta.2-android.apk
expect "a release without the signed Android app is refused" 1 "homesm-server-0.90.9-beta.2-android.apk is not there" v0.90.9-beta.2
if ! grep -q stub- "$T/log"; then ok "and nothing is built"; else bad "something was built"; fi
prebuilt 0.90.9-beta.2
rm out/prebuilt/homesm-riscv64gc-unknown-linux-musl
expect "so is one without the program of a machine" 1 "homesm-riscv64gc-unknown-linux-musl is not there" v0.90.9-beta.2
prebuilt 0.90.9-beta.1
expect "so is one with the Android files of another number" 1 "is not there" v0.90.9-beta.2

echo 0.90.9-beta.1 > "$T/says"
prebuilt 0.90.9
expect "a program that says another number is refused" 1 'says "homesm 0.90.9-beta.1", not "homesm 0.90.9"' v0.90.9

echo
echo "release-build.sh: $pass passed, $fail failed"
[ "$fail" = 0 ]
