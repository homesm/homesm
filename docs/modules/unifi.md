# The UniFi module

The module `unifi` connects UniFi consoles: a UniFi OS console (a Dream
Machine, a Cloud Gateway, a Cloud Key, a UNVR) with its Network application
and UniFi Protect, or a Network application that runs on a machine of its
own. From the Network application it reports the site's access points,
switches and gateways, each switch's PoE ports, and the phones a person
follows, whose presence is whether the console sees them on the network;
from Protect, cameras and doorbells, lights and sensors. It is a role of the
HomeSM executable (`homesm module unifi`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and three set-up flows: `add` ("Add a UniFi console"), `follow`
("Follow a phone on UniFi") and `forget` ("Forget a UniFi console").

## Where it belongs

A UniFi console is one machine on the home network with one account, one
session and two event connections of its own: a small integration for the
local network, by the rules of
[architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives).
Network and Protect are one module because they are one console: the same
address, the same certificate, the same account and the same session, so a
console is added once and both follow. It is a module of its own, not a part
of the [camera module](camera.md) or the [phones module](phones.md), because
everything it reads comes through the console's own API, which no other
module speaks; it shares the camera module's way of serving still pictures,
and the phones module's meaning of presence. Its memory cap is 64 MiB: a
Protect console's bootstrap and a large site's port tables are read whole.

## How it talks to a console

- **HTTPS with the console's certificate pinned.** A console shows a
  certificate it made itself. While it is added, any certificate is
  accepted and its SHA-256 kept; from then on only that certificate is
  (`homesm_modkit::local`): the handshake proves the console holds its key,
  and nothing, the password least of all, goes to a machine that shows
  another. A console that does is reported in the health until it is added
  again.
- **Signed in with a local account.** On UniFi OS, `POST /api/auth/login`
  with the user name and password; the console sets the session in the
  cookie `TOKEN` and gives a CSRF token in `X-CSRF-Token`, which every change
  carries and which the console may renew in `X-Updated-CSRF-Token`. The
  Network application lives under `/proxy/network`, Protect under
  `/proxy/protect`. A Network application of its own (on 8443) signs in at
  `/api/login`, sets `unifises` and `csrf_token`, and has no Protect. A
  request refused with HTTP 401 signs in again once and is sent again. The
  password, the cookie and the token are never logged.
- **Read whole, then pushed.** When the console is reached, the module reads
  the site's devices (`stat/device`), the clients connected now
  (`stat/sta`) and known (`rest/user`), and Protect's bootstrap
  (`/proxy/protect/api/bootstrap`). From then on nothing is asked again:
  - the Network application's **event WebSocket**
    (`/proxy/network/wss/s/<site>/events?clients=v2`) pushes `device:sync`
    (a device's state, clients, ports and figures, merged into what is
    kept), `sta:sync` (clients seen), `user:sync` (a client blocked or
    allowed) and `events` (a client connected, left, roamed, was blocked);
  - Protect's **updates WebSocket**
    (`/proxy/protect/ws/updates?lastUpdateId=<id>`) pushes binary packets,
    each an action frame and a data frame with a header of 8 bytes (the
    frame's type, the payload's format, whether it is deflated with zlib, a
    byte left unused, the payload's size as 32 bits, most significant byte
    first): `add`, `update` and `remove` of cameras, lights, sensors and
    events, the changed fields only, merged into what is kept.
- **Each WebSocket is pinged every 60 seconds**; one that has said nothing
  for 150 seconds, a pong included, is closed. A WebSocket that closes or
  goes quiet, and a console that cannot be reached, make its devices
  offline; the console is tried again after 5 seconds, 30 seconds, then
  every 2 minutes, and read whole again when it answers.
- **What is not pushed is not read.** A device's figures (processor,
  memory, temperature, its clients, a port's PoE power) change when the
  console sends them in `device:sync`; a figure the console does not send
  is not asked for between full reads.

## Adding a console

The `add` flow is one form: the console's address (with `:8443` for a
Network application of its own), a user name and password, and how long a
followed phone may go unseen before it counts as away (1–30 minutes, 5
when left alone). The account is a local one made for HomeSM: in UniFi OS,
Admins & Users › Create New with Restrict to Local Access Only, the Network
application's Site Admin role (needed to block a client, switch PoE and
restart a device; View Only reads but every command is refused) and Protect's
View Only or Full Management (Full Management to switch a light). An
account with two-step sign-in cannot be used, and a UniFi cloud account is
never asked for.

