# Making a release

A release has a number of its own, is built under it and offered on a
channel: `1.0.0-dev.1` on `dev`, `1.0.0-beta.1` on `beta`, `1.0.0` on
`stable`. GitHub makes the number, the release and the lists homes read
([CI](ci.md#a-release)). This page is about the build and the lists. Their
format and what a home checks in them are in
[update files](../contracts/update-files.md); the tool is
[`tools/release/`](../../tools/release/).

## One build

| Step | Command | What it makes |
|---|---|---|
| The macOS programs, on a Mac | `sh packaging/macos.sh` | `out/macos/homesm.aarch64` and `homesm.x86_64` ([`packaging/macos.sh`](../../packaging/macos.sh)): linking for macOS needs Apple's SDK, so the builder image cannot make them |
| The packages | `sh packaging/run.sh sh packaging/dist.sh` | `out/dist/`: the Linux archives (x86-64, ARM 64-bit, ARM 32-bit, RISC-V), the Windows archive, the SMHUB package, the Android archives (64-bit and 32-bit ARM) and, with the programs in `out/macos/`, the macOS archives ([running HomeSM](../running.md#what-is-installed)) |
| The app for Android | `HOMESM_ANDROID_SIGNING=none sh packaging/android-server.sh`, then `sh packaging/android-sign.sh <unsigned.apk> <signed.apk>` | `homesm-server-<version>-android.apk`, HomeSM Server: the programs of the two Android archives and the web UI in one app, signed with HomeSM's key for Android, which only the release's job that signs is given ([CI](ci.md#on-a-merge-to-main), [`packaging/android-server.sh`](../../packaging/android-server.sh), [running HomeSM](../running.md#on-an-android-tablet)). `HOMESM_ANDROID_SIGNING=debug` makes a test build with a throwaway key, and a `keystore.properties` file in its place signs with that key |
| The image | `sh packaging/image.sh <the unpacked Linux x86-64 archive>` | the Docker image `homesm-local/homesm:<commit>`, with the very program of the archive and the program of its health check ([`packaging/Dockerfile`](../../packaging/Dockerfile), [`packaging/image-health.rs`](../../packaging/image-health.rs)). A release makes it for x86-64 and ARM 64-bit from its Linux archives instead ([`packaging/Dockerfile.release`](../../packaging/Dockerfile.release), [CI](ci.md)) |

The version is the workspace's (`Cargo.toml`); the build is the commit, which
`packaging/run.sh` gives every build as `HOMESM_COMMIT` and Settings › About
shows. The program's own crate builds it in (`crates/homesm/build.rs`) and
hands it to the core when the program starts, so that a new commit recompiles
that small crate alone, not the core and everything built on it.

Every build of the core holds the list of crawlers a home refuses,
[`contracts/crawlers.txt`](../../contracts/crawlers.txt)
([API](../contracts/api.md#search-engines)): the core's build script
(`crates/homesm-core/build.rs`) copies it into the program, and the build
ends with an error when the file is not there or names no crawler. A build
of the core's crate outside the repository's tree names the list's file in
the variable `HOMESM_CRAWLERS`; there is no way to build a core that
refuses nobody.

Each package says what it is in one word, in the file `installed-as` beside
the program: `archive` in the Linux archives and `smhub` in the SMHUB package
(`packaging/dist.sh`), `image` in the image (`packaging/Dockerfile` and
`packaging/Dockerfile.release`). An SMHUB's program is the RISC-V program of
the Linux archive, and its update is that archive
([running HomeSM](../running.md#updates-of-homesm)).

GitHub runs every step after a merge
([CI](ci.md#on-a-merge-to-main)); a developer's machine runs the same
commands to try them.

## The release tool

GitHub writes the lists of HomeSM's releases by itself ([below](#publishing)).
The tool writes the same documents for the files of a developer's own build and
for the programs of our servers, which take their updates from a place of their
own. It is three programs for Node.js 24, with no packages of their own. Each
prints its options with `--help` and ends with code 1 and one line when it
refuses.

| Program | What it does |
|---|---|
| `release.mjs` | from a folder of built files: `SHA512SUMS`, the release document, and the document of the `dev` channel with one file for each platform |
| `promote.mjs` | offers a release on a later channel: writes the document of `beta` or `stable` for the same files |
| `verify.mjs` | reads a file as a home does and says what it holds |

**What the tool writes, a home reads.** Before a document is written, and when
`verify.mjs` reads a file, the tool makes
[the checks a home makes](../contracts/update-files.md#what-a-reader-checks),
with the same word for each refusal. Both are tested on the contract's refused
cases. The tool writes no field the schema does not have, and nothing at all
when anything is refused.

**Only HomeSM's own repository.** The tool writes and reads no document whose
files are not releases of `https://github.com/homesm/homesm`.
`--place <https address>` names another place the files lie below instead, for
a server's program or for a home that is started with `--updates` and that
address.

A file's platform comes from its name, as `packaging/dist.sh` names it:

| File | Platform |
|---|---|
| `homesm-<version>-linux-x86_64.tar.gz` | `x86_64-linux-musl` |
| `homesm-<version>-linux-aarch64.tar.gz` | `aarch64-linux-musl` |
| `homesm-<version>-linux-armv7.tar.gz` | `armv7-linux-musl` |
| `homesm-<version>-linux-riscv64.tar.gz` | `riscv64-linux-musl` |
| `homesm-<version>-windows-x86_64.zip` | `x86_64-windows` |
| `homesm-<version>-macos-aarch64.tar.gz` | `aarch64-macos` |
| `homesm-<version>-macos-x86_64.tar.gz` | `x86_64-macos` |
| `homesm-<version>-android-aarch64.tar.gz` | `aarch64-android` |
| `homesm-<version>-android-armv7.tar.gz` | `armv7-android` |
| `homesm-server-<version>-android.apk` | `android-app` |

Every other file, the SMHUB package among them, is in `SHA512SUMS` and in the
release document, and in no channel document.

## A release on a developer's PC

For a server of your own, which the home is given with `--updates`. The files
under `out/` are not part of the repository.

```bash
node tools/release/release.mjs --files out/dist --version 1.0.0 --build "$(git rev-parse --short=7 HEAD)" \
  --base-url https://updates.brand.test/releases/1.0.0 --notes https://brand.test/releases/1.0.0 \
  --place https://updates.brand.test

node tools/release/verify.mjs --file out/dist/dev.json --place https://updates.brand.test --channel dev

node tools/release/promote.mjs --from out/dist/dev.json --to stable --out out/dist/stable.json --first \
  --release out/dist/release.json --files out/dist --place https://updates.brand.test
```

A home started with `--updates https://updates.brand.test` takes these files,
and with `--extra-roots` it trusts a certificate authority of your own for them
([running HomeSM](../running.md#updates-of-homesm)). `tools/update-run/run.sh`
shows the whole way in containers. `--updates ""` starts a home that never looks.

## Channels and promotion

| Channel | What it offers |
|---|---|
| `dev` | the newest build of `main`, `1.0.0-dev.2` |
| `beta` | the higher of the newest beta, `1.0.0-beta.2`, and the newest stable release, `1.0.0` |
| `stable` | the newest stable release, `1.0.0` |

`promote.mjs` writes the document of a later channel from the one of an earlier
channel:

- **The same files.** It refuses when the document it starts from and the
  release document disagree about a file's checksum, size or address, or about
  the version or the build. With `--files <folder>` it also reads each file
  again.
- **One time for a build.** `made`, the moment the release was made, is the same
  on every channel. Homes order the builds of one version by it
  ([update files, "Which release is newer"](../contracts/update-files.md#which-release-is-newer)).
  Every release of ours has another number, so this decides between a release
  and a developer's own build of that number.
- **Never an earlier build over a later one.** The program is told what the
  channel offers now: `--current <its channel file>`, or the `--out` file
  when it exists, or `--first` for a channel that offers nothing yet. It
  refuses, with `older`, when that is a higher version, or another build of the
  same version that was not made earlier.

## Publishing

A home reads one of three plain files, by its channel, from this repository's
branch `updates`:

```
https://raw.githubusercontent.com/homesm/homesm/updates/stable.json
```

The last job of
[`release.yml`](../../.github/workflows/release.yml) writes them, right after
the GitHub Release is there ([`.github/updates.mjs`](../../.github/updates.mjs)):
a build on `dev` goes into `dev.json`, a beta into `beta.json`, a stable release
into `beta.json` and `stable.json`. The branch holds these files and nothing
else. The job:

- takes the files, their sizes and their SHA-512 from the release its own run
  has just published;
- takes the release's notes on GitHub as the field `changes`, in plain text,
  for a person to read before an update. GitHub writes them from the titles of
  the pull requests merged since the last release on the same channel, so **the
  title of a pull request is a line people read at home**. One that changes
  nothing for them has the label `internal` and is left out
  ([`.github/release.yml`](../../.github/release.yml)). Notes of more than
  4,000 characters end at a line;
- makes the branch when it is missing;
- never puts a lower number on a list than it has;
- fetches the branch and writes again when another release's job was faster;
- reads each list back as a home does. GitHub gives out an old copy for up to
  five minutes, so this may take that long.

A job that failed is started again on GitHub ("Re-run failed jobs"), at any
time: what is on a list already stays. The job has GitHub's own token for its
run, which may write to this repository and nothing else. The rules of the
repository are what protects the homes that read the lists
([security](security.md#homesms-own-updates)).

The public demo's server reads the lists and takes the files from GitHub like a
home.

## What is built, and what is not

Built and tested on a developer's PC:

- the Linux x86-64 program, and from it the Docker image, which is started and
  asked for its health and its web UI ([running HomeSM](../running.md#in-docker));
- the release tool, with its tests on Node.js 24
  (`node --test "tools/release/test/*.test.mjs"`);
- the program that writes the lists, against a repository in a folder
  (`node --test .github/updates.test.mjs`);
- the home's side, the crate `homesm-lists`, with its tests
  (`cargo test -p homesm-lists`), which read the examples the tool's tests read.

Built and run on an Android tablet: the app HomeSM Server,
`homesm-server-<version>-android.apk`, installed by hand, which ran HomeSM
there as the home's hub ([running HomeSM](../running.md#on-an-android-tablet)).

Built, and not yet started on a machine of their kind (the Linux programs
for ARM 64-bit, ARM 32-bit and RISC-V, and the ARM64 image, have been
started under emulation: they answer `/api/v1/health` and serve the web UI):

- the Linux archives for ARM 64-bit, ARM 32-bit and RISC-V, and the image
  for ARM 64-bit, each with the five subsystems built for its machine.
  The ARM 64-bit build needs `cargo-zigbuild` 0.24.1 or newer in the builder
  image, which drops the linker option `--fix-cortex-a53-843419` that Rust
  passes for this target and zig's linker does not take;
- the Android archives, built with the Android NDK in the builder image, for
  Android 8.0 (API level 26) and newer, as they are run in Termux (the app
  carries the same programs). The core takes the fallbacks of a
  machine that is not Linux there (no Bluetooth, no neighbour table, no
  interface list). They carry the five subsystems, built the same way, which
  reach their radios over the network (an SLZB coordinator, a Z-Wave
  controller at `tcp://`, a Thread radio over TCP), and tssm in its own
  network stack;
- the macOS archives, from the programs `packaging/macos.sh` builds on a Mac.
  They are signed by no Apple developer and not notarised, so macOS stops
  them until the person allows them (the archive's `README.txt`).

`tools/check.sh release` builds the program for every one of these but macOS,
and its dependency check covers macOS and Android too (`deny.toml`).

Not built:

- **The list of components in a release:** `tools/check.sh` writes the
  SBOM into `out/sbom/`, one file for each of the workspace's crates and one
  for the UI, and nothing copies them into `out/dist/`, so no release
  carries them and `SHA512SUMS` and `release.json` name none. As written
  they are more files than a release takes (`.github/release-build.sh`
  takes at most 32).
- **The subsystems on macOS:** zeesm, zwsm, thsm and tssm link against
  Apple's frameworks, so like the core they need a Mac (mtsm links without
  them). None is built, the lock file names no `<name>.macos_aarch64` or
  `<name>.macos_x86_64`, and the macOS archives have no Zigbee, Z-Wave,
  Matter, Thread or Tailscale module.
- **An image for 32-bit ARM:** the shared release builds the image on an
  x86-64 and an ARM64 machine only.
- **The Windows installer,** and HomeSM as a Windows service. The Windows
  archive is a test build.
- **Code signing** of the Windows programs, and signing and notarising the
  macOS programs with an Apple developer account.
- **A release to people:** none has been made.

Written and tested here with stand-ins for GitHub, and not yet run there: the
workflow that builds on a merge, makes a beta and a stable release and writes
the lists ([CI](ci.md)).

## Checking the tool

```bash
sh packaging/run.sh node --test "tools/release/test/*.test.mjs"    # in homesm-build:4, with Node.js 24
sh packaging/run.sh cargo test -p homesm-lists
```

Both read the examples of
[`contracts/examples/updates/`](../../contracts/examples/updates/), the refused
ones among them.
