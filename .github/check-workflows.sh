#!/bin/sh
# Checks the workflows in .github/workflows with actionlint, and the scripts
# inside them and beside them (.github/*.sh, among them the release's build
# command) with shellcheck:
#   sh .github/check-workflows.sh [<a checkout of the organisation's .github repository>]
# It is run by hand, before a change to a workflow or to one of those scripts
# is committed: the project's check does not run it, because it needs Docker
# and the check runs inside the builder.
#
# actionlint reads one repository. The workflows here call the organisation's
# shared workflows, which live in another, so on their own it cannot tell
# whether an input they pass exists there. Given a checkout of that
# repository, the calls are checked a second time against the shared
# workflows: both are copied into one folder, each call pointing at the copy
# beside it.
#
# actionlint and shellcheck run in Docker, from one image pinned by version,
# so the check is the same from Git Bash on Windows and on Linux. A container
# is named <prefix>actionlint-<process id> or <prefix>shellcheck-<process id>
# and removed when it ends; CHECK_PREFIX changes the prefix on a machine that
# shares its Docker.
# docs/development/ci.md, "Checking the workflow files"
set -eu
cd "$(dirname "$0")/.."

ACTIONLINT=rhysd/actionlint:1.7.12
# How a workflow here names a shared one: <call><name>.yml@main
call="uses: homesm/.github/.github/workflows/"
prefix="${CHECK_PREFIX:-homesm-workflows-}"
shared="${1:-}"

if ! command -v docker >/dev/null 2>&1; then
    echo "check-workflows.sh: Docker is needed and was not found" >&2
    exit 1
fi

# The path Docker mounts: on Windows the drive form, elsewhere the usual one.
mountable() { (cd "$1" && { pwd -W 2>/dev/null || pwd; }); }

# lint <folder>: every workflow of the repository in that folder.
lint() {
    MSYS_NO_PATHCONV=1 docker run --rm --name "${prefix}actionlint-$$" \
        -v "$(mountable "$1"):/repo:ro" -w /repo "$ACTIONLINT" -color
}

printf '== actionlint: the workflows of this repository\n'
lint .
printf 'No problem found.\n'

# A command handed to a shared workflow as an input is text to actionlint; a
# script of its own is checked here.
printf '\n== shellcheck: the scripts in .github\n'
# shellcheck disable=SC2046  # one word per script; their names have no spaces
MSYS_NO_PATHCONV=1 docker run --rm --name "${prefix}shellcheck-$$" --entrypoint shellcheck \
    -v "$(mountable .):/repo:ro" -w /repo "$ACTIONLINT" $(ls .github/*.sh)
printf 'No problem found.\n'

if [ -z "$shared" ]; then
    printf '\nNot checked: the inputs passed to the shared workflows. Name a checkout of the .github repository to check them too.\n'
    exit 0
fi
if [ ! -d "$shared/.github/workflows" ]; then
    echo "check-workflows.sh: $shared has no .github/workflows" >&2
    exit 1
fi

# One folder that actionlint takes for a repository (it looks for .git), with
# the workflows of this one and the shared ones they call beside them.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/.git" "$tmp/.github/workflows"
for file in .github/workflows/*.yml; do
    sed "s|$call\\([A-Za-z0-9_-]*\\)\\.yml@main\$|uses: ./.github/workflows/shared-\\1.yml|" "$file" > "$tmp/$file"
    if grep -n "$call" "$tmp/$file" >&2; then
        echo "check-workflows.sh: $file calls a shared workflow in a form this check does not know; a call ends in <name>.yml@main" >&2
        exit 1
    fi
done
names=$(sed -n "s|.*$call\\([A-Za-z0-9_-]*\\)\\.yml@main\$|\\1|p" .github/workflows/*.yml | LC_ALL=C sort -u)
for name in $names; do
    if [ ! -f "$shared/.github/workflows/$name.yml" ]; then
        echo "check-workflows.sh: a workflow here calls the shared workflow $name, which $shared does not have" >&2
        exit 1
    fi
    cp "$shared/.github/workflows/$name.yml" "$tmp/.github/workflows/shared-$name.yml"
done

printf '\n== actionlint: the calls against the shared workflows in %s:' "$shared"
# shellcheck disable=SC2086  # one word per name
printf ' %s' $names
printf '\n'
lint "$tmp"
printf 'No problem found.\n'
