# The test set-up

What HomeSM is tested with, from a unit test to a home on real hardware. The
acceptance criterion for everything is a fully working solution: a person can
set up a home and live with it, on a small board and on a PC.

## Layers

| Layer | What it proves | Where |
|---|---|---|
| Unit tests | each crate's logic: rule checking and evaluation, unit conversion, storage | `cargo test` in every crate |
| Broken input | broken input from a device, a service or a person ends no program and holds none up: the parsers get damaged copies of real input from a fixed seed, behind checksums and encryption too, and a failure names the input | `broken_tests.rs` in the modules' crates over `crates/homesm-base/src/broken.rs`, `crates/homesm-mqtt/tests/robust.rs`; `cargo test` |
| Contract tests | both sides keep the contracts: the core's API answers against `openapi.yaml`; module messages against the schema and its examples; rule documents the editor writes against the rule schema | `cargo test`, `tools/contracts/` |
| The UI's tests | pages and their logic where a mistake is a matter of trust: what the app does and draws for a program of the administrator's own | `ui/tests/`, run by `npm test` in `ui/` |
| Simulated homes | the core with simulated modules: set-up, rules, history, restarts, failures, without hardware | on a PC and on a small board |
| Real devices | the modules with real radios and devices | the test bench |
| Measurements | memory, CPU, flash, start time, response time against the targets | on a 1 GHz RISC-V board with 512 MB, an SMHUB Essential ([targets](../targets.md#targets)) |
| People | the home screen and the rule editor with people new to smart homes | five people, on phones ([below](#people-judge-the-two-screens)) |

`tools/check.sh` runs the first four. GitHub runs it on every pull request
and again on every merge, and a developer runs the same command in the same
image before a change is done ([checks and releases](ci.md)).
Its `quick` form leaves out the SMHUB build, the dependency check and the
SBOM. Its `release` form builds the six targets (Linux for RISC-V, x86-64,
ARM 64-bit and ARM 32-bit; Android for 64-bit and 32-bit ARM) with full
link-time optimisation, for packages and release measurements. Measurements
of size, memory and CPU are made on release builds.

## The UI's tests

`ui/tests/*.test.mjs` run the app's own modules in Node, under Node's own
test runner (`npm test` in `ui/`, a step of `tools/check.sh`). Vite, which
builds the UI, loads them as it does for `npm run dev`; the one package
added for them, `js-yaml`, reads the API contract. `ui/tests/harness.mjs`
stands in for the browser:

- **The core's answers** are the test's: `fetch` is a function of the
  harness that keeps every request the app makes (`requests`) and answers
  what the test says (`answers`), so a test asserts what was sent, and that
  nothing was.
- **The page** is a small tree of plain objects that Preact draws into
  (`draw`): a test reads the words in the order a person reads them
  (`textContent`), finds elements, and presses one (`click`, `fire`), which
  fails when nothing listens there.
- **The texts** are English's, so a test reads the sentences as they are
  written in `src/text/en.ts`.

`tests/routes.test.mjs` draws every page the shell has a route for, from the
smallest answers `contracts/api/openapi.yaml` allows: only what is required,
once with every list empty and once with one item in each. A page that reads
something the contract does not promise fails there. The two pages with a map
(`/radar`, `/people/map`) are left out: Leaflet needs a browser.

It is not a browser: nothing is laid out, no style applies and no real
event bubbles. What a page looks like, and that it works with a real core,
is seen in a browser against a core with the simulated module.

## Simulated modules

The `sim` role of the executable is a module that speaks the full
[module protocol](../contracts/module-protocol.md) and simulates the devices
of a home from a file, `home.yaml` in its data folder. Its file format, device
types, flows and actions are in [simulated-module.md](simulated-module.md).

- **Devices:** a type for every kind in the catalogue: lamps and an LED
  strip with effects, plugs, switches and meters, sensors of every kind,
  remotes with a part per button, blinds, curtains, shutters, garage doors
  and gates, thermostats, radiator valves and an air conditioner, locks,
  fans and an air purifier, air quality sensors, valves, smoke alarms,
  sirens, an alarm panel, speakers, televisions and a robot vacuum, each with
  its declared kind and the catalogue's units. A set-up flow adds a
  [demo flat](simulated-module.md#the-demo-home) of 29 devices with their
  rooms suggested; another adds one device at a time.
- **How each value behaves:** a constant, a step, a daily curve, a random
  walk, motion at random, light that follows the sun, a draining battery, a
  plug's power that follows its state and energy that grows from it, each
  reported at its own interval, the same value too.
- **How commands are answered,** per device: confirmed after a delay, sent
  without confirmation, failed, no answer; checked against the catalogue
  first.
- **Events and faults on request,** from a set-up flow or a diagnostics
  operation: button presses, motion, doors, leaks and values; a device going
  offline, a burst of 10,000 changes, a gap, a slow answer, the module
  exiting with an error.

The same simulation gives the load of the core's
[measurements](../targets.md#measured-on-an-smhub): its `scale`
flow makes 100 or 500 sensors of four values each, 400 and 2,000 values. Run
inside a test with the runtime's clock paused, its timers move forward
instead of being waited for.

## Test devices

What a test bench needs to prove the modules for radios. Which modules have
met a real device is in
[targets](../targets.md#not-shown-on-real-hardware).

| Group | Devices | For |
|---|---|---|
| WLED | WLED strips and lamps | the WLED module: discovery, on/off, level, colour, effects, presets, a device that goes away |
| Zigbee lights | an IKEA TRÅDFRI white-spectrum bulb; a colour bulb (Hue or IKEA); a dimmer module | level, colour temperature, colour, transitions, groups |
| Zigbee plugs | a plug with energy metering; a plug without | onoff, power, energy, look-alike kinds |
| Zigbee sensors | Aqara door, motion with light level, temperature and humidity, water leak; an IKEA motion sensor | values, quality, batteries, sleepy devices, look-alikes |
| Zigbee buttons and remotes | an IKEA remote; an Aqara wireless button; a Hue dimmer | events, multi-press, remotes as buttons |
| Radios | the SMHUB's own radios (CC2652P, EFR32MG21); an SLZB-Ultima3 over the network | both radio families, local and network radios |
| Machines | an x86-64 PC; an ARM 64-bit board (Raspberry Pi 4 or 5); two SMHUBs | every build target; moving a home between machines |
| An SMHUB's own hardware | an SMHUB Essential's infrared, light ring, buzzer and buttons; its LTE modem (fitted, powered off) | the hub module: learning and sending, the ring through the hub's ESPHome firmware, tones, presses; text messages against a fake modem ([hub hardware](../modules/hub.md)) |

The aim for the Zigbee module is at least 20 real devices on each radio
family.

## Real automation needs

[`tests/needs/automation-needs.md`](../../tests/needs/automation-needs.md)
lists 284 needs of ordinary households, collected from public sources, each
tagged with what the rule format must express: each one should be possible to
write as a rule with the editor. The list also shapes the
editor: the common patterns (a light that follows motion, "for N minutes",
"any of", put back what was) are ready-made blocks.

## People judge the two screens

Five people who have never used a smart-home system each build three rules
on a phone, from a written task and without help: a light that follows
motion, a notification when a door stays open for ten minutes, and the
lights off when everyone has left. The pass mark: at least four of the five
build each rule, each in under five minutes, and every one of them can say
afterwards what their rule will do. The test has not been held.

## Measurements on an SMHUB

What was measured, and the targets, are in [targets](../targets.md). The
tools that measure:

| Tool | Measures |
|---|---|
| [`tools/ipcbench`](../../tools/ipcbench/README.md) | the module boundary itself; its results are in [architecture.md](../architecture.md#what-the-boundary-costs) |
| [`tools/chat-bench`](../../tools/chat-bench/README.md) | what chat costs: memory, processor time, wake-ups, bytes written, the delay from one screen to another |
| `tools/rule-latency.py` | the time from a simulated button press to the rule's command, against a running core with the demo home |

The core's own memory is `RssAnon` of its process; the `scale` flow of the
[simulated module](simulated-module.md) makes the load.

[`tools/rule-latency.py`](../../tools/rule-latency.py) measures, on any core
whose simulated module has its demo home, the time from a button press the
module reports to the start of the rule's command. It makes one rule and
removes it again.

## Runs by hand

Too slow for every change, dependent on the real clock, or in need of
containers beside the builder's. Each says in its header what it shows and
how it is started:

- `sh tools/calendar-rules-run/run.sh`: calendars in rules, on a core that is
  stopped, killed and started again on one data folder. About three minutes.
- `sh tools/calendar-interop/run.sh` and `sh tools/calendar-interop/core.sh`:
  calendars both ways against programs that are not HomeSM's (Radicale, nginx,
  the Python caldav library, the requests of an iPhone and of DAVx5), by the
  parts alone and by a whole core
  ([calendars](../modules/calsync.md)).
- `sh tools/ddns-run/run.sh up`, `test`, `down`: the Dynamic DNS module
  against a stand-in for its services, on a network of its own
  ([Dynamic DNS](../modules/ddns.md)).
- `sh packaging/run.sh sh tools/oauth-walk/walk.sh`: the sign-in of an AI
  assistant from away, walked with `curl` against a core
  ([MCP](../contracts/mcp.md)).
- `sh tools/update-run/run.sh build`, `run`: HomeSM's own update from a channel
  file, by a click, of the Linux archive and of the container image, and the way
  back by hand; `up` leaves the update server running, `down` removes it all
  ([updates](../running.md#updates-of-homesm)).

## Working on the test hubs

- There are four, shared by everyone who works on HomeSM and on the hub's own
  software. Which they are, what runs on each and the lock to take before
  using one are in a guide kept outside this repository; it is read first.
- The login is in a git-ignored `.credentials` and is never printed or
  committed.
- Installing a system image on a hub, or a factory reset, only on the owner's
  word.
- Never stop Tailscale, sshd or the network on a hub reached only over
  Tailscale.
- Claims about speed, size and memory are measured on a hub, not estimated.
- The hub's buttons: a test never presses the factory reset button or
  writes its key (`KEY_RESTART`) to the key device, since a 10 s hold resets
  the hub. A press of the user button (`KEY_SETUP`, 141) can be written to
  `/dev/input/event1` as root; it reaches every reader, the hub's own
  included. A core started by hand reads the buttons only with the group
  `input` (`start-stop-daemon --user homesm --group input`).
- The light ring and the buzzer are shared with the hub's own software and
  other programs on the hub: put the ring back as it was after a test.
- The LTE modem: a test never sends a text message, places a call or
  changes the modem's settings on a hub, and never powers or resets the
  modem (the hub may reach the internet through it); a SIM in it belongs to
  someone and costs money. Sending is tested against a fake modem; on a hub
  only read-only queries (`AT`, `ATI`, `AT+CPIN?`, `AT+CSQ`, `AT+COPS?`,
  `AT+CREG?`) are sent, and only on a port nothing else holds.
