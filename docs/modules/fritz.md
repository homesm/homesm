# The FRITZ!Box module

The module `fritz` ("FRITZ!Box") connects AVM's FRITZ!Box on the home
network through its two interfaces for programs: **TR-064**, for the box as
a router (its internet line, how long it has run, its guest Wi-Fi, a
restart, and the phones it sees as presence), and **AHA-HTTP**, for its
**FRITZ!SmartHome** devices (DECT plugs with their power and energy,
radiator valves, buttons, blinds, lamps and door sensors). It is a role of
the HomeSM executable (`homesm module fritz`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and two set-up flows: `add` ("Add a FRITZ!Box") and `follow`
("Follow a phone the FRITZ!Box sees").

## Where it belongs

A FRITZ!Box is one device on the home network with two interfaces of its
own, signed in with the same FRITZ!Box user: a small integration for the
local network, by the rules of
[architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives).
It is a module of its own because both interfaces are AVM's alone (TR-064's
SOAP actions with HTTP digest authentication, AHA-HTTP's session signed with
PBKDF2), they share one box, one account and one connection's state, and no
other module needs any of it. The box's network and its smart home devices
are one module, as they are one box.

## Signing in

The module signs in with a **FRITZ!Box user** the person makes for HomeSM
(System › FRITZ!Box Users) with the rights **FRITZ!Box settings** (for
TR-064) and **Smart Home** (for AHA-HTTP), and with **Allow access for
applications** on (Home Network › Network › Network Settings). The password
never crosses the network in clear, although both interfaces are plain HTTP
on the home network:

- **TR-064** (port 49000) asks for **HTTP digest authentication** (RFC 2617,
  MD5, `qop=auth`). The module signs each action with the box's last
  challenge and counts its uses of the nonce; a refused request brings a new
  challenge and goes once more. A box that refuses the second time refused
  the user or the password.
- **AHA-HTTP** (the box's web interface, port 80) gives a session id from
  `/login_sid.lua?version=2`: a challenge, answered from FRITZ!OS 7.24 on
  with PBKDF2-HMAC-SHA256 twice (the challenge's two salts and iteration
  counts), before that with MD5 of the challenge and the password in
  UTF-16LE. The session id then goes in the address of each request, as the
  box's own pages send it; the box ends a session left unused for a while,
  and the module signs in again when the box says so (HTTP 403). A box
  that refuses sign-ins for a while after a wrong password says for how
  long, and the module says so.

## How it talks to the box

- **TR-064**: `/tr64desc.xml`, which needs no sign-in, names the box and
  its services with their control addresses; each read is then one SOAP
  action per service, `POST`ed to its address, on a connection of its own:
  DeviceInfo `GetInfo` (model, FRITZ!OS version, serial number, running
  time), WANCommonInterfaceConfig `GetCommonLinkProperties` (the line's
  state and speeds), the guest Wi-Fi's WLANConfiguration `GetInfo`, and the
  followed hosts (below).
- **AHA-HTTP**: `/webservices/homeautoswitch.lua` with the session id: the
  whole device list in one request (`getdevicelistinfos`), and one request
  per command (`setswitchon`, `sethkrtsoll`, `setblind`, …).
- **Read on exact timers**, counted from when each read was due: TR-064
  every **30 seconds**, the device list every **10 seconds**. The box pushes
  none of these values to a client on either interface, so a timer is the
  only way to learn of a change. A button's press shows within 10 seconds; a phone's
  leaving within 30 seconds of its away time. After a command, the interface
  it went to is read again at once, ahead of what waits.
- **One request at a time** per box, reads and commands in turn, so the box
  never answers two of the module's requests at once.
- **Offline** after two failed reads of TR-064 in a row, and at once when
  the box refuses the user or password: the box, the hosts it follows and
  its smart home devices are then `offline`. A failed read is tried again
  after 5 seconds, then at the usual interval. A smart home device the box
  lists as not present (out of DECT range, its batteries flat) is
  `offline` on its own. Another box answering at the address (a serial
  number not the one added) counts as a failed read.
- **The internet traffic and the external address are not read here:** the
  [UPnP module](upnp.md)'s router view of the same box gives them, with
  changes pushed by GENA. The box offers that view when **Transmit status
  information over UPnP** is on (Home Network › Network › Network
  Settings).

## Adding a box

1. `setup.start` with `add` answers a progress step while the module asks
   the network: one SSDP search for TR-064's device type
   (`urn:dslforum-org:device:InternetGatewayDevice:1`) and 3 seconds of
   listening. An answer whose `SERVER` names AVM or FRITZ is a box; its
   `LOCATION` gives its address and TR-064's port.
2. The next step arrives as `setup.updated`: a choice of the boxes found
   ("FRITZ!Box 7590 at 192.168.178.1") and "Enter an address".
3. A form for the FRITZ!Box user and its password, and for "Enter an
   address" the address too (`fritz.box` by default, an IP address, with
   `:port` for a web interface not on 80). The form's text says which user
   to make and which rights it needs.
