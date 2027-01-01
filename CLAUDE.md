# CLAUDE.md

HomeSM: a home automation system, an independent open project.
A standalone system that runs on Linux, an SMHUB, Windows, macOS,
Docker and Android; an SMHUB is the reference machine every target is measured
on. One core per installation (Rust), for one home or more, device modules as
separate programs behind one contract, a web UI (Preact). Read
`docs/README.md` and the pages it lists before changing anything; the
contracts are in `docs/contracts/` and `contracts/`; what each thing may cost,
and what is not built, is in `docs/targets.md`.

## Build and check

- Everything runs in the builder image: `sh packaging/build-image.sh` once,
  then `sh packaging/run.sh <command>`.
- `sh packaging/run.sh sh tools/check.sh` must pass before a change is done:
  the version the same in its three places, no old or wrong name, no run of
  spaces in a text, the tests of the packaging and release tools, format,
  clippy with warnings as errors, tests, the contract and link checks, the
  API contract against a running core, the UI's generated API types, its
  tests, its build and its size budget, the SMHUB build (profile `hub-check`:
  thin link-time optimisation), `cargo deny`, the SBOM. `quick` as an argument
  skips the SMHUB build, deny and SBOM while working; `release` builds all six
  targets (Linux on four processors, Android on two) with full link-time
  optimisation, before packages are made or a release is measured.
- A new or changed contract: `node validate.mjs` in `tools/contracts/` (run by
  `check.sh`) must pass, with an example for what changed.
- The UI's types come from `contracts/api/openapi.yaml`: `npm run gen:api` in
  `ui/`, and commit `ui/src/api/schema.d.ts`.
- `check.sh` also starts a core with the simulated module and checks every
  answer against the API contract (`tools/contracts/api-check.mjs`, which runs
  against any core: `node api-check.mjs http://127.0.0.1:8081`).
