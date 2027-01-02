# HomeSM

<p align="center">
  <a href="https://home-sm.com/demo/"><img src="https://raw.githubusercontent.com/homesm/.github/main/profile/homesm.webp" width="100%" alt="HomeSM on a tablet and on phones: the home screen with the floor plan, the cameras and the weather, lamps lit on the plan, the family's calendar, chat and lists, the page for children, a rule, and where the energy went"></a>
</p>

<p align="center">
  <a href="https://home-sm.com/demo/"><b>▶ Try the live demo</b></a> &nbsp;·&nbsp;
  <a href="https://home-sm.com/">Website</a> &nbsp;·&nbsp;
  <a href="https://home-sm.com/download/">Download</a>
</p>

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

## How HomeSM compares

What HomeSM has built in, from the first evening to the electricity bill, beside a typical proprietary system and a typical open-source one.
The short version first; each topic below it opens to the full list, 75 rows in all.
The same list is on [the website](https://home-sm.com/compare/), in 32 languages.

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| **Runs on a computer you already have** | ✅ One small program for Linux, Windows or Docker | 🟡 A paid licence; on Windows inside a virtual machine | 🟡 On Windows only inside a virtual machine |
| **An old Android phone or tablet as the hub** | ✅ One app, from Android 8; radios over the network | ❌ | ❌ |
| **Works without an online account** | ✅ A name and a password, kept at home | ❌ Needed to set it up | ✅ With an account kept at home |
| **A live floor plan** | ✅ Drawn in the app: furniture, lamps that glow, sun through the windows | ❌ Only through community apps | 🟡 Bring a picture and place every icon by hand |
| **A family chat with the home in it** | ✅ The home reports, asks and answers, with no outside service | ❌ Only push messages you can answer | ❌ |
| **Shopping and chores** | ✅ A trip mode for the shop; turns, stars and rewards for chores | ❌ Only through community apps | 🟡 Plain to-do lists |
| **A Kids view** | ✅ Big pictures, today's jobs with stars, and the day read aloud | ❌ | ❌ |
| **Rights for each room and device** | ✅ See, use, set up, or everything | ❌ Four roles for the whole home | ❌ Administrator or not |
| **Groups and nested groups of people, with inherited rights** | ✅ Weekend guests may do what all guests may, and more | ❌ Four fixed roles | ❌ |
| **Draw a rule as a flow chart, on a phone too** | ✅ It also shows how a test or last night's run went | 🟡 In its web app, not in its phone app | ❌ Its chart only shows past runs |
| **Try a rule safely, and find rules that fight** | ✅ Shows each step, sends nothing; names both rules and the device | ❌ A test run switches the real devices | 🟡 Conditions show live; a test run switches the real devices |
| **A waiting rule survives a restart** | ✅ It goes on where it was | ❌ The wait is lost | ❌ The wait is lost |
| **What each device and each room costs** | ✅ In money, at the price of each hour | 🟡 For devices, not for rooms | ❌ Money for the home, kWh for devices |
| **Up to 16 Zigbee networks at once** | ✅ Each on its own radio, for example one for each floor | ❌ One | 🟡 One built in; more need extra servers |
| **Swap a broken device for a new one** | ✅ The new one takes over name, room, rules, screens and history | 🟡 Zigbee devices of the same model only | 🟡 Automatic for one family of devices, by hand for the rest |
| **Switch between several homes in the app** | ✅ Control your office, summer house or parents' flat; up to 50 nearby homes can share one hub | 🟡 Yes, but each home needs its own hub or licence | 🟡 Yes, in the phone app; each home needs its own installation |

<sub>✅ built in · 🟡 partly, or with limits · ❌ not built in · 🧪 in testing. Each of the other two columns describes a typical system of its kind as it stood on 2 January 2027. Others may do more, or less. Community add-ons can fill some gaps, on every side. They are not counted. Where a mark could be read two ways, the other system has the better one. Some of what HomeSM has built in, such as the chat and Energy, is off until you turn it on. Something here is wrong or out of date? [Tell us](https://github.com/homesm/homesm/issues).</sub>

<details>
<summary>🚀 <b>Getting started</b>: what it runs on, and what it asks of you (9)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| Runs on a computer you already have | ✅ One small program for Linux, Windows or Docker | 🟡 A paid licence; on Windows inside a virtual machine | 🟡 On Windows only inside a virtual machine |
| An old Android phone or tablet as the hub | ✅ One app, from Android 8; radios over the network | ❌ | ❌ |
| A small board with 256 MB of memory is enough | ✅ HomeSM takes [under 50 MB](docs/targets.md#measured-on-an-smhub) of it | ❌ Needs 1 GB free | ❌ Asks for at least 2 GB |
| Processors it is built for | ✅ x86-64, ARM 64-bit, RISC-V 64-bit and ARM 32-bit | 🟡 x86-64 and ARM 64-bit | 🟡 x86-64 and ARM 64-bit |
| Devices, rooms and rules are set up in the app | ✅ No text files to edit | ✅ | 🟡 Some devices and features need a text file |
| Works without an online account | ✅ A name and a password, kept at home | ❌ Needed to set it up | ✅ With an account kept at home |
| Keeps working without the internet | ✅ The devices at home, the rules and the app | 🟡 At home yes; its cloud version stops | ✅ |
| Everything in the home is free | ✅ No limits to pay for, backups included | 🟡 Free for 5 devices in its cloud; otherwise paid | ✅ |
| Open source | ✅ The programs for the radios too | ❌ | ✅ |

</details>

<details>
<summary>🖼️ <b>Screens</b>: the phone, the tablet, the wall (5)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| A home screen that builds itself from your rooms | ✅ Ready on the first day, yours to change | 🟡 Rooms list themselves; you fill the home screen | ✅ |
| A live floor plan | ✅ Drawn in the app: furniture, lamps that glow, sun through the windows | ❌ Only through community apps | 🟡 Bring a picture and place every icon by hand |
| People moving on the floor plan | ✅ Live from a radar sensor, never recorded | ❌ | ❌ |
| An old tablet as a wall panel | ✅ In any browser: a PIN, the clock, family photos, dimmed at night | ✅ A full-screen mode for tablets, or its own controller | 🟡 A full kiosk mode on iPad and iPhone only |
| A menu of its own for each person, group and kind of screen | ✅ | 🟡 Each phone keeps its own home screen | 🟡 Each person sorts their own sidebar |

</details>

<details>
<summary>👨‍👩‍👧 <b>Family life</b>: more than switches (7)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| A family chat with the home in it | ✅ The home reports, asks and answers, with no outside service | ❌ Only push messages you can answer | ❌ |
| A family calendar | ✅ Marks events that clash, and shows the weather at the place | ❌ Only through community apps | 🟡 Add, edit and repeat events; no warning when they clash |
| The home's calendars in your phone's own calendar app | 🟡 On Android through a free app; the iPhone is still in testing | ❌ | ❌ |
| Shopping and chores | ✅ A trip mode for the shop; turns, stars and rewards for chores | ❌ Only through community apps | 🟡 Plain to-do lists |
| A Kids view | ✅ Big pictures, today's jobs with stars, and the day read aloud | ❌ | ❌ |
| Public and school holidays | ✅ Built in, with the school holidays of 25 countries | ❌ Only through community apps | 🟡 Public holidays; school holidays in few countries |
| A wake-up alarm that follows the calendar | ✅ Earlier for an early event, silent on a day off | 🟡 Alarms by weekday; they ignore the calendar | ❌ |

</details>

<details>
<summary>⚙️ <b>Rules</b>: build them, check them, understand them (17)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| Draw a rule as a flow chart, on a phone too | ✅ It also shows how a test or last night's run went | 🟡 In its web app, not in its phone app | ❌ Its chart only shows past runs |
| The same rule in several views | ✅ Simple, advanced, flow chart and text; a change in one shows in all | ❌ Two separate editors | 🟡 A visual editor and text |
| Rules checked before they are saved | ✅ Missing devices, wrong values and units, each marked where it is | 🟡 Marks broken cards and connections | 🟡 Fields are checked; a missing device shows only when the rule runs |
| Try a rule without switching anything | ✅ Shows each step, sends nothing | ❌ A test run switches the real devices | 🟡 Conditions show live; a test run switches the real devices |
| Finds two rules that fight over a device | ✅ Names both, the device and how often | ❌ | ❌ |
| A waiting rule survives a restart | ✅ It goes on where it was | ❌ The wait is lost | ❌ The wait is lost |
| Try a rule on your past week | ✅ Shows when it would have run, from what the home recorded | ❌ | ❌ |
| Older versions of a rule | ✅ What changed, in sentences, and a way back | ❌ Only through a community app | ❌ |
| "Not tonight" for one planned run, such as charging the car | ✅ One press in tonight's energy plan, with undo | ❌ Turn the rule off, and remember to turn it on again | ❌ Turn the rule off, and remember to turn it on again |
| Suggests rules from your habits | ✅ Worked out at home at night, without AI | ❌ | ❌ |
| A mode for the home: home, away, night or holiday | ✅ Follows the people who live there; a calendar can start the holiday | 🟡 Home, away or asleep for each person | 🟡 Home or away for each person; modes only with an alarm |
| Someone at home without a phone is not taken for gone | ✅ The home can wait until its sensors are quiet | ❌ Only through community apps | ❌ Build it yourself |
| Quiet hours for the whole home | ✅ Rules dim the lights, lower the sound and send silently | ❌ | ❌ |
| Lights that follow the daylight | ✅ Choose the lights, no rule needed | ❌ Only through community apps | 🟡 An old feature, set up in a text file |
| Lights that follow motion, without writing a rule | ✅ One screen for each room | 🟡 A schedule with a motion condition | 🟡 A template for a simple rule |
| Says which rules need the internet | ✅ | ❌ | ❌ Marks integrations only |
| Answers "why did this happen?" | ✅ The rule, the person or the button behind it | 🟡 Names the rule, not its steps | ✅ |

</details>

<details>
<summary>⚡ <b>Energy</b>: not only what you use, but what it costs (12)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| What each device and each room costs | ✅ In money, at the price of each hour | 🟡 For devices, not for rooms | ❌ Money for the home, kWh for devices |
| What the home uses around the clock | ✅ Its always-on power, and what that costs in a year | 🟡 Standby of single devices | ❌ |
| Checks the supplier's electricity bill | ✅ Type it in and see where it differs | ❌ | ❌ |
| A monthly budget | ✅ Says early where the month is heading | ❌ Only through community apps | 🟡 Only a forecast from a few suppliers |
| Your real tariff | ✅ Fixed, by time of day, by quarter-hour, standing charge, capacity fee, feed-in | 🟡 A fixed or an hourly price, and feed-in | 🟡 A price or a price sensor, and fixed costs |
| The best time tonight for the washing machine, dishwasher and dryer | ✅ From your solar forecast or hourly prices | 🟡 Conditions for cheap hours, to build with | 🟡 Only cheapest-hour sensors from a few suppliers |
| Energy of devices without a meter | ✅ Measured: switches them off and on, and reads the home's meter | ✅ Known models, or watts you type in | ❌ |
| A line each week, a letter each month | ✅ What changed, and the two devices behind it | ❌ Charts only; nothing is sent | ❌ |
| Ready-made energy warnings | ✅ Turn on the ones you want: left on, water running, weak solar | 🟡 Overloaded phase, silent meter | ❌ For doors and smoke, not for energy |
| Past energy use from your supplier's file | ✅ Reads the file from their portal, up to 3 years back | ❌ | 🟡 From a few suppliers' online accounts, not from a file |
| Correct a wrong meter reading | ✅ Zero it or spread it, with undo | 🟡 Delete the whole day | ✅ Type the right value |
| Saving energy as a family game | ✅ A power hunt for children, a power-down hour for all | ❌ | ❌ |

</details>

<details>
<summary>🔑 <b>People</b>: who may do what, where and when (6)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| Rights for each room and device | ✅ See, use, set up, or everything | ❌ Four roles for the whole home | ❌ Administrator or not |
| Locks, alarms and garage doors need a right of their own | ✅ Children switch the lamps, not the door lock | ❌ | ❌ A code at most, where the lock has one |
| Rights for certain days and hours | ✅ The cleaner: only on Tuesday mornings | 🟡 Guests only, for the whole home | 🟡 Only door codes on Matter locks |
| Groups and nested groups of people, with inherited rights | ✅ Weekend guests may do what all guests may, and more | ❌ Four fixed roles | ❌ |
| The map of people leaves no trail | ✅ Only the latest place is held, never stored | ✅ No map; the phone reports only home or away | 🟡 Kept at home, but stays 10 days in the history |
| Unlocking when someone comes home | ✅ Asks the person arriving; nothing opens without their yes | ❌ Build the question yourself | 🟡 A template for the question; the rest is yours to build |

</details>

<details>
<summary>🏘️ <b>Many homes</b>: the cabin, the parents, a block of flats (3)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| Switch between several homes in the app | ✅ Control your office, summer house or parents' flat; up to 50 nearby homes can share one hub | 🟡 Yes, but each home needs its own hub or licence | 🟡 Yes, in the phone app; each home needs its own installation |
| A building with flats | ✅ Moving in and out, and devices the whole building shares | ❌ | ❌ |
| Homes that share chosen devices | ✅ Live, with the rights you give the other home | 🟡 Between its own hubs, with fewer functions | 🟡 Over MQTT, set up in a text file |

</details>

<details>
<summary>📡 <b>Devices</b>: made for years, not for a season (6)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| Swap a broken device for a new one | ✅ The new one takes over name, room, rules, screens and history | 🟡 Zigbee devices of the same model only | 🟡 Automatic for one family of devices, by hand for the rest |
| Up to 16 Zigbee networks at once | ✅ Each on its own radio, for example one for each floor | ❌ One | 🟡 One built in; more need extra servers |
| Bring a Zigbee network over from another system without pairing again | ✅ From the radio stick itself, or a backup of the old system | 🟡 Only from an older hub of the same make | 🟡 Only from a backup it made itself |
| See how the radio network is linked | ✅ Zigbee and Thread, on the floor plan | 🟡 A table in the developer tools | ✅ Zigbee and Z-Wave, as a graph |
| Add an unknown device without programming | ✅ HTTP, MQTT or Modbus, in an editor that tries it on the device | 🟡 Generic Zigbee and Z-Wave only | 🟡 MQTT in the app; HTTP and Modbus in a text file |
| Help when a device stops answering | ✅ Guided steps, or a list of what to check | 🟡 Warns; you start the repair yourself | 🟡 Shows the reason and since when |

</details>

<details>
<summary>🛟 <b>Made to last</b>: when something goes wrong (4)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| Undo | ✅ Most changes to the home, up to a year back | 🟡 Only while the editor is open | 🟡 Only while the editor is open |
| One integration that crashes does not stop the rest | ✅ Each runs on its own and is started again | ✅ Each app runs on its own | 🟡 Most errors are contained, but all share one process |
| A free backup with the radio networks in it | ✅ One press, one file | 🟡 By hand over USB; nightly ones cost extra | ✅ Zigbee too; the Z-Wave stick is saved separately |
| Updates only when you say so | ✅ Nothing updates by itself | 🟡 Automatic until you turn that off | 🟡 Yes, except one system part that updates itself |

</details>

<details>
<summary>🌍 <b>From anywhere</b>: from outside and with AI, on your terms (3)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| Reach the home from outside, without a subscription | ✅ Tailscale, your own WireGuard server or Dynamic DNS, set up in the app | ✅ Through its maker's cloud | 🟡 Dynamic DNS is built in, a VPN is extra software |
| Rules written by an AI wait for your approval | 🧪 A draft does nothing until you approve it | ❌ They take effect at once | ❌ They take effect at once |
| An AI assistant with only your own rights | 🧪 And locks, alarms and garage doors need your confirmation | ✅ Signed in as you | 🟡 Checks your account, but knows only two levels |

</details>

<details>
<summary>🧩 <b>For developers</b>: build on it (3)</summary>

| | HomeSM | Proprietary systems | Other open-source systems |
|:---|:---|:---|:---|
| Write an integration in any language | ✅ A program of its own behind a documented protocol | 🟡 JavaScript, TypeScript or Python | 🟡 Python; other languages through MQTT or the API |
| The API as an OpenAPI file | ✅ Checked against the running program | ❌ Documented, in a format of its own | ❌ |
| Cards made by others | ✅ Each in a frame that reaches nothing else | ✅ Widgets from its app store | 🟡 Run with full access to the page |

</details>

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
and `tssm`, are programs and repositories of their own, under Apache-2.0 too.
