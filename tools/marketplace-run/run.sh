#!/bin/sh
# The marketplace, shown end to end in containers (docs/contracts/marketplace.md): a person
# shares a recipe, a device description, a card and a page of the home screen from one home with
# the filled-in form, an author adds an app by its repository's link; the marketplace's own
# workflows check and publish each; another home reads the list from the program's own address,
# installs all five and uses them together, updates the app,
# stops it when it is blocked, and installs one from a link. Run on the host (Git Bash or a
# Linux shell), with a checkout of homesm-marketplace:
#
#   sh tools/marketplace-run/run.sh build <homesm-marketplace>   certificates and the program, for this test only
#   sh tools/marketplace-run/run.sh test <homesm-marketplace>    the whole run; ends with code 0 when all went as it must
#   sh tools/marketplace-run/run.sh up <homesm-marketplace>      the same as far as the apps are installed, left running
#                                                                for a browser: http://127.0.0.1:19460/ (amy)
#   sh tools/marketplace-run/run.sh down                         removes the containers and the networks (test does it too,
#                                                                unless KEEP=1)
#
# GitHub is a stand-in (stand.mjs): its four addresses lead to one container over HTTPS, with a
# certificate the homes trust through --extra-roots. Everything lies in out/marketplace-run/,
# which is not part of the repository. The builds use the cache that HOMESM_TARGET names. NAMES,
# SUBNET and PORT change the names of what it starts.
set -eu
here=$(cd "$(dirname "$0")/../.." && pwd -W 2>/dev/null || pwd)
work="$here/out/marketplace-run"
names="${NAMES:-market-run}"
net="$names-net" stand="$names-stand" driver="$names-drive"
subnet="${SUBNET:-10.213.60}"
port="${PORT:-19460}"
image=homesm-build:4
hosts="raw.githubusercontent.com github.com api.github.com release-assets.githubusercontent.com"
case "${1:-}" in
build | test | up)
    [ -f "${2:-}/tools/local/market.mjs" ] || { echo "run.sh: name a checkout of homesm-marketplace" >&2; exit 2; }
    market=$(cd "$2" && pwd -W 2>/dev/null || pwd)
    ;;
esac

say() { printf '\n== %s\n' "$*"; }

down() {
    docker rm -f "$driver" "$names-author" "$names-user" "$stand" >/dev/null 2>&1 || true
    docker network rm "$net" "$net-out" >/dev/null 2>&1 || true
}

build() {
    mkdir -p "$work/tls"
    if [ ! -f "$work/tls/stand.pem" ]; then
        say "A certificate authority, for this test only"
        MSYS_NO_PATHCONV=1 docker run --rm -v "$work:/work" "$image" sh -c '
            set -eu
            cd /work/tls
            openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 \
                -keyout ca.key.pem -out ca.pem -subj "/CN=marketplace-run test-only authority" \
                -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign" 2>/dev/null
            openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
                -keyout stand.key.pem -out stand.csr -subj "/CN=stand" 2>/dev/null
            names=""; for h in '"$hosts"'; do names="$names,DNS:$h"; done
            printf "subjectAltName=%s\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n" "${names#,}" > stand.ext
            openssl x509 -req -in stand.csr -CA ca.pem -CAkey ca.key.pem -CAcreateserial -days 30 \
                -extfile stand.ext -out stand.pem 2>/dev/null
            chmod 0644 stand.key.pem'
    fi
    say "homesm, its web UI, and the app's release"
    sh "$here/packaging/run.sh" sh -c '
        set -eu
        cargo build --locked --profile dev-fast -p homesm
        cp "$CARGO_TARGET_DIR/dev-fast/homesm" out/marketplace-run/homesm
        cargo build --locked --profile dev-fast -p homesm --example desk-plug
        node tools/marketplace-run/release.mjs "$CARGO_TARGET_DIR/dev-fast/examples/desk-plug" out/marketplace-run/app
        cd ui && { [ -x node_modules/.bin/vite ] || npm ci --no-audit --no-fund --silent; } && npm run --silent build >/dev/null
        rm -rf ../out/marketplace-run/ui && cp -r dist ../out/marketplace-run/ui'
    ls "$work"
}

# The homes reach nothing but the stand-in, which has the plugs too.
start() {
    [ -f "$work/homesm" ] || { echo "run.sh: build first" >&2; exit 1; }
    down
    docker network create --internal --subnet "$subnet.0/24" "$net" >/dev/null
    docker network create "$net-out" >/dev/null
    MSYS_NO_PATHCONV=1 docker run -d --name "$stand" --network "$net-out" -p "127.0.0.1:$port:9000" \
        -v "$here/tools/marketplace-run:/run-tools:ro" -v "$market:/market:ro" -v "$work:/work:ro" \
        -v "$work/app:/app:ro" "$image" \
        sh -c 'while ! getent hosts '"$names-user"' >/dev/null; do sleep 0.2; done
               exec node /run-tools/stand.mjs /market /work/tls/stand.pem /work/tls/stand.key.pem /app '"$names-user:8080" >/dev/null
    docker network connect --ip "$subnet.10" "$net" "$stand"
    names_at=""
    for h in $hosts; do names_at="$names_at --add-host $h:$subnet.10"; done
    for home in author user; do
        # shellcheck disable=SC2086
        MSYS_NO_PATHCONV=1 docker run -d --name "$names-$home" --network "$net" $names_at \
            -v "$work/homesm:/opt/homesm/homesm:ro" -v "$work/ui:/opt/homesm/ui:ro" -v "$work/tls/ca.pem:/tls/ca.pem:ro" \
            -e XDG_RUNTIME_DIR=/run "$image" /opt/homesm/homesm core \
            --data /data --ui /opt/homesm/ui --listen 0.0.0.0:8080 --extra-roots /tls/ca.pem --updates "" >/dev/null
    done
}

drive() {
    MSYS_NO_PATHCONV=1 docker run --rm --name "$driver" --network "$net" -v "$here/tools/marketplace-run:/run-tools:ro" \
        "$image" node /run-tools/drive.mjs "http://$names-author:8080" "http://$names-user:8080" "http://$stand:8000" "$subnet.10" "$1"
}

case "${1:-}" in
build) build ;;
test)
    [ "${KEEP:-}" = 1 ] || trap down EXIT
    start
    drive all
    ;;
up)
    start
    drive installed
    echo "http://127.0.0.1:$port/"
    ;;
down) down ;;
*)
    echo "usage: sh tools/marketplace-run/run.sh build|test|up <homesm-marketplace>, or down" >&2
    exit 2
    ;;
esac
