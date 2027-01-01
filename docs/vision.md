# Vision

## What we are building

**HomeSM** is a fast, powerful smart home control system that runs on
low-power hardware: a fanless hub on a shelf, a small board with 512 MB of
memory, or a computer the household already has. It connects the devices of a
home, shows and controls them, remembers what happened and automates it, at
home, with nothing in the cloud required.

- **Fast.** It is ready about a second after it starts, and a sensor's report
  starts a rule's command in less than a millisecond.
- **Powerful.** Rules that do what a script would, built from plain-language
  cards; several networks of one kind side by side; many homes and a building
  of flats in one app.
- **Light.** A home with Zigbee takes 34.5 MB of memory, one with Z-Wave,
  Matter and Thread as well 48.2 MB, and the core uses well under
  one percent of a small processor
  ([measured](targets.md#measured-on-an-smhub)), so it runs on hardware
  without a fan, quietly, for years.
- **Open, and free at home.** The core, the app and the module kit are open
  source, and everything HomeSM does in a home is free and unlimited, with no
  account needed.
- **Made by its community.** People add devices, cards and recipes through a
  marketplace, and nothing they install can harm the heart of the system.

How far each part is: [Where it stands](README.md#where-it-stands).

## Who it is for

Households.

- **Someone who lives in the home.** They want lights, heating and locks that
  work, a screen that shows the home at a glance, and nothing to maintain.
- **Someone who sets the home up.** Sometimes technical, often not. They add
  devices, name rooms, build automations and want to know why something
  happened.

HomeSM serves the first by default and the second on request. Professional
installers, who look after many homes, are a later audience; the design keeps
homes apart and gives rights per person, so an installer view can be added
without rebuilding.

## What it aims at

Each aim has something the user notices and a way to check it.

| Aim | What the user notices | How it is checked |
|---|---|---|
| **Light** | the whole system runs on small, fanless hardware, next to other apps | the core holds at most 12 MiB of its own memory for a typical home; measured on a small RISC-V board with 512 MB at every release |
| **Fast** | ready a second after it starts; a tap acts at once | the core answers 1 s after it starts; a tap is handed to the device's module within 20 ms |
| **Powerful** | one app for every network and every home; rules for anything the home can sense or do | several networks of one kind side by side; many homes in one installation; rules over every capability of every device |
| **Dependable** | one failing part never stops the home; it works without internet; a power cut loses nothing that matters; an update is installed only when an administrator agrees, and where HomeSM installs it itself a bad one rolls back; a broken machine is replaced in minutes without pairing devices again | each module can be killed in a test while automations keep running; every rule says whether it needs the internet; a restore to a new machine is timed at every release |
| **Understandable** | an automation is checked when it is saved, not when it fails at night; every device can answer "why did this happen?"; an automation can be tried against yesterday before it is trusted; the system says which part uses its memory | the editor refuses a rule that cannot work; every change carries its cause and is shown on the device's page; a replay mode exists; memory is shown per module |
| **Safe** | a guest gets one room; a child cannot unlock the door; nobody else's code runs in the heart of the system | permissions per room and device, checked in one place; no third-party code inside the core; HomeSM itself arrives only from its own releases; a marketplace item is installed only by an administrator, and says who made it; free security updates |
| **Easy** | the first device works minutes after unpacking; the home screen builds itself; rules are built from plain-language cards; no text file and no code are ever required | first-run tests with people who have not seen it before |
| **Open to additions** | new devices, cards and recipes are found and installed in one place, and each says what it needs before it is installed | a marketplace in a public repository, where an automatic check decides, and each item is listed with who made it and what it needs; nothing from it runs inside the core; open contracts |
| **Grows** | a new kind of device, a larger home or a second machine is an addition, not a rebuild | the same software on every machine; modules behind one versioned contract |

## Where it runs

**Everything runs on one machine,** with nothing else required: the core, the
web app, the rules, the history, the marketplace and the device modules, side
by side.

- **Many kinds of machine.** A small hub or board, RISC-V or ARM; a laptop, a
  PC or a mini PC with Linux, Windows or macOS; a container in Docker; an
  Android tablet or phone. The same software and the same home on each: one
  backup file moves a home from one machine to another.
- **Low power by design.** Every target is set and measured on a small board
  with a 1 GHz processor and 512 MB of memory, so a fanless machine is enough.
- **Modular in its software, not in its machines.** The modules are separate
  programs on the same machine, started only when their kind of device is in
  use.
- **Several machines working together** are designed, not built. The design
  allows it, because the modules are separate programs.
- **What a small machine cannot do,** whatever the software: speech
  recognition, camera video processing and a local language model.

## Languages

The app is in 29 languages: English, Bulgarian, Chinese (Simplified),
Croatian, Czech, Danish, Dutch, Estonian, Finnish, French, German, Greek,
Hungarian, Italian, Japanese, Korean, Latvian, Lithuanian, Norwegian, Polish,
Portuguese, Romanian, Serbian, Slovak, Slovenian, Spanish, Swedish, Thai and
Ukrainian. What the home itself says, its notifications and its answers in a
chat, is in them too. Every value is shown in the person's own formats and
units.

## Open, free at home, and what is paid

| | |
|---|---|
| **Open source** | the core, the web app and the module kit (Apache-2.0), the five subsystems (GPL-3.0); the module contract, the capability catalogue, the device description format and the protocol between a home and Remote Link are published |
| **Free and unlimited for every home** | everything that runs in the home for that home, with no limit sold: devices, rules, people, history, Multihome and linked homes, the local MCP server for AI assistants (in testing); software and security updates; the marketplace catalogue and the project's own items in it; the Remote Link account |
| **Paid, monthly or yearly, per installation** | HomeSM Remote Link, a service on the internet that no home needs: an address of the home's own that is reached from anywhere, one of [several ways](remote-access/README.md) in from away |
| **Private** | the server side of Remote Link, in repositories of its own. No secret is kept in any repository, so the design stays safe if that code leaks |

HomeSM is an independent open-source project.

A support period is published for each release; security updates are free
throughout it. An installed HomeSM tells its administrators when a new
version exists. From the Linux archive and on an SMHUB it installs that
version itself, only after one of them confirms; elsewhere it only tells
([architecture.md, "Updates of HomeSM itself"](architecture.md#updates-of-homesm-itself)).
Security problems are handled by [one process](development/security.md): a
published way to report them, a list of every component, updates from one place that are checked on arrival, and
reporting of actively exploited problems as the EU Cyber Resilience Act
requires.

Remote Link holds almost nothing: an account's e-mail address, its country and
a payment reference, and nothing from inside a home. It cannot read what
passes ([Remote Link](remote-access/remote-link.md#what-it-can-see)).

## Priorities

Five priorities, in this order.

1. **Stable, mature components.** SQLite, plain HTTP and WebSocket, the
   operating system's own services. Standard protocols before private ones.
   Established Rust libraries where they are mature.
2. **Least RAM.** No interpreter anywhere. Typed values, not text. A part that
   is not used is not loaded and not running.
3. **Least CPU.** Nothing polls. A change wakes only what depends on it.
4. **Future-proof and expandable.** Versioned contracts between parts. The
   same code on one core or many, on RISC-V, ARM and x86.
5. **Least flash.** Small binaries; history written in batches and removed by
   deleting files.

## What it is not

- Not a cloud product. Everything essential works with the internet
  unplugged; Remote Link is optional and paid.
- Not a wrapper around other people's servers. Every module is our own Rust
  program.
- Not a container platform, a video recorder or a speech engine.

## Principles

1. **Local first.** The home works without the internet and without an
   account.
2. **The core never runs other people's code.** Extensions are separate
   processes or data.
3. **Typed everywhere.** A temperature is a number with a unit, a time and a
   quality, from the radio to the screen.
4. **One way to do a thing.** One command path, one module contract, one
   configuration store, one API.
5. **Every part can fail alone.**
6. **Complete on one machine.**
7. **Checked before it runs.** Configuration that cannot work is refused when
   it is saved.
8. **Measured on hardware.** An estimate is not a result.
9. **Standards before private protocols.** Other systems are reached through
   Matter, MQTT and a documented API.
10. **Nothing switches the home off.** No licence check, expired subscription
    or missing account stops a local function. Paid services add things;
    they never hold the home back. Complete local backups are free.
