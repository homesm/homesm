#!/bin/sh
# The Dynamic DNS module end to end, in containers (docs/modules/ddns.md): the real core starts
# the real module, the conversations are driven through the core's API, and a stand-in takes
# the places of the echo services, DuckDNS and Cloudflare's API under their real host names, on
# a Docker network of the test's own that reaches nothing else (--internal). The module trusts
# the stand-in's certificate through SSL_CERT_FILE, a test authority's: the code that ships runs
# unchanged. Run on the host (Git Bash or a Linux shell):
#
#   sh tools/ddns-run/run.sh up      the test authority, the program built, the stand-in and the home started
#   sh tools/ddns-run/run.sh test    the proofs, one line each; ends with code 0 when every one held
#   sh tools/ddns-run/run.sh down    removes the containers and the network
#
# Docker objects it starts, each named after DDNS_RUN_PREFIX (ddns-run when unset): the network
# ddns-run-net and the containers ddns-run-stand, ddns-run-home and ddns-run-drive (the last for
# one phase at a time). The program is built by packaging/run.sh with its cache: the main one,
# homesm-target, when HOMESM_TARGET is unset, the one HOMESM_TARGET names for a run beside other
# builds; in the profile dev-fast (the release's settings without link-time optimisation, so that
# the memory it measures is the optimised program's), and copied to out/ddns-run/, which also holds the test
# authority and its certificate: for this test only, outside the repository. The home runs under
# a shell that starts it again as a service manager would, so that a restore (the phase restore,
# of the backup the phase backup made, and the phase othername, of one it makes) comes back.
set -eu
here=$(cd "$(dirname "$0")/../.." && pwd -W 2>/dev/null || pwd)
work="$here/out/ddns-run"
prefix="${DDNS_RUN_PREFIX:-ddns-run}"
net="$prefix-net"
stand="$prefix-stand"
home="$prefix-home"
driver="$prefix-drive"
image=homesm-build:4
hosts="api.ipify.org ipv4.icanhazip.com www.duckdns.org api.cloudflare.com"

builder() { sh "$here/packaging/run.sh" "$@"; }
say() { printf '== %s\n' "$*"; }

down() {
    docker rm -f "$driver" "$home" "$stand" >/dev/null 2>&1 || true
    docker network rm "$net" >/dev/null 2>&1 || true
}

up() {
    down
    rm -rf "$work"
    mkdir -p "$work/tls"
    say "A test authority, and the stand-in's certificate for $hosts"
    builder sh -c '
        set -eu
        cd out/ddns-run/tls
        openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 7 \
            -keyout ca.key.pem -out ca.pem -subj "/CN=ddns-run test-only authority" \
            -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign" 2>/dev/null
        openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
            -keyout stand.key.pem -out stand.csr -subj "/CN=ddns-run stand-in" 2>/dev/null
        printf "subjectAltName=DNS:api.ipify.org,DNS:ipv4.icanhazip.com,DNS:www.duckdns.org,DNS:api.cloudflare.com\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n" > stand.ext
        openssl x509 -req -in stand.csr -CA ca.pem -CAkey ca.key.pem -CAcreateserial -days 7 \
            -extfile stand.ext -out stand.pem 2>/dev/null
        rm -f stand.csr stand.ext ca.srl ca.key.pem
        chmod 0644 stand.key.pem
    '
    say "homesm, built for this machine's containers"
    builder sh -c 'cargo build --locked --profile dev-fast -p homesm && cp "$CARGO_TARGET_DIR/dev-fast/homesm" out/ddns-run/homesm'
    docker network create --internal "$net" >/dev/null
    aliases=""
    for h in $hosts; do aliases="$aliases --network-alias $h"; done
    # shellcheck disable=SC2086
    MSYS_NO_PATHCONV=1 docker run -d --name "$stand" --network "$net" $aliases \
        -v "$work/tls:/tls:ro" -v "$here/tools/ddns-run:/run-tools:ro" \
        "$image" node /run-tools/stand.mjs /tls/stand.pem /tls/stand.key.pem >/dev/null
    # Tailscale's own service is not reached: the network reaches nothing, and Tailscale's
    # names lead back to this container.
    MSYS_NO_PATHCONV=1 docker run -d --name "$home" --network "$net" \
        --add-host controlplane.tailscale.com:127.0.0.1 --add-host login.tailscale.com:127.0.0.1 \
        -v "$work/homesm:/opt/homesm/homesm:ro" -v "$work/tls/ca.pem:/tls/ca.pem:ro" \
        -e SSL_CERT_FILE=/tls/ca.pem -e HOMESM_LOG=debug -e XDG_RUNTIME_DIR=/run \
        "$image" /opt/homesm/homesm core --data /data --listen 0.0.0.0:8080 --updates "" >/dev/null
    say "up: $stand and $home on $net"
}

drive() {
    MSYS_NO_PATHCONV=1 docker run --rm --name "$driver" --network "$net" \
        -v "$here/tools/ddns-run:/run-tools:ro" "$image" \
        node /run-tools/drive.mjs "http://$home:8080" "http://$stand:8000" "$1"
}

in_home() { MSYS_NO_PATHCONV=1 docker exec "$home" sh -c "$1"; }

