#!/bin/sh
# HomeSM's calendars against programs that are not HomeSM's, in containers on
# a network of their own:
#
# - Radicale, from its own package (pip), for calsync's CalDAV both ways;
# - nginx, from its official image, serving an iCalendar file with ETags, for
#   calsync's links;
# - the Python caldav library and curl replays of an iPhone's and DAVx5's
#   requests, against HomeSM's CalDAV server (the example server over a store
#   in memory, crates/homesm-dav/examples/memory_server.rs).
#
#   sh tools/calendar-interop/run.sh [radicale|nginx|server|all]
#
# Containers are named "$PREFIX-…" (PREFIX, default homesm-interop) and run
# with --rm; the build cache is HOMESM_TARGET's, as packaging/run.sh uses it.
# Every password is made up here, for this run.
set -eu
here=$(cd "$(dirname "$0")/../.." && pwd -W 2>/dev/null || pwd)
prefix="${PREFIX:-homesm-interop}"
cache="${HOMESM_TARGET:-homesm-target}"
net="$prefix-net"
what="${1:-all}"
password="interop-$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
docker network create "$net" >/dev/null 2>&1 || true

cargo_test() { # crate test-name env...
  crate="$1"; test="$2"; shift 2
  envs=""
  for e in "$@"; do envs="$envs -e $e"; done
  # shellcheck disable=SC2086
  MSYS_NO_PATHCONV=1 docker run --rm --name "$prefix-test-$test" --network "$net" ${MOUNT:-} \
    -v "$here:/src" -v homesm-cargo-registry:/usr/local/cargo/registry -v homesm-cargo-git:/usr/local/cargo/git \
    -v "$cache:/target" $envs -w /src homesm-build:4 \
    cargo test -q -p "$crate" --test "$test" -- --nocapture
}

radicale() {
  docker rm -f "$prefix-radicale" >/dev/null 2>&1 || true
  MSYS_NO_PATHCONV=1 docker run -d --rm --name "$prefix-radicale" --network "$net" python:3-slim sh -c "
    pip install -q radicale >/dev/null 2>&1 && mkdir -p /r && printf 'amy:$password\n' > /r/users &&
    printf '[server]\nhosts = 0.0.0.0:5232\n[auth]\ntype = htpasswd\nhtpasswd_filename = /r/users\nhtpasswd_encryption = plain\n[storage]\nfilesystem_folder = /r/data\n[rights]\ntype = owner_only\n' > /r/config &&
    python -m radicale --config /r/config" >/dev/null
  for _ in $(seq 1 60); do
    if docker logs "$prefix-radicale" 2>&1 | grep -q "Radicale server ready"; then break; fi
    sleep 2
  done
  docker exec "$prefix-radicale" python -c "import radicale, sys; print('Radicale', radicale.VERSION)" || true
  cargo_test homesm-calsync radicale "CALSYNC_RADICALE=http://$prefix-radicale:5232" "CALSYNC_RADICALE_PASSWORD=$password"
  docker stop "$prefix-radicale" >/dev/null 2>&1 || true
}

nginx() {
  docker rm -f "$prefix-nginx" >/dev/null 2>&1 || true
  docker volume create "$prefix-ics" >/dev/null
  MSYS_NO_PATHCONV=1 docker run -d --rm --name "$prefix-nginx" --network "$net"     -v "$prefix-ics:/usr/share/nginx/html" nginx:alpine >/dev/null
  sleep 1
  docker exec "$prefix-nginx" nginx -v
  MOUNT="-v $prefix-ics:/ics" cargo_test homesm-calsync link "CALSYNC_NGINX_DIR=/ics" "CALSYNC_NGINX_URL=http://$prefix-nginx/school.ics"
  echo "nginx's answers to the module:"
  docker logs "$prefix-nginx" 2>&1 | grep 'school.ics' | awk '{print $9}' | sort | uniq -c
  docker stop "$prefix-nginx" >/dev/null 2>&1 || true
  docker volume rm "$prefix-ics" >/dev/null 2>&1 || true
}

server() {
  docker rm -f "$prefix-davsrv" >/dev/null 2>&1 || true
  MSYS_NO_PATHCONV=1 docker run --rm --name "$prefix-build" -v "$here:/src" \
    -v homesm-cargo-registry:/usr/local/cargo/registry -v homesm-cargo-git:/usr/local/cargo/git \
    -v "$cache:/target" -w /src homesm-build:4 cargo build -q -p homesm-dav --example memory_server
  MSYS_NO_PATHCONV=1 docker run -d --rm --name "$prefix-davsrv" --network "$net" -v "$cache:/target:ro" homesm-build:4 \
    /target/debug/examples/memory_server 0.0.0.0:8100 amy-iphone "$password" >/dev/null
  sleep 2
  MSYS_NO_PATHCONV=1 docker run --rm --name "$prefix-pycaldav" --network "$net" -v "$here/tools/calendar-interop:/t:ro" python:3-slim \
    sh -c "pip install -q caldav >/dev/null 2>&1; pip show caldav | head -2; python -I /t/caldav_client.py http://$prefix-davsrv:8100/dav/ amy-iphone $password"
  MSYS_NO_PATHCONV=1 docker run --rm --name "$prefix-replays" --network "$net" -v "$here/tools/calendar-interop:/t:ro" homesm-build:4 \
    sh /t/replays.sh "http://$prefix-davsrv:8100" amy-iphone "$password"
  docker stop "$prefix-davsrv" >/dev/null 2>&1 || true
}

case "$what" in
  radicale) radicale ;;
  nginx) nginx ;;
  server) server ;;
  all) radicale; nginx; server ;;
  *) echo "radicale, nginx, server or all" >&2; exit 2 ;;
esac
