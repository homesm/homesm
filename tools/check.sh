#!/bin/sh
# Checks everything a change must pass, inside the builder image:
#   packaging/run.sh sh tools/check.sh quick    without cross builds, deny and SBOM, while working
#   packaging/run.sh sh tools/check.sh          everything, with the SMHUB build only, in the
#                                               `hub-check` profile (thin link-time optimisation)
#   packaging/run.sh sh tools/check.sh release  everything, with release builds (full link-time
#                                               optimisation) for RISC-V, x86-64, ARM 64-bit,
#                                               ARM 32-bit and Android (64-bit and 32-bit ARM),
#                                               before packages are made or a release is measured
#   packaging/run.sh sh tools/check.sh <part>   `tests`, `builds` or `rest`: one of the three parts
#                                               the whole is made of, which GitHub runs side by
#                                               side on a machine each (.github/check.sh)
# Writes the builds and the SBOM to out/.
set -eu
cd "$(dirname "$0")/.."
quick="${1:-}"
# A step stands in the part it belongs to; without a part named, every one runs.
only=""
case "$quick" in tests | builds | rest) only="$quick" ;; esac
part() { [ -z "$only" ] || [ "$only" = "$1" ]; }

# Each step begins with its title and says at its end how long it took.
title=""
began=$(date +%s)
took() {
  [ -z "$title" ] || echo "-- $(( $(date +%s) - began )) s"
  title=""
}
step() {
  took
  ended
  title="$*"
  began=$(date +%s)
  printf '\n== %s\n' "$title"
}

# Steps that mostly wait, or that use another build folder of cargo's than the step before them,
# run beside the others: `beside <title> <command>`. What such a step writes is kept until it has
# ended and is then shown whole, at the next step or at `ended all`, which waits for every one.
# One that failed ends the check there. On a machine with fewer than 8 cores they run in turn:
# two builds at a time do not fit its memory.
aside=$(mktemp -d)
: >"$aside/running"
beside() {
  if [ "$(nproc 2>/dev/null || echo 1)" -lt 8 ]; then
    step "$1"
    shift
    "$@"
    return
  fi
  what="$1"
  shift
  took
  printf '\n== Started beside the next steps: %s\n' "$what"
  log="$aside/$(date +%s%N)"
  # In a process group of its own (setsid), so that the check can end it with all it started.
  setsid sh -c '
    log="$1"; shift; b=$(date +%s); code=0
    "$@" >"$log" 2>&1 </dev/null || code=$?
    echo "$code $(( $(date +%s) - b ))" >"$log.end"
  ' sh "$log" "$@" &
  echo "$! $log $what" >>"$aside/running"
}
ended() {
  : >"$aside/left"
  while read -r pid log what; do
    [ "${1:-}" = all ] && { wait "$pid" || true; }
    if [ ! -f "$log.end" ] && [ "${1:-}" != all ]; then
      echo "$pid $log $what" >>"$aside/left"
      continue
    fi
    code=1 secs="?"
    [ ! -f "$log.end" ] || read -r code secs <"$log.end"
    printf '\n== %s (ran beside the steps above)\n' "$what"
    cat "$log"
    echo "-- $secs s"
    if [ "$code" -ne 0 ]; then
      echo "Failed with exit code $code: $what" >&2
      exit 1
    fi
  done <"$aside/running"
  mv "$aside/left" "$aside/running"
}
# However the check ends, what still runs beside it ends too.
trap '
  while read -r pid _; do kill -- "-$pid" 2>/dev/null || true; done <"$aside/running"
  rm -rf "$aside"
' EXIT

# Cargo never removes what it no longer uses, so the development builds of a long-used cache
# grow without end. Past 25 GB, the incremental data and the builds untouched for two days go;
# Cargo builds again only what is then missing.
dev="${CARGO_TARGET_DIR:-target}/debug"
if [ -d "$dev" ] && [ "$(du -sk "$dev" | cut -f1)" -gt 26214400 ]; then
  step "Trimming the cache's development builds (over 25 GB)"
  rm -rf "$dev/incremental"
  find "$dev/deps" "$dev/build" -mindepth 1 -maxdepth 1 -mtime +2 -exec rm -rf {} +
  du -sh "$dev"
fi

