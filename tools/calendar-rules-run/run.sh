#!/bin/sh
# Calendars in rules, run against the program (drive.mjs says what it shows). Run on the host
# (Git Bash or a Linux shell) from the repository:
#
#   sh tools/calendar-rules-run/run.sh
#
# It builds the program in the builder (packaging/run.sh, with the cache HOMESM_TARGET names)
# and runs drive.mjs in one container of the builder image, named from NAME (calendar-rules-run
# unless it is set) and removed when it ends; the core it starts answers inside it only, on
# 127.0.0.1:18090, with its data in /tmp of the container.
set -eu
here=$(cd "$(dirname "$0")/../.." && pwd -W 2>/dev/null || pwd)
cache="${HOMESM_TARGET:-homesm-target}"
name="${NAME:-calendar-rules-run}"
sh "$here/packaging/run.sh" cargo build --locked -p homesm
MSYS_NO_PATHCONV=1 exec docker run --rm --name "$name" \
  -v "$cache:/target:ro" \
  -v "$here/tools/calendar-rules-run:/run-here:ro" \
  -e TZ=UTC \
  homesm-build:4 node /run-here/drive.mjs /target/debug/homesm /tmp/calendar-rules-run
