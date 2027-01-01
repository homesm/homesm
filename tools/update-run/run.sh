#!/bin/sh
# HomeSM's own update, shown end to end in containers (docs/running.md, "Updates of HomeSM"),
# once for a home installed from the Linux archive and once for one that runs the container
# image: a beta reads the dev channel's list at HomeSM's own address, is told of the stable
# release made from the same commit, and installs it after a person pressed Update, with
# nothing outside the container that starts it again. The first home then goes back to the
# version before by hand, with the three steps of docs/running.md. Run on the host (Git Bash or
# a Linux shell), from a clean tree:
#
#   sh tools/update-run/run.sh build         certificates, for this test only; the program of this commit as two
#                                            releases in their archives, 1.0.0-beta.1 and 1.0.0; the image of the first
#   sh tools/update-run/run.sh run           both homes; ends with code 0 when all went as it must
#   sh tools/update-run/run.sh up            the first home as far as "Version 1.0.0 is available", for a browser:
#                                            http://127.0.0.1:19450/
#   sh tools/update-run/run.sh down          removes the containers, the volume and the network (run does it too,
#                                            unless KEEP=1)
#
# GitHub is a stand-in (serve.mjs), whose certificate the homes trust through --extra-roots.
# Everything lies in out/update-run/, which is not part of the repository, but the image, tagged
# homesm-local/update-run. The programs are built with the profile dev-fast and the build cache
# HOMESM_TARGET names, without the subsystem programs. NAMES and PORT change the names of what
# it starts.
set -eu
here=$(cd "$(dirname "$0")/../.." && pwd -W 2>/dev/null || pwd)
work="$here/out/update-run"
new=$(HOMESM_VERSION='' sh "$here/packaging/version.sh")
old="$new-beta.1"
names="${NAMES:-simple-update}"
net="$names-net" data="$names-data" server="$names-server" home="$names-home" driver="$names-drive"
port="${PORT:-19450}"
hosts="raw.githubusercontent.com github.com release-assets.githubusercontent.com"
image=homesm-build:4

builder() { sh "$here/packaging/run.sh" "$@"; }
say() { printf '\n== %s\n' "$*"; }
export MSYS_NO_PATHCONV=1

down() {
    docker rm -f "$driver" "$home" "$server" >/dev/null 2>&1 || true
    docker volume rm "$data" >/dev/null 2>&1 || true
    docker network rm "$net" >/dev/null 2>&1 || true
}

