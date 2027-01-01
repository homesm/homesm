#!/bin/sh
# Writes the licence texts of the libraries built into HomeSM and its web UI, for every machine
# HomeSM is built for, into one file (packaging/licences.py). Run inside the builder image:
#   sh packaging/licences.sh <the web UI's folder, after npm ci> <file>
# Stops, naming each, when a library has no licence text.
set -eu
cd "$(dirname "$0")/.."
. packaging/module-targets.sh
python3 -B packaging/licences.py collect --title HomeSM --package homesm \
    --targets "$MODULE_TARGETS aarch64-apple-darwin x86_64-apple-darwin" --npm "$1" --out "$2"