test_() {
    dir=/data/modules/ddns
    drive first
    modes=$(in_home "stat -c '%a %n' $dir/private $dir/private/secret.json $dir/settings.json $dir/state.json")
    echo "$modes" | grep -q "^700 $dir/private\$" && echo "$modes" | grep -q "^600 $dir/private/secret.json\$" \
        && echo "$modes" | grep -q "^600 $dir/settings.json\$" && echo "$modes" | grep -q "^600 $dir/state.json\$" \
        || { echo "FAILED: the files' modes: $modes"; exit 1; }
    in_home "grep -q made-up-duck-token $dir/private/secret.json && ! grep -q made-up- $dir/settings.json $dir/state.json" \
        || { echo "FAILED: the token is kept in private/ only"; exit 1; }
    echo "ok: the files' modes: private/ 700, private/secret.json 600 (the token there alone), settings.json and state.json 600"
    drive same
    drive changed
    drive backup
    pid=$(in_home "for p in /proc/[0-9]*; do cat \$p/cmdline 2>/dev/null | tr '\\0' ' ' | grep -q '^/opt/homesm/homesm module ddns ' && basename \$p; done | head -n 1")
    rss=$(in_home "grep -E '^(VmRSS|RssAnon)' /proc/$pid/status | tr -s ' \t' ' ' | paste -sd ' '")
    echo "ok: the module's memory while it waits between checks (process $pid): $rss"
    drive refusal
    drive trouble
    drive cloudflare
    drive restore
    # Settings the module cannot read: a provider it does not know, under a name of this test's own.
    in_home "printf '%s' '{\"format\": 1, \"provider\": \"garbage-provider\", \"name\": \"garbage-name.example.org\"}' > $dir/settings.json"
    drive unreadable
    in_home "grep -q '\"provider\": \"duckdns\"' $dir/settings.json && ! grep -q garbage- $dir/settings.json && [ ! -e $dir/settings.json.tmp ] && [ \"\$(stat -c %a $dir/settings.json)\" = 600 ]" \
        || { echo "FAILED: Set up wrote new settings in place of the file"; exit 1; }
    echo "ok: Set up wrote settings.json anew (600, nothing of the old file left, no temporary file)"
    # Folders, each with a file in it, in the places of the settings and the state.
    folders="for f in settings.json state.json; do rm -rf $dir/\$f && mkdir -p $dir/\$f/inner && echo x > $dir/\$f/inner/a-file; done"
    in_home "$folders"
    drive folder
    in_home "[ -f $dir/settings.json ] && [ -f $dir/state.json ] && grep -q '\"provider\": \"duckdns\"' $dir/settings.json && [ \"\$(stat -c %a $dir/settings.json)\" = 600 ] && [ ! -e $dir/settings.json.tmp ]" \
        || { echo "FAILED: Set up wrote the files in the folders' places"; exit 1; }
    echo "ok: Set up wrote settings.json and state.json in the folders' places (600, no temporary file)"
    # A restore whose settings name another name at DuckDNS than this machine's token was given for.
    drive othername
    in_home "grep -q '\"name\": \"myhome.duckdns.org\"' $dir/private/secret.json && grep -q '\"name\": \"myhome.duckdns.org\"' $dir/settings.json" \
        || { echo "FAILED: the token's record names the name it was given for again"; exit 1; }
    echo "ok: the token's record in private/secret.json names myhome.duckdns.org, the name Set up gave it for"
    # An address template's password, Set up again with another user name beside its ***.
    drive templateuser
    in_home "grep -q 'user=me&pass=made-up-template-password&' $dir/private/secret.json && ! grep -q 'user=other' $dir/private/secret.json" \
        || { echo "FAILED: private/secret.json keeps the template's password with the user name me"; exit 1; }
    echo "ok: private/secret.json keeps the template's password beside the user name me, and no other user name"
    # Forget with the folders there again: it leaves nothing.
    in_home "$folders"
    drive forget
    left=$(in_home "ls -A $dir | wc -l")
    [ "$left" = 0 ] || { echo "FAILED: forget left files: $(in_home "ls -A $dir")"; exit 1; }
    echo "ok: forget leaves nothing, folders in the files' places included: $dir is empty"
    logs=$(docker logs "$home" 2>&1)
    lines=$(printf '%s\n' "$logs" | grep -c '\[ddns\]' || true)
    if printf '%s\n' "$logs" | grep -q 'made-up-'; then
        echo "FAILED: a token is in the home's log"; exit 1
    fi
    if printf '%s\n' "$logs" | grep -q 'garbage-'; then
        echo "FAILED: the home's log quotes the settings file that could not be read"; exit 1
    fi
    why=$(printf '%s\n' "$logs" | grep -o 'settings.json cannot be read ([^)]*)' | head -n 1)
    [ -n "$why" ] || { echo "FAILED: the module's log does not say why the settings cannot be read"; exit 1; }
    echo "ok: the module's log says why the settings could not be read, \"$why\", and quotes nothing of the file"
    [ "$lines" -gt 0 ] || { echo "FAILED: the home's log has no line of the module"; exit 1; }
    echo "ok: no secret in the logs: $lines lines of the module at debug level, none with a token"
    echo "ok: every proof held"
}

case "${1:-}" in
up) up ;;
test) test_ ;;
down) down ;;
*) echo "usage: sh tools/ddns-run/run.sh up|test|down" >&2; exit 2 ;;
esac
