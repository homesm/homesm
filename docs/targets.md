# Targets and measurements

What HomeSM may cost on a small board, what it was measured to cost, and what
is designed and not built, or built and not shown on real hardware. It goes
with [vision.md](vision.md) and [architecture.md](architecture.md).

## Targets

Set for **everything on one small board**, with one 1 GHz core and 512 MB of
memory, and measured on such a board at every release: an SMHUB Essential,
whose core is RISC-V.

The reference load is **a typical home**: about 100 devices with 400 values,
15 rules, one screen open. The stress load is five times that.

| What | Target |
|---|---|
| The core from start to answering, typical home | 1 s or less |
| The core's own memory, typical home, no screen open | 12 MiB or less |
| The core's own memory, stress load | 30 MiB or less |
| CPU with a typical home's traffic and no screen open | 0.5 % of the board's core or less over 10 minutes |
| A device report to a rule's command leaving the core | 10 ms or less |
| A tap to the command being handed to the device's module | 20 ms or less |
| SQLite's bytes written a day, typical home: history, statistics and the last known readings | at most 10 % over what the core's test `what_history_writes` measured: 69 MB a day for the week's history file, 64 MB for `stats.db` (17 MB of it the hourly purge of 5-minute rows older than 10 days) and 18 MB for `state.db`'s last known readings, written every 2 minutes ([architecture.md, "How large"](architecture.md#how-large)). SQLite writes the same bytes on any machine; the flash's own writes come on top |
| Samples kept | 10 days by default; hourly statistics without limit |
| First load of the UI as the machine sends it | 1,000 KB or less |
| The rule editor as the machine sends it | loaded only when opened, its size reported by every build |
| Requests while a page is open and nothing changes | none |
| A module killed while rules run | rules that do not need it are unaffected; it is restarted and its devices return without user action |
| A module that freezes: its program is there and answers nothing | noticed within 2 minutes of its last word and restarted; its devices' readings are stale until it is back |
| A module that keeps crashing, or reaches its memory cap | left stopped after three failures in ten minutes, and named on the page of modules (Settings › Advanced) with the reason |
| A typical home restored on a new machine | under 10 minutes; no Zigbee or Thread device paired again |
| Remote access: the home's Remote Link connection on the board, with a tunnel to each of two relays | at most 3 MiB of its own memory, at most 1 MB of data a day when idle |
| Remote access: home screen from a phone away from home | usable within 2 s on 4G in the same region |
| A notification from a rule reaching a phone | within 5 s, at home and away |

How they are meant:

- **The core process alone.** Each module adds its own memory, which its page
  gives where it is measured. What the programs of a home with Zigbee hold
  together is [below](#measured-on-an-smhub). An SMHUB Essential has about
  320 MiB available with its other programs running.
- **"Own memory"** is what only this process holds (private memory). The
  program's code, loaded from its file, comes on top and is shared between all
  processes started from the same executable.
- **"Ready"** means the core answers and shows the last known values, marked
  stale. Values become fresh as modules connect; a radio network takes some
  seconds to come up after power-on, whatever the software.
- **Times are medians on an otherwise idle machine.** While something heavy
  uses a small board's single core (an update installing, another program
  starting), everything on it is slower. The worst cases are measured and
  reported.
- **The 20 ms is our part of a tap.** What a person feels also includes the
  browser, the encrypted connection and the radio; a Zigbee lamp answers in
  tens to hundreds of milliseconds.

## Measured on an SMHUB

**A home with every network,** on 30 December 2026: the release build for
RISC-V on an SMHUB Essential, beside the hub's own programs. The home is
simulated. It has 54 Zigbee devices (climate sensors, plugs, lights, a relay
and a motion sensor) on an emulated radio, whose own memory is not counted;
Z-Wave, Matter, Thread, Tailscale and the phones program are turned on and
have no devices. Memory is read 5 minutes after the modules were turned on,
in MB of 1,000,000 bytes. The Zigbee program is zeesm dae9ad10.

| Program | Resident (`VmRSS`) | Of it its own (`RssAnon`) |
|---|---|---|
| The core | 16.0 MB | 6.1 MB |
| Zigbee (`zeesm`) | 14.9 MB | 5.4 MB |
| Matter (`mtsm`) | 5.9 MB | 1.3 MB |
| Z-Wave (`zwsm`) | 4.6 MB | 0.8 MB |
| Phones (a role of `homesm`) | 3.6 MB | 1.5 MB |
| Thread (`thsm`) | 3.2 MB | 0.6 MB |
| **The core, the phones program and every radio program** | **48.2 MB** | **15.7 MB** |
| Tailscale (`tssm`) | 3.1 MB | 0.5 MB |
| **All of them** | **51.3 MB** | **16.2 MB** |
| **The core, the phones program and Zigbee alone** | **34.5 MB** | **13.0 MB** |

Six runs, each with a new home, three on this board and three on an SMHUB
Premium, gave 48.1 to 49.0 MB with every radio program on.

**Its start,** with the same build and home, from the program's launch to its
first answer on `/api/v1/health`:

| What | Measured | Target |
|---|---|---|
| The first start, a new data folder | 1.00 s | 1 s |
| Started again with the home's data, three runs | 0.84, 0.86 and 0.87 s | 1 s |

**A typical home,** on the same day, board and build: 113 simulated devices,
100 of them climate sensors that report every 60 s.

| What | Measured | Target |
|---|---|---|
| The core's CPU over 8 minutes | 0.23 % of the board's core | 0.5 % |
| The core's own memory | 12.3 MB (11.7 MiB) | 12 MiB |
| The core's resident memory | 26.6 MB | |
| A device report to a rule's command: from the module's timestamp to the rule's command starting in the core | under 1 ms in each of 20 runs | 10 ms |

**The download** of that build is 47 to 50 MB for a Linux machine, a Windows
PC or an SMHUB.

**An empty home, idle.** An earlier release build (one 48.5 MB program with
every built-in module), on an SMHUB Essential, otherwise idle: a core on a
port of its own with a data folder of its own on the SD card, three runs.
Memory and CPU are read 90 s after the launch
([Start and idle](architecture.md#start-and-idle) says what makes them so).

| What | Measured |
|---|---|
| From launch to answering, a restart | 0.60–0.61 s |
| The idle core's resident memory (`VmRSS`), after a restart | 10.0–10.2 MiB |
| Of it its own memory (`RssAnon`) | 4.4–4.5 MiB |
| Of it the program file's pages (`RssFile`): the code the idle core runs | 5.6–5.7 MiB |
| The same after a first start: resident, its own | 10.4–11.6 MiB, 4.8 MiB |
| CPU from the launch to 90 s after, a restart | 0.35 s |

Where a start goes, measured with that build and timing marks (a first start
of 1.05 to 1.11 s; a restart's steps are the same but for the databases): the
databases 0.7–0.9 s, of it making `home.db`'s tables 0.3–0.4 s of the
processor (SQLite parsing each table's statement, on musl's allocator three
times as long as the board's own SQLite on its system's allocator) and making
the other three files 0.2–0.3 s, most of it waiting for the SD card; reading
the home and starting its parts 0.15 s; the router 0.1 s; before the core's
first step (loading the program, its configuration and log) about 0.1 s. A
restart spends 0.25 s on the databases.

**Under the stress load.** Taken with an early, much smaller build (one
5.8 MB program, the core and the simulated-devices module), one run each, and
not taken again since:

| What | Measured | Target |
|---|---|---|
| The core's own memory: 512 devices, about 2,450 values | 6.9 MiB | 30 MiB |
| The core's CPU, about 41 readings a second | 0.9 % | |
| The simulated module's own memory | 7.5 MiB | |
| A tap: an API command request, checked, handed to the module, accepted, answered (curl on the board) | 5.6 ms median of 21; at most 7.0 ms | 20 ms |
| A device report to a rule's command: a simulated button press, from the module's timestamp to the rule's command starting in the core | 3 ms median of 12; at most 5 ms | 10 ms |

Not measured: the bytes the flash itself writes a day, the stress load and a
tap with a build of the size people install, the Remote Link
connection's
memory and idle data, and how long someone new needs from an
empty system to
a first working lamp.

## The memory budget

Where the core's 12 MiB are expected to go:

| Part of the core | Budget |
|---|---|
| Runtime, allocator, fixed data | 1.5 MiB |
| The home's model: 100 devices, 400 values, names, the capability tables | 1 MiB |
| 15 compiled rules and the traces of their last runs | 0.5 MiB |
| SQLite caches across all database files | 3 MiB |
| Unwritten history: two batches at most, one being written and one filling, their lists holding no room they do not use. Typically a batch of 2 minutes holds 47 KB on average: 14 KB with no summary, 92 KB with 5 minutes' summaries, 157 KB with an hour's too; two of the largest are the budget. At the limits, unwritten history takes most of the core's 12 MiB target (10.6 MB), and right after a 7-day gap goes past it (about 21 MB). At the limits a batch holds 10,000 readings, state changes and activity entries: 0.64 MB for two of readings (32 B each), 7.8 MB for two of activity entries (392 B each, the largest kind); while writes fail or stall, 10,000 summaries and 10,000 hours of time on waiting add 2.8 MB, and a write of such a batch that fails gives back the batch itself, not a copy, into its own lists. Once after a gap of 7 days, each total's spread rows, up to 2,184, add 9.4 MB for 30 totals until the next batch writes them; a write of that batch that fails, while the spread of 5 more totals' gap waits, holds 21 MB at that moment, and keeps the summaries to 10,000 before its lists are put back, the oldest 5-minute ones dropped first: 6.7 MB then (the test `what_unwritten_history_holds`) | 0.3 MiB |
| Connections: two screens, six modules, their buffers | 1 MiB |
| Expression evaluation, schemas | 1 MiB |
| **Sum** | **8.3 MiB** |
| Margin | 3.7 MiB |

The budget is an estimate, but for the line of unwritten history, which the
core's test measures. The typical home [measured above](#measured-on-an-smhub)
holds 11.7 MiB, which takes most of the margin. What can break the budget:
memory that creeps up over weeks, caches during a long history query, very
large homes.

## Chat

What [chat](architecture.md#chat) may cost. The figures as measured, each
with how it stands against its target, are in
[`tools/chat-bench/README.md`](../tools/chat-bench/README.md).

| What | Target |
|---|---|
| Never turned on | the core's own memory within 16 KiB of a build without chat; no file open; no timer; no task; the same wake-ups |
| Turned off again | the same against the same build with chat never on, except the kept file on the disk, and chat's one timer while that file holds anything |
| On and idle: 6 people, their phones' 6 connections open, 30 conversations | at most 32 KiB held; the home's chat file closed at the core's minute's tick when nothing read or wrote it for 5 minutes (an open subscription is not a use) |
| On and in use, a family | at most 0.5 MiB more, caches included |
| At the limits: a building, 500 people, of whom the building's 64 connections are open | at most 1 MiB more: 4 open files with their members and marks, their caches, the counts of 64 connections, the pace counts |
| SQLite's caches | 64 KiB for each open chat file's writing connection and 64 KiB for each of chat's reading connections, at most 2, each opened for one answer: at most 384 KiB, which with the 2,624 KiB of the core's other files stays inside the 3 MiB that all files share |
| Chat files open at once | 4; a fifth closes the one used longest ago; opening one takes at most 20 ms |
| A message of 200 characters to 12 connections | at most 2 ms of processor time; at most 8 ms at 4,000 characters and 64 connections; a frame is made once for the connections that get it unchanged |
| From the writer's tap to another screen at home | 50 ms at the median; 200 ms for 95 messages in 100 |
| The home's other writes while 6 people write | held up by at most one stored step of chat |
| Written for one message of under 1 KiB without a picture | at most 3 pages added to the write-ahead log (about 12 KB), about 25 KB of flash with the checkpoint, and one page more when it mentions someone; the core's test `what_a_message_writes` reports both, and the same for an edit, a reaction, a read mark and the core's minute that writes the marks that wait, as `what_a_change_writes` does for a change |
| Flash in a day at the installation's limits | 20,000 messages and a read mark for each reader of each message, the marks merged into one step at each core's minute: at most 1 GB, worked out from that test |
| Working out a person's overview | at most 100 ms |
| Idle with chat on | no task or wake-up of its own: one exact timer for all of chat, a deadline among the core's own, set to the earliest of the night's expiry, a pin's end and an erase falling due; a mute's end is read when an alert is decided; read marks that wait, unused uploads past their 10 minutes and the closing of idle files ride the core's minute's tick |
| The event bus | one event for each chat change, at most 2 KiB; none for alerts, writing marks or read marks; a test with 100 members, 6 writing and values flowing shows no page loading again |
| Notifications in Chat | nothing more stored, held or sent: the same store and the same live message as the Notifications page |
| The web UI | chat's pages a part of their own of at most 40 KB compressed; at most 3 KB more in the first load |
| The program | at most 1 MiB added for RISC-V, stated by every build |

How each is measured:

| Figure | How |
|---|---|
| Never turned on, and turned off again | "never turned on" against a build without chat; "turned off again" against the same build with chat never on; release builds, the median of 5 starts |
| Where | on the hub, with the hub's own HomeSM service stopped for the time of the measurement and a data folder of the measurement's own |
| The scripts | in `tools/chat-bench/`, with their logs |
| Memory | `RssAnon` of the core |
| Bytes written | from `/proc/<pid>/io` over 1,000 messages with no module running, less a run of the same length without messages |
| Processor time | over 10 minutes of a script that writes as 6 people with 12 connections open |
| Timers and wake-ups | counted idle |
| The file's size | after 50,000 messages |
| The delay from a tap to another screen | the median of 21 runs |

## Not built

Designed, on the pages named, and not built:

- **Faces and other systems:** the Matter bridge, which would show chosen
  devices in Apple Home, Google Home and Alexa; the MQTT face, which would
  publish values and accept commands ([faces](architecture.md#3-faces)).
- **More than one machine:** nodes, and rules pinned to one
  ([architecture](architecture.md#more-than-one-machine)).
- **Phones:** the web app on a phone's home screen, the app for iOS, and in
  the app for Android arriving and leaving, quick controls and widgets
  ([on a phone](architecture.md#on-a-phone)).
- **Installing and updating:** the Windows installer and service; the subsystems on macOS; code
  signing for Windows and macOS; the HomeSM OS image. No channel file is served
  yet, so a program finds no update and says that it could not look
  ([releases](development/release.md#what-is-built-and-what-is-not)).
- **The marketplace's looks**
  ([what the app installs](contracts/marketplace.md#what-the-app-installs)).
  "Share a rule as a recipe" is not built either.
- **HomeSM Remote Link:** off-site backups, the notification relay, the
  Assistant and Multihome links through the relay.
- **Zones on a floor's plan** for the people a radar sees
  ([capabilities](contracts/capabilities.md#peoples-positions)), and an
  installer's view of many homes.
- **A module's own words in every language:** a module's conversations are in
  English, also in a page shown in another language; the broker's account
  conversation of the MQTT devices module is the one in every language.

What a module leaves out is on its page, under "What it does not cover".

## Not shown on real hardware

Built and tested against simulated devices, fakes made from published
interfaces, or in containers, but never shown with the real thing:

- **Most device modules with a real device.** Shown with real hardware:
  Zigbee with 6 devices on an SMHUB's own radio; SMLIGHT's devices (an
  SLZB-Ultima3 and an SMHUB); Z-Wave with two controllers (a ZWA-2 through an
  SLZB-Ultima3, a Z-Stick 7 on an SMHUB) and no device included; an SMHUB's
  infrared receiver, light ring and buzzer. thsm has run over the air on an
  SMHUB's radios and an SLZB-Ultima3's on its own, and as HomeSM's module on
  a simulated radio; Matter has met test devices only. Each module's page
  says what it was verified with.
- **Accounts:** the message services, Tuya, the makers' clouds and the
  online services that need a key, but where the module's page names a trial.
  Some also need the project's own registration with the maker, as their
  pages say.
- **A modem with a SIM.**
- **An AI assistant on the local MCP server.** Its tools, its rights and its
  confirmations were checked with test clients; no real assistant has
  connected. The sign-in of an assistant from away, which is offered to
  nobody, was walked as its client walks it
  ([`tools/oauth-walk`](../tools/oauth-walk/walk.sh)).
- **HomeSM Remote Link outside its test environment.** The account service,
  the relays, a certificate authority and a stand-in for Stripe have run in
  containers on a developer's PC; no production account is behind them.
- **HomeSM on an ARM board and on a Mac.** The Linux programs for ARM and the
  ARM64 image were started under emulation only, the macOS programs never
  ([releases](development/release.md#what-is-built-and-what-is-not)).
- **An update on an SMHUB, on a Mac and in Termux.** It was shown in Linux
  containers, from the archive and in the image, and on a Windows PC, with
  releases made for the test.
- **The marketplace on GitHub:** its workflows and its robot have never run
  there, the catalogue is published nowhere, and GitHub's own page has not
  been tried with the filled-in forms
  ([marketplace](contracts/marketplace.md#the-catalogue)).
- **Apps with a real device or on an SMHUB:** one was installed and
  used on x86-64 alone, with a stand-in for the plug
  ([apps](contracts/apps.md)).
- **Described devices over HTTPS or found by mDNS** with a real device or on
  a real home network; the cost of a TLS handshake every 5 s on a small board
  is not measured.
- **A program of one's own as a module** on a Linux machine under systemd and
  on an SMHUB; it ran in containers and on a Windows PC.
- **People new to smart homes** using the home screen and the rule editor.