if part rest; then
step "One version: Cargo.toml, the SMHUB package, its install script"
# The version is written in three places; a release whose places disagree names its files wrongly.
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
package=$(sed -n 's/^Version:[[:space:]]*//p' packaging/smhub/CONTROL/control | head -n 1)
address=$(sed -n 's/^PACKAGE="\(.*\)"$/\1/p' packaging/smhub/install.sh | head -n 1)
revision="${package#"$version"-}"
if [ -z "$version" ] || [ "$package" != "$version-$revision" ] || [ -z "$revision" ] || [ -n "$(printf %s "$revision" | tr -d 0-9)" ]; then
  echo "Cargo.toml has version \"$version\", packaging/smhub/CONTROL/control has Version: \"$package\": it must be that version, \"-\" and the package's revision (a number)" >&2
  exit 1
fi
if [ "${address##*/}" != "homesm_${package}_riscv64.ipk" ]; then
  echo "packaging/smhub/install.sh fetches \"${address##*/}\" (PACKAGE); the SMHUB package of this version is homesm_${package}_riscv64.ipk" >&2
  exit 1
fi
echo "$version; the SMHUB package $package"

step "Names: no old name, no wrong form"
# Two guards over every file git lists (tracked, and new files it does not ignore) but the
# *.pem files, whose PEM blocks stay as they were made. In a worktree, whose .git names a
# folder outside the builder, the files are every file but the folders .gitignore names.
# - The old names, in any case. The patterns are written in pieces, so that this file passes.
#   The one exception is the Gitea address of this repository, in CLAUDE.md
#   only: that exact text is taken out of its lines first, so a second old name still fails.
# - The wrong forms: the brand as a domain that is not ours, the brand domain with the old
#   ending or a placeholder ending, the placeholders with the brand in them, and the paid
#   service under its old word. homesm.sim, a vendor id, passes.
old='s[m]home|h[o]meao|k[o]tanahome'
wrong='(my)?homesm[.](com|si)([^a-z0-9]|$)|home-sm[.](si|example|test)([^a-z0-9]|$)|homesm[.](example|test)([^a-z0-9]|$)|homesm-homes[.](example|test)|homesm-c[l]oud'
exception='smart-home/s''mhome'
names=$(mktemp)
if ! git ls-files -co --exclude-standard -z >"$names" 2>/dev/null; then
  find . \( -path ./.git -o -path ./target -o -path ./out -o -path ./local -o -name node_modules -o -path ./ui/dist \
    -o -path ./tools/ipcbench/out -o -path ./tools/ipcbench/target \) -prune \
    -o -type f ! -name .credentials -print0 | sed -z 's|^\./||' >"$names"