4. The module answers with a progress step and signs in to both interfaces
   once: the description, DeviceInfo `GetInfo`, and an AHA-HTTP session.
   The outcome arrives as `setup.updated`: `done` with the box added
   ("Added FRITZ!Box 7530 AX", how it is read, and whether its smart home
   devices are read or the user lacks the right Smart Home), or `error`
   with the reason in plain words ("The FRITZ!Box refused the user name or
   password.", "Nothing answered TR-064 at 192.168.178.1: is it the
   FRITZ!Box's address?"). A box already added (the same serial number)
   gets its new address, user and password, and shows again the smart home
   devices removed from HomeSM.

Its smart home devices appear by themselves at the first read of the
device list. A choice is answered with `{"choice": "<id>"}`, the form with
`{"address": "fritz.box", "user": "homesm", "password": "…"}`.

## Following a phone

1. `setup.start` with `follow` lists the boxes to choose from when there are
   several, and otherwise reads the host list of the one box at once (a
   progress step; with no box, an error says to add one first).
2. The next step arrives as `setup.updated`: a choice of the hosts the box
   knows (`X_AVM-DE_GetHostListPath`), those it sees now first and then by
   name, each with its address and "seen now", "not seen now" or "on the
   guest Wi-Fi"; the box itself and hosts already followed are left out.
   "Enter a MAC address" gives a form for a host the list does not show.
3. The host chosen becomes a device of kind `phone` with `presence`, and the
   step `done` says how long leaving takes and that the device is linked to
   a person on their page under "How HomeSM knows"
   ([people and presence](../contracts/api.md#people-and-presence)).

A host is followed by its MAC address. A phone uses a private address for
each Wi-Fi network: the one the box shows is the one to follow, as for
[the phones module](phones.md). **Present** while the box sees the host
(its `Active` in the list); **away** once it has not seen it for the away
time, 5 minutes by default (`away_minutes` in the module's file, 1–30);
the core adds the person's own leave delay. Each host reports the away
time as `presence`'s `away_after`. When the module starts, a host the box
does not see is away only once the away time has passed since the start.
A box without the host list (FRITZ!OS before 7.10) is asked for each
followed host on its own (`GetSpecificHostEntry`), and its hosts are
entered by MAC address.

## The devices

| Device | id | identifier | kind | Other fields |
|---|---|---|---|---|
| the box | `fritz_box_` and its serial number in lower case | `serial`: DeviceInfo's `SerialNumber` | `router` | maker AVM; model `ModelName`; software the FRITZ!OS version (`SoftwareVersion`); suggested name its model |
| a followed host | `fritz_host_` and its MAC address's 12 hexadecimal digits | `mac` | `phone` | `via` the box; suggested name the box's name for it |
| a smart home device | `fritz_dect_` and its AIN without spaces, a unit's `-1` as `_1`: `fritz_dect_087610114116` | `vendor` `fritz:ain:<AIN>` | from what it does, below | `via` the box; maker AVM (a maker's number, as HAN-FUN devices give, is left out); model its product name (`FRITZ!DECT 200`); software its firmware; suggested name its name in the box |

## Parts and capabilities

The box:

| Part | Capabilities | From |
|---|---|---|
| `main`, kind `router` | `internet_line`: state, download_rate, upload_rate (bit/s); `uptime`: since; `restart` | `PhysicalLinkStatus` `Up` as `up`, `Initializing`, `Training` or `Synchronizing` as `starting`, anything else as `down`; `Layer1DownstreamMaxBitRate` and `Layer1UpstreamMaxBitRate`; the start from `UpTime`, steady within 10 s from read to read. A box that does not reach the internet itself (a repeater) has no `internet_line` |
| `guest_wifi`, labelled "Guest Wi-Fi" | `onoff` | the guest network's `Enable`: the last of the box's WLANConfiguration services, as AVM numbers them (one or two bands, then the guest network); a box with a single Wi-Fi network has no such part |

A smart home device's kind follows its function bits (`functionbitmask`),
the first that fits:

| Bit | Kind | `main`'s capabilities |
|---|---|---|
| 6 radiator controller | `radiator_valve` | `thermostat`: setpoint (8–28 °C in steps of 0.5, `tsoll` in half degrees) and mode (`off` for 253, `heat` otherwise, 254 being fully open); `temperature_measurement`; `battery` |
| 18 blind | `blind` | `window_covering`: position (100 less `levelpercentage`, which counts closed), feature `position` |
| 2 light | `light` | `onoff` (`simpleonoff`); `level` (`levelpercentage`) with bit 16 |
| 9 socket, or 15 switchable | `plug` | `onoff` (`switch`, else `simpleonoff`) |
| 5 button | `remote` | a part `button_1` onwards per button, `button` with the event `pressed`, labelled with the button's name less its device's ("Top right") |
| 4 alarm sensor | `contact_sensor` | `contact`: open (`alert`'s state) |
| 8 temperature, or 20 humidity, alone | `climate_sensor` | the measurements |

Whatever the kind, bit 7 (energy meter) adds `power_measurement` (power in
W from mW, voltage in V from mV) and `energy_meter` (imported, Wh); bit 8
adds `temperature_measurement` (`celsius` in tenths of a degree, the box's
offset included; a valve's own `tist` where it has no thermometer); bit 20
adds `humidity_measurement`; a battery level or warning adds `battery`
(level, low). A valve that reports an open window has a part `window`,
labelled "Window open", with `contact`. A device the module has nothing to
offer for (a repeater without a thermometer) is not reported. Groups of
devices the box keeps are left out: HomeSM makes its own.

A value the box leaves empty (a device out of reach) is `unavailable`. A
device out of reach keeps the description it had when it was last there.
A button's press shows as a later `lastpressedtimestamp`: one `pressed` per
read, however often it was pressed within those 10 seconds; the first read
after the module starts reports none. Values are sent when they change.

## Commands and their outcomes

| Command | Request | Confirmed when |
|---|---|---|
| the box's `restart` | DeviceConfig `Reboot` | the box answers again with a later start; it is given 5 minutes, else the outcome is `sent` |
| `guest_wifi`'s `turn_on`, `turn_off`, `toggle` | WLANConfiguration `SetEnable` | the next read shows it |
| a plug's or lamp's `onoff` | `setswitchon` and `setswitchoff` (a socket), `setsimpleonoff` (others); `toggle` from the state last read | the device list shows it |
| `level`'s `set_level` | `setlevelpercentage` | the list shows it within 1 % |
| `thermostat`'s `set_setpoint` | `sethkrtsoll` with the half degrees, 8–28 °C | the list shows it |
| `thermostat`'s `set_mode` | `off`: `sethkrtsoll` 253; `heat`: the valve's comfort temperature (`komfort`, else 21 °C) | the list shows the mode |
| `window_covering`'s `open`, `close`, `set_position` | `setblind` `open` or `close`; `setlevelpercentage` with 100 less the position | the list shows the position within 1 %; a blind still moving at the deadline is `sent` |
| `window_covering`'s `stop` | `setblind` `stop` | the box took it |

A command is checked against the catalogue and the part before anything is
sent (1002, 1003). A command the box refuses fails with its words; one it
took whose new state did not show before the deadline is `sent`; one the
box did not answer before the deadline is `unknown`. A followed host takes
no commands.

## Its file

`boxes.json` in the data folder, format 1, written whole through a
temporary file and readable by the module's user only (mode 0600), as it
holds passwords: for each box its id, serial number, address, web and
TR-064 ports, the FRITZ!Box user and password, what it was when last read
(model, FRITZ!OS version, whether it reaches the internet, its guest
network's service), the hosts it follows (MAC address and name), the smart
home devices it lists (AIN, function bits, product, maker, firmware, name,
buttons, whether it has a battery and an open-window sensor), and those
removed from HomeSM; and `away_minutes`. `backup` copies it. A file that
cannot be read leaves the module without boxes, its health `degraded` with
the reason, and the file untouched.

## Privacy

The password is kept in the module's own file and sent only as digest and
PBKDF2 answers. Logs and errors name a request by its host and path, never
its query (where the session id goes), a header's value or a body. Hosts
are followed only when a person chooses them; the list of everything the
box knows is read only while the `follow` conversation shows it, and is not
kept.

## Health

`ok`, or `degraded` naming what needs a person: the box refused the user or
password (it is added again with the right ones), the user may not use the
smart home (its devices are not read, and the box is asked again every 10
minutes), the file cannot be read.

## Limits

| Limit | Value |
|---|---|
| Boxes | 4 |
| Hosts followed, over all boxes | 32 |
| Smart home devices read per box; buttons per device | 64; 8 |
| Hosts read from one list; choices offered | 512; 30 |
| TR-064's description, an action's answer | 64 KiB |
| The host list | 512 KiB |
| The device list | 256 KiB |
| A sign-in answer, a command's answer | 16 KiB; 4 KiB |
| Elements in one XML document; nesting | 20,000; 32 |
| PBKDF2 iterations a challenge may ask for | 1,000,000 each |
| One request | 3 s to connect, 6 s in all |
| Messages queued for one box's task | 16 |
| Commands waiting for the box; outcomes awaited | 8; 16 |
| Boxes found in one search | 8 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| An address; a user; a password | 253; 64; 128 characters |
| Reading TR-064; the device list | every 30 s; every 10 s; 5 s after a failure |
| Memory | the module's cap, 32 MiB |

## How it is verified

| What | On what |
|---|---|
| The PBKDF2 answer to AVM's published example (`2$10000$5A1711$2000$5A1722` with `1example!`), the MD5 answer to AVM's (`1234567z` with `äbc`), RFC 2617's digest example; challenges read, a nonce's count; bad challenges refused | unit tests (`auth.rs`) |
| TR-064's description (services, control addresses, the guest network), SOAP answers and faults (606 refused, 401 missing), the envelope escaped; the host list; MAC addresses read | unit tests (`tr064.rs`) |
| The device list: a FRITZ!DECT 200 with power, voltage, energy and temperature, a 301 valve, a 440's four buttons and humidity, a Rollotron blind, a 500 lamp, a HAN-FUN door sensor, a 210 out of reach with empty values, a group left out; the session's rights; half degrees both ways | unit tests (`aha.rs`) |
| Kinds, parts and values from the list; ids from serial numbers and AINs; SSDP answers of a box and of something else | unit tests (`model.rs`, `setup.rs`) |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; adding with a wrong password (refused) and the right one (both sign-ins); the box described with its line, start and guest Wi-Fi, and no traffic; its smart home devices with their values, one out of reach offline; the guest Wi-Fi switched off; a plug switched off with its power following, a valve's setpoint and mode, a blind's position, each confirmed; a command the part does not have (1002); a button's press as an event; a host followed through the `follow` flow (the box left out of the list), present, away after the away time, and back; a restart confirmed by the later start; the box switched off (offline) and on (online); what is kept in the file; a smart home device and the box removed | `tests/e2e.rs`, against a fake box on a local port answering TR-064 with digest authentication and AHA-HTTP with the PBKDF2 sign-in, from AVM's descriptions and an open-source integration's recorded answers (`tests/fixtures/README.md`) |

It has not run against a real FRITZ!Box. Not verified: real boxes'
answers (models with cable, fibre or LTE lines, repeaters and mesh
satellites added as boxes, the FRITZ!OS versions before 7.24 with the MD5
sign-in, before 7.10 without the host list), how the box's nonces and
sessions age in a day of reads, real DECT devices (their timing after a
command, the DECT 400's and 440's buttons, HAN-FUN blinds and sensors of
other makers), and the SSDP search on a real network.

## What it does not cover

- TR-064 and AHA-HTTP over TLS (ports 49443 and 443).
- Calls and the phone book, answering machines, call diversions, the
  NAS and media server, port sharing, Wi-Fi other than the guest network,
  blocking a device's internet access, the box's own firmware updates.
- Lamps' colour and colour temperature, a valve's boost, holiday and
  summer settings, the box's smart home templates and routines.
- The internet traffic and the external address, which the UPnP module's
  router view gives.
