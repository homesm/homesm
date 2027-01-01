#!/bin/sh
# Writes the holidays files that were seeded from python-holidays again
# (docs/contracts/holidays.md, "Seeded files"): a maintainer runs it after
# moving the pin in tools/holidays/requirements.txt.
#
#   sh tools/holidays/seed.sh [<CC>,<CC>...]
#
# In an official Python image, pip installs the pinned python-holidays, each
# file by its SHA-256; tools/holidays/seed/extract.py reads what its public
# interface gives, and tools/holidays/seed/seed.py writes rules and tables
# into holidays/. A file written or corrected by hand is left as it is: only
# one that is new, or still says in its head that it was seeded, is written.
#
# Afterwards: node tools/holidays/compile.mjs, then sh tools/holidays/oracle.sh.
set -eu
cd "$(dirname "$0")/../.."

full() { (cd "$1" && (pwd -W 2>/dev/null || pwd)); }

mkdir -p out/seed
# shellcheck disable=SC2016  # the container's shell reads $1 and $2
MSYS_NO_PATHCONV=1 docker run --rm --name "homesm-holidays-seed-$$" \
    -v "$(full .):/work:ro" -v "$(full holidays):/holidays" -v "$(full out/seed):/out" -w /work python:3.13-slim \
    sh -c 'pip install --quiet --disable-pip-version-check --root-user-action=ignore --require-hashes --no-deps -r tools/holidays/requirements.txt && export PYTHONDONTWRITEBYTECODE=1 && python -I tools/holidays/seed/extract.py /out $2 && python -I tools/holidays/seed/seed.py /out /holidays "$1" $2' sh "$(date -u +%F)" "${1:-}"
