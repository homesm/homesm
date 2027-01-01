#!/bin/sh
# The comparison with python-holidays (docs/contracts/holidays.md, "Checks"):
# a job of its own, not part of tools/check.sh, because it fetches a package.
# Needs Node.js 24, the packages of tools/contracts (npm ci there) and Docker.
#
#   sh tools/holidays/oracle.sh
#
# 1. node tools/holidays/oracle.mjs ask: which areas python-holidays is asked
#    for, and as which of its subdivisions;
# 2. in an official Python image, pip installs the pinned python-holidays from
#    tools/holidays/requirements.txt, each file by its SHA-256, and
#    tools/holidays/oracle.py writes the days it gives for 2000 to 2040;
# 3. node tools/holidays/oracle.mjs compare: every difference from the days
#    of holidays/ is named by a line of tools/holidays/allow.json, with its
#    reason and its source, or the job fails.
#
# The report is out/oracle/report.json. Nothing is posted anywhere.
set -eu
cd "$(dirname "$0")/../.."

full() { (cd "$1" && (pwd -W 2>/dev/null || pwd)); }

mkdir -p out/oracle
node tools/holidays/oracle.mjs ask out/oracle/asked.json
MSYS_NO_PATHCONV=1 docker run --rm --name "homesm-holidays-oracle-$$" \
    -v "$(full .):/work:ro" -v "$(full out/oracle):/out" -w /work python:3.13-slim \
    sh -c 'pip install --quiet --disable-pip-version-check --root-user-action=ignore --require-hashes --no-deps -r tools/holidays/requirements.txt && python -I tools/holidays/oracle.py /out/asked.json /out/theirs.json'
node tools/holidays/oracle.mjs compare out/oracle/theirs.json --out out/oracle/report.json
