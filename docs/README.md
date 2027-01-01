# HomeSM

HomeSM stands for Home Smart Manager. It is a fast, powerful smart home
control system, made by its community: open, and free to use at home. These
pages are its design, its contracts, how it is built and how it is run.

## In short

1. **What it is.** A smart home control system for low-power hardware. It
   connects a home's devices, shows and controls them, remembers what
   happened and automates them, at home, with nothing in the cloud required.
2. **Open, and free at home.** The core, the app and the module kit are open
   source, and everything HomeSM does in a home is free and unlimited, with
   no account needed. It is made by its community.
3. **Who it is for.** Households: people who are not technical, and the
   person who sets their home up.
4. **Why it is light and dependable.** Each kind of device runs as a
   program of its own, so one failing part never stops the home; values are
   typed, never text; rules are data, checked when they are saved; history
   is written in batches; rights are kept per person, room and device.
5. **Where it runs.** Everything runs on one machine, and many kinds of
   machine will do: a small fanless board or hub, RISC-V or ARM; a laptop, PC
   or mini PC with Linux, Windows or macOS; Docker; an Android phone or
   tablet. Every target is set and measured on a small board with 512 MB of
   memory.
6. **How it is built.** One **core** per hub (one home, or several of one
   family on it) holds the model, the rules and the permissions. Each kind
   of device is a **module**: a separate program on the same machine, behind
   one versioned contract, started only when it is needed. Everything is
   Rust, the modules included.
7. **Is that efficient enough?** Measured on a small 1 GHz RISC-V board: a
   command crosses the boundary between two such programs in 0.3 ms, 38,000
   value changes per second can flow through it, and an idle process of this
   kind holds 0.1 MiB of its own memory. A home produces a few changes per
   second.
8. **How it sees a home.** Devices are made of typed capabilities (on/off,
   level, temperature, lock), following the meanings of Matter where they
   exist, and every device has a declared kind (lamp, plug, lock). A value is
   a number with a unit, a time and a quality, never text. A command reports
   whether the device confirmed it.
9. **How it automates.** Rules are data in a when-if-then form, built in a
   visual editor of our own from plain-language cards. They are checked when
   saved, explain every run, and can be replayed against yesterday before
   they are trusted. There is no script language to learn.
