# The Philips Hue module

The module `hue` connects Philips Hue lights, sensors and switches through
the Hue Bridge, over the bridge's local API v2 (CLIP v2) on the home
network. It is a role of the HomeSM executable (`homesm module hue`) and
speaks the [module protocol](../contracts/module-protocol.md). It offers
`setup` and `remove`, and two set-up flows: `add` ("Add a Hue Bridge") and
`forget` ("Forget a Hue Bridge"). It serves up to 8 bridges.

## How it talks to a bridge

- **HTTPS, always.** Every request goes to `https://<address>` with the
  bridge's application key in the header `hue-application-key`, over
  rustls (TLS 1.2 or 1.3). The bridge's certificate is checked as below.
- **The event stream, for everything live.** Each bridge has one open
  `GET /eventstream/clip/v2` (server-sent events). The bridge sends on it
  every change, from any source: the Hue app, a switch, a schedule, a
  sensor. Nothing is polled.
- **The resources, at each connection.** Once the stream is open, the
  module reads the bridge's resources by type (`GET /clip/v2/resource/<type>`
  for `device`, `light`, `grouped_light`, `room`, `zone`, `scene`, `motion`,
  `temperature`, `light_level`, `contact`, `button`, `relative_rotary`,
  `device_power`, `zigbee_connectivity`, `zgp_connectivity`). Opening the
  stream first means that nothing which changes meanwhile is missed: its
  updates wait in the connection and are applied after. A type the bridge's
  software does not know (an answer 400 or 404) is skipped. Only the fields
  the module uses are kept; an update is merged into them field by field.
- **Commands** are `PUT` requests on a second connection that is kept open,
  sent one at a time (below).
- **A bridge that goes away.** The bridge sends nothing on a quiet stream,
  so every connection to it has TCP keep-alive: the system probes it after
  60 s without traffic, then every 15 s, and closes it after 4 unanswered
  probes, about two minutes after the bridge lost power. When the stream
  ends, every device of the bridge is reported `offline` and its values
  `unavailable`, and the module connects again after 1, 2, 5, 10, 30 and
  then every 60 seconds, reading all resources anew. After three failures
  in a row, and after every 20 more, it also asks the network for Hue
  Bridges (at most every 5 minutes) and follows a bridge that answers with
  the same bridge id at a new address.
- **A key or a certificate refused** (the bridge answers 401 or 403, or its
  certificate does not pass): the module tries again only every 10 minutes,
  reports the bridge's network `failed` and its health `degraded` ("must be
  paired again"). Adding the bridge again pairs it anew.

## The bridge's certificate

