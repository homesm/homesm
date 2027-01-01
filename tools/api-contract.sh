#!/bin/sh
# The API contract: a core with the simulated module, every answer held against openapi.yaml
# (tools/contracts/api-check.mjs). For tools/check.sh, inside the builder image, once the tests
# are built and `npm ci` has run in tools/contracts:
#
#   sh tools/api-contract.sh [<program homesm>]
#
# Without an argument it takes the program the tests build (tools/rust-tests.sh): cargo builds it
# with the crates' `testing` features, which add ways in for tests and change no answer. A
# program without them is the whole core compiled once more.
set -eu
cd "$(dirname "$0")/.."
program="${1:-${CARGO_TARGET_DIR:-target}/debug/homesm}"
data=$(mktemp -d)
"$program" core --data "$data" --listen 127.0.0.1:18080 --updates "" 2>"$data/core.log" &
pid=$!
# The core writes its last data while it stops: wait for it, then remove its folder.
stop() {
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  rm -rf "$data" 2>/dev/null || { sleep 1; rm -rf "$data"; }
}
trap stop EXIT
for _ in $(seq 1 50); do
  curl -sf http://127.0.0.1:18080/api/v1/health >/dev/null 2>&1 && break
  sleep 0.2
done
(cd tools/contracts && node api-check.mjs http://127.0.0.1:18080) || { tail -20 "$data/core.log" >&2; exit 1; }