10. **What it connects.** 48 integrations are built in
    ([the modules](#read-in-this-order)): the networks Zigbee, Thread,
    Matter, Z-Wave and Bluetooth, for the homes that have them; devices and
    services on the home network or through their makers' clouds; and any
    device over HTTP, MQTT or Modbus from a description.
11. **How people add to it.** One marketplace for recipes, device
    descriptions, holidays, [cards](contracts/cards.md) and
    [pages](contracts/pages.md) for the home screen, and apps. A recipe, a
    description, a card or a page is shared
    with one filled-in form; an app stays in its author's own repository,
    whose link is added once. An automatic check decides, and one list of
    the items, the catalogue, is published. Every item says who made it,
    Official or Community, and what it needs. Nothing from it runs inside
    the core: an [app](contracts/apps.md) is a program in a process of its
    own, and a card runs in a closed frame of the browser. An
    administrator may also install an app that is not listed, by its link,
    or attach a program of their own to their own home. Looks are designed, not
    built.
12. **Free at home.** The core, the UI and the module kit are open source
    (Apache-2.0), and so are the five subsystems (GPL-3.0). Everything HomeSM
    does in a home is free and unlimited. One service on the internet, HomeSM
    Remote Link, is paid, and no home needs it.
13. **Reaching it from away.** Off until an administrator turns it on, and in
    the way the person chooses: Tailscale, a WireGuard server, a VPN they
    have, a name of their own, or Remote Link
    ([remote access](remote-access/README.md)).
14. **How it stays current.** GitHub builds each release and
    offers it on three channels, `dev`, `beta` and `stable`
    ([checks and releases](development/ci.md)). An installed HomeSM looks
    once a day, unless that is turned off, and tells its administrators when a
    new version exists; one of
    them presses Update, and HomeSM installs it and starts again, on Linux,
    an SMHUB, Windows, macOS and in a container alike. The Android app
    downloads its new version ([updates](running.md#updates-of-homesm)).
15. **How small.** Targets on a small board with 512 MB: the core ready in
    1 s and holding 12 MiB of its own memory for a typical home (about 100
    devices, 400 values, 15 rules). Measured on an SMHUB on 30 December 2026
    with a simulated home of 54 Zigbee devices: a restart answers in 0.86 s,
    and the core, Zigbee and the phones program take 34.5 MB of memory
    together, 48.2 MB with Z-Wave, Matter and Thread on as well
    ([targets and measurements](targets.md#measured-on-an-smhub)).

## Where it stands

HomeSM is at version 1.0.0. Its parts are not equally far:

| Part | Stage | What the stage means here |
|---|---|---|
| **The core**: the app, rooms, rules, history, people, backups, updates | production | ready for daily use; a new version keeps what a home has stored |
| **Bluetooth, Wi-Fi, Ethernet, MQTT, infrared** | production | ready for daily use |
| **Zigbee** | release candidate | complete, in its last tests before production; device models that nobody has tried yet may need work |
| **Z-Wave** | release candidate | complete, in its last tests before production; device models that nobody has tried yet may need work |
| **Thread** | dev build | works, and is there to be tried; it may still change and fail |
| **Matter** | dev build | works, and is there to be tried; it may still change and fail |
| **The local MCP server** for AI assistants | in testing | built, and checked with test clients; no AI assistant has been tried against it in a home yet ([MCP](contracts/mcp.md)) |
| **HomeSM Remote Link** | for testing | runs in a test environment only ([Remote Link](remote-access/remote-link.md)) |

What each device module was verified with is on its page, and what was never
shown on real hardware is in
[targets.md](targets.md#not-shown-on-real-hardware).

## Read in this order

| Page | What it holds |
|---|---|
| [vision.md](vision.md) | What HomeSM is and for whom; what it aims at and how each aim is checked; where it runs; what is open, what is free and what is paid; principles |
| [architecture.md](architecture.md) | The system from people down to hardware: faces, the core, the module contract and what it costs, modules, the host and HomeSM's own updates; the phone; the home model, chat among the home's own things; automations and the rule editor; storage; the marketplace; the decisions and their reasons; security; limits |
| [remote-access/](remote-access/README.md) | Reaching the home from away: every way side by side, what each needs, how it is set up and which to choose (Tailscale, WireGuard, a VPN of one's own, Dynamic DNS, HomeSM Remote Link) |
| [maps.md](maps.md) | Maps in the UI: OpenStreetMap's data, OpenFreeMap's or OpenStreetMap's vector tiles fetched and kept by the home's machine, address search through Photon, Leaflet with HomeSM's own painter, where people and things are with the home's zones (People › Map); the rain radar from national weather services' pictures, which countries have one, and rain near the home for rules; settings and limits |
| [targets.md](targets.md) | Targets, what was measured on a small board, the memory budget, what is designed and not built, and what was never shown on real hardware |
| [running.md](running.md) | Installing and running HomeSM on a Linux machine, a Windows PC, an Android tablet or phone, in Docker or on an SMHUB; the first visit; adding a device and networks; bringing back a device that does not answer; replacing a broken device; options; the data folder; backups, restoring one home, bringing a home in and moving one to another hub; safe mode; several homes on one hub; a program of your own as a module |
| [adding-your-own.md](adding-your-own.md) | Every way to add something of your own (a description, an MQTT topic, a program announcing its devices over MQTT, the Commands module, a value from the web, a webhook, the API and the local MCP server, a program of your own as a module, a built-in module), what each can and cannot do and which to choose; a program in any language over MQTT worked through with `greenhouse.py` and every message |
| [modules/](modules/wled.md) | The device modules: [WLED](modules/wled.md), [Shelly](modules/shelly.md), [ESPHome](modules/esphome.md), [described devices](modules/described.md) (HTTP, MQTT, Modbus), [mqttsm, the MQTT broker](modules/mqttsm.md), [MQTT devices](modules/mqtt.md) (the devices of Zigbee2MQTT bridges, and devices announced over MQTT discovery), [Zigbee](modules/zigbee.md), [Z-Wave](modules/zwave.md), [Matter](modules/matter.md), [Thread](modules/thread.md), [Tailscale](modules/tailscale.md) (the hub on a tailnet), [the WireGuard VPN](modules/wireguard.md) (the hub in a tunnel to a WireGuard server of one's own; tssm's second module), [Dynamic DNS](modules/ddns.md) (a name kept pointing at the home's internet address: DuckDNS, Cloudflare, deSEC, No-IP, Dynu, any dyndns2 service, an address template), [the hub's hardware](modules/hub.md) (infrared, the light ring, the buzzer, the buttons, text messages through its LTE modem), [SMLIGHT devices](modules/smlight.md) (SLZB coordinators and SMHUBs on the home network: their state, radios and firmware), [Philips Hue](modules/hue.md), [UPnP](modules/upnp.md) (Sonos, media players, Denon and Marantz receivers, DLNA media servers and their libraries, routers), [online services](modules/online.md) (the weather from MET Norway or OpenWeatherMap, a solar forecast, the grid's carbon intensity, electricity prices, internet radio, a calendar from its shared link or, signed in with Google, through its API, a value from a web address, Claude or Gemini as an AI model a rule asks, with the tools of MCP servers of one's own, a voice from ElevenLabs that speaks on the home's speakers), [calendars](modules/calsync.md) (Google, Outlook, iCloud, any CalDAV server and shared links, kept in step both ways), [Google Cast](modules/cast.md) (Chromecasts, Google speakers, speaker groups), [Bluetooth](modules/bluetooth.md) (sensors and beacons), [TVs](modules/tv.md) (LG, Samsung, Android TV), [messages](modules/messages.md) (Telegram, Slack, Teams, Element, email, a web request, a web service for rules, ntfy, Pushover), [Tuya](modules/tuya.md) (Smart Life and Tuya Smart devices), [cameras](modules/camera.md) (Reolink, ONVIF, any camera by its picture or stream address), [Tasmota](modules/tasmota.md) (plugs, lights, meters and sensors running Tasmota), [printers](modules/printer.md) (state, ink and toner over IPP; page count and drum over SNMP), [EV chargers](modules/charging.md) (wallboxes through OCPP 1.6J, and evcc's loadpoints, vehicles and site: its grid meter, solar meters, home batteries and the home's use), [cars](modules/cars.md) (Tesla, Volvo, Škoda, BMW and MINI through their makers' APIs: charge, range, charging, place, locks; commands where the maker allows them), [commands](modules/commands.md) (programs on this machine as commands, sensors and switches, for those an administrator lets use them), [InfluxDB export](modules/influxdb.md) (readings and each hour's statistics copied to InfluxDB 1, 2 or 3), [TP-Link](modules/tplink.md) (Kasa and Tapo plugs, switches, lights and power strips), [P1 smart meters](modules/p1.md) (a smart meter's P1 port over a USB cable, a network bridge or HomeWizard's P1 meter), [solar and batteries](modules/solar.md) (SunSpec, Fronius, a Tesla Powerwall 2, Huawei and Sungrow inverters and batteries on the home network), [Broadlink](modules/broadlink.md) (universal remotes: infrared and radio buttons learned and sent, temperature and humidity), [phones](modules/phones.md) (who is home, from phones on the Wi-Fi), [other homes](modules/homes.md) (devices of homes linked with Multihome), [UniFi](modules/unifi.md) (UniFi Network and Protect: phones as presence, blocking them, access points, switches and their PoE ports, cameras, doorbells, sensors and lights), [FRITZ!Box](modules/fritz.md) (the router over TR-064, its hosts as presence, and FRITZ!SmartHome's DECT plugs, radiator valves, buttons and blinds), [home servers](modules/servers.md) (a Synology NAS, a UPS through Network UPS Tools, AdGuard Home), [network tools](modules/nettools.md) (whether a machine answers, Wake on LAN, an internet speed test), [SmartThings](modules/smartthings.md) (the devices of a SmartThings home, through Samsung's cloud), [Home Connect](modules/homeconnect.md) (Bosch, Siemens, Neff and Gaggenau appliances: programs, doors, alerts), [LG ThinQ](modules/thinq.md) (LG's appliances: washers, dryers, dishwashers, ovens, fridges, air conditioners, purifiers, robot vacuums), [Ring](modules/ring.md) (doorbells and cameras: still pictures, lights, sirens, batteries; the Ring Alarm and its sensors), [Roborock](modules/roborock.md) (robot vacuums: rooms, suction, mopping, wear), [Alexa Devices](modules/alexa.md) (Echo speakers and displays: announcements, do not disturb, their sensors, what plays and its volume), [Spotify](modules/spotify.md) (what plays on Spotify Connect devices: playback, volume, the device, a playlist) |
| [contracts/](contracts/README.md) | The agreements between the parts, each with its schema and checked examples: the [capability catalogue](contracts/capabilities.md), [rules](contracts/rules.md), the [module protocol](contracts/module-protocol.md), the [API](contracts/api.md), [device descriptions](contracts/device-descriptions.md), the [marketplace's manifest and catalogue](contracts/marketplace.md), [apps](contracts/apps.md), [cards people make](contracts/cards.md) for the home screen, the [holidays](contracts/holidays.md) of each country, the [remote-access protocol](contracts/remote-access-protocol.md) with the [account service's calls](../contracts/remote-link/openapi.yaml), the [app's link](contracts/app-link.md), [update files](contracts/update-files.md) (the channel files of releases), the [local MCP server for AI assistants](contracts/mcp.md) |
| [development/](development/test-setup.md) | How it is built and tested: [writing a module](development/modules.md), [a module of your own](development/own-module.md) (what a module for one's own home may use, and what is promised to one that is to be shared later), the [test set-up](development/test-setup.md), the [simulated module](development/simulated-module.md), the [dependencies](development/dependencies.md), the [security process](development/security.md), [releases](development/release.md), [the web UI](development/ui.md), [checks and releases](development/ci.md) (what runs on a pull request and on a merge, releases and their channels, the lock file of the subsystems, the dependency bot) |

## Where this lives

In the `homesm` repository: these pages under `docs/`, the machine-readable
contracts in `contracts/`, the code in `crates/` and `ui/`, and the tools in
`tools/`. How to build and check it is in the repository's
[README](../README.md).