build() {
    if [ -n "$(git -C "$here" status --porcelain --untracked-files=no)" ]; then
        echo "run.sh: the tree has changes that are not committed: a build is of a commit" >&2
        exit 1
    fi
    commit=$(git -C "$here" rev-parse --short=7 HEAD)
    say "Certificates, and homesm $old and $new, both of commit $commit"
    rm -rf "$work"
    mkdir -p "$work/tls" "$work/served/updates" "$work/served/releases/v$new"
    builder sh -c '
        set -eu
        commit="$1" old="$2" new="$3" work="$PWD/out/update-run"
        cd "$work/tls"
        openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 \
            -keyout ca.key.pem -out ca.pem -subj "/CN=update-run test-only authority" \
            -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign" 2>/dev/null
        openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
            -keyout server.key.pem -out server.csr -subj "/CN=stand-in" 2>/dev/null
        names=""; for h in $4; do names="$names,DNS:$h"; done
        printf "subjectAltName=%s\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n" "${names#,}" > server.ext
        openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key.pem -CAcreateserial -days 30 \
            -extfile server.ext -out server.pem 2>/dev/null
        chmod 0644 ca.pem server.key.pem
        cd /src/ui && npm ci --no-audit --no-fund --silent && npm run --silent build >/dev/null
        cd /src
        # As in the packages: a file for each language, and compressed copies.
        rm -rf /tmp/ui && cp -r ui/dist /tmp/ui && node ui/scripts/pack.mjs /tmp/ui
        for number in "$old" "$new"; do
            HOMESM_VERSION="$number" cargo zigbuild --locked --profile dev-fast --target x86_64-unknown-linux-musl -p homesm
            # As packaging/dist.sh makes it.
            name="homesm-$number-linux-x86_64"
            d="/tmp/stage/$name"
            mkdir -p "$d"
            cp "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/dev-fast/homesm" "$d/homesm"
            cp -r /tmp/ui "$d/ui"
            # Which release the web UI came with, for the run to ask the home.
            echo "$number" > "$d/ui/release.txt"
            echo archive > "$d/installed-as"
            find "$d" -type d -exec chmod 0755 {} +
            find "$d" -type f -exec chmod 0644 {} +
            chmod 0755 "$d/homesm"
            tar --sort=name --owner=0 --group=0 -C /tmp/stage -czf "$work/$name.tar.gz" "$name"
        done
        cp -r "/tmp/stage/homesm-$old-linux-x86_64" "$work/image"
        # The release, and its list with the text of what is new, as the release workflow makes them.
        at="$work/served/releases/v$new"
        cp "$work/homesm-$new-linux-x86_64.tar.gz" "$at/"
        node tools/release/release.mjs --files "$at" --version "$new" --build "$commit" \
            --base-url "https://github.com/homesm/homesm/releases/download/v$new" \
            --notes "https://github.com/homesm/homesm/releases/tag/v$new"
        node -e "
            const [from, to] = process.argv.slice(1), fs = require(\"node:fs\");
            const list = JSON.parse(fs.readFileSync(from, \"utf8\"));
            list.changes = \"- Lists open faster.\";
            fs.writeFileSync(to, JSON.stringify(list, null, 2));
        " "$at/dev.json" "$work/served/updates/dev.json"
    ' sh "$commit" "$old" "$new" "$hosts"
    HOMESM_IMAGE=homesm-local/update-run sh "$here/packaging/image.sh" "$work/image" | tee "$work/image.log"
    docker tag "$(sed -n 's/^image.sh: built //p' "$work/image.log")" homesm-local/update-run:latest
}

drive() {
    docker run --rm --name "$driver" --network "$net" -v "$here/tools/update-run:/run-tools:ro" "$image" \
        node /run-tools/drive.mjs "http://$home:8080" "$@"
}

# start archive|image: the stand-in, and the home with the beta, set up.
start() {
    [ -f "$work/served/updates/dev.json" ] || { echo "run.sh: no builds yet: sh tools/update-run/run.sh build" >&2; exit 1; }
    down
    docker network create "$net" >/dev/null
    aliases=""
    for h in $hosts; do aliases="$aliases --network-alias $h"; done
    # shellcheck disable=SC2086
    docker run -d --name "$server" --network "$net" $aliases \
        -v "$work/served:/srv:ro" -v "$work/tls:/tls:ro" -v "$here/tools/update-run:/run-tools:ro" \
        "$image" node /run-tools/serve.mjs /srv /tls/server.pem /tls/server.key.pem >/dev/null
    say "A home with $old: $1"
    if [ "$1" = image ]; then
        docker run -d --name "$home" --network "$net" -p "127.0.0.1:$port:8080" -v "$data:/data" -v "$work/tls/ca.pem:/ca.pem:ro" \
            homesm-local/update-run:latest --extra-roots /ca.pem >/dev/null
    else
        docker run -d --name "$home" --network "$net" -p "127.0.0.1:$port:8080" -v "$data:/var/lib/homesm" -v "$work/tls/ca.pem:/ca.pem:ro" \
            -v "$work:/archive:ro" -v "$here/tools/update-run:/run-tools:ro" \
            "$image" sh /run-tools/install.sh "$old" >/dev/null
    fi
    drive wait "$old"
}

# The container's first process, and when it started.
process() { docker inspect -f '{{.State.Pid}} {{.State.StartedAt}} {{.RestartCount}}' "$home"; }

update() {
    start "$1"
    before=$(process)
    drive update "$old" "$new" "$1"
    [ "$(process)" = "$before" ] || { echo "run.sh: FAILED: the container started again: $before, $(process)" >&2; exit 1; }
    echo "ok: the container went on, with the same first process: $before"
    docker logs "$home" 2>&1 | grep -E "version|HomeSM|homesm" | cut -c1-200 | tail -n 6
}

# The three steps of docs/running.md, "Go back to the version before", in the home's own folder.
back() {
    say "By hand back to $old: stopped, the folder of versions deleted, the backup restored"
    docker stop "$home" >/dev/null
    docker run --rm --volumes-from "$home" --user "$(docker run --rm --volumes-from "$home" "$image" stat -c '%u:%g' /var/lib/homesm)" \
        -w /var/lib/homesm "$image" sh -ec '
            rm -r versions
            newest=$(ls backups/*.tar | tail -n 1)
            echo "$newest"
            mkdir restore-pending
            tar -xf "$newest" -C restore-pending
            touch restore-pending/READY'
    docker start "$home" >/dev/null
    drive back "$old" "$new"
}

case "${1:-}" in
build) build ;;
run)
    [ "${KEEP:-}" = 1 ] || trap down EXIT
    update image
    update archive
    back
    say "Shown: $old updated itself to $new in its container, from the image and from the archive, and went back by hand"
    ;;
up)
    start archive
    drive offer "$old" "$new" archive
    echo "run.sh: http://127.0.0.1:$port/ : sign in as amy with the password in tools/update-run/drive.mjs, then Settings > Updates"
    ;;
down) down ;;
*) sed -n '2,24p' "$0"; exit 2 ;;
esac
