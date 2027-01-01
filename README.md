# HomeSM

HomeSM stands for Home Smart Manager. It is a home automation system: it
connects a home's devices, shows and controls them, remembers what happened,
and automates them with rules built in a visual editor. It is an independent
open-source project. It runs standalone, on one
machine: Linux, an SMHUB, Windows, macOS, Docker, or an Android phone or
tablet; an SMHUB is the reference every target is measured on. Rust for the
core and the modules, Preact for the web UI. Apache-2.0
([Licence](#licence)).

Start with [`docs/README.md`](docs/README.md): what HomeSM is, its
architecture, its targets, and the contracts between its parts. How to
install and run it on Linux, Windows or macOS, in Docker, on an Android phone
or tablet or on an SMHUB is in [`docs/running.md`](docs/running.md). How far
each part is, from production to testing, is in
[Where it stands](docs/README.md#where-it-stands).

## What is here

| Path | What it holds |
|---|---|
| [`docs/`](docs/README.md) | the design, the targets, the contracts explained, a page for each device module, the development process |
| [`contracts/`](contracts/) | the machine-readable contracts: the capability catalogue, kinds and units; JSON Schemas; the OpenAPI file; examples |
| [`crates/`](crates/) | the Rust workspace: `homesm` is the one executable, started in roles; `homesm-core` the core; `homesm-rules` the rule engine; `homesm-base`, `homesm-protocol` and `homesm-modkit` what everything shares; one crate for each module built into the program (`homesm-wled`, `homesm-hue`, `homesm-described` and so on; `homesm-sim`, the simulated home); and the libraries they use |
| [`ui/`](ui/) | the web UI |
| [`tools/`](tools/) | `check.sh`; the contract, link and API checks; the release tool; the lock file's tool; measuring tools (`ipcbench`, `chat-bench`); generators for time zones and cities; the tool that checks and compiles the countries' holidays; runs against real servers |
| [`holidays/`](holidays/) | the countries' public holidays and, in `school/`, their school holidays under ODbL-1.0; [how to correct one](docs/contracts/holidays.md#correcting-a-countrys-holidays) |
| [`tests/`](tests/) | test material: the collected automation needs |
| [`demo/`](demo/) | the home a public demo shows (`--demo-story`): its people, rooms, rules and days, and their texts in the languages the app speaks. The people are invented and the pictures made with AI |
| [`packaging/`](packaging/) | the builder image and how to run it; `dist.sh`, which builds the archives for Linux, Windows, Android and macOS and the SMHUB package; the Docker image; the app HomeSM Server for Android |
| [`.github/`](.github/) | the workflows with which GitHub checks every change and builds and publishes the releases |

## Build and check

Everything builds in Docker, so Windows, Linux and CI behave the same.

```bash
sh packaging/build-image.sh
```

```bash
sh packaging/run.sh sh tools/check.sh
```

The second command checks that the version and the names are the same
everywhere, tests the packaging and release tools, checks formatting and
lints, runs the tests, validates the contracts and every link in the
documents, checks the countries' holidays, runs a core with the simulated module and checks every API answer
against the contract, generates the UI's API types and checks they are
current, runs the UI's tests, builds the UI within its size budget,
cross-builds `homesm` for the SMHUB (RISC-V) into `out/bin/`, checks
dependencies (licences, advisories, sources) and writes the SBOM into
`out/sbom/`. `sh packaging/run.sh sh tools/check.sh quick` skips the cross
build, the dependency check and the SBOM. `sh packaging/run.sh sh
tools/check.sh release` cross-builds for Linux on RISC-V, x86-64, ARM 64-bit
and ARM 32-bit and for Android on 64-bit and 32-bit ARM, with full link-time
optimisation, instead of the SMHUB build alone.

## Running it

What people install is built and published by GitHub, from a merge
([checks and releases](docs/development/ci.md)). To try a change,

```bash
sh packaging/run.sh sh packaging/dist.sh
```

builds the same packages into `out/dist/`
([`docs/running.md`](docs/running.md)), the macOS ones only with the programs
a Mac built. It stops unless `out/` holds the subsystem programs that
`subsystems.lock` names; with `env HOMESM_SUBSYSTEMS=optional` before
`sh packaging/dist.sh` it builds a test package without them
([checks and releases](docs/development/ci.md#how-packaging-uses-it)). In the
builder, a core runs with:

```bash
sh packaging/run.sh cargo run -p homesm -- core --data /tmp/home --listen 0.0.0.0:8080
```

It is reached from inside that container only: `packaging/run.sh` publishes no
port. For a browser, run a package or the Docker image (`packaging/image.sh`).

The UI's development server runs on the machine itself, with Node.js 22.12 or
newer, and forwards the API to a running core (`HOMESM_URL`, by default
`http://127.0.0.1:8080`):

```bash
cd ui && npm ci && npm run dev
```

## Contributing

Read [`CLAUDE.md`](CLAUDE.md): the priorities, the rules of work, and what a
change must pass. How a contribution is signed off and taken is in the
organisation's
[contribution rules](https://github.com/homesm/.github/blob/main/CONTRIBUTING.md).
Security problems are reported as described in [`SECURITY.md`](SECURITY.md).

## Licence

HomeSM is under Apache-2.0: [`LICENSE`](LICENSE). All other libraries and
projects included in it are under their own licences. [`NOTICE`](NOTICE) names
those whose code, data or device knowledge is in this repository, and
`THIRD-PARTY-LICENCES.txt` in every package holds the licence texts of the
libraries built into it. The school holidays in
[`holidays/school/`](holidays/school/README.md) are under ODbL-1.0.

The five subsystems the packages bring along, `zeesm`, `zwsm`, `mtsm`, `thsm`
and `tssm`, are programs and repositories of their own, under
[GPL-3.0 or later](LICENSES/GPL-3.0.txt).
