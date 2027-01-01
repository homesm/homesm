#!/bin/sh
# The known advisories of the programs beside HomeSM: RUSTSEC's (vulnerable, unsound or
# unmaintained crates) and yanked versions, in the lock file of every neighbour that is built
# from a checkout of its own. HomeSM's check looks at HomeSM's lock file alone; the subsystems'
# programs go into the same packages. It only reports: nothing here stops a check or a release.
#
#   sh tools/neighbour-advisories.sh                    the neighbours beside this checkout
#   sh tools/neighbour-advisories.sh <checkout> ...     these
#
# Run on the host (Git Bash or a Linux shell), not inside the builder. Each checkout is looked at
# as it lies there, mounted read-only, with the HomeSM tree beside it, which homesm-remote-link's
# Cargo.toml asks for (this one when there is none). `cargo deny` reads the deny.toml here, but for the
# advisories it passes over: their reasons are HomeSM's own program's. The advisories come from
# GitHub and crates.io, so it needs the internet.
#
# A line says "shipped" when the crate is in the module HomeSM's packages take from that checkout
# (the features packaging/module.sh builds, without tests), "elsewhere" when only its own
# program, another feature or its tests have it. Ends with 0 whatever it finds, and with 1 when
# a checkout could not be looked at.
set -eu
native() { (cd "$1" && { pwd -W 2>/dev/null || pwd; }); }
here=$(native "$(dirname "$0")/..")
image="${HOMESM_BUILDER:-homesm-build:4}"
if [ $# -eq 0 ]; then
  for name in zeesm zwsm mtsm thsm tssm homesm-remote-link; do
    if [ -f "$here/../$name/Cargo.toml" ]; then
      set -- "$@" "$here/../$name"
    else
      echo "neighbour-advisories.sh: no $name beside this checkout, left out" >&2
    fi
  done
fi

left=0
for checkout; do
  src=$(native "$checkout")
  name=$(basename "$src")
  homesm="$here"
  [ -f "$src/../homesm/Cargo.toml" ] && homesm=$(native "$src/../homesm")
  features=homesm-module
  [ "$name" = zeesm ] && features=homesm-module,radio-znp,radio-ezsp
  printf '\n== %s (%s)\n' "$name" "$(git -C "$src" log -1 --format='%h %cs' 2>/dev/null || echo 'no commit')"
  # shellcheck disable=SC2016  # the container's shell expands them
  MSYS_NO_PATHCONV=1 docker run --rm --name "homesm-advisories-$name-$$" \
    -v "$here:/here:ro" -v "$homesm:/build/homesm:ro" -v "$src:/build/$name:ro" \
    -v homesm-cargo-registry:/usr/local/cargo/registry \
    -v homesm-cargo-git:/usr/local/cargo/git \
    -e FEATURES="$features" -w "/build/$name" "$image" sh -c '
      awk "/^ignore = \[/ { print \"ignore = []\"; skip = 1 } !skip { print } skip && /^\]/ { skip = 0 }" \
        /here/deny.toml >/tmp/deny.toml
      deny() { cargo deny --locked --format json --config /tmp/deny.toml "$@" check advisories; }
      deny --all-features 2>/tmp/all.json || true
      # A checkout without the feature (homesm-remote-link) ships no module: all of it is "elsewhere".
      deny --no-default-features --features "$FEATURES" --exclude-dev 2>/tmp/module.json || true
      exec node /here/tools/neighbour-advisories.mjs /tmp/all.json /tmp/module.json
    ' || left=1
done
exit $left
