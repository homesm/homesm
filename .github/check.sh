#!/bin/sh
# One part of the project's check, for .github/workflows/check.yml, on a machine of GitHub's:
#   sh .github/check.sh tests | builds | rest
# The builder image is built, then tools/check.sh runs that part in it. The three parts together
# are the whole check; one after another they took twice as long as the longest of them.
set -eu
case "${1:-}" in
  tests | builds | rest) ;;
  *)
    echo "check.sh: say tests, builds or rest" >&2
    exit 2
    ;;
esac
cd "$(dirname "$0")/.."
sh packaging/build-image.sh
# run.sh asks for 24 build jobs unless told otherwise; a runner gets as many as it has processors.
# In the builder the check runs as root on a checkout that belongs to the runner's user, so git
# there is told to trust it: without that, the step that compares the UI's generated API types
# cannot read the repository and fails.
CARGO_BUILD_JOBS="$(nproc)" sh packaging/run.sh \
  sh -c 'git config --global --add safe.directory /src && sh tools/check.sh "$1"' sh "$1"
