#!/bin/sh
# Builds everything a person installs, into out/dist/, inside the builder image:
#   sh packaging/run.sh sh packaging/dist.sh            all
#   sh packaging/run.sh sh packaging/dist.sh windows    only the Windows test build
#   (also linux, smhub, android or macos, one or several of them)
#
# - homesm-<version>-windows-x86_64.zip   homesm.exe and the web UI (a test build for a PC)
# - homesm-<version>-linux-<arch>.tar.gz  for Linux on x86_64, aarch64 (ARM 64-bit), armv7 (ARM
#                                          32-bit, hard float) and riscv64, with the systemd units
# - homesm_<version>-1_riscv64.ipk        the SMHUB package (OpenRC service, port 8090); its own
#                                          version, 1.0.0~beta.1-1, is written as opkg orders it
# - install.sh                            installs the package on an SMHUB in one step, from the
#                                          release on GitHub (packaging/smhub/install.sh)
# - homesm-<version>-android-<arch>.tar.gz  the program for Android 8.0 and newer on aarch64 and
#                                          armv7, built with the NDK, and the web UI: the server for
#                                          a tablet, run in Termux (packaging/android/README.txt; a
#                                          test build)
# - homesm-<version>-macos-<arch>.tar.gz  for macOS on aarch64 (Apple silicon) and x86_64 (Intel),
#                                          a test build. Not compiled here: linking for macOS needs
#                                          Apple's SDK, so packaging/macos.sh builds the programs on
#                                          a Mac into out/macos/, and this packs them with the web
#                                          UI. Without them the macOS archives are left out, with a
#                                          note; HOMESM_MACOS=required (the release's build) stops
#                                          instead.
#
# The Windows archive and the Linux ones for x86_64 and aarch64 also hold demo/, the story a
# public demo's home is made from (docs/running.md, "A public demo"); the others show the small
# home built into the program.
#
# Every archive but macOS's carries the five subsystems, each program the one for its machine
# (packaging/module-targets.sh names them: <name>.exe, .x86_64, .aarch64, .armv7, .riscv64,
# .android_aarch64, .android_armv7).
# The programs in out/zeesm/ go in beside HomeSM as the Zigbee module, those in out/zwsm/ as the
# Z-Wave module, out/mtsm/ as the Matter module, out/thsm/ as the Thread module (on Linux and the
# SMHUB with its own service for its network rights) and out/tssm/ as the Tailscale module.
# `node tools/subsystems.mjs fetch` puts them there from their releases.
#
# Only the programs subsystems.lock names go in, and all of them: tools/subsystems.mjs runs first
# and stops the build when a program in out/<name>/ is missing, is another one than the lock file
# names, or is not named in it; when a subsystem has no program for a package that is being built;
# or when one was built in another profile than `module` (docs/development/ci.md). So a tree
# without the five out/<name>/ folders builds no package this way. A test package, without the
# subsystems that have no program in out/ at all and with programs of any profile
# (`node tools/subsystems.mjs fetch` puts the ones the lock file names there, from their releases):
#   sh packaging/run.sh env HOMESM_SUBSYSTEMS=optional sh packaging/dist.sh
#
# Every archive and the SMHUB package hold LICENSE, NOTICE, LICENSES/ and THIRD-PARTY-LICENCES.txt:
# the licence texts of the libraries built into HomeSM, its web UI and the subsystems. This build
# collects HomeSM's (packaging/licences.py), and stops when a library has none; each subsystem's
# are in out/<name>/<name>.licences, which the build of each writes (packaging/module.sh) and the lock file names.
#
# <version> is what packaging/version.sh prints: the release's number, else Cargo.toml's version.
set -eu
cd "$(dirname "$0")/.."
what="${*:-all}"
# HOMESM_PROFILE=hub-check makes a test package quickly (thin link-time optimisation); packages
# people install, and anything measured for a release, use the default, release.
profile="${HOMESM_PROFILE:-release}"
version=$(sh packaging/version.sh)
target_dir="${CARGO_TARGET_DIR:-target}"
out=out/dist
work=/tmp/homesm-dist
rm -rf "$work" && mkdir -p "$work" "$out"
stamp=$(date +%s)

step() { printf '\n== %s\n' "$*"; }

