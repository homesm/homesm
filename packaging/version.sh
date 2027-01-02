#!/bin/sh
# Prints the number of the build that is being made, for everything that names a file or a
# package after it:
#   sh packaging/version.sh            1.0.0-beta.1
#   sh packaging/version.sh package    1.0.0~beta.1-1, the SMHUB package's
#
# A release's jobs give the number in HOMESM_VERSION (.github/release-plan.mjs makes it, nobody
# types one). Without it the number is the version in Cargo.toml: a developer's own build.
#
#   1.0.0-dev.1    a merge
#   1.0.0-beta.1   a beta
#   1.0.0          stable
#
# The number belongs to the version in Cargo.toml and is refused otherwise. A merge's may be of
# the next patch, 1.0.1 for 1.0.0: once 1.0.0 has a beta, merges come after it.
# docs/development/ci.md, "The numbers"
set -eu
cd "$(dirname "$0")/.."
source=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
number="${HOMESM_VERSION:-$source}"
if [ "$number" != "$source" ]; then
    next="${source%.*}.$((${source##*.} + 1))"
    stage="${number#*-}"
    good=""
    case "$stage" in
        beta.*) [ "${number%%-*}" = "$source" ] && good=1 ;;
        dev.*) if [ "${number%%-*}" = "$source" ] || [ "${number%%-*}" = "$next" ]; then good=1; fi ;;
    esac
    case "${stage#*.}" in "" | 0* | *[!0-9]*) good="" ;; esac
    if [ -z "$good" ]; then
        echo "version.sh: HOMESM_VERSION is \"$number\"; with version $source in Cargo.toml it is $source, $source-beta.<n>, $source-dev.<n> or $next-dev.<n>" >&2
        exit 1
    fi
fi
case "${1:-}" in
    "") echo "$number" ;;
    package)
        # opkg takes what follows the last "-" for the package's revision and sorts "~" before
        # everything, so a beta is 1.0.0~beta.1-1, lower than 1.0.0-1.
        written=$(sed -n 's/^Version:[[:space:]]*//p' packaging/smhub/CONTROL/control | head -n 1)
        echo "$(echo "$number" | sed 's/-/~/')-${written##*-}"
        ;;
    *) echo "version.sh: \"$1\" is not package" >&2; exit 1 ;;
esac
