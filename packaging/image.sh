#!/bin/sh
# Builds the image people run (packaging/Dockerfile): HomeSM's static x86-64
# program, the web UI, and the program of Docker's health check
# (packaging/image-health.rs, built here with the builder's rustc). Run on the
# host (Git Bash or a Linux shell), not inside the builder:
#
#   sh packaging/image.sh             builds the program and the web UI in the
#                                     builder first (packaging/run.sh)
#   sh packaging/image.sh <folder>    packs a folder that holds `homesm` and
#                                     `ui/`: an unpacked
#                                     homesm-<version>-linux-x86_64.tar.gz, so
#                                     the image carries the very program of a
#                                     release; the subsystem programs in it
#                                     (zeesm, zwsm, mtsm, thsm, tssm) and
#                                     `demo/`, a public demo's story, go in too
#
# HOMESM_PROFILE picks the profile of a build made here: release by default,
# dev-fast for a test image. HOMESM_TARGET names the build cache, as for
# packaging/run.sh. The image is tagged homesm-local/homesm:<commit>, with
# -modified after the commit when the tree has changes not committed;
# HOMESM_IMAGE names another repository than homesm-local/homesm.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd -W 2>/dev/null || pwd)
repository="${HOMESM_IMAGE:-homesm-local/homesm}"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/Cargo.toml" | head -n 1)
commit=$(git -C "$here" rev-parse --short=7 HEAD)
tag="$commit"
[ -n "$(git -C "$here" status --porcelain --untracked-files=no)" ] && tag="$commit-modified"
context="$here/out/image"
rm -rf "$context"
mkdir -p "$context/homesm"

if [ $# -ge 1 ]; then
    from=$(cd "$1" && pwd -W 2>/dev/null || pwd)
    if [ ! -f "$from/homesm" ] || [ ! -f "$from/ui/index.html" ]; then
        echo "image.sh: $from holds no HomeSM program with ui/index.html beside it" >&2
        exit 1
    fi
    cp "$from/homesm" "$context/homesm/homesm"
    cp -r "$from/ui" "$context/homesm/ui"
    # The story of a public demo's home, which a package for another machine leaves out.
    [ -d "$from/demo" ] && cp -r "$from/demo" "$context/homesm/demo"
    for text in LICENSE NOTICE THIRD-PARTY-LICENCES.txt; do
        [ -f "$from/$text" ] && cp "$from/$text" "$context/homesm/$text"
    done
    [ -d "$from/LICENSES" ] && cp -r "$from/LICENSES" "$context/homesm/LICENSES"
    for module in zeesm zwsm mtsm thsm tssm; do
        [ -f "$from/$module" ] && cp "$from/$module" "$context/homesm/$module"
    done
else
    echo "== HomeSM for x86-64 Linux (profile ${HOMESM_PROFILE:-release}) and the web UI"
    sh "$here/packaging/run.sh" sh -c '
        set -eu
        cargo zigbuild --locked --profile "$HOMESM_PROFILE" --target x86_64-unknown-linux-musl -p homesm
        (cd ui && npm ci --no-audit --no-fund --silent && npm run --silent build)
        cp "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/$HOMESM_PROFILE/homesm" out/image/homesm/homesm
        cp -r ui/dist out/image/homesm/ui
        cp -r demo out/image/homesm/demo
        cp -r LICENSE NOTICE LICENSES out/image/homesm/
        sh packaging/licences.sh ui out/image/homesm/THIRD-PARTY-LICENCES.txt
        # As in the packages: one file a language, and compressed copies for browsers that accept gzip.
        node ui/scripts/pack.mjs out/image/homesm/ui
    '
fi

# The health check's program: one file without dependencies, a static program
# that can ask HomeSM for /api/v1/health and nothing else.
echo "== the health check's program"
sh "$here/packaging/run.sh" rustc --edition 2024 --target x86_64-unknown-linux-musl \
    -C opt-level=z -C panic=abort -C strip=symbols -C codegen-units=1 -D warnings \
    -o out/image/homesm-health packaging/image-health.rs

echo "== image $repository:$tag"
docker build -f "$here/packaging/Dockerfile" \
    --build-arg VERSION="$version" --build-arg REVISION="$commit" \
    -t "$repository:$tag" "$context"
echo "image.sh: built $repository:$tag"