step "Subsystems: the programs in out/ against subsystems.lock"
# The packages this run builds, as tools/subsystems.mjs names them.
linux_packages=linux,linux-aarch64,linux-armv7,linux-riscv64
android_packages=android-aarch64,android-armv7
packages=""
for one in $what; do
    case "$one" in
        all) more="windows,$linux_packages,smhub,$android_packages" ;;
        windows | smhub) more="$one" ;;
        linux) more="$linux_packages" ;;
        android) more="$android_packages" ;;
        # The macOS programs of the subsystems are built on a Mac, and the lock file names none yet.
        macos) more="" ;;
        *) echo "dist.sh: \"$one\" is not all, windows, linux, smhub, android or macos" >&2; exit 1 ;;
    esac
    [ -z "$more" ] || packages="${packages:+$packages,}$more"
done
# wants <package>: whether this run builds it.
wants() {
    case " $what " in
        *" all "* | *" $1 "*) return 0 ;;
        *) return 1 ;;
    esac
}
case "${HOMESM_MACOS:-optional}" in
    optional | required) ;;
    *) echo "HOMESM_MACOS is \"$HOMESM_MACOS\": it is optional (the default) or required" >&2; exit 1 ;;
esac
case "${HOMESM_SUBSYSTEMS:-locked}" in
    # The macOS archives carry no subsystem yet, so they need none.
    locked) if [ -z "$packages" ]; then echo "The $what archives carry no subsystem."; else
        node tools/subsystems.mjs check --packages "$packages" zeesm zwsm mtsm thsm tssm || {
            echo "A test package, without the subsystems that have no program in out/ and with programs of any profile:  sh packaging/run.sh env HOMESM_SUBSYSTEMS=optional sh packaging/dist.sh" >&2
            exit 1
        }; fi ;;
    optional) node tools/subsystems.mjs check --allow-absent zeesm zwsm mtsm thsm tssm ;;
    *) echo "HOMESM_SUBSYSTEMS is \"$HOMESM_SUBSYSTEMS\": it is locked (the default) or optional" >&2; exit 1 ;;
esac

step "Web UI"
# Built from a copy: ui/node_modules on the host belongs to the host's platform.
mkdir -p "$work/ui-src"
tar -C ui --exclude=./node_modules --exclude=./dist -cf - . | tar -C "$work/ui-src" -xf -
# The description editor checks against the contract's schemas, read from
# ../contracts/schemas as in the repository.
mkdir -p "$work/contracts"
cp -r contracts/schemas "$work/contracts/"
(cd "$work/ui-src" && npm ci --no-audit --no-fund --silent && npm run --silent build)
mkdir -p "$work/ui"
cp -r "$work/ui-src/dist/." "$work/ui/"
# One file a language, and compressed copies, which the core sends to browsers that accept gzip.
node ui/scripts/pack.mjs "$work/ui"
du -sh "$work/ui"

step "Licence texts of the libraries"
set --
for name in zeesm zwsm mtsm thsm tssm; do
    if [ -f "out/$name/$name.licences" ]; then
        set -- "$@" "out/$name/$name.licences"
    elif [ "${HOMESM_SUBSYSTEMS:-locked}" = optional ] && ls "out/$name/$name".* > /dev/null 2>&1; then
        echo "out/$name/ has no $name.licences (packaging/$name.sh writes it): this test package lacks the licence texts of $name's libraries."
    fi
done
sh packaging/licences.sh "$work/ui-src" "$work/homesm.licences"
python3 -B packaging/licences.py merge --title "HomeSM $version" --out "$work/THIRD-PARTY-LICENCES.txt" "$work/homesm.licences" "$@"

# licences <folder>: HomeSM's licence and everybody else's into a package.
licences() {
    cp -r LICENSE NOTICE LICENSES "$work/THIRD-PARTY-LICENCES.txt" "$1/"
}

# HOMESM_PROGRAMS=required (the release's build): each machine's program was built before, on a
# machine of its own (.github/program-build.sh), and is packed from out/programs/ here.
case "${HOMESM_PROGRAMS:-build}" in
    build | required) ;;
    *) echo "HOMESM_PROGRAMS is \"$HOMESM_PROGRAMS\": it is build (the default) or required" >&2; exit 1 ;;
esac

