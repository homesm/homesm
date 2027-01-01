# The TP-Link module

The module `tplink` ("TP-Link Kasa and Tapo") connects TP-Link's Kasa and
Tapo plugs, wall switches and dimmers, bulbs and light strips, and power
strips on the home network, over the devices' own local protocols: their
state, their energy where they measure it, and their commands. It is a role
of the HomeSM executable (`homesm module tplink`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and two set-up flows: `add` ("Add a TP-Link device") and
`account` ("Change the TP-Link account").

## Where it belongs

Kasa and Tapo are a family of network devices, so by the rules of
[architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives)
it is a small integration for the local network, built into HomeSM's program
and run as a process of its own, as Shelly, Tasmota and WLED are. It is a
module of its own because no other
module speaks these protocols, and what they need (an account's hashes, an
RSA handshake, two ciphers) is needed by nothing else.

## How it talks to a device

A device speaks one of three protocols, and one of two JSON dialects inside
it:

- **Kasa's legacy protocol** (Kasa devices with older firmware): JSON on
  TCP port 9999, each message in the XOR "autokey" cipher (each byte XORed
  with the encrypted byte before it, the first with 171) and prefixed by
  its length in 4 bytes, big-endian. One connection per request. It needs
  no account.
- **KLAP** (newer Kasa firmware, and Tapo): HTTP on port 80.
  `POST /app/handshake1` carries 16 random bytes; the device answers 16 of
  its own and a SHA-256 that proves it knows the hash of the TP-Link
  account it was set up with, and sets the session's cookie
  (`TP_SESSIONID`). `POST /app/handshake2` proves the same of this side.
  Then each request is `POST /app/request?seq=N`: AES-128-CBC after a
  SHA-256 signature, with keys made from both random parts and the
  account's hash, the answer the same way. The account's password never
  travels. The hash is SHA-256(SHA-1(e-mail) ‖ SHA-1(password)), or in
  Kasa's first form MD5(MD5(e-mail) ‖ MD5(password)); the device's proof
  tells which form and which account it holds, so the module tries the
  person's account, an empty one (a device never linked to an account) and
  the two accounts TP-Link's firmware is set up with against that one
  answer, without a request for each.
- **Tapo's secure passthrough** (older Tapo firmware): JSON over HTTP,
  `POST /app`. `handshake` sends an RSA public key of 1,024 bits made for
  that handshake; the device answers an AES-128 key and IV encrypted to it.
  `login_device` sends the account (the e-mail as the hexadecimal SHA-1 of
  it, the password, each in base64) and gets a token; every request, the
  login too, travels in AES-128-CBC inside `securePassthrough`, after the
  login on `/app?token=…`. The RSA key decrypts that one answer and is let
  go.

Inside, **Kasa's JSON** names modules and methods
(`{"system":{"get_sysinfo":{}}}`, `emeter.get_realtime`,
`system.set_relay_state`, `smartlife.iot.dimmer.set_brightness`, a bulb's
`smartlife.iot.smartbulb.lightingservice.transition_light_state`, a light
strip's `smartlife.iot.lightStrip.set_light_state`; a power strip's outlet
with `"context":{"child_ids":[…]}`). **Tapo's JSON** has one method per
request (`get_device_info`, `set_device_info`, `get_energy_usage`,
`get_child_device_list`, an outlet's requests inside `control_child`),
texts such as the name in base64. Kasa's JSON goes over the legacy protocol
and over KLAP in Kasa's form, Tapo's over KLAP in Tapo's form and over the
passthrough; Kasa devices with Tapo's JSON (`SMART.KASAPLUG`,
`SMART.KASASWITCH`) are read as Tapo ones.

### Read every 30 seconds, on an exact timer

These devices push nothing on the home network: the legacy protocol and
both HTTP protocols only answer what is asked, and their own changes (a
button pressed, a schedule in the app) are sent to TP-Link's cloud, not to
the home network. So each device is read on an exact timer, every 30
seconds counted from when the read was due, as the [printer
module](printer.md) reads its printers: a switch's state is at most half a
minute old, which is what the Kasa and Tapo apps show on the home network
too, and a read is one to a few requests of a few hundred bytes. Its state
is also read right after each command, which confirms it. A read is:

| Device | Requests |
|---|---|
| Kasa (legacy or KLAP) | `get_sysinfo`, with the meter's `get_realtime` in the same request where it measures; a power strip's each outlet's `get_realtime` |
| Tapo | `get_device_info`; `get_energy_usage` where it measures; a power strip's `get_child_device_list` and each measuring outlet's `get_energy_usage` |

A device is read whole (what it is, whether it measures, its outlets) when
its task starts, after it could not be reached, and after its address or
the account changed.

## The TP-Link account

Devices on KLAP and on the passthrough hold the TP-Link account they were
set up with in the Kasa or Tapo app (its e-mail and password); devices on
the legacy protocol need none. All devices of one home share one account,
so the module keeps one: the person enters it once, when a device that
needs it is added, or with `account`. It is used only for the two
handshakes, never logged, and never in a step's text but its e-mail.

- **KLAP** proves the account with hashes: the device never receives the
  password, and a device that does not hold the account cannot answer the
  first handshake as one that does.
- **The passthrough** sends the password itself to the device, encrypted
  with the key the device chose: whatever answers at the device's address
  receives it, as with TP-Link's own app on the home network.
- **A device that refuses it** says so in plain words: in `add` the account
  form comes back ("The device at 192.168.1.30 did not accept the TP-Link
  account person@example.com…"), and an account entered there is kept only
  once a device accepts it. A device added already that refuses it (the
  password changed in the app) goes `offline`, its commands fail with that
  reason, and the module's health is `degraded` naming it, until the
  account is changed with `account`.

## Adding a device

1. `setup.start` with `add` answers a progress step while the module asks
   the network, from one UDP socket on an ordinary port, for 3 seconds:
   - **Kasa's legacy discovery:** `{"system":{"get_sysinfo":{}}}` in the
     XOR cipher, without the length, broadcast to port 9999. A device on
     the legacy protocol answers its `get_sysinfo` from that port.
   - **TP-Link's discovery on port 20002**, for the newer devices: a
     16-byte header (version 2, message type 0, operation 1, the length of
     what follows, flags 17, a random number, and a CRC-32 of the packet
     worked out with `5A6B7C8D` in its place) and
     `{"params":{"rsa_key":"<PEM>"}}`, with a public key made for that
     search. A device answers the same header and JSON: `device_type`,
     `device_model`, `mac`, and in `mgt_encrypt_schm` its protocol
     (`encrypt_type` `KLAP`, or `AES` for the passthrough) and
     `http_port`. Only those plain fields are read.

   Both are broadcast to 255.255.255.255, which reaches the network of the
   machine's default interface. A device that answers both ways is listed
   once, on the legacy protocol.
2. The next step arrives as `setup.updated`: a choice of the devices found
   (their name or product, the address, "may ask for your TP-Link account"
   while the module has none, "already added") and "Enter an address".
   What answered but is not covered (a hub, a camera, a device on TPAP) is
   named in the step's text, not offered.
3. "Enter an address" gives a form with the address (an IP address or a
   host name, with `:port` for a port of its own). It is tried in turn:
   Kasa's legacy protocol on port 9999, then KLAP's handshake and then the
   passthrough's on port 80 (all three on the port given, when one is).
4. The module answers with a progress step and reads the device whole. The
   outcome arrives as `setup.updated`: `done` with the device added
   ("Added Desk lamp", the product, its address and protocol), the account
   form when the device holds an account the module does not have, or
   refuses the module's, or `error` with the reason in plain words (nothing
   answered, a kind of device this module does not cover). A device added
   already gets its new address.

The account form asks for the e-mail and the password of the Kasa or Tapo
app. `account` is the same form, with the e-mail saved: an empty password
keeps the saved one, an empty e-mail removes the account; every device
signs in again with what is saved.

A choice is answered with `{"choice": "<id>"}`, the address form with
`{"address": "192.168.1.30"}`, the account forms with
`{"email": "…", "password": "…"}`.

## The device

| Field | From the device |
|---|---|
| id | `tplink_` and the MAC address: `tplink_50c7bf000001`, the same across restarts and new addresses; a read from another MAC address at the same address is a failed read |
| identifier | `mac`, `50:c7:bf:00:00:01` (`mac` or `mic_mac`; Tapo's `mac`) |
| maker, model | TP-Link; the brand and the model's code: "Kasa HS110", "Tapo P110"; the model id with its region, `HS110(EU)` |
| versions | software: the firmware's version, `1.0.4` from `1.0.4 Build 191111 Rel.143500`; hardware: `hw_ver` |
| kind | from the device's type and model: `plug`, `switch` (Kasa's `HS2…`, `KS2…`, `ES2…`; Tapo's and Kasa's `…SWITCH` types), `light` (`IOT.SMARTBULB`, `…BULB`), and `plug` for a power strip (each outlet a part of kind `plug`) |
| part labels | the name set in the app (`alias`, Tapo's `nickname`) labels the main part; a power strip's outlets carry their own names, and the strip's own name is its `suggested_name` |

## Parts and capabilities

| Part | Capabilities | From |
|---|---|---|
| `main` of a plug, switch or light | `onoff`; `level` for a dimmer and a light that dims; `color` for a colour light; `color_temperature` for a light with a white of its own, with its range; `power_measurement` (power, and voltage and current where measured) and `energy_meter` where it measures | Kasa: `relay_state`, `brightness`, a bulb's `light_state` (`on_off`, `brightness`, `hue`, `saturation`, `color_temp`; while it is off its `dft_on_state`); Tapo: `device_on`, `brightness`, `hue`, `saturation`, `color_temp` |
| `outlet_1`… of a power strip, kind `plug` | `onoff`; `power_measurement` and `energy_meter` for each outlet where the strip measures | Kasa: each of `children`'s `state`; Tapo: each outlet's `device_on` |
| `device` | `signal`: strength | `rssi` dBm |

| Value | From |
|---|---|
| power, voltage, current | Kasa: `power_mw`, `voltage_mv`, `current_ma` (milli-units), or the first hardware's `power`, `voltage`, `current`; Tapo: `current_power` in milliwatts |
| energy (`imported`, watt-hours) | Kasa: `total_wh`, or `total` in kilowatt-hours: what the meter counted since it was last reset; Tapo: `month_energy`, what it counted since the month began, which starts from 0 again at each month's start (the core counts a total that goes down as one that started again) |
| colour | hue and saturation while the light shows a colour (`color_temp` 0); its white's kelvin otherwise. While it shows white its colour is not reported, and the other way round |
| white's range | Tapo's `color_temp_range`, else 2,500–6,500 K; Kasa by model: KL130, LB130 and KL430 2,500–9,000 K, KL120 2,700–5,000 K, LB120 2,700–6,500 K, the others 2,500–6,500 K |

Whether a device measures is asked once when it is read whole: a Kasa plug
whose `feature` holds `ENE` and every Kasa bulb are asked `get_realtime`, a
Tapo device `get_energy_usage`, a power strip for its first outlet; what
answers is what the part lists.

| | Kasa | Tapo |
|---|---|---|
| Plugs | HS100, HS103, HS105, HS110, KP100, KP105, KP115, KP125, EP10, EP25; energy on HS110, KP115, KP125, EP25 | P100, P105, P110, P115, P125; energy on P110, P115 |
| Switches and dimmers | HS200, HS210, HS220 and ES20M (with a level), KS200M, KS230 | S500, S505, and with a level S500D, S505D |
| Lights | KL110, KL120, KL125, KL130, KL135, LB100 to LB130; light strips KL400, KL420, KL430 | L510, L520, L530, L535, L610, L630; light strips L900, L920, L930 |
| Power strips | HS300 (energy on each outlet), KP303, KP400, HS107, KP200, EP40 | P300, P304M (energy on each outlet), P306, P316M |

The models are examples: the module decides by the device's type and what
it answers, not by a list.

## Commands

| Command | Kasa | Tapo |
|---|---|---|
| `turn_on`, `turn_off`, `toggle` | `system.set_relay_state` `{"state":1}` (an outlet's with its `context`); a bulb's `transition_light_state` `{"on_off":1}` | `set_device_info` `{"device_on":true}`; an outlet's inside `control_child` |
| `set_level` | a dimmer's `smartlife.iot.dimmer.set_brightness`; a bulb's `transition_light_state` `{"brightness":…}`, 1–100 | `{"brightness":…}`, 1–100 |
| `set_color` | `{"hue":…,"saturation":…,"color_temp":0}` | the same |
| `set_color_temperature` | `{"color_temp":<kelvin>}`, within the light's range | the same |

A toggle sends the opposite of the state last read. A Kasa bulb's command
fades over `transition` (`transition_period` in milliseconds, at most 10
minutes); `level` lists the feature `transition` there. A light strip
(KL400, KL420, KL430) takes the same through
`smartlife.iot.lightStrip.set_light_state`. Every command is checked first
against the catalogue and the part: a command the part does not have is
refused with 1002, an argument that is missing, unknown or out of range
(beyond the light's own white) with 1003, and none of them is sent.
Commands go one at a time per device; one whose deadline passes while it
waits is not sent.

| State | When |
|---|---|
| `confirmed` | the read right after the command, or a later one before the deadline, shows the target (on or off; a level within 1 %; a hue within 2° and a saturation within 2 %; a white within 100 K): "The device reported on." |
| `failed` | the device refused it (Kasa's `err_code`, Tapo's `error_code`, an outlet's inside `control_child`), could not be reached, or refused the account, with the reason |
| `sent` | the device took it, but no read showed the new state before the deadline |
| `unknown` | no answer before the deadline |

Readings that confirm a command carry its cause, and so do the part's
readings until the command's deadline.

## Reachability

A device is `offline` after two failed reads in a row, and its values
`unavailable`; a failed read is tried again after 5 seconds, then every 30
seconds. A device that needs the account, or refuses it, is `offline` at
once. A session is opened when a device is first read, made again before
the device's own time runs out (2 minutes before the `TIMEOUT` of KLAP's
cookie, or after 20 minutes when it gives none; the passthrough's every
hour), and once more when the device no longer knows it (an HTTP status
other than 200, the passthrough's codes 9999 and -1012).

## Tapo devices on Matter, and Tapo cameras

Tapo and Kasa devices that speak Matter (the plugs and switches marked
"M", such as the P110M, P125M and KP125M, and the S505 with Matter) work
through the [Matter module](matter.md): add them there with their Matter
code, and the standard clusters map to the catalogue's capabilities. Such a
device may also answer this module's search; added in both it would be two
devices, so add it in one, and a newer one that speaks only TPAP locally
(below) is reached only through Matter. Tapo cameras and doorbells work
through the [camera module](camera.md) with ONVIF, once the camera's own
account for it (the Tapo app's "Camera Account") is set; a search here
names them as cameras and does not offer them.

## Its files

Both in the data folder, format 1, written whole through a temporary file
and a rename; `backup` copies both:

- `devices.json`: for each device its id, MAC address, address and port,
  its protocol, and what it was and could do when last read (its JSON, its
  kind, model, versions, its own name, its light, its meters, its outlets
  with their ids and names), so that it is described the same while it
  cannot be reached. It holds no secret.
- `account.json`, readable and writable by the module's user only (mode
  0600): the account's e-mail and password.

A `devices.json` that cannot be read leaves the module without devices, its
health `degraded` with the reason, and the file untouched; an
`account.json` that cannot be read leaves it without the account until one
is set again.

## Health

`ok`, or `degraded` with every problem in the detail: either file, the
devices that need the account while the module has none, and those that
refuse it.

## Limits

| Limit | Value |
|---|---|
| Devices | 64 |
| Outlets of a power strip | 16; Tapo's list read in pages, 4 at most |
| Commands waiting for the read that confirms them; requests waiting their turn | 16; 16, sent one at a time |
| Commands and messages queued for one device's task | 16 |
| An answer (legacy, KLAP, the passthrough) | 64 KiB |
| One legacy request | 3 s to connect, 5 s in all |
| One HTTP request | 3 s to connect, 6 s in all |
| The passthrough's token | 256 characters |
| A search | 3 s; 64 devices; packets of 4 KiB |
| RSA keys | 1,024 bits: one per passthrough handshake and one per search, each let go after it |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| An address; the account's e-mail and password | 253; 254 and 128 characters |
| A name or label kept | 60 characters |
| Reading a device | every 30 s; 5 s after a failure |
| A session | KLAP: until 2 minutes before its `TIMEOUT`, or 20 minutes; the passthrough: an hour |

## How it is verified

| What | On what |
|---|---|
| The XOR cipher and its framing (the legacy discovery's known bytes); AES-128-CBC (NIST SP 800-38A) with PKCS#7 padding; CRC-32; KLAP's account hashes in both forms, both handshakes' proofs, the session's keys, IV and first number, a request's body and signature, a wrong signature or number refused, the number wrapping; the passthrough's login fields; an RSA key made, sent as PEM, and the device's sealed key read back | unit tests, with vectors worked out from the protocols' descriptions with Node.js's crypto and zlib |
| The probe on port 20002 to the byte; answers of a Tapo bulb on KLAP, a Tapo plug on the passthrough, a Kasa power strip on KLAP, a hub and a device on TPAP (not offered); a legacy discovery answer; the session cookie and its `TIMEOUT` | unit tests |
| Kasa: an open-source integration's recorded answers of an HS110 (with its meter) and a KL130 (colour bulb, power), and an HS300 power strip and an HS220 dimmer written from the protocol's field lists, read into parts, kinds, labels and readings and checked against the catalogue; meters in both forms; a bulb off; commands into requests, a light strip's own module, a toggle, a level of 0 as 1, a white beyond the range, outlets by their ids (and by their number alone); errors in answers; a camera refused. Tapo: a colour bulb (its name in base64, colour and white), a plug with energy, a dimmer switch, a Kasa plug on Tapo's JSON, a hub refused, a power strip's outlets and `control_child`; the file forms (the account's for its user only) | unit tests (`tests/fixtures/`) |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; the search finding a Kasa plug by the legacy discovery and a Tapo bulb by the probe on port 20002 (its CRC checked by the fake); the plug added, read with its meter, a command confirmed by the read after it, a level refused (1002), a change at the device seen at the next timed read; the bulb on KLAP asking for the account, a wrong account refused in plain words and not kept, the right one kept and the bulb added and read; a colour and a level confirmed, a white beyond its range refused (1003); the account changed to a wrong one: the bulb offline and the health `degraded` naming it, the plug on the legacy protocol going on; changed back: online and `ok` | `tests/e2e.rs`, against a fake Kasa plug (TCP and UDP) and a fake Tapo bulb on KLAP with its answer on port 20002 |
| By address: a Tapo plug on the passthrough found after the legacy protocol and KLAP's handshake gave no answer, asking for the account, a wrong one refused, the right one taken; its power and month's energy; a command confirmed; a Kasa HS300 power strip with its six outlets, each outlet's power, current and energy, one outlet switched and the others not; added again as the same device; switched off (offline) and on (online); an address where nothing answers; a restart that reads both again with the kept account; removal and backup | `tests/e2e.rs`, against a fake Tapo plug on the passthrough (an RSA handshake with the module's key) and a fake Kasa power strip |

It has not run against a real Kasa or Tapo device: none is on the
development network. The protocols are written from their public
descriptions and the fakes from the same, so what a real device does
beyond them is not verified: which firmware takes which form of KLAP's
hash, the cookie's real `TIMEOUT` and how a device answers a session it
ended, whether `get_energy_usage`'s `current_power` is in milliwatts on
every firmware, the light ranges by model, the default accounts, a Kasa
bulb's level set while it is off, strips with more than one page of
outlets, and the discovery on port 20002 from a real device.

## What it does not cover

- **Tapo's hubs and their sensors** (H100, H200, the T-series sensors, the
  hub's buttons and valves), **Kasa cameras** (KC series), Tapo's robot
  vacuums and the Kasa and Tapo hubs' Zigbee and sub-GHz devices.
- **TPAP**, TP-Link's newest local protocol (a SPAKE2+ handshake), which
  some newer devices speak alone, and the passthrough's second login form
  (`lv` 2): such devices are reached through Matter where they have it.
  KLAP and the passthrough over HTTPS (port 4433) neither.
- **Light effects** and scenes of the light strips and bulbs (their
  effects' definitions are TP-Link's data), a strip's segments, a bulb's
  presets, dynamic modes; a Kasa bulb's colour while it shows white.
- **Energy per day and month as statistics** (the core makes its own from
  the readings), voltage and current on Tapo plugs, power protection,
  overheating, and the devices' schedules, timers, away modes and LEDs.
- Firmware updates and the devices' own settings: the module changes
  nothing in a device but its outputs and light. It never signs in to
  TP-Link's cloud.