fi
tr '\0' '\n' <"$names" | grep -v -E '\.pem$' | tr '\n' '\0' >"$names.read"
found=$(xargs -0 -r grep -H -I -n -i -E -- "$old" <"$names.read" 2>/dev/null |
  awk -v ex="$exception" -v re="$old" '
    BEGIN { ok["CLAUDE.md"] = 1 }
    {
      file = $0; sub(/:.*/, "", file)
      text = $0; sub(/^[^:]*:[^:]*:/, "", text)
      if (file in ok) while ((at = index(text, ex)) > 0) text = substr(text, 1, at - 1) substr(text, at + length(ex))
      if (tolower(text) ~ re) print "old name: " $0
    }'; xargs -0 -r grep -H -I -n -i -E -- "$wrong" <"$names.read" 2>/dev/null | sed 's/^/wrong form: /')
count=$(tr -cd '\0' <"$names.read" | wc -c)
rm -f "$names" "$names.read"
if [ -n "$found" ]; then
  printf '%s\n' "$found" >&2
  exit 1
fi
echo "No old name and no wrong form in $count files"

step "Texts: no run of spaces between two words in a string literal under crates/*/src"
# A line that goes on without its backslash puts its indentation into the text a person reads.
# Where spaces are meant (a table, a column, YAML in a test), the comment "text-spaces: meant"
# marks the line, or stands just above a literal of several lines.
node --test tools/text-spaces.test.mjs
node tools/text-spaces.mjs

step "Packaging: the tests of the licence texts' tool, of the subsystems' lock tool and its update on GitHub, of the tool that writes a subsystem's homesm-kit/, of the one that moves Remote Link to a commit of HomeSM, of the releases' numbers and build command, of the updates' lists and of the release tool"
# All of them gate every package and release; none needs a package or a build. The
# release tool's tests are named by pattern: a bare "node --test" in tools/release
# would also run the script that writes the contract's refused files.
node --test tools/rust-tests.test.mjs
node --test tools/licences.test.mjs
node --test tools/subsystems.test.mjs
node --test .github/subsystems.test.mjs
node --test tools/module-kit.test.mjs
node --test tools/homesm-commit.test.mjs
node --test .github/release-plan.test.mjs
sh .github/release-build.test.sh
node --test .github/updates.test.mjs
node --test "tools/release/test/*.test.mjs"

step "Rust: format"
cargo fmt --all --check
fi

if part builds; then
if [ "$quick" = release ]; then
  beside "Release builds for the SMHUB (RISC-V), x86-64, ARM 64-bit, ARM 32-bit and Android" nice sh tools/cross-builds.sh release
elif [ "$quick" != quick ]; then
  beside "The SMHUB build (RISC-V), hub-check profile" nice sh tools/cross-builds.sh
fi

step "Rust: lints"
cargo clippy --workspace --all-targets --locked -- -D warnings
fi

if part tests; then
step "Rust: tests"
# Built once, then the test programs side by side (tools/rust-tests.sh): one after another,
# as `cargo test` runs them, they took two thirds of the full check while waiting.
sh tools/rust-tests.sh
fi

if part rest; then
step "Contracts and links"
(cd tools/contracts && npm ci --no-audit --no-fund --silent && node validate.mjs && node links.mjs)

step "Holidays: the tool's tests, and the built-in data being what holidays/ gives"
# With the packages of the step above.
node --test tools/holidays/holidays.test.mjs
node tools/holidays/compile.mjs --check
fi

if part tests; then
# With the program the tests above built, not one compiled for this step alone, and the packages
# of the step "Contracts and links", which this part alone does not have.
[ -z "$only" ] || (cd tools/contracts && npm ci --no-audit --no-fund --silent)
beside "API contract: a core with the simulated module, every answer against openapi.yaml" sh tools/api-contract.sh
fi

if part rest; then
step "UI: types from the API contract"
types=$(sha256sum <ui/src/api/schema.d.ts)
(cd ui && npm ci --no-audit --no-fund --silent && npm run --silent gen:api >/dev/null)
# Against the file as it was, since git does not work in the container for a worktree (its .git
# names a folder outside), and against git's where it does.
if [ "$types" != "$(sha256sum <ui/src/api/schema.d.ts)" ] || { [ -d .git ] && ! git diff --quiet -- ui/src/api/schema.d.ts; }; then
  echo "ui/src/api/schema.d.ts is out of date: run npm run gen:api in ui/ and commit it" >&2
  exit 1
fi

step "UI: tests"
# The app's own modules, loaded by Vite as for `npm run dev` and run under Node's own test
# runner, with a stand-in for the page and for the core's answers (ui/tests/harness.mjs).
(cd ui && npm run --silent test)

step "UI: typecheck, build, size budget"
(cd ui && npm run --silent build)

step "Licence texts: every library built into HomeSM and its web UI has one"
# The file itself is made with the packages (packaging/dist.sh).
sh packaging/licences.sh ui "${CARGO_TARGET_DIR:-target}/licences.txt"
fi

took
ended all
if [ "$quick" = "quick" ]; then
  echo; echo "Quick check passed (no cross builds, dependency check or SBOM)."
  exit 0
fi

if part rest; then
step "Dependencies: licences, advisories, sources"
cargo deny --all-features check
# The npm lock files with the build tools in them: an advisory of high or critical severity.
for d in ui tools/contracts; do
  (cd "$d" && npm audit --audit-level=high)
done

step "SBOM"
mkdir -p out/sbom
cargo cyclonedx --format json --all-features >/dev/null
find crates -name '*.cdx.json' -exec mv {} out/sbom/ \;
(cd ui && npm sbom --sbom-format cyclonedx --omit dev > ../out/sbom/homesm-ui.cdx.json)
ls -l out/sbom
took
fi

echo
if [ -n "$only" ]; then
  echo "The part \"$only\" of the check passed."
else
  echo "All checks passed."
fi