The module signs in, keeps the certificate, takes the site `default` (or
the console's first, where it has no `default`; one site per console), reads
its name (`stat/sysinfo`) and whether it runs Protect (`/proxy/protect/api/nvr`
answers), and adds it. A console already here, at the same address or
showing the same certificate, is given the new login, certificate and hold
in place, and the devices removed from it in HomeSM come back. The flow ends
with the console added, or with what went wrong in plain words: the user
name and password refused, two-step sign-in asked for, too many wrong
sign-ins for a while, no UniFi sign-in at that address, no answer.

## Following a phone

`follow` asks for the console when there are several, then lists the
clients the console knows (at most 100, those connected now first, then by
when they were last seen), each by the console's name for it, its MAC
address and when it was seen. The one picked becomes a device of kind
`phone`. As in the [phones module](phones.md), a phone is followed by its
Wi-Fi address: an iPhone keeps **Private Wi-Fi Address** set to **Fixed** for
the home network, not Rotating. The core links the phone to a person on the
person's page, and the person's presence follows it
([people and presence](../contracts/api.md#people-and-presence)).

A followed client is **present** while the console lists it connected, and
is still present for the hold after it left (the `events` message that it
disconnected, or its absence from the clients when the console is read
whole), measured from when the console last saw it; it is **away** once the
hold has passed without the console seeing it again. Its `away_after` is
that hold.

`forget` lists the consoles; the one picked is stopped, its devices leave
HomeSM, its login is deleted, and the console itself is left as it is.

## The devices

| Kind | Device | Parts and capabilities |
|---|---|---|
| `access_point` | a UniFi access point (`uap`) | `main`: `uptime`, `network_clients`, `processor` (with `load_1`, `load_5`, `load_15` where it keeps them), `memory` where it reports bytes (with `total` and `usage`), `temperature_measurement` where it has a sensor, `restart` |
| `network_switch` | a UniFi switch (`usw`) | `main` as above; each port that can give PoE a part `port_<n>` (labelled with the port's name): `onoff` (PoE given), `power_measurement` (`power`, the port's PoE power, 0 while off; `voltage`), `restart` (its power cut for a moment) |
| `router` | a gateway (`ugw`, `udm`, `uxg`) | as a switch |
| `other` | another adopted device (a UniFi power distribution unit, a building bridge) | `main`: `uptime`, `restart` |
| `phone` | a followed client | `main`: `presence` (`present`, `away_after`), `network_access` (`allowed`; `allow`, `block`) |
| `camera` | a Protect camera | `main`: `camera` with `motion`, `person`, `vehicle`, `animal` (those the camera recognises), `stream` and `small_stream` where its channels' RTSP is on, the feature `snapshot` |
| `doorbell` | a Protect doorbell | as a camera, and `ring`: `button` (`pressed`) |
| `light` | a Protect light (UP FloodLight) | `main`: `onoff`, `level` (0–100), `occupancy` (its motion sensor) |
| `contact_sensor`, `leak_sensor`, `motion_sensor` | a Protect sensor (UP Sense), by where it is mounted: a door, a window or a garage door; a leak; elsewhere | `main`: `contact` (mounted on a door, a window or a garage door) or `water_leak` (mounted for a leak), `occupancy`, `temperature_measurement`, `humidity_measurement`, `illuminance_measurement`, `battery` (`level`, `low`) |

Every device's id is `unifi_` and its MAC address (`unifi_client_` for a
followed client), and it is identified by `mac`. A device of the console
has maker Ubiquiti, its model (the Network application's model code, or
Protect's market name), its firmware version, an update waiting where the
console says one is (`upgradable` with `upgrade_to_firmware`, Protect's
`latestFirmwareVersion`), and the console's name for it as the suggested
name.

**Availability.** A Network device is `online` while the console says it is
connected (state 1), upgrading or being provisioned (4, 5), `offline`
otherwise and while it is disabled. A Protect device follows its `state`
(`CONNECTED`, `DISCONNECTED`). Every device is `offline` while its console
cannot be reached or its WebSockets are closed, and back with the next full
read. A followed client is `online` while its console is.

**Values.** `uptime`'s `since` is worked out from the device's running time,
and kept while it moves by less than 30 seconds. A camera's `motion` is
Protect's `isMotionDetected`. `person`, `vehicle` and `animal` are true from
a smart detection's event (`smartDetectZone`, `smartDetectLine`,
`smartDetectLoiterZone` with its `smartDetectTypes`) until the event ends,
or for 2 minutes at most when the console never ends it; a package, a
licence plate or a face is not one of the catalogue's detections and is
left out. The `stream` is `rtsp://<console>:7447/<alias>` of the channel with
the largest picture whose RTSP is on, the `small_stream` that of the
smallest, without a login: a player signs in with an account of the
console. A light's `level` is Protect's six levels as 17, 33, 50, 67, 83 and
100 %. A sensor's figures are its `stats`; its leak is true while Protect
holds a time of one (`leakDetectedAt`, `externalLeakDetectedAt`).

**A ring** is the doorbell's `ring` part pressing: once per ring, however
the console tells it (a `ring` event, the doorbell's `lastRing`).

## Commands

| Part | Command | What the console is asked | Outcome |
|---|---|---|---|
| a phone's `main` | `network_access.block`, `allow` | `POST cmd/stamgr` with `block-sta` or `unblock-sta` | confirmed when the console takes it; the router keeps the block while HomeSM is not running |
| a device's `main` | `restart.restart` | `POST cmd/devmgr` with `restart` | sent: the device goes offline and is back when it reports again |
| `port_<n>` | `onoff.turn_on`, `turn_off`, `toggle` | `PUT rest/device/<id>` with the device's `port_overrides`, this port's `poe_mode` set to `auto` or `off` and the others as they were | confirmed when the console takes it |
| `port_<n>` | `restart.restart` | `POST cmd/devmgr` with `power-cycle` and the port | sent |
| a camera's `main` | `camera.snapshot` | `GET /proxy/protect/api/cameras/<id>/snapshot` | confirmed with the picture's address on this machine ([Pictures](#pictures)) |
| a light's `main` | `onoff.*`, `level.set_level` | `PATCH /proxy/protect/api/lights/<id>`: `lightOnSettings.isLedForceOn`, and `lightDeviceSettings.ledLevel` 1–6 for a level (0 turns it off) | confirmed when the console answers with the light |

A command for a device the module does not have is refused at once (1001),
one its part does not take (1002), a level outside 0–100 (1003), and one for
a console with too many commands waiting (1004); nothing is sent. A command
for a console that cannot be reached fails with that reason.

## Pictures

A still picture is fetched from the console, kept in memory and served at
`http://127.0.0.1:<port>/p/<token>.jpg` for 10 minutes, as the
[camera module](camera.md#pictures) serves its own: the token is 32 random
characters, the port is on the loopback address only and opened with the
first picture, at most 4 pictures of at most 2 MiB are kept, the oldest let
go first, and a `DELETE` of the address lets one go at once. The address is
the command's result `picture`, for the [messages module](messages.md) to
attach to a notification and for the core, which shows it in Chat and on a
camera's card ([API](../contracts/api.md#a-cameras-still)); no picture or
video passes through the module protocol.

## Its files

- `consoles.json` (format 1): each console's address and port, whether it
  is UniFi OS, the SHA-256 of its certificate, its site, its own name,
  whether it runs Protect, the hold, the clients followed (their MAC
  address and the console's name for them), the devices removed in HomeSM
  (not reported again until the console is added again), and its devices
  as last described, so that they are described the same while the console
  cannot be reached.
- `secrets.json` (format 1, readable by the module's user only): each
  console's user name and password, which serve no other console.

Who is present, what a camera saw and the values are not kept. Both files
are in the module's backup.

## Health

`ok` while every console is reached; `degraded` with the reason in plain
words for a console that cannot be reached or refuses its login, for one
that shows another certificate than when it was added (named by its
address, until it is added again), and for files that cannot be read.

## Options

`--away-after-s <n>` sets every console's hold to `n` seconds, shorter than
a person may choose; for tests.

## Limits

| Limit | Value |
|---|---|
| Consoles | 4 |
| Network devices per console | 128 |
| Protect's cameras, lights and sensors per console | 64 |
| PoE ports per switch | 64 |
| Clients followed per console; listed to follow from | 32; 100 |
| Devices removed in HomeSM, kept per console | 256 |
| An answer of the Network application or Protect (a bootstrap, a device list, a still picture) | 4 MiB; a still picture 2 MiB |
| An answer to a sign-in or a command | 64 KiB |
| A WebSocket message, a Protect packet unpacked | 1 MiB |
| A request | 3 s to connect and 3 s for TLS; 10 s in all, 20 s for a large read |
| Smart detections under way per console; one never ended | 64; ended after 2 minutes |
| Commands waiting for one console | 16 |
| Pictures kept; for | 4 of at most 2 MiB; 10 minutes |
| Picture connections at once; each | 4; 30 s |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| A name kept | 60 characters |
| Pings; quiet before a WebSocket is closed | every 60 s; 150 s |
| Trying again | 5 s, 30 s, then every 2 minutes |

## How it is verified

| What | On what |
|---|---|
| A switch with four ports, two of them giving PoE and one with PoE off, and an access point with figures, temperature and an update waiting, described and read; the port overrides kept and changed; clients known and connected listed in order; client events read; paths of UniFi OS and of a Network application of its own | unit tests, on `tests/fixtures/network_devices.json`, written from an open-source integration's recorded answers |
| A camera, a doorbell with smart detections, a light and a door sensor described and read; RTSP addresses; light levels both ways; Protect's packets encoded and decoded, deflated or not, and one cut short refused | unit tests, on an open-source integration's recorded Protect answers (`tests/fixtures/`) |
| The files read and written, the login file readable by the module's user only, no password in a shown login or session | unit tests |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; adding a console with a wrong password (its reason) and the right one, its certificate kept; every device announced and read; a device's push; following a phone, present, still present for the hold after it left, away, back; blocking it (the console's call checked) and allowing it after the session ran out (signed in again); a PoE port switched off (the overrides checked) and a port's power cycled; refusals 1001, 1002, 1003; a camera's motion, a doorbell's person seen and ended, a ring told twice pressing once, a still picture fetched from this machine, a light switched on and dimmed, a sensor's door and temperature; a device removed and kept away; both WebSockets closed, the devices offline and back, read whole again; forgetting the console | `tests/e2e.rs`, against a fake UniFi OS console on a local port that answers HTTPS with a test certificate, the Network application's API and event WebSocket, and Protect's bootstrap, binary updates, pictures and lights |
| A console that comes back with another certificate: offline, the health `degraded` naming it, and no sign-in sent | `tests/e2e.rs` |

An open-source integration's recorded answers (Apache-2.0) are used for the
shapes of the console's answers; the README in `tests/fixtures/` names each file's
source. It has not run against a real console. Not verified: real consoles'
answers and pushes (how often `device:sync` comes, which events a firmware
sends, Protect's packets from a real UNVR), a Network application of its own
on 8443, consoles with several sites, the WebSocket going quiet (the
150-second check), and memory with a large site.

## What it does not cover

- Sites other than the first one of a console.
- UniFi's cloud and its accounts, and Protect's public API with its API key.
- Wi-Fi networks switched on and off, port forwards, firewall and traffic
  rules, client traffic figures, speed tests run by the gateway, and DPI.
- Protect's recordings and timeline, chimes, viewports, an alarm hub,
  package, licence plate and face detections, a camera's privacy mode,
  spotlight or speaker, and PTZ.
- Adopting, upgrading or locating devices.
