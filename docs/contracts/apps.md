# Apps

An app is a program from someone else that a person installs from the
Marketplace: a marketplace item of the kind `module`. It is a module like
HomeSM's own: a program that speaks the [module protocol](module-protocol.md)
to the core, runs as a process apart from it, and adds devices to the home.
Nothing holds it to less than HomeSM itself may do on the machine, and the
question before it is installed says so. The design and its reasons are in
[architecture.md](../architecture.md#how-a-program-from-someone-else-is-contained);
the manifest, the labels and the catalogue are in
[marketplace items](marketplace.md). An app's release is defined in
[`app-release.schema.json`](../../contracts/schemas/app-release.schema.json),
with an example in [`contracts/examples/apps/`](../../contracts/examples/apps/).

## The program

- The manifest names it (`module.runs.program`, such as `bin/desk-plug`), and
  `files` lists one build for each machine it is made for, with its `target`:

  | `target` | The file | The machine |
  |---|---|---|
  | `riscv64-linux-musl` | `bin/desk-plug.riscv64` | an SMHUB, and other 64-bit RISC-V Linux machines |
  | `aarch64-linux-musl` | `bin/desk-plug.aarch64` | a Raspberry Pi with a 64-bit system, and other 64-bit ARM Linux machines |
  | `x86_64-linux-musl` | `bin/desk-plug.x86_64` | a PC or a server with Linux, Docker |

- It is one file that needs no library of the system: a static build.
- A machine that none of the files is for cannot install the app, and the
  Marketplace says so. On Windows, macOS, Android and 32-bit ARM no app runs.
- HomeSM starts it as every module with a program of its own:
  `<program> module --endpoint <socket> --data <folder> --memory-mib <n>`. The
  [module template](../development/own-module.md#an-app-to-share) does all of
  this.

## How it runs

- **The module's id** is `app_` and the first 10 hexadecimal digits of the
  SHA-256 of the item's id. An app whose module id another installed app has
  is refused.
- **On disk** it lies in the folder `app/` of its module's data folder
  (`modules/<module id>/app/`): the manifest and its program for this machine
  alone. A backup holds it, and a restored home runs it without the
  Marketplace. A backup restored on another kind of machine has no program for
  it: the app's page says to remove the app and install it again.
- **As every module** it has a page, is turned on and off, restarted and
  backed up, and is started again when it ends: after 5 s, 30 s, then 2
  minutes, and left stopped after three failures within ten minutes. No other
  app and nothing of HomeSM's ends with it.
- **Its memory:** HomeSM starts it with the manifest's `memory_mib`, and the
  module kit has the kernel hold it to that. Its page shows what it uses.
- **Its user** is HomeSM's own (`homesm` where a package installed HomeSM).
  It can open every file, port and device that user can.
- **What it tells the home** is taken for its own devices only, and its texts
  are bounded as a [developer module's](module-protocol.md#a-developer-module)
  are.
- **Safe mode** starts no app.

| Limit | Value |
|---|---|
| The app's file, `homesm-app.tar`, with its program for every machine | 16 MiB |
| `memory_mib` | 512 |
| Apps in one home | 32 |

## An app's release

An app lives in a public GitHub repository of its author's. A new version
is a release there, with the tag `v<version>` and two files:

| File | What it is |
|---|---|
| `homesm-app.json` | what the release is: the app's manifest, and the SHA-256 and size of the other file |
| `homesm-app.tar` | [the item's file](marketplace.md#an-items-file): the manifest and the files it lists |

- The newest version is asked at
  `https://github.com/<owner>/<repository>/releases/latest/download/homesm-app.json`,
  and its file is
  `https://github.com/<owner>/<repository>/releases/download/v<version>/homesm-app.tar`.
- The item's id is `<owner in lower case>.<name>`: the first half is the
  repository's owner when the app is first added. An owner who takes another
  name on GitHub keeps the ids of their apps.
- `homesm-app.json` is at most 128 KiB, and its manifest is the one inside
  the file, in every member: a home refuses a file whose own manifest says
  anything else. The Marketplace's list takes a manifest of at most 16 KiB.
- The [module template](../development/own-module.md#an-app-to-share)'s
  repository has a release workflow that makes both files: an author pushes
  a tag and writes neither by hand.

## Installing an app

- **From the Marketplace's list:** as every item. The question says who made
  it and that it is a program from someone else, which can do on this machine
  whatever HomeSM can; for an app HomeSM made it does not say that. When it
  does not start, nothing is installed, or the version before stays.
- **From a link:** an administrator pastes the address of an app's
  repository (`https://github.com/<owner>/<repository>`). The home reads
  the newest release there and shows the app under the label "Not listed ·
  from github.com/*owner*/*repository* · checked by nobody", with the same
  warning. An app that is in the Marketplace's list is installed from the
  list, whatever way it was found.
- **An update** is offered for a listed app when the catalogue names a newer
  version, and never installed by itself. For an app from a link, "Check
  for a new version" reads its repository again.
- **A new owner stops the updates.** The home keeps the permanent numbers
  GitHub gives the repository and its owner. When either is another one,
  no version is taken from there any more, and the page says why; the
  installed version goes on running. The Marketplace's own robot holds its
  list to the same rule.
- **Blocked:** when the catalogue withdraws the installed version, or blocks
  the app or its repository, the home stops the app and does not start it
  again. Its page and the Marketplace say why. Its devices and settings stay,
  so an update to a version that is not blocked brings them back.
- **Removing** an app removes its devices, its settings and its files.