A bridge's certificate names no address: its subject is `C=NL, O=Philips
Hue, CN=<bridge id>`, without a subjectAltName. The module checks:

1. **The handshake:** the bridge proves that it holds the certificate's
   private key.
2. **Signed by Signify:** the certificate chains, through the intermediates
   the bridge sends, to one of Signify's two roots built into the module
   (`crates/homesm-hue/certs/`): "root-bridge" (O=Philips Hue, 2017 to
   2038, SHA-256 `F0:BD:8E:65:…:8A:CF`) for the Hue Bridge, and "Hue Root
   CA 01" (O=Signify Hue, 2025 to 2050, SHA-256 `D8:B8:94:48:…:28:B8`) for
   the Hue Bridge Pro; it is valid at this machine's time and allowed for
   server authentication; and its common name is the bridge id (16
   hexadecimal digits, in any case). Once the bridge id is known, it is
   also sent as the TLS server name.
3. **Or pinned:** an older bridge signs its own certificate. Such a
   certificate is accepted only if it is the very one, by its SHA-256, that
   the bridge showed when it was paired, when its common name was the id
   the bridge reported in `/api/config`. A pinned bridge that later shows a
   certificate signed by Signify for its id is accepted too.

Not checked: revocation (Signify publishes no revocation list for
bridges), and the address the bridge is reached at. Pinning trusts the
first connection: a device on the home network that pretends to be an
older bridge while it is paired would be pinned instead.

## Adding a bridge

1. `setup.start` with `add` answers a waiting step while the module asks
   the network: one mDNS question for `_hue._tcp.local` (the module kit's
   search, sent to 224.0.0.251:5353 from an ordinary port so that bridges
   answer this module directly) and 3 seconds of listening. The answer's
   TXT record gives the bridge id (`bridgeid`) and model (`modelid`).
2. The next step arrives as `setup.updated`: a choice of the bridges found
   (name, address, model, "already added") and "Enter an address". The
   address form takes an IP address, with `:port` when it is not 443.
3. The module answers a waiting step and asks the bridge
   `GET /api/config`, which needs no key, on a connection that only records
   the certificate; nothing secret travels on it. It refuses, with the
   address form and the reason: no answer; an answer that is not a Hue
   Bridge's; another bridge than the one found; the first, round Hue Bridge
   (`BSB001`), which has no API v2; bridge software older than
   1948086000; a certificate whose common name is not the bridge id.
4. A bridge already added and working gets its new address, and the
   conversation ends. Otherwise the next step is "Press the button on the
   bridge": a choice with one entry, Pair, to be chosen within 30 seconds
   of pressing the round link button on top of the bridge.
5. Pair sends `POST /api` with `{"devicetype": "homesm#home"}` on a
   connection checked as above. The bridge answers with an application key
   in the 30 seconds after its button was pressed; otherwise with error
   101, and the step comes back saying the button was not pressed. The
   person presses the button and answers; the module never asks the bridge
   by itself.
6. With the key: `done` ("Added Hue Bridge"), the bridge is kept, and its
   devices follow as `inventory.changed`.

A choice is answered with `{"choice": "<id>"}`, the address form with
`{"address": "192.168.1.20"}`. A step answered during a waiting step
answers the current step.

"Forget a Hue Bridge" is a choice of the paired bridges. The chosen one's
key and entry are removed and its devices leave HomeSM; the bridge and its
lights stay as they are.

## The application key

The key is kept in `secrets.json`, readable by the module's user only
(mode 0600 on Unix), and nowhere else: not in `bridges.json`, not in a
log line (the module's type for it prints as `AppKey(…)`), not in any
message to the core. It travels only in the request header, to the bridge
it belongs to, on a connection whose certificate passed.

## The devices

Every Hue device the bridge lists with something the module maps becomes a
device. The bridge itself does not (its health is the module's, below).

| Field | From the bridge |
|---|---|
| id | `hue_` and the device's resource id: `hue_7c1f3d2a-…`, the same across restarts and new addresses |
| identifier | `zigbee_ieee` from its `zigbee_connectivity` (`00:17:88:01:0b:12:34:56`); otherwise `vendor`, `hue:<resource id>` |
| maker, model, model id | `product_data`: `manufacturer_name`, `product_name` ("Hue color lamp"), `model_id` (`LCA001`) |
| versions | software `product_data.software_version` |
| kind | `plug` for a light with the archetype `plug`; `light` for other lights; `motion_sensor`, `contact_sensor`; `remote` for buttons and the Tap dial; `climate_sensor` or `light_sensor` for a device with only temperature or only light level; otherwise none, and the core asks the person |
| label of the main part | the device's name in the Hue app (`metadata.name`) |
| suggested room | the Hue room that holds the device, by name; the core uses it when the device first appears and a room of that name exists |
| availability | `online` while its `zigbee_connectivity` (or `zgp_connectivity`) is `connected`, `offline` for `disconnected`, `connectivity_issue` and `unidirectional_incoming`; every device is `offline` while its bridge cannot be reached |

Names and rooms are read from the bridge at each connection and never
written by the module.

### Parts

The first service of each kind is on the part `main`: the first light, the
motion, temperature, light level and contact sensors, and the battery
(`device_power`). A device with more lights has `light_2`, `light_3`… in
the order the bridge lists them, each labelled with its light's name; a
second sensor of a kind gets `<kind>_2`. `main` also carries `identify` on
a device with a light that the bridge can identify.

Each button is a part of its own, named by its `control_id`: `button_1` to
`button_4`; on the Hue dimmer switch `on`, `up`, `down`, `off` (`RWL020`,
`RWL021`) or `on_off`, `up`, `down`, `hue` (`RWL022`). The Tap dial's
ring (`relative_rotary`) gives two parts, `turn_right` and `turn_left`.

| Capability | From | Conversion |
|---|---|---|
| `onoff` | light `on.on` | none |
| `level` (transition) | light `dimming.brightness` | already 0–100 %, rounded |
| `color` | light `color.xy` | reported as `xy`, four decimals |
| `color_temperature` | light `color_temperature.mirek`, when `mirek_valid`; limits from `mirek_schema` | kelvin = 1,000,000 / mirek; no value while the lamp shows a colour |
| `light_effect` | light `effects.status`, options from `effects.effect_values` without `no_effect` | `no_effect` is no value |
| `occupancy` | motion `motion.motion_report.motion` (older software: `motion.motion` when `motion_valid`) | none |
| `temperature_measurement` | temperature `temperature_report.temperature` (or `temperature`) | none (°C), two decimals |
| `illuminance_measurement` | light level `light_level_report.light_level` (or `light_level`) | lux = 10^((level − 1) / 10,000), whole lux |
| `contact` | contact `contact_report.state` | `no_contact` is open |
| `battery` (level, low) | `device_power.power_state` | `battery_level` %; low when `battery_state` is `low` or `critical` |
| `button` (long_press; multi_press when the button lists `double_short_release`) | `button.button_report.event` (or `last_event`) | below |
| `identify` | the device's `identify` | none |

A reading carries the time the bridge reports for it (`changed`) when the
module reads it at a connection, and the time it arrives otherwise. A
reading is sent for each field an update carries, also when it did not
change.

### Buttons

| Hue event | Event |
|---|---|
| `short_release` | `pressed` |
| `double_short_release` | `multi_pressed`, `count` 2 |
| `long_press` | `long_pressed` |
| `long_release` | `released` |
| `initial_press` | `pressed` on a switch that reports nothing on release (the Hue Tap and other Green Power switches: model `ZGPSWITCH`, `SWT001`, `FOHSWITCH`, or a button whose `event_values` lack `short_release`); otherwise none |
| `repeat` | none |
| the Tap dial's ring, each report (`start`, `repeat`) | `pressed` on `turn_right` (`clock_wise`) or `turn_left` (`counter_clock_wise`) |

Events come only from the stream's updates, never from what the module
reads at a connection, so a past press is never reported again.

## Rooms, zones and scenes

Each Hue room and zone that has a `grouped_light` is a device of its own:

| Field | Value |
|---|---|
| id | `hue_` and the room's or zone's resource id |
| identifier | `vendor`, `hue:<resource id>` |
| maker, model | Signify; "Hue room" or "Hue zone" |
| kind | `light` |
| label of `main` | its name in the Hue app |
| suggested room | a room's own name; none for a zone, which spans rooms |
| part `main` | `onoff` and `level` (transition) from its `grouped_light`; `stored_scenes` with the scenes of the room or zone |

They are offered because the bridge switches a group in one Zigbee
message: the lights of a room change together rather than one after
another, and a rule that switches a room off sends one command instead of
one per lamp. And Hue's scenes belong to a room or zone, so that is where
`stored_scenes` fits: its options are the scene names (sorted; two with the
same name get "(2)"), `current` is the scene whose `status.active` is not
`inactive`, or no value, and `recall` recalls a scene. The cost is that a
room's lights appear twice, once each and once together; a person who does
not want the group hides it. Rooms and zones are changed in the Hue app:
`device.remove` refuses them (1002). HomeSM's own scenes, which span
devices of every module, are separate from these.

## Commands

| Command | Sent to the bridge |
|---|---|
| `turn_on`, `turn_off` | `PUT /clip/v2/resource/light/<id>` (a room or zone: `grouped_light/<id>`) with `{"on": {"on": true}}` or `false` |
| `toggle` | the same, with the opposite of the last reported state |
| `set_level` | `{"on": {"on": true}, "dimming": {"brightness": 0–100}}`: setting a level turns the light on |
| `set_color` | `{"color": {"xy": {"x": …, "y": …}}}`; `rgb` and `hs` converted to xy (sRGB, D65) |
| `set_color_temperature` | `{"color_temperature": {"mirek": 1,000,000 / kelvin}}`, within the lamp's range |
| `set_effect`, `stop_effect` | `{"effects": {"effect": "<name>"}}`, `"no_effect"` to stop; `speed` is not sent |
| `recall` | `PUT /clip/v2/resource/scene/<id>` with `{"recall": {"action": "active"}}` |
| `identify` | `PUT /clip/v2/resource/device/<id>` with `{"identify": {"action": "identify"}}`; `duration` is not sent |

A `transition` adds `"dynamics": {"duration": <ms>}` (to a recall,
`"duration"`). Every command is checked first against the catalogue and
the part: a command of a capability the part does not have is refused with
1002; an argument missing, unknown or out of range (a kelvin outside the
lamp's range, an effect or scene it does not have) with 1003; a deadline
already passed with 1005; none of them is sent.

Requests that change something go out one at a time, at least 100 ms
apart, and those to a room, a zone or a scene at least 1 s apart, as the
bridge takes about ten commands a second and one group command a second.

| State | When |
|---|---|
| `confirmed` | the bridge reports the target on its stream (on or off; a level within 1 %, or the lamp's lowest level; a colour temperature within 1 mirek; the effect; the scene active), or reports any colour after `set_color` (it moves a colour a lamp cannot show to the nearest it can); or it accepts a command whose target its state already shows, as it reports nothing new then: "The bridge reported on, level 40 %." |
| `sent` | the bridge accepted the command but reported no new state before the deadline, or before its connection was lost; and always for `identify`, which reports nothing |
| `failed` | the bridge answered with an error (its description), or cannot be reached, or the deadline passed while the command waited for its turn |
| `unknown` | no answer before the deadline, or the connection was lost first |

Readings caused by a command carry its cause while the command waits for
its report. A command for a light the bridge cannot reach is still sent;
the bridge takes it, and the outcome is `sent`.

`device.remove` deletes the device from the bridge (`DELETE
/clip/v2/resource/device/<id>`): it leaves the Hue app too, as removing a
device from its network does. It must be added in the Hue app again to
come back.

## Health

One network per bridge, `hue_bridge_<bridge id>`: `starting` while it
connects, `running` while connected ("Connected at 192.168.1.20"), `failed`
with the reason and the next try. The module's health is `ok` while every
bridge is connected or connecting, and `degraded` with the reason when one
cannot be reached or must be paired again, or when a file cannot be read.

## Its files

In the module's data folder, both format 1, written whole through a
temporary file and a rename:

- `bridges.json`: for each bridge its id, its address, its model, and for
  a bridge that signs its own certificate, that certificate's SHA-256.
- `secrets.json`: each bridge's application key, mode 0600.

Devices, rooms and scenes are not kept: they are read from the bridge at
each connection. `backup` copies both files. A file that cannot be read
leaves the module without bridges, its health `degraded` with the reason,
and the files untouched.

## Limits

| Limit | Value |
|---|---|
| Bridges | 8 |
| Resources kept per bridge | 2,000; more are left out, with a warning in the log |
| Scenes offered per room or zone | 100 |
| One resource type read at a connection | 2 MiB |
| A message on the event stream | 256 KiB |
| An answer to a command, `/api/config`, pairing | 64, 16, 16 KiB |
| Requests waiting to be sent per bridge | 32 |
| Commands waiting for the bridge's report per bridge | 64 |
| Commands queued for a bridge's task | 32 |
| Between two changing requests | 100 ms; 1 s between two to rooms, zones or scenes |
| One request | 3 s to connect, 5 s for the TLS handshake, 6 s in all; a removal 4 s |
| TLS sessions kept per bridge for a quick reconnection | 4 |
| Bridges found in one search | 64 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| An address | 253 characters |

## How it is verified

| What | On what |
|---|---|
| Resources of a home (a colour lamp, a white ambiance lamp, a smart plug, a motion sensor, a secure contact sensor, a dimmer switch, a Tap dial, a room, a zone, three scenes, the bridge itself) read into devices, parts, kinds, limits and readings; commands into requests; button and dial reports into events; updates merged | unit tests, on `tests/fixtures/bridge.json`, written from the shapes of the published CLIP v2 API |
| Signify's two roots read and their fingerprints; the common name read from certificates; the server-sent event reader; the module kit's mDNS answer for `_hue._tcp`; the files and the key's mode | unit tests |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; the `add` flow refusing a certificate that names another bridge, pairing with the button not pressed and then pressed; every device announced; readings; commands confirmed by the stream (also when already in that state), `sent` for identify and for a bridge that reports nothing, `failed` with the bridge's error; refusals 1001, 1002, 1003, 1005 sent nothing; button, double-press, dial, motion and connectivity changes pushed on the stream; a device removed on the bridge; the stream dropped and opened again with the devices back online; backup | `tests/e2e.rs`, against a fake bridge on a local port (`tests/fake/`) that answers HTTPS with a test certificate, the API and the event stream in chunks, and reports only what changed, as the published API describes |
| A bridge that signs its own certificate pinned; one signed through an intermediate it sends, not pinned; both connecting after a restart with their kept keys; the pinned one refused, with "must be paired again", when it shows another certificate; forgetting a bridge | `tests/e2e.rs`, with the certificates of `tests/certs/make.sh` (a test root in place of Signify's) |

The module has not run against a real Hue Bridge. Not verified: its answers,
event stream and timing; a real bridge's mDNS answer to a question from an
ordinary port; that a real bridge's certificate passes the chain check
(checked only against test certificates made in the same form: its X.509
version and extensions are not known), and whether the Hue Bridge Pro
sends the intermediate its chain needs; the link button's 30 seconds; the
bridge's answer when it is sent too much (429); that TCP keep-alive notices
a bridge that lost power; the Tap dial's, the Hue Tap's and the dimmer
switches' real reports.

## What it does not cover

- **The bridge's own settings and pairing of new lights and sensors:**
  they are added, named and put in rooms in the Hue app; the module reads
  what the bridge has. Firmware updates likewise.
- **Light features without a catalogue capability:** gradients, dynamic
  palettes and their speed, the effect speed, timed effects (sunrise and
  sunset), alerts and signalling, power-up behaviour; colour and colour
  temperature of a whole room or zone.
- **Sensor settings and parts without a capability:** motion sensitivity,
  turning a sensor on or off, tamper reports of the secure sensors, the
  Tap dial's number of steps (each report is one press).
- **Hue Secure cameras, MotionAware areas** (`camera_motion`,
  `convenience_area_motion`, `security_area_motion`), the Hue chime and
  siren, smart scenes, the bridge's behaviours and automations,
  entertainment areas and streaming.
- **Creating or changing scenes, rooms and zones.**
- **The first, round Hue Bridge,** which has no API v2; bridge software
  older than 1948086000; IPv6 addresses.
- Bridges that answer the mDNS question only by multicast are not found by
  the search and are added by address.
