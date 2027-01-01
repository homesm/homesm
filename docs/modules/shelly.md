# The Shelly module

The module `shelly` connects Shelly devices on the home network: those of
the second generation and later (Plus, Pro, Gen3, Gen4) over their
documented local RPC, and those of the first generation (Shelly 1, 2.5,
Plug S, Dimmer, H&T, Flood and the others) over their HTTP API and CoIoT
([The first generation](#the-first-generation)). It is a role of the
HomeSM executable (`homesm module shelly`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and one set-up flow, `add` ("Add a Shelly device"), for every
generation.

## How it talks to a device

What follows holds for the second generation and later; the first
generation has [a section of its own](#the-first-generation).

- **The RPC WebSocket, for everything live.** Each device has one
  connection to `ws://<host>/rpc` carrying JSON-RPC frames
  (`{"id": 1, "src": "homesm-…", "method": "Switch.Set", "params": {"id": 0, "on": true}}`).
  When it opens, the module asks `Shelly.GetConfig` and `Shelly.GetStatus`;
  the first request also tells the device to send its notifications on
  this connection. From then on the device pushes `NotifyStatus` (the parts
  of its status that changed, from any source: its button, the Shelly app,
  a schedule), `NotifyFullStatus` and `NotifyEvent` (input events). Nothing
  is polled.
- **HTTP to look a device up.** `GET /rpc/Shelly.GetDeviceInfo`, which every
  device answers without a password, says what it is (`id`, `mac`, `model`,
  `app`, `ver`, `gen`, `auth_en`) before each connection. A first-generation
  Shelly has no RPC: it answers this with 404, or 401 when its login is on,
  and is recognised by its `/shelly` answer.
- **A changed configuration** (an input set from button to switch, a name
  changed in the Shelly app) is seen in the `config_changed` event or a new
  `sys.cfg_rev`; the module reads the configuration and the status again and
  describes the device anew.
- **Commands on the same connection,** with their outcome (below).
- **A device that goes away** is seen when its connection closes, or when a
  ping sent after 60 s of silence gets no pong within 15 s. It is reported
  `offline` and its values `unavailable`; the module connects again after 1,
  2, 5, 10, 30 and then every 60 seconds. After three failures in a row, and
  after every 20 more while it stays away, it also asks the network for
  Shelly devices (at most every 5 minutes) and follows a device that answers
  with the same MAC address at a new address.

## Passwords

A device protected by a password answers a request without authentication
with error 401 and a challenge. The module answers with Shelly's digest
authentication on the WebSocket: user `admin`,
`ha1 = SHA-256("admin:<realm>:<password>")` with the device's id as realm,
`ha2 = SHA-256("dummy_method:dummy_uri")`, and
`response = SHA-256("<ha1>:<nonce>:<nc>:<cnonce>:auth:<ha2>")` in an `auth`
object on each request. With firmware 2.0 and later the nonce is text and
serves many requests with a counter `nc` of eight hexadecimal digits that
grows with each; older firmware gives a numeric nonce and `nc` 1.

- The password is entered in the `add` flow. The module keeps only `ha1`,
  in `secrets.json`, readable by the module's user only (mode 0600 on Unix);
  the password itself is never written, and `ha1` serves no other device.
- A refused password is not tried again on the same request: the device
  counts failures against guessing. A nonce the device calls `stale` is
  replaced once.
- A device that refuses the kept password, or that asks for one the module
  does not have, is reported `offline`, is tried again only after
  10 minutes, and makes the module's health `degraded` ("a device asks for
  a password … add it again with its password"). Adding it again with its
  password replaces the kept one and connects at once.

## Adding a device

1. `setup.start` with `add` answers a progress step while the module asks
   the network: one mDNS question for `_shelly._tcp.local` and
   `_http._tcp.local` sent to 224.0.0.251:5353 from an ordinary port, so
   that devices answer this module directly, and 3 seconds of listening. An
   `_http._tcp` answer counts when its instance name starts with "shelly";
   the first generation answers only this one. Each device that answers is
   asked `Shelly.GetDeviceInfo`, or `/shelly`.
2. The next step arrives as `setup.updated`: a choice of the devices found
   (name or model, address, "protected by a password", "already added") and
   "Enter an address".
3. "Enter an address" gives a form with the address (an IP address or a
   host name, with `:port` when it is not 80) and an optional password. A
   found device that is protected gives a form for its password only; a
   first-generation one for its user name (`admin` already filled in) and
   password.
4. The module answers with a progress step ("Connecting") and connects as
   it will later: device info, the RPC WebSocket, configuration and status,
   with the password when there is one; for the first generation `/shelly`,
   then `/settings`, `/status` and `/cit/d` with its login, and a check of
   its CoIoT settings. The outcome arrives as `setup.updated`: `done` with
   the device added ("Added Kitchen"; for a device on batteries also how
   often it reports), a form for the password when the device turns out to
   be protected, or `error` with the reason in plain words (no device
   answered, not a Shelly, the password was not accepted, a first-generation
   device whose CoIoT is off or sent elsewhere, or whose firmware is older
   than 1.10). A device that is already added gets its new address and
   password.

A choice is answered with `{"choice": "<id>"}`, the address form with
`{"address": "192.168.1.50", "password": "…"}`, the password form with
`{"password": "…"}` (for the first generation `{"user": "admin",
"password": "…"}`). A step with empty input during a progress step answers
the current step.

## The device

| Field | From the device |
|---|---|
| id | `shelly_` and the MAC address: `shelly_441793d69718`, the same across restarts and new addresses |
| identifier | `mac`, `44:17:93:d6:97:18` |
| maker | Shelly |
| model | from `app`, spaced: "Plus 1PM", "Plus Plug S", "Dimmer G3"; for the first generation from its type: "1PM", "Plug S", "H&T" |
| model id | `model`, such as `SNSW-001P16EU`; for the first generation its type, such as `SHSW-PM` |
| versions | software `ver`; for the first generation the version in its firmware's name, `1.14.0` |
| kind | `plug` for plugs (`app` with "Plug", or a model code `SNPL-`, `S3PL-`, `S4PL-`); `climate_sensor` for the H&T (`PlusHT`, `HTG3` and later); otherwise the kind its parts share (switch, light, shutter, smoke sensor…); left out when it has none (a Plus i4 has only inputs), and the core asks the person |
| part labels | each component's `name` from its configuration; the device's own name (`name` in the device info, or `sys.device.name`) labels its one main part when no component has a name of its own and the device has one output or cover, or only sensors; a three-phase meter's phases are "Phase A", "Phase B", "Phase C" |

## Components and parts

Each component the module maps becomes a part named after it: `switch:0`
is the part `switch_0`. What belongs to the whole device is the part
`device`.

| Component | Part kind | Capabilities | From its status |
|---|---|---|---|
| `switch:N` | `plug` on plugs, `switch` otherwise | `onoff`; `power_measurement` and `energy_meter` (with `exported` where it reports `ret_aenergy`) where reported | `output`; `apower` W as the device signs it, `voltage` V, `current` A; `aenergy.total` Wh as `imported`, less `ret_aenergy.total` where the device reports it; `ret_aenergy.total` Wh as `exported` |
| `light:N` (dimmers) | `light` | `onoff`, `level` (transition); meters where reported | `output`, `brightness` % |
| `rgb:N`, `rgbw:N` | `light` | `onoff`, `level` (transition), `color`; meters where reported | `output`, `brightness`, `rgb` as `#rrggbb` |
| `cct:N` | `light` | `onoff`, `level` (transition), `color_temperature`, limited to the configuration's `ct_range`; meters where reported | `output`, `brightness`, `ct` K |
| `cover:N` (Plus 2PM, Pro 2PM, 2PM Gen3 in cover mode; Pro Dual Cover PM) | `blind` when its slats are enabled, `shutter` otherwise | `window_covering`: moving; position (feature `position`) once the cover is calibrated (`pos_control`); tilt (feature `tilt`) with slats (`slat.enable`); meters where reported | `state` as moving (opening, closing; open, closed and stopped as stopped; none while calibrating); `current_pos` % open (no value when the cover has lost its position); `slat_pos` % |
| `pm1:N` (PM Mini) | `power_meter` | `power_measurement`, `energy_meter` (with `exported` where it reports `ret_aenergy`) | `apower`, `voltage`, `current`, `aenergy.total` less `ret_aenergy.total`, and `ret_aenergy.total` as `exported`, as for a switch |
| `em:N` with `emdata:N` (Pro 3EM in its three-phase profile, `triphase`): the whole | `power_meter` (part `em_N`) | `power_measurement` (power), `energy_meter` (with `exported`) | `total_act_power` W as the device signs it; `emdata`'s `total_act` Wh as `imported`, `total_act_ret` Wh as `exported` |
| the same, each phase (`a`, `b`, `c`) | none (parts `em_N_a`, `em_N_b`, `em_N_c`, labelled "Phase A", "Phase B", "Phase C") | `power_measurement` (power, voltage, current); `reading` (`energy_total`) | `a_act_power` W, `a_voltage` V, `a_current` A and the same for `b` and `c`; `emdata`'s `a_total_act_energy` Wh and the same for `b` and `c` |
| the same, each phase's energy returned | none (parts `em_N_a_returned`, `em_N_b_returned`, `em_N_c_returned`, labelled "Phase A returned" and so on) | `reading` (`energy_total`) | `emdata`'s `a_total_act_ret_energy` Wh and the same for `b` and `c` |
| `em1:N` with `em1data:N` (Pro EM; Pro 3EM in its one-phase profile, `monophase`): each channel | `power_meter` (part `em1_N`) | `power_measurement` (power, voltage, current), `energy_meter` (with `exported`) | `act_power` W as the device signs it, `voltage` V, `current` A; `em1data`'s `total_act_energy` Wh as `imported`, `total_act_ret_energy` Wh as `exported` |
| `input:N` set to `button` | none | `button` (multi_press, long_press) | events only |
| `temperature:N` (H&T, add-on) | none | `temperature_measurement` | `tC` °C |
| `humidity:N` | none | `humidity_measurement` | `rh` % |
| `illuminance:N` | none | `illuminance_measurement` | `lux` |
| `smoke:N` (Plus Smoke) | `smoke_sensor` | `smoke` | `alarm` as detected |
| `flood:N` (Flood Gen4) | `leak_sensor` | `water_leak` | `alarm` as leak; no value while `errors` holds `cable_unplugged` |
| `devicepower:0` | (part `device`) | `battery`: level, voltage | `battery.percent`, `battery.V` |
| `wifi` | (part `device`) | `signal`: strength | `rssi` dBm |

An energy meter's whole and each of its channels are counted as energy
used, by their `imported`; a three-phase meter's phases are readings
beside the whole, so its energy is counted once. What a meter returned is
its `exported` (`total_act_ret`, `total_act_ret_energy`), never counted as
use, and each phase's (`a_total_act_ret_energy`) a reading of its own
beside the phase's. A switch, a PM, a cover or a light counts in its
`aenergy` the energy it returned too, as Shelly's documentation of the
Switch and PM1 components says; where it reports `ret_aenergy`, its
`imported` is `aenergy.total` less `ret_aenergy.total` (that report's, else
the last one the module heard), sent when either comes, and its `exported`
is `ret_aenergy.total`. `imported` is never below zero: an `aenergy` that
started again alone, below the energy returned, is sent as it is (the core
takes it as a reset) until `ret_aenergy` starts again too.
Power is passed as the device signs it. An energy meter's apparent power,
power factor, frequency, neutral current and the sum of its phases'
currents are not read. A meter's
totals arrive as their own component's status (`emdata:0`), when the
device saves them, and go to the meter's parts; totals without their meter
are left out. A field that is there, as a number or as `null`, makes its
value part of the part.

**A plug or a relay between a balcony inverter and a socket** reports what
it measures. One that counts both ways, reporting `ret_aenergy` (a relay
with a meter such as the Plus 1PM, a Plug S Gen3), gives what the inverter
produced as its `exported` and a power below zero while the inverter
gives; its part needs only the solar role. One that counts one way, as a
Plus Plug S does, gives the inverter's energy as `imported` with a
positive power, and the person gives its part the solar role with
`invert` (the part's energy settings).

A value the device reports as `null` (a sensor that cannot be read) is sent
as no value with the quality `unavailable`. A reading is sent for each value
the device reports, also when it did not change.

Input events become the part's button events:

| Shelly event | Event |
|---|---|
| `single_push` | `pressed` |
| `double_push`, `triple_push` | `multi_pressed`, `count` 2 or 3 |
| `long_push` | `long_pressed` |
| `btn_up` after a `long_push` | `released` |
| `btn_down`, and `btn_up` after a short press | none |

## Commands

| Command | Sent to the device |
|---|---|
| `turn_on`, `turn_off` | `<Type>.Set` with `{"id": N, "on": true}` or `false` (`Switch`, `Light`, `RGB`, `RGBW`, `CCT`) |
| `toggle` | `<Type>.Toggle` with `{"id": N}` |
| `set_level` | `<Type>.Set` with `{"id": N, "on": true, "brightness": 0–100}`: setting a level turns the light on |
| `set_color` | `RGB.Set` or `RGBW.Set` with `{"id": N, "rgb": [r, g, b]}` |
| `set_color_temperature` | `CCT.Set` with `{"id": N, "ct": <kelvin>}` |
| `open`, `close`, `stop` | `Cover.Open`, `Cover.Close`, `Cover.Stop` with `{"id": N}` |
| `set_position` | `Cover.GoToPosition` with `{"id": N, "pos": 0–100}` |
| `set_tilt` | `Cover.GoToPosition` with `{"id": N, "slat_pos": 0–100}` |

A `transition` adds `transition_duration` in seconds, at least 0.5 s.
Every command is checked first against the catalogue and the part: a
command of a capability the part does not have is refused with 1002, as is
`set_position` on a cover that is not calibrated and `set_tilt` on one
without slats; an argument that is missing, unknown or out of range (a
level above 100 %, a kelvin outside the device's `ct_range`) with 1003; and
none of them is sent.

The outcome:

| State | When |
|---|---|
| `confirmed` | the device reports the target (on or off; a level within 1 %; a colour within 1 per channel; a colour temperature within 25 K): "The device reported on, level 25 %."; or it reports a fade to it (`transition.target`): "The device reported that it is fading to on, level 75 %."; a cover when it has arrived and stopped (open, closed, or the position or tilt within 1 %; at rest for `stop`): "The device reported position 30 %."; or the device answers a command whose target its state already shows, as it reports nothing new then |
| `failed` | the device answers with an error: its message and code ("The device refused the command: … (-109)."); or it cannot be reached |
| `sent` | the device answered, but did not report the new state before the deadline; a cover still on its way says so ("The device reported that it is closing, but had not arrived by the deadline.") |
| `unknown` | no answer before the deadline, or the connection went away first |

Readings caused by a command carry its cause: those that confirm it, and
the part's later reports during the command's deadline and fade that name
no other source (the end of a fade, a cover's positions on the way, the
power drawn after switching on). A report that names another source
(`button`, `limit_switch`, a schedule) carries none.

## The first generation

The first generation speaks an older HTTP API (`/settings`, `/status`) and
pushes its changes by CoIoT, Shelly's protocol on CoAP. The module maps
its devices onto the same components, parts and capabilities as the later
generations' (below), so they are described, read and commanded alike.

### How it talks to a device

- **CoIoT, for everything live.** A device sends its whole state as one
  UDP message (CoAP with Shelly's code 0.30 to the URI `/cit/s`, the values
  numbered as its CoIoT description says) when something changes, and at
  least once in a period: every 15 seconds on mains power unless set
  otherwise (`coiot.update_period`). Each message says how long it is
  valid. The module listens on UDP port 5683 of every address, shared with
  other programs that allow it, in the multicast group 224.0.1.187, from
  the first first-generation device it serves; a device whose CoIoT peer is
  set to this machine sends to it directly and is heard the same way. A
  message names its device (type and MAC address), so a device that moved
  to another address is followed there, and its new address kept. Nothing
  is polled.
- **HTTP to read it.** `GET /shelly`, which every device answers without a
  login, says what it is (`type`, `mac`, `auth`, `fw`, `sleep_mode`). With
  its login, `GET /settings` (its names, mode, CoIoT settings and how often
  it wakes), `GET /status` (its state now) and `GET /cit/d` (its CoIoT
  description: which numbered value is which) are read when it is added,
  when the module starts (devices on mains power only), and when the count
  of changes to its settings in its reports (`cfgChanged`) grows; the
  device is then described anew.
- **Commands as HTTP requests** (below), one at a time per device, as its
  web server serves one connection at a time.
- **Offline** when no report arrives within twice the time its last report
  said it was valid, and never sooner than 30 seconds: it lost power or its
  Wi-Fi, or the network does not pass its multicast. Its values are then
  `unavailable`; its next report brings it back.

### What the device must allow

- **Firmware 1.10 or later,** which serves the CoIoT description over HTTP;
  an older one is refused with that reason. Firmware before 1.8 speaks
  CoIoT version 1, which the module does not read.
- **CoIoT on,** sent to everyone (the CoIoT peer empty, or `mcast`) or to
  this machine (`<its address>:5683`), set in the device's web page under
  Internet & Security, Advanced - Developer Settings. The `add` flow checks
  both, sees this machine's address as the device sees it, and says in
  plain words what to change; the module never changes a device's
  settings.
- **Multicast passed between the device and this machine** where no peer is
  set. Within one network routers and access points usually pass it;
  across networks (VLANs, a guest network) the peer is set instead.

### The login

A device with its restricted login on answers everything but `/shelly`
with 401. The `add` flow asks for its user name and password, and the
module sends them with every request as HTTP basic authentication. Because
basic authentication sends the password itself, the module keeps the user
name and password in `secrets.json`, readable by the module's user only
(mode 0600), and uses them for that device only. A device that refuses
them makes the module's health `degraded` as above until it is added again
with its login; meanwhile its commands fail with that reason, and its
CoIoT reports are still heard. The login protects only
HTTP: CoIoT has no authentication, so the device's reports can be read by
anyone on the network, and a report in its name from anyone on the
network is believed.

### Devices on batteries

The H&T, the Door/Window and Door/Window 2, the Flood and the Button1 keep
their Wi-Fi off and sleep. They wake when what they measure changes (a
door opens, water is found, the temperature moves by the set step) and on
a timer (every 12 hours unless set otherwise; the module reads the period
from `sleep_mode` in the settings), connect, send one CoIoT report, and
sleep again after a few seconds.

- **Adding one** needs it awake: press its button (the H&T and the Flood
  then stay awake for 3 minutes), then search, or enter its address. The
  `done` step says how often it reports ("at least every 6 hours").
- **Afterwards the module asks it nothing** and only listens: it is not read
  when the module starts, and its values are unknown until its next report.
- **A changed setting** seen in a report is read at once, while the device
  is still awake; when it is asleep already, its next report with a new
  count tries again.
- **Offline** when no report comes within twice its period: 24 hours by
  default. Its battery may be empty or its Wi-Fi gone.

### Components and parts

| What the device has (block of its CoIoT description) | Part | Capabilities | From its reports (`/status` in brackets) |
|---|---|---|---|
| relays (`relay_N`), not on a 2.5 in roller mode | `switch_N`: `plug` on plugs, `switch` otherwise | `onoff`; `power_measurement` and `energy_meter` where it measures (not on the Shelly 1 and the Bulb, whose power is a figure the person set) | `output`; `power` W; `energy` in watt-minutes, as watt-hours (`relays`, `meters`); the count starts again at 0 when the device restarts |
| a 2.5 in roller mode (`roller_0`) | `cover_0`: `shutter` | `window_covering`: moving; position (feature `position`) once calibrated (`positioning`); `power_measurement` | `roller` open, close and stop as opening, closing and stopped; `rollerPos` % open (no value while not calibrated); `rollerPower` (`rollers`) |
| a Dimmer, a Vintage, an RGBW2 in white mode (`light_N`) | `light_N`: `light` | `onoff`, `level` (transition) | `output`, `brightness` (`lights`) |
| an RGBW2 or a bulb in colour mode | `rgb_0`: `light` | `onoff`, `level` (transition), `color` | `output`; `gain` as the level; `red`, `green`, `blue` |
| a Duo, a Bulb in white mode | `cct_0`: `light` | `onoff`, `level` (transition), `color_temperature`, 2,700–6,500 K on the Duo, 3,000–6,500 K on the Bulb | `output`, `brightness`, `colorTemp` |
| an EM's and a 3EM's meters (`emeter_N`) | `pm1_N`: `power_meter` | `power_measurement` (power, voltage, current), `energy_meter` (with `exported` where the meter reports what it returned) | `power` as the device signs it, `voltage`, `current`, `energy` in watt-hours as `imported`; `energyReturned` in the unit its CoIoT description gives (watt-hours, or watt-minutes as watt-hours) as `exported` (`emeters`' `total` and `total_returned`, Wh) |
| inputs that are push buttons: every input of an i3 and a Button1, and a relay's input whose button type is momentary | `input_N` | `button` (multi_press, long_press) | `inputEvent` with `inputEventCnt` |
| the H&T, the Flood, the Door/Window 2 | `temperature_0`; the H&T also `humidity_0` | `temperature_measurement`; `humidity_measurement` | `extTemp` in °C; `humidity` (`tmp`, `hum`) |
| the Door/Window | `contact_0`: `contact_sensor`; `illuminance_0` | `contact`; `illuminance_measurement` | `dwIsOpened`; `luminosity` lux (`sensor`, `lux`) |
| the Flood | `flood_0`: `leak_sensor` | `water_leak` | `flood` |
| a battery | `device` | `battery`: level, voltage | `battery` % (`bat`) |

The device's kind follows the same rules as for the later generations: a
plug by its model, `climate_sensor` for the H&T, otherwise the kind its
parts share. A value the device marks as having none (the description's
second `R` entry: 999 for a temperature, -1 for most others) is sent as no
value with the quality `unavailable`.

A button's event is told by its count growing; a report with the same
count repeats a press already told. A count read over HTTP only says where
the count stands.

| `inputEvent` with a new count | Event |
|---|---|
| `S` | `pressed` |
| `SS`, `SSS` | `multi_pressed`, `count` 2 or 3 |
| `L` | `long_pressed` |
| `SL`, `LS` (a short and a long press) | none |

### Commands

| Command | HTTP request |
|---|---|
| `turn_on`, `turn_off`, `toggle` | `/relay/N?turn=on`, `off` or `toggle`; a light's `/light/N?turn=…` (on the RGBW2 `/color/0` in colour mode and `/white/N` in white mode) |
| `set_level` | `?turn=on&brightness=0–100`; in colour mode `gain=` |
| `set_color` | `?red=…&green=…&blue=…`, 0–255 |
| `set_color_temperature` | `/light/0?temp=<kelvin>` |
| `open`, `close`, `stop` | `/roller/0?go=open`, `close` or `stop` |
| `set_position` | `/roller/0?go=to_pos&roller_pos=0–100` |

A `transition` adds `transition=<milliseconds>` (firmware 1.11 and
later), at least 500 ms. Commands are checked as for the later
generations, and `set_tilt` is refused with 1002: no first-generation
roller has slats. A command whose deadline passes while it waits its turn
is not sent.

The device answers each request with the state of what it commanded. That
answer confirms the command when it shows the target, with the same
tolerances as above ("The device reported on."); otherwise the device's
CoIoT reports do until the deadline (a roller arriving at its position).
`failed` carries what the device said ("The device did not take the
command: HTTP 400: Bad roller_pos!.") or that it refused the login;
`sent` and `unknown` are as above. The first generation's reports name no
source, so every reading of the part during a command's deadline and fade
carries that command's cause.

## Its files

In the module's data folder, both format 1, written whole through a
temporary file:

- `devices.json`: for each device its id, MAC address and address, and what
  it could do when last seen (its components with their names, what each
  reports, a CCT light's range; model, application, version, its own name,
  whether it reports its signal), so that it is described the same while it
  cannot be reached; for a first-generation device also its type, whether
  it sleeps, its period, its mode, and the values of its CoIoT reports the
  module reads (their numbers, components and the value that means none),
  so that a sleeping device's reports are read without asking it. Written
  when a device is added, removed, moves or changes what it can do.
- `secrets.json`: for each protected device of the later generations its
  realm and `ha1`; for each first-generation device with its login on its
  user name and password; mode 0600.

`backup` copies both. A file that cannot be read leaves the module without
devices, its health `degraded` with the reason, and the files untouched.

## Limits

| Limit | Value |
|---|---|
| Devices | 128 |
| Components kept per device | 64 |
| Commands waiting for one device's report | 16; queued for its task, 16 more |
| Requests waiting for one device's answer | 32 |
| A message from a device | 128 KiB; each connection reads through a 4 KiB buffer |
| `Shelly.GetDeviceInfo`, `/shelly` | 8 KiB |
| Events read from one `NotifyEvent` | 32 |
| One HTTP request | 3 s to connect, 6 s in all |
| One answer while a connection starts | 5 s |
| Devices found in one search | 64 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| An address, a password, a first-generation user name | 253, 128, 64 characters |
| CoIoT reports waiting for the module | 64; more are dropped, and the device reports again within its period |
| A CoIoT message | 4,096 bytes; a longer one is dropped |
| Values read from one CoIoT description | 128 |
| HTTP requests waiting for one first-generation device | 16, sent one at a time |
| A first-generation `/settings`, `/status`, `/cit/d` or answer | 32 KiB; `/shelly` 8 KiB |

## How it is verified

| What | On what |
|---|---|
| Device info, configuration and status of a Plus 1PM, Plus Plug S, Plus i4, Plus H&T, Dimmer Gen3, Plus RGBW PM, a CCT light, a PM Mini Gen3, a Plus 2PM in cover mode (also with slats, and not calibrated), a Plus Smoke, a Flood Gen4, a Pro 3EM in each of its profiles and a Pro EM read into parts, kinds and readings, checked against the catalogue; for the energy meters what the core counts: the three-phase whole once and its phases as readings, each channel of the others, energy returned never: the whole's and each channel's `exported`, each phase's a reading of its own; a Plus 1PM's `aenergy` less its `ret_aenergy`, in one report and with the returned energy held from the one before, its power as signed, and without `ret_aenergy` its `aenergy` as it is; totals reported alone, and totals without their meter left out | fixtures written from the examples and field lists of Shelly's public API documentation (`tests/fixtures/`) |
| Frames, digest authentication for both nonce forms, input events, commands into RPC calls, confirmation by state, by fade and by a cover's arrival | unit tests |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; the `add` flow with a missing, a wrong and the right password, by address, and a device that answers `/shelly` but is no Shelly refused; commands confirmed, refused (1002, 1003), failed with the device's message, unknown after the deadline; button events; changes pushed by the device; a changed configuration; a cover that moves to a position (confirmed only when the position arrives), stops, opens, and outlasts a short deadline; a device that loses power and comes back; a restart that connects with the kept password; removal and backup | `tests/e2e.rs`, against fake devices on local ports that answer HTTP and the RPC WebSocket with digest authentication as the documentation describes |
| First generation: `/shelly`, `/settings`, `/status`, the CoIoT description and a CoIoT report of a 1PM, a 2.5 in roller mode, an RGBW2 in colour mode, a Duo, an H&T, a Door/Window 2, a Flood, a 3EM (its energy returned from the CoIoT report and from `/status`) and an EM (its `total` and `total_returned` from `/status`) and an i3 read into parts, kinds and readings and checked against the catalogue; values marked as none; button counts and events; commands into HTTP requests; answers that confirm a command or a roller still on its way; the CoIoT settings checked against this machine's address; the kept form round trip | unit tests on fixtures written from the field lists and the per-device CoIoT examples of Shelly's Gen1 documentation (`tests/fixtures/gen1_*.json`) |
| CoAP messages read: options with extended numbers and lengths, validity on both of its scales, device ids of 12 and 6 digits, version 1 and other packets passed over; the shared socket hearing a device | unit tests (`coiot.rs`) |
| The first generation as the core sees it: the `add` flow with a login asked for, a wrong and the right password; the device read once with its login; changes pushed by CoIoT; another device's report and a packet that is not CoIoT passed over; button presses from the count, a repeated report told once; commands confirmed by the answer, a toggle, a command the device refuses (its words in the outcome), a command the part does not have (1002); a changed setting read again and the device described anew; a report from a new address followed by the next command and kept; offline when a report's validity passes, online with the next; an H&T added while awake, then heard while its web server is gone and asked nothing; a restart that reads the 1PM with its kept login at its new address and does not ask the H&T; removal (the login gone from `secrets.json`) and backup | `tests/gen1.rs`, against fake devices on local ports that answer HTTP with basic authentication and send CoIoT reports to the module's port |

It has not run against a real Shelly device of any generation: none
answered a read-only mDNS look for `_shelly._tcp` and `_http._tcp` on the
development network, asked for answers sent straight back and heard by
multicast. Not verified for the first generation: multicast CoIoT on a
real network and on the machine's Wi-Fi; how long a sleeping device really
stays awake, and so whether reading its settings after a change succeeds;
the validity sleeping devices really send; a 2.5 roller's answers while it
moves.

## What it does not cover

- The Shelly Wave devices, which speak Z-Wave rather than this RPC.
- **Of the first generation:** the Motion, Smoke, Gas, TRV, UNI, Sense, an
  EM's and a 3EM's reactive power and power factor, the RGBW2's
  and the Duo's white channel beside the colour, effects, timers, the
  add-on's sensors, a relay's own temperature and overpower, the Wi-Fi
  signal (CoIoT does not carry it), firmware before 1.10, and CoIoT
  version 1.
- **Components without a capability in the catalogue, or not in Shelly's
  component reference:** the `voltmeter` of the add-on (the catalogue
  measures voltage only beside power); the RGBW white channel; the internal
  temperature of relays, dimmers and covers; muting a smoke or
  flood alarm; calibrating a cover;
  `presence`; virtual components. Shelly's component reference has no
  thermostat: the BLU TRV is reached through a gateway over Bluetooth or
  Zigbee, and the XT1 thermostats work through virtual components. No
  Shelly component of the second generation and later reports air
  pressure.
- **BLU devices** seen through a gateway (`bthomedevice`, `bthomesensor`).
- **Inputs set to switch, analog or count:** only buttons become parts.
- **Sleeping battery devices of the later generations** (a Plus H&T on
  batteries, the Plus Smoke, the Flood Gen4) are reachable only
  for the few seconds they are awake, so most of the time they show as
  offline; on USB power they stay awake and work. Receiving their reports
  needs the device's outbound WebSocket, which this module does not offer.
- Scripts, schedules, webhooks, firmware updates and the device's own
  settings.
- Devices that answer the mDNS question only by multicast are not found by
  the search and are added by address.
