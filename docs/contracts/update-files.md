# Update files

What a home reads to know whether there is a newer HomeSM: the **channel
documents**, one for each channel, which say which release the channel offers
and name every file of it with its address, its length and its SHA-512. They
are plain JSON files, served over HTTPS.

What protects an update is where it comes from and that it arrives whole:

- the channel document is read from one address, over HTTPS;
- a home takes files only from the releases of HomeSM's one repository on
  GitHub, `https://github.com/homesm/homesm/releases/download/`. That address
  is a constant of the program. A document that names anything else is refused
  whole, whoever served it;
- a file is installed only with the SHA-512 and the length the document names.

So whoever serves the channel documents cannot make a home install a file from
elsewhere, and whoever can change that repository's releases decides what
homes are offered ([security](../development/security.md#homesms-own-updates)).
A home installs nothing by itself: a person presses Update
([API](api.md#updates-of-homesm-itself)).

GitHub writes and serves them. The last job of the workflow
[`release.yml`](../../.github/workflows/release.yml) writes the documents to
the branch `updates` of this repository, where GitHub gives every file at an
address of its own, and the files they name are the assets of its GitHub
Releases ([making a release](../development/release.md)).

A program HomeSM brings along that also runs on its own, such as zeesm, updates
itself the same way in that case: its repository has a branch `updates` of its
own with the same documents, and it takes files only from that repository's
releases. Their platforms are the program's own.

The shapes are defined in
[`channel.schema.json`](../../contracts/schemas/channel.schema.json) and
[`release.schema.json`](../../contracts/schemas/release.schema.json); examples
are in [`contracts/examples/updates/`](../../contracts/examples/updates/).

The home's side is the crate `crates/homesm-lists`; the writing side is the
release tool in `tools/release/`
([how a release is made](../development/release.md)). The examples are read by
both, so each side is checked against the other.

## What a reader checks

In this order, and it stops at the first that fails. Each failure has a word,
the same in the crate (`Error::code`) and in the release tool; an interface
shows its own text for the word.

| # | Check | Word when it fails |
|---|---|---|
| 1 | The file is no longer than a file of its kind may be ([Limits](#limits)) | `too_large` |
| 2 | The file is UTF-8 and one JSON object, with nothing before it (no byte order mark) or after it, and no member given twice at any level | `malformed` |
| 3 | The document's `kind` is the one asked for | `kind` |
| 4 | A channel document's `channel` is the channel asked for | `channel` |
| 5 | The document has the fields of its kind, each as its schema writes it, and is within its [limits](#limits) | `document` |
| 6 | Every file's address lies where the reader takes files from | `address` |

- **Where a file may lie.** The reader is told the beginnings a file's address
  may have; nothing in a document adds one. An address passes when it begins
  with one of them letter for letter and what follows names a file below it: no
  part between two `/` that is empty, `.` or `..`, no `\`, no `?` or `#`, and
  none of `.`, `/` and `\` written as a percent escape. So no other host, port,
  account or repository passes, nor a user name before the host, nor an address
  that steps up.
- **A home started with another address** for the channel documents
  (`--updates`, [running](../running.md#updates-of-homesm)) takes files below
  that address too, besides HomeSM's own releases: whoever set it chose that
  server. With HomeSM's own address it takes them from the releases alone.
- **A server of ours** ([below](#the-channel-document)) takes files only from
  below the address its channel document is on.
- **One entry refuses the document.** A home does not skip a file that lies
  elsewhere and use the rest: nothing of such a document is used.
- **Redirects.** GitHub answers a release file's address with one at its own
  storage. A home follows that over HTTPS only, and what arrives is held to the
  SHA-512 and the length.
- Because the kind and the channel are checked, a document of another kind
  is never taken for a channel document, and the `dev` channel's document is
  never taken for `stable`'s, whatever address they were fetched from.
- **A document does not expire.** No home loses its updates because nobody
  wrote a file again in time. An old one served again offers nothing, for a
  home never goes back ([below](#which-release-is-newer)). Whoever serves the
  documents can hold a newer release back from homes.
- **A document is read again every time it is used.** A home keeps the last one
  it fetched in its data folder, and holds it to all of this again before it
  installs from it.
- **A writer writes the schema, a reader reads what it knows.** The schemas
  say what is written: they allow no field beside their own, and the release
  tool writes no document that has one. A reader checks the fields it knows
  and passes over the rest, so that a later release tool can add a field
  without a new version of every home. A document that changes in a way an
  older reader would misunderstand takes a new `kind`, which the older reader
  refuses.
- **The release tool makes the same checks.** `tools/release/verify.mjs`, and
  the check the tool makes on every document before it writes it, refuse what
  a home refuses, with the same word.
- **The refused cases.** [`contracts/examples/updates/refused/`](../../contracts/examples/updates/refused/)
  holds files a reader must refuse, each with its word in `cases.tsv`: members
  given twice, bytes after the object, a byte order mark, another kind or
  channel, a field that breaks its schema, and files at another account, a
  repository of a similar name, another host or port, over HTTP, or at an
  address that steps up. The crate's tests and the release tool's tests both
  read the folder, so the two readers cannot drift apart.

## Times

Every time in a document is a whole number of seconds since 1970-01-01 UTC.
The crate has no clock of its own: nothing it checks needs one.

## The channel document

One document for each channel, in the files `dev.json`, `beta.json` and
`stable.json`, which a home reads at
`https://raw.githubusercontent.com/homesm/homesm/updates/<channel>.json`.
GitHub answers it as plain text, packed or not; what it says of the kind
decides nothing.

```json
{
  "kind": "channel",
  "channel": "stable",
  "version": "0.1.0",
  "build": "5728ccb",
  "made": 1794560400,
  "released": 1795251600,
  "issued": 1795251600,
  "notes": "https://github.com/homesm/homesm/releases/tag/v0.1.0",
  "changes": "- The calendar shows a week on a phone.\n- Lists open faster.",
  "files": [
    {
      "platform": "x86_64-linux-musl",
      "url": "https://github.com/homesm/homesm/releases/download/v0.1.0/homesm-0.1.0-linux-x86_64.tar.gz",
      "sha512": "f16c1d5c6b199b54e437a896fc793dfe562d49df8cd21d13c1d0b4d3ffe10ebd1839705c154400691cf4375686a28ebd24f3228579f1b3aecd854925f7898048",
      "size": 34393702
    }
  ]
}
```

| Field | What it holds |
|---|---|
| `kind` | `channel` |
| `channel` | `dev`, `beta` or `stable` |
| `version` | the version the channel offers, a semantic version as a manifest's |
| `build` | the commit of HomeSM's repository it was built from, 7 to 40 hexadecimal digits. Two builds are the same when one commit is the beginning of the other |
| `made` | when the build was made: the `made` of its [release document](#the-release-document), the same on every channel. [The builds of one version are ordered by it](#which-release-is-newer) |
| `released` | when this build reached this channel. It stays when the document is written again. It is for people and for the release's own steps; a home decides nothing by it |
| `issued` | when this document was written. It is for people too |
| `notes` | the page of the release notes, an `https` address |
| `changes` | what is new, for a person who decides about the update: plain text in English of at most 4,000 characters, its lines parted by line feeds, a line that begins with `- ` a point of a list. Left out when there is nothing to say |
| `files` | one entry for each platform the release was built for, at most 16; a platform is listed once |

A file entry has the `platform`, the `url` it is fetched from (an `https`
address; for a home an asset of a GitHub Release of HomeSM's repository), its
`sha512` in lower-case hexadecimal (128 digits) and its `size` in bytes. A
home takes the entry of its own platform, fetches the file, and installs it
only when the checksum and the length are the entry's.

| `platform` | The file |
|---|---|
| `x86_64-linux-musl` | the Linux archive for 64-bit x86 |
| `aarch64-linux-musl` | the Linux archive for 64-bit ARM |
| `armv7-linux-musl` | the Linux archive for 32-bit ARM |
| `riscv64-linux-musl` | the Linux archive for RISC-V; an SMHUB installs it too |
| `x86_64-windows` | the Windows archive, a ZIP file |
| `aarch64-macos` | the macOS archive for Apple silicon |
| `x86_64-macos` | the macOS archive for Intel Macs |
| `aarch64-android` | the Android archive for 64-bit ARM |
| `armv7-android` | the Android archive for 32-bit ARM |
| `android-app` | the app HomeSM Server, an APK for both |

The SMHUB package and the container image have no entry: both run the program
of a Linux archive and update from that archive's entry, as an installation
from the archive does. The package and the image bring the first install.

The names are the ones `GET /api/v1/system` gives the machine it runs on
(`machine.target`), so a home finds its entry by its own answer; the app
HomeSM Server takes `android-app`. A reader
passes over a platform it does not know.

A server of ours reads channel files of its own, one set for each program it
runs. There a platform names the program too, `homesm-x86_64-linux-musl` for the
archive the public demo runs, so no home finds its own in one.

**One release, the same files on every channel.** Where a release is offered on
two channels, as a stable release is on `beta` and `stable`, both documents
name the same files with the same checksums and the same `made`; moving a
release to the next channel writes a new document and builds nothing. Another
number is another release with files of its own: `1.0.0-beta.2` and the
`1.0.0` made from the same commit after it
([the numbers](../development/ci.md#the-numbers)).

The times of a channel document are in this order: `made`, then `released`,
then `issued` (any two of them may be equal).

## Which release is newer

A home compares the channel document with the program that runs: its version,
the commit it was built from, and the time its build was made.

1. **The version numbers decide first,** by Semantic Versioning's precedence:
   the three numbers as numbers; a version with a pre-release part
   (`1.0.0-beta.1`) is lower than the same version without it, and two of them
   are ordered part by part, numbers as numbers: `1.0.0-beta.2`,
   `1.0.0-beta.10`, `1.0.0-dev.1`, `1.0.0`. A higher number
   is newer and is offered. A lower one is older and is never offered: a home
   does not go back. Every release has a number of its own, so this decides
   between any two of them.
2. **With equal version numbers, the same commit is the same build.** There
   is nothing to offer.
3. **With equal version numbers and different commits, the build made later
   is the newer.** This is a developer's own build, which has the version of
   its source and no number of a release. The channel document's `made`
   is compared with the running program's own: the `made` of the channel
   document it was installed from; a program that was not installed from one
   (a first install from an archive, a package or an image, or a developer's
   own build) uses the time it was built. The channel's build is offered only
   when its `made` is the later one.

Commits have no order of their own, so a time has to stand in for one. `made`
belongs to the build and not to a channel: the release tool writes it once,
into the release document, and every channel document of the build carries it
unchanged. The answer is therefore the same on
every channel. A home that installed a build from `dev` and moves to `stable`
is not offered an earlier build of the same version, however late that one
reached `stable`; a channel document of an earlier build, served again,
offers nothing; and a developer's own build is left alone until a later
release arrives.

Two things keep the order true. A release is made after its program is built,
so a program's build time is never later than its own release's `made`, and no
two releases have one number. And the release tool puts no build on a channel
that already offers a later one of the same version, or a higher version
([making a release](../development/release.md#channels-and-promotion)).

The crate gives the answer as `Channel::compared_with`: newer, the same, or
older.

## The release document

The release tool's own record of one build, in the file `release.json`: its
`version`, its `build`, when it was `made` (the time every channel document
of the build carries), the release `notes`, every file that was built, sorted
by name, each with its `name`, its `url`, its `sha512` and `size`, and the
`platform` it is for when a platform installs it. `SHA512SUMS` beside it holds the same checksums as
`sha512sum` writes and checks them. On the branch `updates` it is
`releases/v<version>.json`, and `releases/dev.json` for the build that `dev`
offers.

A home never reads it. The release tool reads it when a release moves to the
next channel, and refuses the move when the channel document names another
file or another `made` than the record.

## Limits

| What | Limit |
|---|---|
| A channel document | 128 KiB |
| A release document | 256 KiB |
| Files in a channel document | 16 |
| Files in a release document | 64 |
| A release file | 1 GiB |
| An address | 500 characters |
| A version | 64 characters |

A reader fetches no more bytes than a file of the kind may have. The
marketplace catalogue's limits are on
[its own page](marketplace.md#the-catalogue).

There is no list of withdrawn files: a release that should not be installed is
followed by a newer one. The release tool writes no document whose `issued` is
later than the moment of writing.

## What protects each kind of install

| Installed as | What protects an update |
|---|---|
| An archive for Linux, macOS, Windows or Termux; the SMHUB package; the container image | HomeSM installs it itself: a file of HomeSM's own releases, with the SHA-512 and the length of the channel document |
| The Android app HomeSM Server | the browser downloads the file the channel document names, and Android installs it over the old app only when both carry the same signature |
| A first install of any kind | as trustworthy as the place it was downloaded from |
