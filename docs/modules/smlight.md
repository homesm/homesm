# The SMLIGHT devices module

The module `smlight` connects SMLIGHT's own devices on the home network:
**SLZB devices** (the SLZB-06 family, the SLZB-MR and U models, the
SLZB-Ultima) through SLZB-OS's API v3, and **SMHUBs** through the SMHUB API
2.0. It finds them, shows how they are, their radios and the programs on a
hub, restarts them, and updates their firmware and their radios' through
HomeSM's [firmware updates](../contracts/module-protocol.md#firmware-updates).
It is a role of the HomeSM executable (`homesm module smlight`) and speaks
the [module protocol](../contracts/module-protocol.md). It offers `setup`,
`remove` and `firmware`, and two set-up flows: `add` ("Add an SLZB device or
an SMHUB", purpose `add`) and `reconnect` ("Reconnect an SMLIGHT device",
purpose `reconnect`). It connects `lan`; its brands are SMLIGHT, SLZB and
SMHUB.

It shows and controls the devices themselves. What runs through their radios
belongs to the modules of those networks: a Zigbee network on an SLZB's
radio is the [Zigbee module's](zigbee.md), a Thread network the [Thread
module's](thread.md). The module never opens a radio, and never connects to
an SLZB's radio port.

## SLZB devices and SMHUBs

| | SLZB devices | SMHUBs |
|---|---|---|
| Their interface | SLZB-OS's API v3: resources under `http://<address>/api/v3/`, and one WebSocket, `/api/v3/ws`, with subscriptions to resources (SLZB-OS `docs/design/web-api-v3.md`) | the SMHUB API 2.0 of `smhubd`: resources under `https://<address>/api/v2/`, and the event connection `/ws/v2/events` (smhub-core `api/openapi.yaml`) |
| Recognised by | their mDNS announcement `_slzb-06._tcp`, then API v3's public `GET /api/v3/health` | API 2.0's public `GET /api/v2/system`, and nothing else |
| The minimum | SLZB-OS with API v3 (below) | the SMHUB API 2.0: the hub's software `smhub-services` 2.0.0 |
| Signing in | the device's web password, when one is set | an API token of the hub's, when the hub asks for sign-in |
| Firmware | SLZB-OS, and each radio's | the hub's operating system, and each radio's |

### Which devices get the message

A device whose firmware is too old is shown in the search and cannot be
chosen, with the UI's words for it ([firmware too
old](../contracts/module-protocol.md#firmware-too-old)): "HomeSM works with
this device from firmware v3.4.5.dev1 on. Your device runs v2.7.6. Update its
firmware, then add it again." The module gives no link: SMLIGHT's update
instructions are not public. A device
added already that later runs an older firmware is reported with
`firmware_required` and not used until it is updated.

- **SLZB devices get it.** Their version can be read on every SLZB-OS
  ([below](#reading-an-slzbs-firmware)), so a device without API v3 is shown
  with the version it runs.
- **SMHUBs do not.** An SMHUB is recognised only through the SMHUB API 2.0.
  A hub with the hub's earlier software (`smhub-services` 1.x, whose API is
  another) is not an SMHUB to the module: the module reads nothing of it and
  asks it nothing else, the search does not list it, and when no SMHUB
  answered, the search says "No SMHUB was found."

### The minimum firmware

| | Minimum | Where it comes from |
|---|---|---|
| SLZB-OS | API v3, from SLZB-OS v3.4.5.dev1 (2026-11-03); v3.4.5.dev0 has no API v3. HomeSM names **v3.4.5.dev1** in its message | SLZB-OS's `src/defines.h` and its tags |
| SMHUB | the SMHUB API 2.0 (`info.version` 2.0.0; `System.core_version` 2.0.0) | smhub-core's `api/openapi.yaml` and `packaging/smhub-services/CONTROL/control` (`2.0.0-1`) |

An SLZB device that answers API v3 is used whatever its number; one that
does not is too old. SLZB-OS writes its versions `v<major>.<minor>.<patch>`,
and a development build `.dev<n>` comes before the release of its number.

## Finding devices

The `add` flow starts with a progress step while the module asks the home
network, then lists what it found.

1. **The questions.** One mDNS question for each of `_slzb-06._tcp.local`,
   `_esphomelib._tcp.local` and `_smhub._tcp.local`, and one for the address
   of `smhub.local`, sent to 224.0.0.251:5353 from an ordinary port, so that
   devices answer the module directly; then 3 seconds of listening. It also
   asks this machine (`http://127.0.0.1:8000/api/v2/system`), which answers
   on an SMHUB.
2. **What each answer is.**
   - **An SLZB device:** an answer to `_slzb-06._tcp`. Its TXT names the
     radio (`radio_type`, `baud_rate`, `data_flow_control`) and the chip's
     hardware address (`mac`); its SRV port is the radio's port, so the
     device's page is asked on port 80 of the address the answer came from.
     The module asks `GET /api/v3/health`
     (public): `{"ok": true, "fw": "v3.4.5"}` is API v3. Then
     `GET /api/v3/auth` (public) says whether a web password is set, and
     without one `GET /api/v3/system` gives its model, name and firmware.
     A device without API v3 is asked only for its firmware's version ([below](#reading-an-slzbs-firmware)).
   - **An SMHUB:** a hub announces no service of its own today
     ([what it needs](#what-it-needs-from-smhub)). The module takes as a
     candidate an answer to `_esphomelib._tcp` named `rtos-smhub-…` or whose
     TXT has `project_name=smlight.smhub` (the ESPHome firmware on the hub's
     second core, which `smhub-broker` announces through Avahi), an answer
     for `smhub.local` (the hub's host name until a person changes it, and
     the name in its certificate), and an answer to `_smhub._tcp`. Each
     candidate is asked `GET https://<address>/api/v2/system`, first at the
     address its answer came from, then at the addresses its A record names
     (a hub's ESPHome announcement may carry an address the hub had
     before); an answer in the shape of the SMHUB API 2.0's `System` (with
     its `family`, `model` and `core_version`) makes it an SMHUB. Anything
     else is not one. The TXT `mac` of that announcement is the second
     core's, never the hub's id: the id comes from the hub's API
     ([below](#an-smhub)).
   - **This hub:** when this machine answers on `127.0.0.1:8000` in that
     shape, HomeSM runs on an SMHUB, which is listed first as "This hub"
     ([below](#the-smhub-homesm-runs-on)).
3. **The choice** arrives as `setup.updated`: each device found, by the name
   it carries, with its model, its address and its firmware ("SLZB-Ultima3 ·
   192.168.1.13 · SLZB-OS v3.4.5"), and "Enter an address", nothing else:
   "Add a device" searches again with its own "Look again".
   A device found twice (an SMHUB by its ESPHome service and by its host
   name) is listed once, by its hardware address. A device whose firmware is
   too old carries `firmware_required` and cannot be chosen. A device that
   asks for its password says so ("asks for its password"). When no SMHUB
   answered, the step's text says "No SMHUB was found." A device added
   already is listed as added, and gets its new address if it moved.
4. **An address** typed in: an IP address or a host name, with `:port`
   when it is not the usual one. The module asks it as an SLZB device
   (`/api/v3/health`), then as an SMHUB (`/api/v2/system`), then as an SLZB
   device on older firmware. A device too old gives an `error` step with
   `firmware_required`, naming the device by its name and model; an address
   where neither answered gives the form again with "No SLZB device or
   SMHUB was found at this address."
5. **Signing in** where the device asks for it ([below](#signing-in)), then
   a progress step while the module opens the device's connection and reads
   it, and `done`. The device and its radios appear with `inventory.changed`.

A choice is answered with `{"choice": "<id>"}`, the address form with
`{"address": "192.168.1.13"}`. The search proves nothing of who holds a
device, so in a building only the building's administrators start it
([module protocol](../contracts/module-protocol.md#who-holds-the-device)).

### Reading an SLZB's firmware

So that the message can say which firmware the device runs, the module reads
the version on every SLZB-OS, newest way first:

| SLZB-OS | Asked | The version |
|---|---|---|
| with API v3 | `GET /api/v3/health` (public) | `fw` |
| from v2.3.6, without API v3 | `GET /ha_info`, the API v2 that SLZB-OS keeps for other home automation systems | `Info.sw_version`; also `model`, `hostname` and `MAC`. While a web password is set the answer is `401`, and the version is not known |
| before v2.3.6 (no `/ha_info`) | `GET /api2?action=0&page=0` where `/ha_info` is not found (`404`), `GET /api?action=0&page=0` where it answers the text `URL NOT FOUND` | the JSON in the answer's header `respValuesArr`: `BUILD`, or on the 0.9.9 builds the first word of `VERSION`; also the model (`DEVICE`, or `hwRev` on the 0.9.9 builds) |

Sources: SLZB-OS's `docs/webui-v3/PLAN.md` (section 2, the API v2 contract)
and its recording `tests/api_v2/golden/`, and pysmlight's `web.py` and
`payload.py`, which read old devices this way. A version that is not known
is left out of `firmware_required`, and the UI says "Your device runs an
older one."

## Signing in

### An SLZB device

SLZB-OS asks for nothing unless its web password is set (`GET /api/v3/auth`
says whether). When it is, the set-up asks for the device's user name and
password once, on a form (the password as a password field). The module
signs in as the device's own page does: `GET /api/v3/auth/challenge`, then
`POST /api/v3/auth/login` with a Digest response (MD5, `qop=auth`), and uses
the session cookie `SLZB_SID3` for its requests and its WebSocket.

- **What it keeps** is not the password but the Digest key the device checks,
  MD5 of `user:slzb:password`, so that it can sign in again when the session
  ends (seven days after its last use, a newer sign-in, a new password) and
  never holds the password, which a person may use elsewhere.
- **One try per answer.** SLZB-OS locks an address for a minute after five
  wrong attempts, and a sign-in it refuses is never tried again by the
  module itself: the device goes `offline`, the health says why, and the
  `reconnect` conversation asks for the password again.
- **On the wire:** SLZB-OS serves its API over HTTP on port 80 only. The
  password never crosses the network (Digest); the session cookie does, on
  the home network.

### An SMHUB

`GET /api/v2/system` says whether the hub asks for sign-in (`auth.required`).

- **A hub that asks for none** (open on its network) is used without a
  token, and the module keeps nothing. When the hub starts asking, its
  answers become `401`: the device goes `offline` with the reason, and the
  `reconnect` conversation asks.
- **A hub that asks** gets a form with the hub's user name and password, or
  a token made on the hub's own page (the form's third field). With the name and password the module
  signs in (`POST /api/v2/session`), makes a token named "HomeSM on" and
  this machine's host name, at most 40 characters (`POST /api/v2/tokens`),
  signs out (`DELETE /api/v2/session`) and keeps only the token. The
  password is used for that once and never kept. The hub limits sign-in
  attempts for all its accounts together, so each answer of the form is one
  try.
- **The token** acts as the account that made it, and the hub refuses it
  for sign-in, accounts, tokens and the terminal.
  It goes as `Authorization: Bearer` with every request and with the event
  connection. Since the hub refuses a token for managing tokens, the module
  cannot revoke its own: removing the device leaves it in the hub's list of
  tokens, named "HomeSM on …", where a person revokes it. A token the hub
  revoked gives `401`, and the `reconnect` conversation asks again.
- **The certificate.** Another hub is reached over HTTPS on port 443 only,
  so that the token never crosses the network in the clear. Its certificate
  is the hub's own, signed by itself (`CN=smhub.local`), so the module pins
  it by its SHA-256 when the person adds the hub on their own network, and
  accepts no other. A hub that shows another certificate goes `offline` with
  the reason; the `reconnect` conversation offers to trust the new one.

### Where secrets live

The Digest keys, the tokens with their ids and the pinned certificates are
in the module's own file ([its file](#its-file)), readable by the module's
user only. They are never sent to the core, never shown again and never
written to the log; the home's backup holds them as it holds a network's
keys. The module keeps no names, rooms or rights: a device's name is the one
it carries, sent as its main part's label.

## How it talks to a device

Nothing is polled. Each device has one connection that pushes every change;
when the connection opens, and after the device says it dropped changes, the
module reads the resources it follows once.

### An SLZB device

- **One WebSocket**, `ws://<address>/api/v3/ws`, with the session cookie
  when the device has a password, and no `Origin` header. After
  `{"t": "hello"}` the module subscribes:
  `{"op": "sub", "r": ["system", "network", "internet", "radios", "radioflash", "ota", "leds", "updates"]}`,
  `lte` too on a device with the LTE add-on's slot (`system.flags.lte`),
  and `zhb` or `otbr` while one of its radios runs the device's own Zigbee
  network or its Thread border router. A resource a model lacks answers
  `404` and is left out, never a failure: no model table is kept, every
  part and value comes from what the device reports.
- **Read once:** SLZB-OS sends nothing on a subscription, so the module then
  reads each of them with `GET /api/v3/<resource>`, and asks
  `POST /api/v3/internet/check` once, whose result is pushed.
- **Then pushed:** `{"t": "res", "r": "<resource>", "d": {…}}` carries only
  what changed, whoever changed it; the module merges it and sends readings
  for what changed. `{"t": "resync"}` (the device dropped messages) makes it
  read the subscribed resources again, once.
- **What watching costs the device:** while a client subscribes, SLZB-OS
  looks at its memory and temperature at most every 5 s and at its links
  every 3 s, as for its own page, and sends only a real change (free memory
  by 4 KB, the temperature by 1 °C).
- **A device that goes away:** SLZB-OS sends no WebSocket pings, so the
  module sends `{"op": "ping"}` after 60 s without a message and takes the
  device as gone without `{"t": "pong"}` within 15 s. The device is reported
  `offline` and its values `unavailable`; the module connects again after
  1, 2, 5, 10, 30 and then every 60 seconds. After three failures in a row,
  and after every 20 more, it asks the network for the device's
  announcement (at most every 5 minutes) and follows a device that answers
  with the same hardware address at a new address.

### When the device's two sessions are taken

SLZB-OS keeps at most two live sessions (`web.maxSessions`), one per open
copy of its web page. When both are taken, for example by its page open in
two browser tabs, the device answers `{"t": "error", "code": "too_many_sessions"}`
and closes. The module then:

- reads the resources it follows once over HTTP, so that the device's page
  in HomeSM shows how the device is at that moment;
- reports the device `online` (it answers) with its values `stale`, each
  with the time it was last heard, and the health says "The web page of
  SLZB-Ultima3 is open in two places; HomeSM watches it again when one
  closes.";
- tries the WebSocket again after 1, 2, 5, 10, 30 and then every 60 seconds,
  and reads nothing in between.

While HomeSM watches a device it holds one of the two, so the device's own
page shows live changes in one tab; a second tab is refused by the device
([what it needs](#what-it-needs-from-slzb-os)).

### An SMHUB

- **The event connection**, `wss://<address>/ws/v2/events` (on this hub
  `ws://127.0.0.1:8000/ws/v2/events`), with the token. The module subscribes:
  `{"op": "sub", "resources": ["system", "metrics", "network", "services", "apps", "updates", "radios"]}`,
  without `metrics` on this hub ([below](#the-smhub-homesm-runs-on)).
- **Read once:** the hub answers each subscription with the resource's
  `state` once; that is the read when the connection opens, and nothing else
  is asked.
- **Then pushed:** `state` again whenever a resource changes (the whole
  resource, as its `GET` answers), and `operation` for every operation (a
  radio flashed, the operating system updated), sent to every connection.
  `{"type": "reload"}` (the module fell behind) makes it unsubscribe and
  subscribe again, which sends each state once more.
- **A hub that asks for sign-in and is searched for** names its id only
  after sign-in; one added already is known in the search by its address.
- **What watching costs the hub:** the hub watches its services, apps and
  updates through the kernel's file notifications whether or not anyone
  listens. While someone subscribes to `metrics`, it sends them every 3 s;
  the module passes the first at once and then one reading a minute to the
  core, on the minute, the last it heard. While someone subscribes to `network`, it runs
  `nmcli monitor`.
- **A hub that goes away:** the same ping after 60 s of silence, the same
  pauses before connecting again, and the same search for its hardware
  address at a new address.

The module does not offer `refresh`: it reads a device once each time its
connection opens, which is when the device is back.

## The devices

### An SLZB device

| Field | From SLZB-OS |
|---|---|
| id | `slzb_` and the device's hardware address: `slzb_58e6c5123456`, the same across restarts and new addresses |
| identifier | `mac`: the chip's own hardware address, which the device announces as `mac`; for a device typed in by its address, `network.status.wifi.mac` of API v3 (listed with Wi-Fi off too; the cable interface's `status.ethernet.mac` is another), and on a firmware without API v3 `/ha_info`'s `MAC` |
| maker, model | SMLIGHT; `system.model` ("SLZB-Ultima3") |
| versions | software `system.fw` ("v3.4.5"), hardware `system.hwRev` |
| firmware | SLZB-OS's updates ([below](#firmware-updates)) |
| kind | `computer`: it runs programs of its own |
| label of `main` | `system.name`, the device's host name |

| Part | Capability | Values | From SLZB-OS |
|---|---|---|---|
| `main` | `temperature_measurement` | temperature | `system.temp`, the chip's own sensor, °C |
| | `memory` | used, total, usage | `system.mem.ram`: `total` less `free`, and `total` |
| | `storage` | free, used, total, usage | `system.mem.fs` |
| | `uptime` | since | the time `system.uptimeMs` was read or pushed less its value; a start that moved by less than 10 s is the same start |
| | `network_link` | medium, speed, address | `network.mode` (`ethernet`, `wifi`, `usb`; `mobile` while LTE carries the traffic: `lte.primary` and `lte.status.state` `connected`); the cable link's `speed` (its Mbit/s in bit/s); the address of the link in use |
| | `signal` | strength | `network.status.wifi.rssi`: declared only while `network.mode` is `wifi`, and the device is reported again when its mode changes; read when the connection opens, as the device does not push the signal by itself |
| | `internet_connection` | state | `internet.state`: `ok` connected, `none` disconnected; `checking` connecting only while no state is known, so that the device looking it up again (when the module connects) keeps the last state and writes no change; `unknown` no value |
| | `restart` | | |
| `leds`, labelled "LEDs" | `onoff` | on | `leds.disabled`, the other way round |
| `night_mode`, labelled "LED night mode" | `onoff` | on | `leds.nightMode.enabled`; its hours stay as set on the device's page |

The parts have no kind of their own, so the LEDs are never among "every
light in the Hall".

### A radio of an SLZB device

Each radio chip is a device of its own, so that its firmware is updated on
its own and a radio that stops answering is one device that does. It is
`part_of` the SLZB device: it stays in the device's room, and the device's
page shows it as one of its parts ([API](../contracts/api.md#a-device-built-into-another)).

| Field | From `radios.radios[]` |
|---|---|
| id | the device's id, `_r` and the radio's number as the device numbers it, 1 to 3: `slzb_58e6c5123456_r1` |
| identifier | `vendor`, `slzb:<hardware address>:radio<n>` |
| maker, model | by `family`: Silicon Labs (`efr32`, `zwave`) or Texas Instruments (`cc26`); the chip and "radio" ("EFR32MG24 radio") |
| versions | software `fw.version` (the date of the firmware, `20260601`); none while SLZB-OS does not know it (`null`), and such a radio is offered no update |
| firmware | the radio's updates ([below](#firmware-updates)) |
| kind | `other` |
| via, part_of | the SLZB device |
| suggested name | the device's name and "radio" with its number ("SLZB-Ultima3 radio 1") |
| availability | the SLZB device's, and `offline` while the device says that the radio does not answer ([problems](#problems)) |

| Capability | Values | From |
|---|---|---|
| `network_radio` | role | `mode`: `coordinator` zigbee_coordinator, `router` zigbee_router, `zigbee_hub` zigbee_hub, `thread_rcp` thread_radio, `thread_br` thread_border_router, `zwave_eu`, `zwave_us` and `zwave_anz` zwave_controller; `multipan`, `remote_router` and `unknown` other |
| | in_use | `socket.clients` above 0: a program is connected to the radio's port; left out in the modes without a port (`zigbee_hub`, `thread_br`), where the device runs the network itself |
| | address | `tcp://<address>:<socket port>`, in the modes with a port |
| `restart` | | |

### An SMHUB

| Field | From the SMHUB API 2.0 |
|---|---|
| id | `smhub_` and the hardware address of its Ethernet interface (`network.interfaces`, kind `ethernet`): `smhub_123456d0c2a1` |
| identifiers | `mac`; `vendor`, `smhub:<system.device_id>`, when the hub has one |
| maker, model, model_id | SMLIGHT; `system.product` ("SMHUB Essential"); `system.model` ("essential") |
| versions | software `system.os_version`, hardware `system.hardware_revision` |
| firmware | the operating system's updates ([below](#firmware-updates)) |
| kind | `computer`: it runs programs of its own |
| label of `main` | `system.hostname` |

| Part | Capability | Values | From |
|---|---|---|---|
| `main` | `processor` | usage, load_1, load_5, load_15 | `metrics.cpu_percent`, `metrics.load` |
| | `memory` | used, total, usage | `metrics.memory` |
| | `uptime` | since | the time of the reading less `metrics.uptime_s` |
| | `network_link` | medium, speed, address | the connected interface with a gateway, a cable one first: its `kind` (`ethernet`, `wifi`, `usb`; `lte` as mobile), `speed_mbps` in bit/s, its first address |
| | `internet_connection` | state | `network.internet`: true connected, false disconnected; null no value |
| | `restart` | | |
| `storage_user`, and `storage_sdcard` while a card is mounted (`system.features.sdcard`) | `storage` | free, used, total, usage | `metrics.storage[]`, by `id` |
| `app_<name>`, labelled with the app's name | `program` (feature `control`), `restart` | state, version | each installed app that runs as a service and is not part of the hub itself (`apps.apps[]` with `installed` and `is_service`, without `system`): its service's state, `installed_version` |
| `svc_<name>`, labelled with the service's name | `program` | state | each of the hub's own services (`services.services[]` of kind `system`), only watched |

A part's id is `app_` or `svc_` and the name with each character other than
a to z and 0 to 9 as `_`, at most 32 characters. The state: `started`
running, `starting`, `stopping`, `stopped` and `inactive` stopped, `crashed`
failed; `unknown` no value. On the hub HomeSM runs on, `main` has no
processor, memory or running time and there are no storage parts
([below](#the-smhub-homesm-runs-on)).

### A radio of an SMHUB

| Field | From `radios.radios[]` |
|---|---|
| id | the hub's id and `_r` with the radio's `index`: `smhub_123456d0c2a1_r1` |
| identifier | `vendor`, `smhub:<hardware address>:radio<index>` |
| maker, model | by `vendor`: Texas Instruments (`ti`) or Silicon Labs (`silabs`); the chip and "radio" ("CC2652P radio") |
| versions | software `firmware.version` |
| firmware | the radio's updates ([below](#firmware-updates)) |
| kind | `other` |
| via, part_of | the SMHUB |
| suggested name | the hub's name and "radio" with its index ("SMHUB radio 1") |

Its part `main` has `network_radio`: `role` from `firmware.mode`
(`zigbee_coordinator`, `zigbee_router`; `thread` thread_radio; `zwave_eu`,
`zwave_us` and `zwave_anz` zwave_controller; no value without firmware),
`in_use` and `used_by` from `in_use_by` (the app or service that holds the
radio's port), and `address`, the radio's serial port on the hub (`port`,
`/dev/ttyS1`). An SMHUB restarts no single radio; the program that holds it
is restarted instead.

## Removing a device

Removing an SLZB device signs the module out of it
(`POST /api/v3/auth/logout`), closes its connection and forgets its key;
removing an SMHUB closes its connection and forgets its token, which stays
in the hub's list of tokens until a person revokes it there
([above](#an-smhub)). Their radios' devices go with them. A radio's device alone is
not removed (1002): it is part of its device.

## Commands

| Part | Command | Sent | Outcome |
|---|---|---|---|
| an SLZB's `main` | `restart` | `POST /api/v3/system/reboot` with `{}` | `confirmed` when the connection opens again and `system.uptimeMs` shows a start after the command ("SLZB-Ultima3 started again."); `failed` on `503 no_memory` (the device could not restart) |
| `leds` | `turn_on`, `turn_off`, `toggle` | `PATCH /api/v3/leds` with `{"disabled": false}` or `true`; `toggle` from the state it last reported | `confirmed` by the state in the answer |
| `night_mode` | `turn_on`, `turn_off`, `toggle` | `PATCH /api/v3/leds` with `nightMode`: `enabled`, and `start` and `end` as last read | the same |
| an SLZB radio's `main` | `restart` | `POST /api/v3/radios/<n>/restart` with `{}` | `confirmed` on its `{"ok": true}`, the only sign the device gives ("SLZB-Ultima3 restarted radio 1.") |
| an SMHUB's `main` | `restart` | `POST /api/v2/system/reboot` | `confirmed` when the event connection opens again and `system.uptime_s` shows a start after the command |
| an app's part | `start`, `stop`, `restart` | `POST /api/v2/services/<service>/start`, `stop` or `restart` | `confirmed` when its state shows running (`start`, `restart`) or stopped (`stop`), in the answer or the next `services` state |

Every command is checked first: a command a part does not have is refused
with 1002, any command to a device whose connection is down with 1006, and
the device's own refusal (`409 update_running` while an update runs) ends
it `failed` with the reason in plain words. A change to an SLZB device
always carries a JSON body (`{}` where there is nothing to say), as SLZB-OS
asks of a change that does not come from its own page. Restarting the hub
HomeSM runs on restarts HomeSM too.

## Firmware updates

The module offers `firmware`. The SLZB device, the SMHUB and each of their
radios carry `firmware`; their installed version is `versions.software`.

| Device | Looking (`firmware.check`) | Installing | Progress |
|---|---|---|---|
| SLZB-OS | SMLIGHT's update server, `https://updates.smlight.tech/services/api/slzb-06x-ota.php?type=ESP` (`type=ESPs3` for a device with `system.flags.u`, an ESP32-S3: the U models, the MR U models and the Ultima), `{"fw": [{"rev", "ver", "notes", "link"}]}`: the newest `ver` newer than the installed one, in the device's own update channel (`updates.channel`: `release` takes the builds without `.dev`, `dev` those with it, `any` all); on an Ultima (`system.flags.ult`) nothing below v3.2 | `POST /api/v3/ota/url` with the image's `https://` address from that list: the device downloads and writes it itself, then restarts | `ota`, pushed on every per cent: `downloading` and `writing` are `running` with their progress; `done`, then the restart: the update is `done` when the device is back with the new `fw`; `error` is `failed` with its reason |
| A radio of an SLZB | the same server, `type=ZB&format=slzb&device=<system.devType>&idx=<the radio's idx, from 0>&hw=<system.hwRev>`, as SLZB-OS's own page asks it; the server picks the right chip's firmware for a model with two radios itself. The answer is a list of `{"type", "baud", "prod", "rev", "notes", "link"}` (`type` and `rev` are texts): the entries of the radio's firmware type (by its mode: `coordinator` and `zigbee_hub` 0, `router` 1, `thread_rcp` and `thread_br` 2, `multipan` 3, `zwave_eu` 5, `zwave_us` 6, `zwave_anz` 7), in the channel (`release`: `prod`; `dev`: not `prod`; `any`: all), the newest `rev` newer than `fw.version`. A radio whose `fw.version` is not known (`null`) is offered none: newer cannot be told from older | `POST /api/v3/radios/<idx + 1>/flash` with `{"url": link, "version": rev as a number, "mode": the radio's mode, "channel": "release" for a `prod` entry, else "dev", "baud": baud, "eraseNvm": false}`, so that the radio keeps its network | `radioflash`, pushed: `downloading`, `bootloader`, `erasing`, `flashing` with `percent`; `done`; `error` |
| The SMHUB | `POST /api/v2/updates/check`, then `updates.os.releases`: the first `newer` release of the hub's channel | `POST /api/v2/updates/os/install` with its `version` (an operation `os_update`), and once it succeeds with `reboot_needed`, `POST /api/v2/system/reboot` | the operation's `progress` and `step`; `done` when the hub is back with the new `os_version` |
| A radio of an SMHUB | `GET /api/v2/radios/<index>/firmware?mode=<its mode>`: the newest firmware newer than the installed one, one marked `dev` only on a hub of the dev channel | `POST /api/v2/radios/<index>/flash` with its `mode` and `version` (an operation `radio_flash`): the hub stops the app that holds the radio and starts it again | the operation's `progress` and `step` |

- **A person chooses each update**, through HomeSM's firmware updates
  ([API](../contracts/api.md#firmware-updates)); the core looks once a day
  and when a person asks, and the module needs no timer of its own. A check
  asks each list once, however many devices share it. A check that arrives
  while one runs joins it when it asks for no device the running one does
  not look up, and ends with it; another waits and runs when it ends, with
  every check that waited (at most 16).
- **What the person is told:** `notes` from the list as plain text (the
  lists' notes are HTML, an SMHUB's changelog Markdown: tags out, entities
  decoded, white space collapsed, at most 500 characters), `keep_powered`; the network a radio runs
  stops while it is flashed, and the program that uses it connects again
  afterwards.
- **One at a time:** a device and its radios are updated one after another
  (SLZB-OS answers `409 update_running` to a second), so the next waits
  `queued`. Neither SLZB-OS nor an SMHUB stops an update that runs: a cancel
  is refused with 1004 once it started.
- **Images never pass through HomeSM:** the devices download them from
  SMLIGHT's servers themselves. The module reaches `updates.smlight.tech`
  only to read the lists, as its manifest says.
- **A radio of this hub that HomeSM itself holds** (`in_use_by` names
  HomeSM's own service) is offered no update: the hub stops the program that
  holds a radio while it flashes it, and that program would be HomeSM. It is
  flashed on the hub's own page.

## What a radio offers the other modules

A radio that runs a network for a program is shown with what that program
needs: its `role` and its `address`. The radio's page offers the set-up of
the module that runs such a network, and the module that runs it reaches the
radio itself; the SMLIGHT module never opens it.

| Role | Offered | How the radio is reached |
|---|---|---|
| `zigbee_coordinator` | "Set up a Zigbee network on it": the [Zigbee module's](zigbee.md#network-set-up-the-zigbee-network) `network` conversation | its search lists the SLZB's radio from the same mDNS announcement, with its address, chip and firmware filled in; on an SMHUB, its own radios by name |
| `thread_radio` | "Set up a Thread network on it": the [Thread module's](thread.md#network-add-a-thread-network) `network` conversation | its form takes the address the radio's page shows (`192.168.1.13:7638`, or `/dev/ttyS2` on this hub) |
| `zigbee_hub`, `thread_border_router` | nothing: the device runs that network itself | |

`in_use` says on the page whether a program already uses the radio, and
`used_by` which one where the hub names it, so that a person does not start a
second network on a radio that one runs already.

## The SMHUB HomeSM runs on

On an SMHUB, HomeSM already has two modules for the hub itself: the
[hub module](hub.md) for its hardware (infrared, the light ring, the buzzer,
the buttons, the modem's text messages) and the core's `machine` device for
the machine (its processor, memory, storage, running time and temperatures,
read from the kernel). The SMLIGHT module adds the hub's system side, which
only the hub's software knows, and nothing the other two have:

| What | Which module |
|---|---|
| The operating system's version and its updates; the apps and services and their state; the radios, their firmware, role and who holds them; the internet connection; restarting the hub | `smlight`, through the SMHUB API 2.0 on `127.0.0.1:8000`, without TLS and without leaving the machine |
| Processor, memory, storage, running time, temperatures | `machine`: `metrics` is not subscribed on this hub, so the hub's daemon does not work out metrics every 3 s for HomeSM |
| The light ring, the buzzer, the service LEDs, the buttons, infrared, the modem's text messages | `hub` |

**Why:** a value has one source, so that two modules never drive the same
LEDs or buzzer, never give the same device twice and never disagree. The
hardware is the hub module's because it reaches the hardware where its owner
offers it (the ESPHome firmware's API on port 6053, the kernel's key
events), side by side with the hub's own software; the machine's figures are
the `machine` device's because the kernel gives them at no cost to the
hub's daemon. The SMLIGHT module never uses the SMHUB API's `hardware`,
`ir` or `diy` resources, on this hub or any other.

## Problems

Each problem is pushed by the device and reaches people as any device's
does: on the device's page, in the health, and as a notification through a
rule (the `system` trigger `device_unavailable`, a change of a value, an
event; [rules](../contracts/rules.md#when-triggers)). None is polled.

| Problem | What reports it | In HomeSM |
|---|---|---|
| A radio stops answering | an SLZB running a Zigbee network itself: `zhb.status` `nwk_error`; running the Thread border router: `otbr.status` `radio_reset_failed` or `runtime_error`; in the other modes SLZB-OS does not report it ([what it needs](#what-it-needs-from-slzb-os)) | the radio's device `offline` |
| The program that holds a radio stops | an SMHUB's `services`: `crashed`, pushed by the hub's file notifications | the app's part, `state` failed |
| The internet is lost | an SMHUB's `network.internet` false; an SLZB's `internet.state` `none`, as the device last found it (it looks when asked: once when the module connects, and whenever its own page asks) | `internet_connection` disconnected |
| A radio left a crash dump | SLZB-OS, once it reports it ([what it needs](#what-it-needs-from-slzb-os)) | the event `crashed` of the radio's `network_radio` |
| The device's sessions are taken | an SLZB's `too_many_sessions` | values `stale`, the health says why ([above](#when-the-devices-two-sessions-are-taken)) |
| Its sign-in refused, its certificate changed | `401`; a certificate that is not the pinned one | the device `offline`, the health says why, `reconnect` asks |
| Its firmware too old | SLZB-OS without API v3, after a person put older firmware on it | `firmware_required`; not used until updated |

## Reconnecting

The `reconnect` conversation, for one device: a progress step while the
module asks the network for the device by its hardware address (the mDNS
questions of the search) and tries its last address. A sign-in, a trusted
certificate or a new address given while an attempt runs replaces that
attempt. The device back and its
sign-in working ends it with `done` and the device. A device that answers
but refuses its sign-in asks for the password or a new token; a hub with
another certificate asks whether to trust it ("If you reset or updated the
hub, trust its new certificate"). Not back within 20 seconds, it asks
"Search again" or "Stop"; "Stop" leaves the device as it is, and the module
goes on connecting to it by itself.

## Its file

`devices.json` in the module's data folder, format 1: for each device its
id, kind (SLZB device or SMHUB), hardware address and address, and what it
was when last seen (model, name, firmware, its radios with their chip, mode
and firmware, an SMHUB's apps and services), so that it is described the
same while it cannot be reached; its secret (an SLZB's Digest key, an
SMHUB's token and the token's id) and an SMHUB's pinned certificate. It
holds secrets, so on Unix it is readable by the module's user only (0600);
it is written whole through a temporary file and renamed. `backup` copies
it. A file that cannot be read leaves the module without devices, its health
`degraded` with the reason, and the file untouched.

## Health

`ok` with what it watches ("2 SLZB devices and 1 SMHUB watched."), or
`degraded` with the reason for each device it cannot watch: no answer, its
sign-in refused, its sessions taken, its certificate changed, its firmware
too old. The module has no networks of its own: its devices are on the home
network.

## Limits

| Limit | Value |
|---|---|
| SLZB devices | 32 |
| SMHUBs | 8 |
| Radios per device | 3 |
| Programs per SMHUB | 32 apps, 16 services |
| Connections per device | 1: an SLZB's one of its 2 sessions, an SMHUB's one of its 16 event connections |
| A message from a device | an SLZB's 64 KiB; an SMHUB's 256 KiB |
| One HTTP request | 3 s to connect, 6 s in all; an SMHUB's service action within the command's deadline, at most 90 s |
| A list from the update server | 256 KiB, 10 s |
| A search | 3 s of listening; 64 devices found; 8 asked at once |
| Connecting again | after 1, 2, 5, 10, 30 and then every 60 s; a search for its address after 3 failures and every 20 more, at most every 5 minutes; a device too old is tried on the same steps, so that it is used again soon after its update |
| A device's liveness | a ping after 60 s without a message; its pong within 15 s |
| Signing in | one try per answer of the form; a stored sign-in the device refused is not tried again by itself |
| Metrics of an SMHUB passed on | one reading a minute |
| Commands waiting for one device | 16; firmware updates waiting for one device and its radios, 16 |
| An update | given up as failed without its end after 20 minutes on an SLZB device, an hour on an SMHUB |
| An SMHUB's own look-up | `POST /api/v2/updates/check` 30 s; a radio's firmware list 20 s |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory | the module's cap, 32 MiB; the goal is 1 MiB of its own with 8 devices, not measured |

## What it was verified with

- **Real devices:** an SLZB-Ultima3 and an SMHUB. The Ultima3's recorded
  answers are what the tests run against.
- **Stand-ins** for further SLZB devices, SMLIGHT's update server and the
  search on the network.
- **Not verified:** the other SLZB models ([targets](../targets.md#not-shown-on-real-hardware)).

## What it needs from SMHUB

smhub-core announces nothing of its own over mDNS today (its code and
packaging name no service; the hub's only announcement is the ESPHome
service of `smhub-broker`). The module works with what hubs announce today;
these make it simpler and cheaper:

- **An `_smhub._tcp` announcement** by `smhubd` (through Avahi, as
  `smhub-broker` announces ESPHome), on port 443, with TXT `api=2.0`,
  `version=<core_version>`, `model=<model>`, `mac=<the Ethernet interface's
  address>` and `id=<device_id>`. One question then finds every hub with the
  API 2.0, a hub without ESPHome on its second core too, and nothing else is
  asked.
- **`metrics` sent on a real change**, past a threshold as SLZB-OS does, or
  at an interval the subscriber names, rather than every 3 s: a client that
  watches a hub all day makes it work out and send 28,800 messages a day.
- **Network changes pushed without a program kept running for them**: a
  client subscribed to `network` keeps `nmcli monitor` running on the hub;
  its memory there is not measured.

## What it needs from SLZB-OS

- **A live session for an API client** beside the two of the device's web
  page, or API clients not counted among them, so that HomeSM watching a
  device does not take a browser tab's place.
- **The internet watched by the device** and pushed when it changes; today
  `internet` changes only when someone asks (`POST /api/v3/internet/check`).
- **Each radio's state** (answering or not) **and whether a crash dump
  waits**, in `radios`, pushed when they change. Today a crash dump is
  erased on the radio once it is downloaded, so nothing may look whether one
  waits without taking it.

## What it does not cover

- **On SLZB devices:** the devices of a Zigbee network the device runs
  itself (`zhb…`: they are that network's, not HomeSM's), the Thread border
  router's settings and dataset, the Ultima's light ring, buzzer, infrared,
  RF add-on and Bluetooth, LTE and text messages, the VPN, MQTT, DDNS, the
  Wi-Fi bridge, port forwarding, USB passthrough, its scripts and apps, its
  AI assistant, its network settings and backups, the radio tools (the IEEE
  address, the energy scan), changing a radio's mode, flashing a file, the
  night mode's hours and the update channel.
- **On SMHUBs:** any hub's hardware (the light ring, the buzzer, the service
  LEDs, the buttons, infrared, the DIY pins, the UPS board), which on the
  hub HomeSM runs on is the hub module's; the chip's temperature, which the
  hub's API gives (`metrics.soc_temperature`); installing, removing and updating
  apps; the hub's settings (Wi-Fi, network, VPN, LTE, MQTT, SSH, the serial
  bridge, ESPHome), its files, backups, logs and terminal; another hub's
  radios for HomeSM's own Zigbee and Thread modules.
- **SMHUBs with the hub's software 1.x**, which are not found.
- **Devices that answer mDNS only by multicast**, which the search does not
  hear: they are added by address.