build() { # <target> <profile>
    if [ "${HOMESM_PROGRAMS:-build}" = build ]; then
        case "$1" in
            # Plain cargo: the builder image names the NDK's clang as the C compiler and the
            # linker of these targets (packaging/Dockerfile.build).
            *-linux-android*) cargo build --locked --profile "$2" --target "$1" -p homesm ;;
            *) cargo zigbuild --locked --profile "$2" --target "$1" -p homesm ;;
        esac
        return
    fi
    case "$1" in *-windows-*) ending=.exe ;; *) ending="" ;; esac
    if [ ! -f "out/programs/homesm-$1$ending" ]; then
        echo "dist.sh: out/programs/homesm-$1$ending is not there, and HOMESM_PROGRAMS=required: .github/program-build.sh builds it" >&2
        exit 1
    fi
    mkdir -p "$target_dir/$1/$2"
    install -m 0755 "out/programs/homesm-$1$ending" "$target_dir/$1/$2/homesm$ending"
}

# Each package says how it was installed in the file installed-as beside the program, in the
# API's own words, for HomeSM's updates (docs/running.md, "Updates of HomeSM").

if wants windows; then
    step "Windows (x86-64)"
    build x86_64-pc-windows-gnu "$profile"
    d="$work/homesm-$version-windows-x86_64"
    mkdir -p "$d"
    cp "$target_dir/x86_64-pc-windows-gnu/$profile/homesm.exe" "$d/"
    cp -r "$work/ui" "$d/ui"
    cp -r demo "$d/demo"
    [ -f out/zeesm/zeesm.exe ] && cp out/zeesm/zeesm.exe "$d/"
    [ -f out/zwsm/zwsm.exe ] && cp out/zwsm/zwsm.exe "$d/"
    [ -f out/mtsm/mtsm.exe ] && cp out/mtsm/mtsm.exe "$d/"
    [ -f out/thsm/thsm.exe ] && cp out/thsm/thsm.exe "$d/"
    [ -f out/tssm/tssm.exe ] && cp out/tssm/tssm.exe "$d/"
    cp packaging/windows/README.txt "$d/README.txt"
    licences "$d"
    echo windows > "$d/installed-as"
    python3 - "$d" "$out/homesm-$version-windows-x86_64.zip" <<'PY'
import os, sys, zipfile
src, dst = sys.argv[1], sys.argv[2]
base = os.path.basename(src)
with zipfile.ZipFile(dst, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for root, _, files in os.walk(src):
        for f in sorted(files):
            p = os.path.join(root, f)
            z.write(p, os.path.join(base, os.path.relpath(p, src)))
PY
fi

if wants linux; then
    for target in x86_64-unknown-linux-musl aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf riscv64gc-unknown-linux-musl; do
        case "$target" in
            riscv64*) arch=riscv64 ;;
            *) arch="${target%%-*}" ;;
        esac
        step "Linux ($arch)"
        build "$target" "$profile"
        d="$work/homesm-$version-linux-$arch"
        mkdir -p "$d"
        cp "$target_dir/$target/$profile/homesm" "$d/"
        cp -r "$work/ui" "$d/ui"
        case "$arch" in x86_64 | aarch64) cp -r demo "$d/demo" ;; esac
        for module in zeesm zwsm mtsm thsm tssm; do
            if [ -f "out/$module/$module.$arch" ]; then install -m 0755 "out/$module/$module.$arch" "$d/$module"; fi
        done
        cp packaging/linux/homesm.service packaging/linux/homesm-phones.service packaging/linux/homesm-thread.service packaging/linux/homesm-tailscale.service "$d/"
        cp packaging/linux/README.txt "$d/README.txt"
        echo archive > "$d/installed-as"
        licences "$d"
        tar --sort=name --owner=0 --group=0 --mtime=@"$stamp" -C "$work" -czf "$out/homesm-$version-linux-$arch.tar.gz" "homesm-$version-linux-$arch"
    done
fi

