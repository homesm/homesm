# Checks and releases

How a change to HomeSM is checked and how a release is made: what runs on a
pull request and on a merge to `main`, how a release reaches its channel, how
the subsystems' programs are fixed by a lock file, what the dependency bot
does, and what is left to a person. The workflows are GitHub's, in
[`.github/workflows/`](../../.github/workflows/).
[What is not in place yet](#not-in-place-yet) is listed at the end.

## What holds everywhere

- **The project's own command does the work.** A check is
  [`tools/check.sh`](../../tools/check.sh) and a build is
  [`packaging/dist.sh`](../../packaging/dist.sh), each run in the builder
  image through `packaging/run.sh`. GitHub runs what a developer's machine
  runs: the same command in the same image.
- **Each workflow is a few lines.** It names HomeSM's command and calls a
  workflow that is kept once for the whole organisation, in its `.github`
  repository: `check` and `release`; the subsystems' repositories use a third,
  `module`. Their inputs and permissions are described there, in
  `docs/workflows.md`.
- **Only GitHub's own actions.** The workflows here and the shared ones use
  only actions published by GitHub, each pinned to a commit.
- **One stored secret.** The key the Android app is signed with, which Android
  asks to be the same for every version. It lies in the environment
  `android-signing`, which gives it to runs on `main` alone, and one job reads
  it: a job that builds nothing. Every other job gets only the token
  GitHub makes for that run, which stops working when the run ends. The
  check's token can only read, also for a pull request from a fork, and the
  build command of a release gets no token at all.
- **One commit, a build for each number.** Every release has its own
  [number](#the-numbers), which is part of the program and of its files'
  names, so `1.0.0` is built once more after `1.0.0-beta.2`. It is built
  from the very commit of that beta, by the same command in the same image, and
  nothing in the source is changed for it.
- **Nobody types a number.** The release workflow makes it. A person or an
  agent says what is wanted, a beta, and never which number it gets.

| Workflow | Started by | What it does |
|---|---|---|
| [`check.yml`](../../.github/workflows/check.yml) | a pull request; a push to `main` | runs `tools/check.sh` in the builder image, in three parts on a machine each; on a pull request it also reviews the dependencies the pull request adds |
| [`release.yml`](../../.github/workflows/release.yml) | a check that passed for a push to `main`; a person or an agent who asks for a beta or a stable release | decides what is released next and under which [number](#the-numbers), and tags the commit. Then it builds the macOS programs on a Mac and the Android archives and app in jobs of their own, signs the app, fetches the subsystems' programs, runs `packaging/dist.sh` in the builder image and publishes what `out/dist/` holds. Last, it writes the release into the lists homes read ([publishing](release.md#publishing)) |
| [`subsystems.yml`](../../.github/workflows/subsystems.yml) | the clock, four times a day; a person | opens a pull request with the subsystems' newer versions in `subsystems.lock` ([below](#how-a-subsystems-release-reaches-the-lock-file)) |
| [`holiday-feeds.yml`](../../.github/workflows/holiday-feeds.yml) | the clock, on Mondays at 05:41 UTC; a person | compares the built-in holidays, and the built-in school holidays of Germany, with official feeds |

## On a pull request

1. **The check.** `tools/check.sh` in its full form, the one a change must
   pass on a developer's machine:

   | Step | What fails it |
   |---|---|
   | One version | the version in `Cargo.toml`, in the SMHUB package's `control` file and in its install script disagree ([One version](#one-version)) |
   | Texts | a string literal under `crates/*/src` with four or more spaces (a tab counts as one) between two words, as a line that goes on without its backslash leaves: on one line, across a line end of the source (a statement of SQL keeps its line ends), or where two pieces of a `concat!` meet; `// text-spaces: meant` at the end of a line holds for the literal that ends last before it, and on a line of its own for every literal that begins on the line below (`tools/text-spaces.mjs`) |
   | Names | a name the product no longer carries, or a wrong form of its name or addresses, in any file |
   | Packaging | a test of [the lock file's tool](#the-tool), of its update [on GitHub](#how-a-subsystems-release-reaches-the-lock-file), of [the subsystems' copy](#what-a-subsystem-has-of-homesm), of [the release's build command](#a-release), of [the release tool](release.md#the-release-tool) or of [the program that writes the lists](release.md#publishing) fails |
   | Format, lints, tests | `cargo fmt --check`; `cargo clippy` with warnings as errors; every test of the workspace, its test programs side by side (`tools/rust-tests.sh`); up to three that fail run once more, alone, and one that passes only then is named |
   | Contracts and links | a schema, an example or the catalogue that does not fit; `subsystems.lock` that does not fit its schema; a broken link in a document |
   | Holidays | a country's file in `holidays/` that does not fit the format or its own test vectors; built-in data that is not what the files give; a country in it that is [not in the data](../contracts/holidays.md#what-it-covers); a test of `tools/holidays/` |
   | The API contract | an answer of a core with the simulated module that does not fit `openapi.yaml` |
   | The web UI | generated API types that are out of date; a test of the app's own modules (`ui/tests/`); a type error; a text missing in a language; a part over its [budget](ui.md#budgets-and-checks) |
   | The SMHUB build | the program does not build for RISC-V |
   | Dependencies | `cargo deny`: a known advisory, a licence that is not on the list, a source other than crates.io. `npm audit`: an advisory of high or critical severity in the npm lock file of `ui/` or `tools/contracts/`, the build tools included |
   | SBOM | the list of components cannot be written |

   With 8 processor cores or more, the SMHUB build runs beside the steps from
   the lints on, and the API contract beside the web UI's. What such a step
   writes is shown when it has ended, and one that fails ends the check at the
   next step. Every step says how long it took.

   GitHub's machines have 4 cores, where the steps ran in turn for 37 minutes.
   So each of three machines runs one part, and the slowest decides:
   `tests` (the Rust tests and the API contract), `builds` (the SMHUB build and
   the lints) and `rest` (every other step).
   [`.github/check.sh`](../../.github/check.sh) runs a part there;
   `sh packaging/run.sh sh tools/check.sh <part>` does here. A step of
   `tools/check.sh` that stands in no part runs in all three.

2. **The dependency review.** A pull request that adds a dependency with a
   known vulnerability fails.
3. **Secrets.** GitHub's secret scanning refuses a push in which it
   recognises a key or a token. It is a setting of the organisation, not a
   workflow.

A new push to the pull request stops the run of the push before it. The four
results a merge waits for are named `tests / tests`, `builds / builds`,
`rest / rest` and `rest / dependency review`; `main` takes changes only through
pull requests that have them all.

## On a merge to main

1. **The check runs again**, on the merged commit.
2. **When it has passed, the commit is built and released on `dev`.**
   `release.yml` gives it a [number](#the-numbers), such as
   `1.0.0-dev.1`, puts the tag `v<number>` on it and builds it:

   | From | What is published |
   |---|---|
   | `packaging/macos.sh`, on GitHub's Mac (`macos-15`) | the macOS programs for Apple silicon and Intel, handed to the build: linking for macOS needs Apple's SDK, which the builder image cannot have |
   | [`.github/program-build.sh`](../../.github/program-build.sh), at the same time, once for each target on a machine of its own | the programs for Windows, for Linux on x86-64, ARM 64-bit, ARM 32-bit and RISC-V, and for Android on ARM 64-bit and 32-bit, handed to the jobs that pack them |
   | [`.github/android-build.sh`](../../.github/android-build.sh), on a machine of its own | the Android archives for 64-bit and 32-bit ARM, and from their programs the app HomeSM Server, not signed yet. Android's SDK is the machine's own, and Gradle a pinned image |
   | [`packaging/android-sign.sh`](../../packaging/android-sign.sh), in a job of its own | the signed app, `homesm-server-<version>-android.apk`. It must carry the certificate [`certificate.sha256`](../../packaging/android-server/certificate.sha256) names: signed with another key it would not install over the app people have, so the release stops |
   | `packaging/dist.sh` | the Windows archive; the Linux archives for x86-64, ARM 64-bit, ARM 32-bit and RISC-V; the SMHUB package `homesm_<version>-<revision>_riscv64.ipk` and its `install.sh`; the macOS archives, from the programs of the Mac. HomeSM's own programs are those of the jobs above (`HOMESM_MACOS=required`, `HOMESM_PROGRAMS=required`: without them the build stops). The subsystems' programs in them come from their releases first (`node tools/subsystems.mjs fetch`) ([running HomeSM](../running.md#what-is-installed)) |
   | The shared release | `SHA512SUMS`; build provenance for every file, signed by GitHub for this run of the workflow, with no key of ours; a GitHub Release marked as a pre-release; the image `ghcr.io/homesm/homesm:<tag>` for x86-64 and ARM 64-bit, built on a machine of each from the release's Linux archives ([`packaging/Dockerfile.release`](../../packaging/Dockerfile.release)), with its own provenance, and its tag `dev` moved to it. The release's notes, from the titles of the pull requests merged since the build before |
   | [`.github/updates.mjs`](../../.github/updates.mjs) | the list `dev.json` ([publishing](release.md#publishing)) |

   A check that failed releases nothing, and the check of a pull request
   never does.
3. **One merge at a time.** Merges are built one after the other. Of those
   that wait while one is built only the newest is kept, so `dev` ends at
   the latest merge that passed its check, and a commit in between may have
   no build. It gets none later either: its number would be the higher one,
   for older code. A check started again for a release that failed builds it
   under the number it has; for a commit that is released it builds nothing.

Nothing here signs in to another machine: a home, and a server that follows a
channel, reads the lists and fetches the build itself.

## The numbers

| Channel | Number | Made |
|---|---|---|
| `dev` | `1.0.0-dev.1`, then `-dev.2` | at every merge |
| `beta` | `1.0.0-beta.1`, then `-beta.2` | when somebody asks for a beta |
| `stable` | `1.0.0` | when somebody asks for a stable release |

The tag of a release is `v` and its number.
[`.github/release-plan.mjs`](../../.github/release-plan.mjs) makes the number
and the tag. It reads the version in `Cargo.toml`, which is the version the
work is on its way to, and what GitHub's tags and releases say; it keeps
nothing of its own.

- **They are in order.** `1.0.0-beta.1` is lower than `1.0.0-beta.2`, and
  both are lower than `1.0.0`
  ([which release is newer](../contracts/update-files.md#which-release-is-newer)).
  The SMHUB package has the same number as opkg orders it, `1.0.0~beta.1-1`.
- **A merge after a beta or a stable release is higher than that release.** Once
  `1.0.0` has a beta, or is released, merges are `1.0.1-dev.1`, without a change to
  `Cargo.toml`. A home on `dev` therefore never takes `1.0.0`, which is
  older code, for something newer.
- **No date and no commit is in a number.** They stand beside it: in
  Settings › About, in the API (`System.build`) and on the release.
- **A number is used once.** A release that failed is started again and keeps
  its number, because its tag is there. A tag is never moved or deleted.
- **What works with HomeSM is asked of the version in `Cargo.toml`.** An item
  of the marketplace that needs `1.0.0` installs on `1.0.0-beta.1` too.

One place gives the number to everything that names a file after it:
[`packaging/version.sh`](../../packaging/version.sh), from `HOMESM_VERSION`,
which the release's jobs set, else from `Cargo.toml`. It refuses a number that
does not belong to that version. The program has it from the same variable
(`crates/homesm/build.rs`).

## A release

Somebody asks for a beta or a stable release: under Actions, `release`, "Run
workflow", or:

```sh
gh workflow run release.yml --repo homesm/homesm -f channel=beta
```

```sh
gh workflow run release.yml --repo homesm/homesm -f channel=stable
```

| Asked for | What it is made of |
|---|---|
| `beta` | the newest build on `dev` |
| `stable` | the newest beta that is not stable yet; where none waits, the newest build on `dev`. No beta is needed |
| either, with `-f build=1.0.0-dev.2` | the build of that number, on `dev` or on `beta`, or of that commit |

With `-f dry-run=true` it only says what would happen. A request that cannot be
met fails with the reason:

- the build has no number, so its check did not pass on `main`; or the newest
  beta is not published yet, because it is still being built or its build
  failed;
- the version is released already, or a higher one is out: then `Cargo.toml`
  is raised first;
- the build is older than the last beta of its version: a release takes nothing
  back;
- for a stable release, an open issue carries the label `blocks-release`: the
  reason names it.

**The build** is the same for every number:
[`.github/release-build.sh`](../../.github/release-build.sh) refuses a tag
whose number does not belong to `Cargo.toml`, builds as
[after a merge](#on-a-merge-to-main), and stops when the program does not say
the number it is released under. The commit's check is not run a second time:
it has passed for this very commit. A release that is not stable is marked as a
pre-release on GitHub. A stable one is what homes on `beta` are offered too, and
what the image's tag `beta` names, until the next beta.

**After it,** the version in `Cargo.toml` is raised in a pull request before
the next release, to `1.1.0` for something new or `1.0.1` for repairs alone
([one version](#one-version)).

Anyone can check a download. The sums say that a file is whole:

```sh
sha512sum --check --ignore-missing SHA512SUMS
```

The provenance says where it was published from: by the organisation's
release workflow, from this repository.

```sh
gh attestation verify homesm-1.0.0-linux-x86_64.tar.gz --repo homesm/homesm \
  --signer-workflow homesm/.github/.github/workflows/release.yml
```

The release workflow holds no key of ours but the Android app's and writes no
package index.

## One version

The version is written in three places:

| Place | What it is |
|---|---|
| `version` under `[workspace.package]` in [`Cargo.toml`](../../Cargo.toml) | the version the next release is on its way to; a developer's own build reports it and is named after it |
| `Version` in [`packaging/smhub/CONTROL/control`](../../packaging/smhub/CONTROL/control) | the SMHUB package's: that version, `-`, and the package's revision, a number (`1.0.0-1`) |
| `PACKAGE` in [`packaging/smhub/install.sh`](../../packaging/smhub/install.sh) | the package the install script fetches from its release, by its file name, `homesm_1.0.0-1_riscv64.ipk` |

The first step of `tools/check.sh` fails when they disagree, so a pull
request that changes the version changes all three. A release's number is held
against the same version, and what is published carries that number in each of
them: packaging writes it into the package and the install script.

Two more files carry the number: `version` in `ui/package.json` and
`info.version` in `contracts/api/openapi.yaml`. Nothing that is released
reads either, and the check does not compare them.

## The lock file of the subsystems

The Zigbee, Z-Wave, Matter, Thread and Tailscale modules are programs of
their own, `zeesm`, `zwsm`, `mtsm`, `thsm` and `tssm`, each built from its own
repository and bundled into HomeSM's packages.
[`subsystems.lock`](../../subsystems.lock), at the repository's root, says
exactly which programs a package holds: for each subsystem its repository,
its released version, the commit that was built from, and the SHA-256 of each
program and of the file with its libraries' licence texts. A package holds
these, or it is not built.

A subsystem lives on its own and has [numbers](#the-numbers) of its own, made
by the same rules as HomeSM's: `1.0.0` of HomeSM may hold `0.9.0-beta.1` of
zeesm.

**A package people install takes betas and stable versions.** What a
subsystem merges after one is in no HomeSM package until its next beta or
stable version is released and the lock file names that one. A subsystem that
has had no beta yet can be taken as its newest dev build: its entry says
`dev_until_beta`, and its first beta ends that for good. mtsm, thsm and tssm
are taken so.

### The file

A JSON document, written by a tool and read by people in a pull request. Its
definition is
[`subsystems-lock.schema.json`](../../contracts/schemas/subsystems-lock.schema.json),
with an [example](../../contracts/examples/subsystems/two-subsystems.lock.json);
the contract check holds the example and the file itself against it.

```json
{
  "format": 1,
  "subsystems": {
    "zwsm": {
      "repository": "homesm/zwsm",
      "version": "0.9.0-beta.1",
      "commit": "a938c44010bc96484ef6beca75768a51c1e2869c",
      "profile": "module",
      "programs": {
        "zwsm.exe": { "sha256": "b361d71fbb44ad406442dd345d07e4dad24a0b231e0c37e93e7a7eac44ec4dee" },
        "zwsm.licences": { "sha256": "94cc53a5c048eaf6f97d6b737e79f4b899d079af76c49e3f7adafc26fd02ccb6" },
        "zwsm.riscv64": { "sha256": "e6c38dc8a0f5af8aca22fc4df5c813234bb8dc1f61a14d2ccd36313e75ebe170" },
        "zwsm.x86_64": { "sha256": "ce1a64e51201a1398f3254fc9f3fa296d78150b04a387c7321d0eef170916943" }
      }
    }
  }
}
```

| Field | What it is |
|---|---|
| `format` | `1`. The tool refuses a file with another number |
| `subsystems` | one entry per subsystem, under the short name of its program; 16 at most |
| `repository` | the repository the subsystem lives in, as owner and name on GitHub |
| `dev_until_beta` | `true` for a subsystem that has had no beta yet: packages then take its dev builds. Without it they take betas and stable versions only |
| `version` | the released version the programs are from, as in the release's tag `v<version>`: `0.9.0-beta.1`. An entry without it names a build made from a checkout, which no release holds: `fetch` refuses it, so GitHub builds no package with it |
| `commit` | the commit of that repository the programs were built from: all 40 digits. A shortened commit names a commit only while nothing else begins so, and is refused |
| `profile` | the Cargo profile of the build. Packages people install take only `module`, which an entry without it stands for |
| `programs` | every program of the subsystem that a package bundles, and the [licence texts](#the-licence-texts) of its libraries, under its file name in `out/<name>/`, each with its `sha256` in lower-case hexadecimal; 1 to 12 |

A program's file name says which package it goes into:

| File | Package (`--packages` name) |
|---|---|
| `<name>.x86_64` | the Linux archive for x86-64 and the x86-64 image (`linux`) |
| `<name>.aarch64` | the Linux archive for ARM 64-bit and the ARM64 image (`linux-aarch64`) |
| `<name>.armv7` | the Linux archive for ARM 32-bit (`linux-armv7`) |
| `<name>.riscv64` | the SMHUB package (`smhub`) and the Linux archive for RISC-V (`linux-riscv64`) |
| `<name>.exe` | the Windows archive (`windows`) |
| `<name>.android_aarch64` | the Android archive for ARM 64-bit (`android-aarch64`) |
| `<name>.android_armv7` | the Android archive for ARM 32-bit (`android-armv7`) |
| `<name>.macos_aarch64`, `<name>.macos_x86_64` | the macOS archives, once the subsystems are built on a Mac; no package asks for them yet |
| `<name>.licences` | every package: the licence texts of the subsystem's libraries |

[`packaging/module-targets.sh`](../../packaging/module-targets.sh) gives each
machine's Rust target and program name, and
[`packaging/module.sh`](../../packaging/module.sh) builds every one of them but
macOS's.

Packages people install hold every subsystem: a package for which an entry
names no program is not built. The format has these fields and no other, and
both the tool and the contract check refuse a file with one more: a new field
is added to the schema and to the tool first. The format number changes when
a reader of format 1 would misread the file.

### The tool

[`tools/subsystems.mjs`](../../tools/subsystems.mjs) needs Node.js and no
package.

| Command | What it does |
|---|---|
| `node tools/subsystems.mjs check [<name> ...]` | proves that the programs in `out/<name>/` are the ones the lock file names: every program it names is there with the SHA-256 it gives, and no other program is. Without names it looks at every subsystem of the file. It lists every mismatch and ends with status 1 when there is one |
| `node tools/subsystems.mjs check --packages <list> [<name> ...]` | the same, and what packages people install need on top: every subsystem names a program for each package of the list (`windows`, `linux`, `linux-aarch64`, `linux-armv7`, `linux-riscv64`, `smhub`, `android-aarch64`, `android-armv7`, separated by commas), none was built in another profile than `module`, and none is a dev build unless its entry says `dev_until_beta` |
| `node tools/subsystems.mjs check --allow-absent [<name> ...]` | as the first, except that a subsystem with no program in `out/` at all is left out. One that is there, whole or in part, must match |
| `node tools/subsystems.mjs fetch [<name> ...]` | puts the programs the lock file names into `out/<name>/`, each from the release `v<version>` of its subsystem on GitHub, and proves each against the SHA-256 the lock file gives. What was there before is replaced only when all of a subsystem's programs are there and right. When an entry it is to fetch names no version, it fetches nothing |
| `node tools/subsystems.mjs fetch --version <version> <name>` | the same from another version, such as `0.9.1-dev.3`, all its programs, proved against the `SHA512SUMS` published with them (files that begin with `<name>-<version>-` are the subsystem for use on its own, and are left out): what `update` then writes into the lock file. With `--commit <commit>` too, the version must have been built from that commit |
| `node tools/subsystems.mjs update <name>` | rewrites one entry from `out/<name>/`: the version, the commit and the profile from `SOURCE`, which names a version only when it is a release's, and the SHA-256 of every program there, worked out from the file and compared with `SHA256SUMS`. A beta or a stable version takes `dev_until_beta` away. It refuses a build whose records and programs disagree, and a `SOURCE` with a shortened commit. A subsystem the file has no entry for is given its repository after its name: `update <name> <owner>/<repository>` |

`node --test tools/subsystems.test.mjs` runs the tool's tests; the project's
check runs them.

### How packaging uses it

`packaging/dist.sh` runs `check --packages` for the five subsystems and the
packages it is about to build, before it builds anything, and stops on a
mismatch. A package people install therefore holds, of every subsystem,
exactly the program that was recorded when its entry was written: none left
over from an earlier build, none the file does not name, none missing, and
none built in a profile for tests.

An entry is as true as the records of the build it was written from.
`packaging/module.sh` removes the programs and records of an earlier build
first and writes `SOURCE` and `SHA256SUMS` last, so the programs and the
commit of an entry come from one run. It builds the checkout as it lies
there, and nothing proves that the checkout had no change that was not
committed: that proof comes with the subsystems' own releases, which GitHub
builds from a merge.

A test package is asked for by name:

```bash
sh packaging/run.sh env HOMESM_SUBSYSTEMS=optional sh packaging/dist.sh
```

It leaves out the subsystems that have no program in `out/` at all; those
that are there must still match the lock file, for whichever packages and in
whatever profile they were built. A release is never built this way.

### The licence texts

Many libraries ask that their copyright notice and licence text go along with
a program built from them. Every package and the image hold them in one file,
`THIRD-PARTY-LICENCES.txt`, beside `LICENSE`, `NOTICE` and the subsystems'
licence, `LICENSES/GPL-3.0.txt`.

[`packaging/licences.py`](../../packaging/licences.py) collects them from what
a program is built of: the crates Cargo takes for any of the machines, without
those that only build or test it; the web UI's packages that are not for
development; and what Rust, zig and the C library add to every program. A text
several libraries share is in the file once, and a library that offers a
choice with Apache-2.0 in it is used under Apache-2.0.

- HomeSM's own are collected when its packages are built.
- A subsystem's are collected by its build, `packaging/module.sh`, into
  `<name>.licences`, which its release publishes and the lock file names.
- `packaging/dist.sh` makes one file of the six.
- The phone app's link library has its own, which `packaging/android-link.sh`
  writes beside it and the app's build takes into the app.

A library without a licence text stops the build, and `tools/check.sh` for
HomeSM's own. Its project's repository has the text: it goes into
`packaging/licences/<name>.txt`.

### How a subsystem's release reaches the lock file

1. After every merge whose check passed, the subsystem's own repository builds
   its program for every machine and releases them under the next number,
   `0.9.0-dev.1`. When somebody asks for a beta it does the same as
   `0.9.0-beta.1`, and for a stable release as `0.9.0`. With them come their
   `SHA512SUMS`, their `SOURCE` and their build provenance. The build is
   the organisation's shared workflow `module`, which takes nothing from this
   repository: what the subsystem needs of it is
   [in its own](#what-a-subsystem-has-of-homesm).
2. [`subsystems.yml`](../../.github/workflows/subsystems.yml) looks four times
   a day, and when a person starts it, for a version newer than the lock file
   names ([`.github/subsystems.mjs`](../../.github/subsystems.mjs)): the
   subsystem's newest beta or stable version, or its newest dev build while
   the entry says `dev_until_beta` and there is neither. It takes one only
   when its tag names a commit on the subsystem's `main`, every program is
   the one its `SHA512SUMS` names, and the provenance of each says that the
   shared release workflow built it from that repository. An entry without a
   version gives way to the newest version, whatever its commit. It writes the new entries and opens one pull
   request, from the branch `subsystems`, that lists the commits they bring;
   while that one is open, later versions are added to it. A version it
   refuses is said, the entry stays as it was, and the run fails.
3. A person reads the pull request, lets its check run (GitHub holds the check
   of a pull request that a workflow opened until someone with write access
   presses "Approve and run") and merges it.
4. The merge is released on `dev`, with the new programs in its packages.

`node --test .github/subsystems.test.mjs` tests the second step against
stand-ins for GitHub; the project's check runs it.

### Trying a subsystem before its release

A dev build is fetched from GitHub by its number, and `update` writes it into
the lock file of the tree it is tried in:

```bash
node tools/subsystems.mjs fetch --version 0.9.1-dev.3 <name> && node tools/subsystems.mjs update <name>
```

A developer who changes a subsystem builds its programs from its checkout,
with its own copy of the build:

```bash
sh ../zwsm/homesm-kit/packaging/module.sh out/zwsm && node tools/subsystems.mjs update zwsm
```

Every machine takes long; `riscv64gc-unknown-linux-musl` after the folder builds
the SMHUB's alone. [`packaging/module.sh`](../../packaging/module.sh) says what
else it takes. The entry then names the checkout's commit and no version.
Packages people install refuse it, and a dev build unless the entry says
`dev_until_beta`, so the change to the lock file that is merged is the one
`subsystems.yml` opens.

The programs are not kept in the repository. `node tools/subsystems.mjs fetch`
gets the ones the lock file names from their releases, in any tree.

## What a subsystem has of HomeSM

A subsystem is built, checked and released without this repository. What it needs
of it is a copy in its folder `homesm-kit/`: the crates its module links
(`homesm-modkit`, `homesm-protocol`, `homesm-base` and those they need), the
builder image, and the build of a module with the licence texts. One command
writes the folder anew, in every checkout it is given:

```sh
node tools/module-kit.mjs ../zeesm ../zwsm ../mtsm ../thsm ../tssm
```

A subsystem takes it when it needs something newer of HomeSM, and when the
compiler or a contract here has changed; nothing else makes it. The change is
checked by the subsystem's own check and merged there. `--check` before the
checkouts only says which differ. Nothing in the folder is edited by hand.
[`tools/module-kit.mjs`](../../tools/module-kit.mjs) needs Node.js.

## Moving Remote Link to a commit of HomeSM

`homesm-remote-link`, a private service, is built with HomeSM's source at the
commit its file `homesm-commit` names. This moves it to the newest commit of
`main` on GitHub, or with `--commit <40 digits>` to another one that GitHub has:

```sh
node tools/homesm-commit.mjs ../homesm-remote-link
```

`homesm-module-template` keeps copies of a few of HomeSM's files instead, with
the commit they are from: `sh tools/pin.sh` there takes them again.

## The dependency bot

[`.github/dependabot.yml`](../../.github/dependabot.yml) has GitHub's
dependency bot open one pull request a week for each kind of dependency, with
that kind's updates together:

| Kind | Where |
|---|---|
| Rust crates | `Cargo.toml` and `Cargo.lock` at the root |
| npm packages of the web UI | `ui/` |
| npm packages of the contract checks | `tools/contracts/` |
| Actions | `.github/workflows/`; the shared workflows are called at `@main` and need no update |
| Base images | the Dockerfiles in `packaging/`: the Alpine image of `Dockerfile` and `Dockerfile.release`, named by its digest. The Rust images are left alone |

A security fix does not wait for the week: it is opened when its advisory is
published. Each pull request runs the check like any other, and merges when
the check passes.

The bot is paused: every block has `open-pull-requests-limit: 0`, so it opens
no pull request of version updates. A block is turned on by raising its limit.

What the bot does not move changes by hand:

- **The Rust compiler.** The builder image's base image, `rust-toolchain.toml`
  and the image's tag change together, and then the subsystems
  ([dependencies](dependencies.md#tools-never-on-a-machine-that-runs-homesm)).
- **The builder's tools.** zig, `cargo-zigbuild`, `cargo-deny`,
  `cargo-cyclonedx`, the Android NDK (its version and SHA-256) and the major
  version of Node.js are build arguments of
  [`packaging/Dockerfile.build`](../../packaging/Dockerfile.build), which the
  bot does not read.
- **actionlint.** Its image is pinned in `.github/check-workflows.sh`.
- **The measuring tool.** `tools/ipcbench` is a Cargo workspace of its own
  that no package holds; the bot does not watch it.
- **The subsystems.** They move through `subsystems.lock`.
  [`tools/neighbour-advisories.sh`](../../tools/neighbour-advisories.sh), run
  by hand on the host, lists the known advisories and yanked versions in the
  lock files of their checkouts, and says which are in the programs HomeSM
  ships. It reports and stops nothing.

The bot writes no document. [The dependencies page](dependencies.md) names
the versions of the web UI's packages and of the tools; when a pull request
of the bot changes one of those, a person corrects the page in that pull
request before it merges.

## What a person does

Who does what once every part is in place; the parts that wait are in the
next section.

| Trigger | What happens by itself | What a person does |
|---|---|---|
| A pull request | The check and the dependency review run, and a push with a secret is refused. Nothing merges with a failed check | Reviews and merges |
| A merge to `main` | The check runs again; the commit is built once, published on `dev` and listed there | Gives the pull request a title people understand at home, or the label `internal` ([publishing](release.md#publishing)) |
| A merge in a subsystem | Its check runs, and its programs are built and published as a dev build. HomeSM takes none, except of a subsystem that has had no beta yet | Nothing |
| A subsystem's beta or stable version | The number is made, the programs are built and published, and a workflow here opens the change to `subsystems.lock` within six hours | Asks for it in the subsystem's repository. Presses "Approve and run" for the check of the change here, reads it and merges |
| A beta of HomeSM | The number is made, the commit of the newest build on `dev` is built under it and published on `beta` | Asks for it: "Run workflow", or the command [above](#a-release) |
| A stable release of HomeSM | The number is made, the commit of the newest beta, or of the newest build on `dev`, is built under it and published on `stable` and `beta` | Asks for it, the same way. To hold it back, puts the label `blocks-release` on an open issue. Afterwards raises the version in `Cargo.toml` |
| A dependency update | The bot opens it, weekly or at once for a security fix; the check runs; it merges when the check passes | Nothing, unless it changes a version the dependencies page names: then corrects the page in the pull request |

## Set up once on GitHub

By the owner of the organisation, in this order, because each step needs the
ones before it. What is published comes first and what points at it last, so
the website never shows a download or a demo that is not there:

| Steps | What stands afterwards |
|---|---|
| 1 and 2 | The account and the organisation are ready for public repositories |
| 3 to 7 | The subsystems and HomeSM are on GitHub, and every merge is released on `dev` |
| 8 and 9 | The marketplace's list, the template for modules, the website's and Remote Link's source |
| 10 | The servers: the website behind its password, Remote Link, the demo |
| 11 and 12 | HomeSM's first stable release, then the website open to everyone |

1. **The account and the organisation.** In the settings of every account that
   merges, under Emails, "Keep my email addresses private" is on. *For:* GitHub
   writes the account's address into the commit of every merge made there, and
   into the one it makes to try a pull request that is only open. In the
   organisation's settings, under Actions, General, Actions may run in every
   repository this list names.
2. **How each repository is pushed the first time.** What its texts say of
   itself and the others is true from that moment: none says that a repository
   is private or not on GitHub when it is public there. The push is one commit
   that holds the state of `main`, without the history before it. It is made
   from what git holds, not from the files on disk: a PC with Windows does not
   keep which files may be run, and the hub's package needs it.

   ```sh
   git push https://github.com/homesm/<name>.git "$(git commit-tree -m '<title>' 'main^{tree}'):refs/heads/main"
   ```

   Work goes on from the `main` on GitHub. In each public repository the
   dependency graph is then switched on, without which the dependency review
   fails every pull request:

   ```sh
   gh api -X PUT repos/homesm/<name>/vulnerability-alerts
   ```

3. **The shared workflows and the five subsystems are pushed,** public:
   `.github` first, whose workflows the others call, then `zeesm`, `zwsm`,
   `mtsm`, `thsm` and `tssm`. A public repository gets GitHub's machines and
   build provenance without a paid plan. None of them needs HomeSM. The push
   to `main` starts a subsystem's check, and the check its first build. In each,
   a rule keeps the tags `v*` from being moved or deleted. Once their first dev
   builds are published, the first betas of `zeesm` and `zwsm` are asked for:
   "Run workflow" of `release`.
4. **HomeSM is pushed,** public, with a lock file that names those versions
   ([how one is taken](#trying-a-subsystem-before-its-release)). From then on the
   workflow `subsystems` moves it.
5. **Settings of HomeSM's repository:** `main` and the tags protected as
   [below](#the-settings-of-the-repository) says; under Actions,
   General, "Allow GitHub Actions to create and approve pull requests" is on
   (the organisation's setting of the same name first). *For:* the workflow
   `subsystems` opens a pull request. In every public repository, two more:
   under Advanced Security, "Private vulnerability reporting"; under
   Moderation options, "Reported content", for all users. *For:* they are the
   only ways `SECURITY.md` and the code of conduct name.
6. **The environment `android-signing`:** deployment branches "Selected
   branches", `main` alone, and two secrets, set from the folder that holds
   the app's key:

   ```sh
   gh secret set ANDROID_KEYSTORE_PROPERTIES --repo homesm/homesm --env android-signing < keystore.properties
   ```

   ```sh
   base64 -w0 keystore.jks | gh secret set ANDROID_KEYSTORE --repo homesm/homesm --env android-signing
   ```

   GitHub shows a secret to nobody, so the folder stays the only copy that can
   be read: it is kept offline, in two places. Without the key no later
   version installs over the app.
7. **Builds are switched on:** the repository variable `RELEASE_ON_DEV` is set
   to `true`. The next merge is built, released on `dev` and offered to homes.
   After that first release the image is looked at: while
   `docker pull ghcr.io/homesm/homesm:dev` asks for a sign-in, the package is
   private. The owner first ticks **Public** under **Package creation** in the
   organisation's settings, Packages, without which GitHub greys the choice
   out, and then makes the package public in the package's own settings.
   GitHub has no command for either.
8. **The marketplace and the template are pushed,** public:
   `homesm-marketplace`, with the settings its `REVIEWING.md` lists, and
   `homesm-module-template`, after `sh tools/pin.sh`. The marketplace's first
   push publishes the list that homes and the website read.
9. **The website and Remote Link are pushed:** `homesm-website` public,
   `homesm-remote-link` private, [moved](#moving-remote-link-to-a-commit-of-homesm)
   to HomeSM's first commit there. Neither publishes anything yet. The website's
   job waits for its variable `DEPLOY_ON`, and Remote Link's release stops at
   the missing keys of step 10.
10. **The servers,** from a PC, as `docs/deploy-from-pc.md` of `homesm-infra`
    says: the website behind its password, Remote Link, the relay, the demo.
    The demo's server fetches HomeSM from the releases of step 7 and follows
    `dev` by itself from then on. The public keys of production's service root,
    made there, are merged into
    [`contracts/keys/`](../../contracts/keys/service-root-keys.json) before
    step 11: a HomeSM built without them cannot use Remote Link. Remote Link is
    then [moved to that commit](#moving-remote-link-to-a-commit-of-homesm), and the
    jobs of both repositories are switched on, as their `docs/deploy.md` and `docs/release.md` say.
11. **HomeSM's first beta, then its first stable release,** each asked for
    ([a release](#a-release)). The website offers stable releases alone.
12. **The website opens.** It reads the version, the files and their checksums
    from the list of stable releases each time it is built, so no address is
    changed by hand, for this release or a later one. Three switches are turned
    once: in its `site/data/site.json`, `release.published` `true` shows the
    downloads and `demo.status` `available` opens the demo; then `preview_gate`
    `false` in the values of `homesm-infra` takes the password away.

From then on the website follows by itself: its workflow `new-release` reads the
list twice an hour and publishes the site anew when a stable release is out.

## The settings of the repository

What no file here can set:

- `main` is protected: changes only by pull request, the four results required,
  no force push.
- A rule for tags: `v*` is never moved or deleted. GitHub offers no rule that
  only its Actions make such a tag: whoever may push to the repository could
  make one, and a release of it only through the workflow.
- Secret scanning with push protection, and the dependency bot's security
  updates.
- The labels `blocks-release` and `internal`.
- Merging by itself when the check passes, for the bots' pull requests.
- The environment `android-signing` and the repository variable
  `RELEASE_ON_DEV` ([above](#set-up-once-on-github)). `release.yml` tags and
  builds a merge only while the variable is `true`, so without it a merge
  leaves no tag without a release.

## Not in place yet

- **A test of the bundled programs.** Packaging proves that a package holds
  the programs the lock file names. Nothing here starts them: the tests of a
  subsystem with the core, against a simulated radio or network, are in that
  subsystem's own repository.
- **The version's pull request.** No bot opens one: a person or an agent
  raises the version in its three places after a stable release.
- **Removing old builds.** Every merge leaves a tag `v<number>` and a
  pre-release with its files. Nothing removes them.
- **The module kit on crates.io.** A release does not publish `homesm-base`,
  `homesm-protocol` and `homesm-modkit`; the subsystems hold
  [copies](#what-a-subsystem-has-of-homesm).

## The holidays' weekly check

[`holiday-feeds.yml`](../../.github/workflows/holiday-feeds.yml) runs once a
week and by hand: it fetches GOV.UK's bank holidays and OPM's federal
holidays and compares them with the holidays built into the program, and
the KMK's calendars of the 16 German states' school holidays with the
built-in ones (`crates/homesm-holidays/tests/feeds.rs`, a test passed over
without the feeds). A difference fails the run, which tells the maintainers;
it posts nothing anywhere ([holidays](../contracts/holidays.md#checks)). A
person then [corrects the country's file](../contracts/holidays.md#correcting-a-countrys-holidays)
or [builds the school holidays again](../contracts/holidays.md#refreshing-the-school-holidays).

## Checking the workflow files

```sh
sh .github/check-workflows.sh <a checkout of the .github repository>
```

[`.github/check-workflows.sh`](../../.github/check-workflows.sh) is run by
hand, before a change to a workflow or to a script beside it is committed.
The project's check does not run it: it needs Docker, and the check runs
inside the builder. It runs actionlint and shellcheck in Docker from the
image `rhysd/actionlint:1.7.12`, so it gives the same answer from Git Bash on
Windows and on Linux. It checks three things:

1. The workflows of this repository as they are, with shellcheck for the
   scripts written inside them.
2. The scripts beside the workflows, `.github/*.sh`, with shellcheck. A
   command handed to a shared workflow as an input is text to actionlint,
   which is why the release's build command is a script of its own. The check's
   command is one too.
3. The same workflows against the shared ones they call. actionlint reads
   one repository and cannot see the shared workflows in another, so the
   script copies both into one folder, each call pointing at the copy beside
   it. Only this pass notices an input that the shared workflow does not
   have. Without the checkout it is left out, and the script says so.

A container is named `homesm-workflows-actionlint-<process id>` or
`homesm-workflows-shellcheck-<process id>` and removed when it ends;
`CHECK_PREFIX` sets another prefix on a machine that shares its Docker.

[`.github/release-build.test.sh`](../../.github/release-build.test.sh) tests
the release's build command and `packaging/version.sh`, with a stand-in for
the builder. The project's check runs it; by itself it is
`sh packaging/run.sh sh .github/release-build.test.sh`.
[`.github/release-plan.test.mjs`](../../.github/release-plan.test.mjs) takes a
version from its first merge to stable, with a beta and without, on a GitHub in memory, and tries what is
refused; the check runs it too.
[`.github/updates.test.mjs`](../../.github/updates.test.mjs) tests the program
that writes the lists against a repository in a folder; the check runs it too.