- A Windows test build for a developer's PC is cross-built in the builder:
  `sh packaging/run.sh cargo zigbuild --profile dev-fast --target
  x86_64-pc-windows-gnu -p homesm`. `sh packaging/run.sh sh packaging/dist.sh`
  builds the packages ([`docs/running.md`](docs/running.md)), to try them: what
  people install is built and published by GitHub from a merge, with
  the same scripts ([docs/development/ci.md](docs/development/ci.md)).
  `HOMESM_PROFILE=hub-check` before it makes a quick test package for a hub.
  `node tools/subsystems.mjs fetch` gets the programs `subsystems.lock` names
  from the subsystems' releases on GitHub, where a workflow moves the lock file
  to newer betas and stable versions; `sh
  ../zeesm/homesm-kit/packaging/module.sh out/zeesm` builds them from a checkout,
  to try them before a release
  ([docs/development/ci.md](docs/development/ci.md#trying-a-subsystem-before-its-release)).
- One build at a time uses the main cache. Builds that run side by side each
  take a cache from the pool `homesm-target-1` … `homesm-target-8`:
  `HOMESM_TARGET=homesm-target-1 sh packaging/run.sh ...`. A pool cache that
  does not exist yet starts as a copy of the main one's development builds;
  the check trims a cache's development builds past 25 GB. Use the pool, not
  a new name per task: every new name starts a cache of its own.

## Priorities, in order

Set by the product owner. The higher one wins a conflict.

1. Stable, mature system components and libraries
2. Smallest RAM use
3. Smallest CPU use
4. Future-proof and expandable
5. Smallest flash size

A change is accepted when it is a fully working solution: a person can set up
a home and live with it, on an SMHUB and on a PC.

## Rules

- **Not Home Assistant.** HomeSM is its own system, not compatible with Home
  Assistant and not a copy of it. Ideas and public device information may be
  taken; code, formats and names are our own.
- **Contracts first.** A change to how parts talk (the catalogue, rules, the
  module protocol, the API, device descriptions, manifests, the tunnel)
  starts in `contracts/` and its page in `docs/contracts/`, checked, then in
  code. Stored documents carry a format number; additions never change the
  meaning of what exists.
- **Decisions live in the documents.** A decision in `docs/architecture.md`
  (A1 onwards) is changed by editing that page with the reason, not by code
  that contradicts it.
- **Documents are final, not a diary.** `docs/`, and the comments in the
  code, describe the system as it is: no decision sheets, proposal wording,
  discussion history, dates of decisions, stage, wave or step numbers, or "we
  changed X". When something is decided, fold it into the page where it
  belongs. What does not exist is said as "designed, not built", on its page
  and in `docs/targets.md`. A plan, a study or a brief for a builder does not
  belong in the repository.
- **Dependencies:** a new direct Rust crate or npm package needs a row in
  `docs/development/dependencies.md` and must pass the policy there.
- **Rust:** no `unwrap`, `expect`, `panic!` or `unsafe` outside tests, but
  for the one call that turns SQLite's lookaside off for chat's files
  (`crates/homesm-core/src/db.rs` `lookaside_off`) and the two functions that
  let go of the start's code (`crates/homesm-modkit/src/pages.rs` `let_go`
  and `read_only_segments`); the workspace denies
  unsafe code everywhere else (the workspace lints enforce it, and a test of
  homesm-core fails on an `allow(unsafe_code)` anywhere else outside
  tests). The Android app's library (`crates/homesm-link-android`) is no
  part of the program; JNI has no safe form, so its `jni.rs` and `route.rs`
  alone may allow unsafe code, and the same test names them. Every queue, buffer, cache, message and
  connection count has a limit, and the limit is written down. Nothing
  polls: changes are pushed, timers are exact.
- **Modules** never store names, rooms or rights and speak only the module
  protocol. They run as processes apart from the core, under the core's
  user: no module has a user of its own. HomeSM's own stay within their
  memory cap. A program of the administrator's own is attached, never
  started, has no cap, and is held to its own devices and marked wherever
  it shows (A8).
- **Web UI:** a browser feature before a package; every text through `t()`;
  every value through the formatting module; nothing loaded from the
  internet; the first load within 1,000 KB. The rule editor is loaded only
  when opened, with no budget of its own; every build reports its size, and
  parts used rarely load when first used.
- **No script language.** Rules are typed documents built in our own editor;
  someone who wants to program writes a module.
- **Measured, not estimated.** Claims about speed, size and memory are
  measured on an SMHUB or in a real browser.
- **Git:** work is committed on a branch, in a worktree of its own, and merged
  into the local `main`. Nothing is pushed, and no remote made, without
  the maintainer's word. On GitHub `main` takes changes only through pull
  requests that passed the check, and every merge is built and released on `dev`
  there ([docs/development/ci.md](docs/development/ci.md)).

## Hubs

- Take turns on a hub that several people or sessions use, and leave it as it
  was found.
- Never print or commit a hub's sign-in.
- Never stop Tailscale, sshd or the network on a hub reached over Tailscale.

## Related repositories

The subsystems, each a program of its own that HomeSM ships as a module and
that is built, checked and released from its own repository, without this one.
What it needs of HomeSM (`homesm-modkit`, `homesm-protocol`, `homesm-base`, the
builder image, the build of a module) is a copy in its folder `homesm-kit/`,
which is never edited there: `node tools/module-kit.mjs <checkout>` here writes
it anew, and a change to one of these crates reaches a subsystem that way
([docs/development/ci.md](docs/development/ci.md#what-a-subsystem-has-of-homesm)):

- zeesm: the Zigbee stack. Its `module` role (feature
  `homesm-module`, on zeesm's `main`) is HomeSM's Zigbee module
  ([`docs/modules/zigbee.md`](docs/modules/zigbee.md)). It is young code
  from one author: trust what is verified on real devices. The shared crates
  must not turn on features that change behaviour for programs that link them
  (such as `serde_json/preserve_order`): zeesm links them too.
- zwsm: the Z-Wave stack, a rewrite of
  zwave-js-ui in Rust. Its `module` role is HomeSM's Z-Wave module
  ([`docs/modules/zwave.md`](docs/modules/zwave.md)).
- mtsm: the Matter controller in Rust. Its `module`
  role is HomeSM's Matter module
  ([`docs/modules/matter.md`](docs/modules/matter.md)).
- thsm: the Thread border router in Rust. Its `module`
  role is HomeSM's Thread module
  ([`docs/modules/thread.md`](docs/modules/thread.md)), which hands the Matter
  module the Thread credentials over a local socket.
- tssm: the Tailscale node in Rust. Its `module` role is
  HomeSM's Tailscale module
  ([`docs/modules/tailscale.md`](docs/modules/tailscale.md)).
  `tools/e2e/homesm.sh` there runs HomeSM with it against Headscale and
  Tailscale's own client in Docker.

HomeSM's other repositories, beside this one.
`homesm-remote-link` and `homesm-module-template` take crates from
`../homesm` by path too:

- `homesm-website`: the public site. It renders `docs/`, but for the pages its
  `tools/lib/documents.mjs` leaves out, so a page removed or renamed here is
  changed there too.
- `homesm-android`: the phone app. Its library is `crates/homesm-link-android`
  here, and its design page links into `docs/`.
- `homesm-remote-link` (private): the paid service, the accounts, the relay and
  the gateway for assistants. `homesm-infra` (private): the servers, DNS and
  permissions, as code.
- `homesm-marketplace`: the community's items, its robot and the list homes read.
  `sh tools/marketplace-run/run.sh test <checkout>` here shows both together,
  from Share to an app that is stopped. `homesm-module-template`: a starter for
  a module of one's own, which its release workflow makes an
  [app](docs/contracts/apps.md) others can install. `dot-github`: the
  organisation's shared workflows and project map.