if wants smhub; then
    step "SMHUB package (RISC-V)"
    build riscv64gc-unknown-linux-musl "$profile"
    ctl="$work/ipk-ctl" data="$work/ipk-data"
    mkdir -p "$ctl" "$data/opt/homesm/bin"
    cp packaging/smhub/CONTROL/* "$ctl/"
    chmod 0755 "$ctl/openrc" "$ctl/openrc-phones" "$ctl/openrc-thread" "$ctl/postinst" "$ctl/prerm" "$ctl/postrm"
    install -m 0755 "$target_dir/riscv64gc-unknown-linux-musl/$profile/homesm" "$data/opt/homesm/bin/homesm"
    [ -f out/zeesm/zeesm.riscv64 ] && install -m 0755 out/zeesm/zeesm.riscv64 "$data/opt/homesm/bin/zeesm"
    [ -f out/zwsm/zwsm.riscv64 ] && install -m 0755 out/zwsm/zwsm.riscv64 "$data/opt/homesm/bin/zwsm"
    [ -f out/mtsm/mtsm.riscv64 ] && install -m 0755 out/mtsm/mtsm.riscv64 "$data/opt/homesm/bin/mtsm"
    [ -f out/thsm/thsm.riscv64 ] && install -m 0755 out/thsm/thsm.riscv64 "$data/opt/homesm/bin/thsm"
    [ -f out/tssm/tssm.riscv64 ] && install -m 0755 out/tssm/tssm.riscv64 "$data/opt/homesm/bin/tssm"
    cp -r "$work/ui" "$data/opt/homesm/ui"
    licences "$data/opt/homesm"
    # An SMHUB's updates come from the RISC-V archive's entry of the channel file; the package
    # brings the first install only.
    echo smhub_package > "$data/opt/homesm/bin/installed-as"
    chmod -R u+rwX,go+rX,go-w "$data/opt/homesm"
    size=$(du -sk "$data" | cut -f1)
    v=$(sh packaging/version.sh package)
    sed -i "s/^Version:.*/Version: $v/" "$ctl/control"
    echo "Installed-Size: $((size * 1024))" >> "$ctl/control"
    # GitHub takes no "~" in a file's name.
    ipk="homesm_$(echo "$v" | tr '~' '-')_riscv64.ipk"
    p="$work/pkg"
    mkdir -p "$p"
    printf '2.0\n' > "$p/debian-binary"
    tar --format=gnu --sort=name --numeric-owner --owner=0 --group=0 --mtime=@"$stamp" -C "$ctl" -czf "$p/control.tar.gz" .
    tar --format=gnu --sort=name --numeric-owner --owner=0 --group=0 --mtime=@"$stamp" \
        -C "$data" -czf "$p/data.tar.gz" $(cd "$data" && ls -A | sed 's|^|./|')
    rm -f "$out/$ipk"
    (cd "$p" && ar -cr "$OLDPWD/$out/$ipk" debian-binary control.tar.gz data.tar.gz)
    # The install script beside it (packaging/smhub/install.sh), which fetches this package.
    sed "s/^PACKAGE=.*/PACKAGE=\"$ipk\"/" packaging/smhub/install.sh > "$out/install.sh"
    chmod 0755 "$out/install.sh"
fi

# pack <name> <folder in $work>: a .tar.gz in out/dist/ of one folder.
pack() {
    tar --sort=name --owner=0 --group=0 --mtime=@"$stamp" -C "$work" -czf "$out/$1.tar.gz" "$2"
}

if wants android; then
    for target in aarch64-linux-android armv7-linux-androideabi; do
        arch="${target%%-*}"
        step "Android ($arch)"
        build "$target" "$profile"
        d="$work/homesm-$version-android-$arch"
        mkdir -p "$d"
        cp "$target_dir/$target/$profile/homesm" "$d/"
        cp -r "$work/ui" "$d/ui"
        for module in zeesm zwsm mtsm thsm tssm; do
            if [ -f "out/$module/$module.android_$arch" ]; then install -m 0755 "out/$module/$module.android_$arch" "$d/$module"; fi
        done
        cp packaging/android/README.txt "$d/README.txt"
        echo archive > "$d/installed-as"
        licences "$d"
        pack "homesm-$version-android-$arch" "homesm-$version-android-$arch"
    done
fi

if wants macos; then
    step "macOS (the programs packaging/macos.sh built in out/macos/)"
    if [ -f out/macos/homesm.aarch64 ] && [ -f out/macos/homesm.x86_64 ]; then
        for arch in aarch64 x86_64; do
            d="$work/homesm-$version-macos-$arch"
            mkdir -p "$d"
            install -m 0755 "out/macos/homesm.$arch" "$d/homesm"
            cp -r "$work/ui" "$d/ui"
            cp packaging/macos/README.txt "$d/README.txt"
            echo archive > "$d/installed-as"
            licences "$d"
            pack "homesm-$version-macos-$arch" "homesm-$version-macos-$arch"
        done
    elif [ "${HOMESM_MACOS:-optional}" = required ]; then
        echo "dist.sh: out/macos/ holds no homesm.aarch64 and homesm.x86_64, and HOMESM_MACOS=required: packaging/macos.sh builds them on a Mac" >&2
        exit 1
    else
        echo "No macOS programs in out/macos/: the macOS archives are left out (packaging/macos.sh builds them on a Mac)."
    fi
fi

step "Built"
ls -la "$out"
