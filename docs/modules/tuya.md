# The Tuya module

The module `tuya` ("Tuya (Smart Life)") brings in the devices of the Smart
Life and Tuya Smart apps: plugs and switches, lights, curtains, thermostats
and air conditioners, fans, and sensors, from the many brands that build on
Tuya. It is a role of the HomeSM executable (`homesm module tuya`) and
speaks the [module protocol](../contracts/module-protocol.md). It offers
`setup` and two set-up flows: `sign_in` ("Sign in with the Smart Life app")
and `sign_out` ("Sign out of Tuya"). Like every module it is off until
someone turns it on, under "Add a device › An account or a service".

The person needs no Tuya developer account: the module signs in the way the
app's device sharing allows, with the app's user code and a QR code the app
scans. Tuya's device-sharing API then lists the homes and devices, and
Tuya's push service sends their changes; nothing is polled. A Wi-Fi device
that is heard on the home network is controlled there, with its local key,
and through Tuya's cloud while it is not ("At home" below).

The devices are signed in, listed and pushed through Tuya's cloud, so a rule
that uses one of them is marked as needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)),
even while the device is also reached at home: the mark is per module, and
whether a device is reached at home changes as it comes and goes.

## Signing in

1. **The user code.** The flow asks for the user code the app shows under
   Me, the settings at the top, Account and Security, User Code. It is
   letters and digits.
2. **A code to scan.** The module asks Tuya's login host for a QR code
   token for that user code, and the step shows the QR code. What it holds
   is `tuyaSmart--qrLogin?token=<token>`; the app's scanner (at the top of
   its home page) reads it and asks the person to confirm.
3. **The tokens.** When the person chooses Next, the module asks Tuya once
   whether the code was scanned. If it was, Tuya gives an access token
   (about two hours), a refresh token, a terminal id and the API host of the
   person's region; if not, or the code ran out, the module asks for a new
   code and shows it again. Then it reads the homes and devices and the flow
   ends with how many it found.

Every step answers at once with a progress step; the next step follows as
`setup.updated` when Tuya has answered.

**The QR code** is the scan step's `qr`
([module protocol](../contracts/module-protocol.md#set-up-conversations)),
with the caption "Scan it with the Smart Life or Tuya Smart app": the core
draws it and the UI shows it beside the step's text. The app offers no link
that signs in when opened on the phone itself, and what the code holds is
not an address, so the UI offers no link beside it: a person whose phone
has the app shows the step on another screen, a computer or a tablet, and
scans it from there.

**A client id.** Tuya gives every program that signs people in this way a
client id and a schema of its own. HomeSM is built with the project's where
Tuya has issued one (`HOMESM_TUYA_CLIENT_ID` and `HOMESM_TUYA_SCHEMA` at
build time; the same variables at run time take precedence); the module
uses no other program's. Without one, the `sign_in` flow says that signing
in is not available and asks Tuya nothing.

**Signing out** tells Tuya to end the sign-in, and forgets the tokens, the
local keys and the devices; they stay in the app. A device is removed in the
app: Tuya's push service says so and it leaves HomeSM. The module does not
offer `remove`.

## Tuya's cloud

HTTPS with rustls on `aws-lc-rs` and the machine's own root certificates
([dependencies](../development/dependencies.md)), HTTP/1.1, JSON. A round
of requests (a device list) uses one connection, closed when the round
ends. Plain HTTP is taken only for addresses on this machine (the tests'
fakes).

The login host is `https://apigw.iotbing.com`; every other request goes to
the person's regional host from the sign-in, signed and encrypted as Tuya's
own `tuya-device-sharing-sdk` (MIT) does it: a random request id; a key that
is the MD5 of the request id and the refresh token; a secret that is the
first 16 hexadecimal digits of the HMAC-SHA256 of that key with the request
id; the query (`encdata`) and the body (`{"encdata": …}`) as AES-128-GCM
with the secret; and `X-sign`, the HMAC-SHA256 of the headers
(`X-appKey`, `X-requestId`, `X-time`, `X-token`) and both encrypted parts.
The answer's `result` is AES-GCM with the same secret.

| Request | When | Requests |
|---|---|---|
| `POST /v1.0/m/life/home-assistant/qrcode/tokens` (login host) | signing in, and again when a code was not scanned | 1 |
| `GET /v1.0/m/life/home-assistant/qrcode/tokens/<token>` (login host) | each Next on the scan step | 1 |
| `GET /v1.0/m/token/<refresh token>` | a minute before the access token ends: about every two hours | 1 |
| `GET /v1.0/m/life/users/homes` | each device list | 1 |
| `GET /v1.0/m/life/ha/home/devices` | each device list | 1 per home |
| `GET /v1.1/m/life/<id>/specifications`, `GET /v1.0/m/life/devices/<id>/status`, `GET /v1.0/m/life/ha/<id>/code/custom-type`, `GET /v1.0/m/life/ha/<id>/dp-report-types` | for a device that is new, changed its product, or was last asked about a week ago | 4 per device |
| `GET /v1.0/m/life/ha/devices/detail` | a device added in the app, as the push service says | 1, with the homes and the 4 above |
| `POST /v1.1/m/thing/<id>/commands` | a command to a device not reached at home | 1 |
| `POST /v1.0/m/life/ha/access/config` | each push session: about every two hours, and after a break | 1 |
| `POST /v1.0/m/token/terminal/expire` | signing out | 1 |

The paths are Tuya's own; they carry the names of the integration Tuya
built the API for. A **device list** is asked for after the sign-in, at each
start of the module, after the push service was broken and is back (changes
may have been missed; the list carries every device's values), and after a
failed list (1, 5, 15, then 60 minutes later). What Tuya said about each
device is kept, so a start costs 1 + homes requests. A day without changes
or commands costs about 24 requests: a token and a push login every two
hours. The module makes at most 200 requests at once and then one a second,
so a first sign-in with 50 devices is read at once.

A refused sign-in (Tuya's codes 1010 to 1012, a token that is invalid or
ran out) makes the health `degraded` with "Sign in again with the Smart
Life app"; other failures are tried again as above.

## The push service

One MQTT 3.1.1 connection over TLS to the broker Tuya names (port 8883),
with the client id, user and password Tuya gives for about two hours; QoS
0; a ping every 60 seconds; 90 seconds without anything heard ends it. The
packets are HomeSM's own (`homesm-mqtt`, the same as the broker's, mqttsm),
on the module's own rustls connection.

It subscribes Tuya's topic of each home (devices added, removed, online and
offline, renamed) and one topic per device, 20 to a SUBSCRIBE: `…/<id>/pen`
for a device whose values come by local number, `…/<id>/sta` for one whose
values come by code (as Tuya's SDK chooses). A device added later is
subscribed on the running connection.

A minute before the login runs out the module disconnects, asks for a new
login and connects again at once. A connection that fails or breaks is tried
again after 1 s, doubling to 60 s, each time with a new login; the wait
starts again at 1 s after a connection that lasted five minutes.

## At home

A Wi-Fi device that is heard on the home network is read
and controlled there, with the local key Tuya's API gives for it; Tuya's
cloud is how the module signs in, learns the devices and their keys, and
reaches the devices it does not hear at home. The reasons:

- **Latency.** A command at home crosses the home network only; through the
  cloud it goes to Tuya's data centre for the region and from there to the
  device. (Not measured: there is no account to measure with.)
- **Internet outages.** At home, values keep coming and commands are
  confirmed while the internet is down; a device reached only through the
  cloud is out of reach then. The local keys are kept, so this holds after
  a restart without the internet too.
- **Tuya's terms.** The local key is the person's own device's key, given
  to the signed-in person by Tuya's own API, and the module uses it for
  nothing but that person's devices; it never changes a device's firmware
  or pairing. No published terms of Tuya's for device sharing were found
  that speak of the local protocol, and Tuya has not confirmed that it
  allows it. The cloud path is complete on its
  own: every device works without being reached at home.

**Who is reached at home.** A device that is not behind a Tuya gateway
(`sub` is false), whose data points all convert plainly between local
numbers and codes (`supportLocal`, `valueConvert` `default` or `enum`, no
custom type), with a 16-character local key, and that says where it is.
Others (Zigbee and Bluetooth devices behind a gateway, products with their
own conversions) are reached through the cloud only.

**Finding devices.** Devices broadcast on UDP ports 6666 and 6667 (3.1 to
3.4) and answer a question on port 7000 (3.5): `55AA` frames with plain or
AES-ECB JSON, or `6699` frames with AES-GCM, all with the well-known key
(the MD5 of `yGAdlopoPVldABfn`). They carry the device id, its address and
its protocol version. The module listens on the three ports (shared with
other programs, `SO_REUSEADDR`), and asks the question at its start and
when a device at home is lost, once a minute at most.

**The connection.** One TCP connection to port 6668 per device, held open:

- **3.3:** `55AA` frames with a CRC-32; the JSON encrypted with the local
  key (AES-128 ECB, PKCS#7), after a clear 15-byte `3.3` header on most
  commands.
- **3.4:** the session key first: the module's random nonce, the device's
  nonce with the HMAC-SHA256 of the module's, the HMAC of the device's;
  the key is the AES-ECB of the two nonces' XOR with the local key. Frames
  carry an HMAC-SHA256 instead of the CRC, and the header and JSON are
  encrypted together with the session key.
- **3.5:** the same handshake, the key the AES-GCM of the XOR (IV: the
  module's nonce's first 12 bytes); `6699` frames with a new random IV,
  the 14 header bytes as associated data, and a 16-byte tag.

After connecting, the module asks for every value once (`DP_QUERY`, or
`DP_QUERY_NEW` from 3.4; a 3.3 device that answers "data unvalid" is asked
by its numbers with `CONTROL_NEW`), then the device pushes each change
(`STATUS`). A heartbeat goes every 10 seconds, which the devices need to
keep the connection; 30 seconds without anything heard ends it. A command
is `CONTROL` (3.3) or `CONTROL_NEW` with `protocol` 5 (3.4, 3.5), by local
number. A lost connection is tried again after 5 s, 30 s, 2 and 5
minutes, and at once when the device is heard at a new address. A device
whose frames do not match its key (it was paired again) is left to the cloud
until the next device list brings its new key. While a device is connected
at home, what the push service says about its values is ignored, so that
nothing is counted twice; its online and offline still count.

## The devices

A device's category is Tuya's declaration of what it is, so it gives the
device's kind. Its data points are Tuya's standard codes, with types and
ranges from the device's specification; they become parts and capabilities.
A device with nothing this module can show is left out.

| Category | Kind |
|---|---|
| `kg`, `tdq`, `dlq` | `switch` |
| `cz`, `pc` | `plug` |
| `dj`, `dd`, `xdd`, `fwd`, `dc`, `gyd`, `tgq`, `tgkg` | `light` |
| `cl`, `clkg` | `curtain` |
| `wk` | `thermostat` |
| `wkf` | `radiator_valve` |
| `kt` | `air_conditioner` |
| `fs`, `fskg`, `fsd` | `fan` |
| `kj` | `air_purifier` |
| `wsdcg` | `climate_sensor` |
| `mcs` | `contact_sensor` |
| `pir` | `motion_sensor` |
| `ywbj` | `smoke_sensor` |
| `sj` | `leak_sensor` |
| `zndb` | `power_meter` |
| others | none: the core asks |

| Capability | From the data points | Conversion |
|---|---|---|
| `onoff` | `switch`, `switch_1` to `switch_8` (parts `main`, or `outlet_1` and on), `switch_usb1` to `switch_usb6` (`usb_1` and on); a light's `switch_led` (`switch_led_1` to `_4` for dimmers' channels, parts `light_2` and on), `light`; a fan's `switch_fan`, `fan_switch`, `switch`; a thermostat's `switch` (as mode `off`) | `toggle` from the last value |
| `level` | `bright_value_v2`, `bright_value` (and `_1` to `_4`); in colour mode the colour's value | the device's range to 0–100 % |
| `color_temperature` | `temp_value_v2`, `temp_value` | the device's range to 2,700–6,500 K, the ends Tuya's app shows; sets `work_mode` `white` |
| `color` | `colour_data_v2` (h 0–360, s and v 0–1000), `colour_data` (to 255, or the older 14 hexadecimal digits) | hue and saturation; sets `work_mode` `colour`, keeps the value |
| `power_measurement` | `cur_power` (W, or kW), `cur_voltage` (V), `cur_current` (mA) | by the data point's scale |
| `energy_meter` | `add_ele` (kWh, increments, as Tuya's report type `sum` says), `total_forward_energy` (kWh, a total) | to Wh; increments are added to a total the module keeps, and only those the device pushes count |
| `window_covering` | `control` (`open`, `close`, `stop`), `percent_control` and `percent_state` or `position` (open percent), `work_state` (`opening`, `closing`) | feature `position` when it has one; open and close without `control` go to 100 % and 0 % |
| `thermostat` | `temp_set` (°C or °F, scaled), `mode`, `work_state`; `switch` | heating thermostats: `auto`, `program`, `smart` are `auto`, `manual`, `hot`, `comfort` are `heat`; air conditioners: `cold` `cool`, `hot` `heat`, `wind` `fan_only`, `wet` `dry`, `auto`; `off` is the switch; the options are the modes the device has; action `heating`, `cooling`, `fan`, `drying` (`wet`, `dry`), `defrosting` (`defrost`), `preheating` (`preheat`) or `idle` |
| `temperature_measurement` | `va_temperature`, `temp_current`, `temp_indoor` | by scale; °F to °C |
| `humidity_measurement` | `va_humidity`, `humidity_value`, `humidity_current`, `humidity_indoor` | by scale |
| `fan` | `fan_speed_percent`, `fan_speed` (a number, or levels such as `1` to `4`), `fan_speed_enum`; `mode` (options from the device) | levels to even steps of percent |
| `contact` | `doorcontact_state` | true is open |
| `occupancy` | `pir` (`pir` or `none`), `presence_state` | a PIR's motion is occupancy |
| `smoke` | `smoke_sensor_status` (`alarm`), `smoke_sensor_state` (`1`) | |
| `water_leak` | `watersensor_state` (`alarm`) | |
| `battery` | `battery_percentage`, `va_battery`, `residual_electricity`; `battery_state` (`low` is low) | |

Energy goes on the `main` part, or a part `meter` of its own (a power
strip); a sensor's values on `main`, or a part `sensor` on a device whose
`main` is an output. A device that also reports values from local numbers
gets them converted through Tuya's table for it (an enumeration's numbers
to its values). Each device has the identifier `vendor` `tuya:<id>`, maker
Tuya, its product name as model and its category as model id. The name the
person gave in the app goes to the core once, as `suggested_name`, when the
device first appears; it is not kept.

## Commands

A command is checked at once against the device's data points (one it
cannot be told, a value out of its range: refused with 1002 or 1003). It
goes to the device at home when it is connected, and through the cloud
otherwise. It is `confirmed` when the device reports every value it set,
at home or through the push service ("the device reported the new state at
home" or "… through Tuya's cloud"). Without that report before the deadline
(at most 60 s) it is `sent` when the device acknowledged it at home or Tuya
accepted it, and `unknown` otherwise; `failed` when the device or Tuya
refused it. A command whose deadline has passed before Tuya could be asked
is not sent.

## Health

Three networks: `tuya_cloud` (the API; failed with what went wrong and when
it tries again), `tuya_push` (the push service), and `tuya_home` ("3 of 12
devices reached at home", and how many did not take their local key). The
module is `ok` when nothing failed, with "Not signed in" while it is not,
and `degraded` with the reason when the cloud or the push service failed,
or a file cannot be read.

## Its files

In the module's data folder, each written whole through a temporary file and
renamed into place:

- `secrets.json`, format 1, readable and writable by the module's user only
  (mode 0600 from the moment it exists): the tokens, the terminal id, the
  regional host and the user code; each device's local key. Written only when
  one of them changed. None of them is ever logged.
- `devices.json`, format 1: for each device its home, category, product,
  data points with their types and ranges, local numbers and conversions,
  report types, whether it can be reached at home, the protocol version it
  broadcast, when Tuya was asked about it, and the energy counted from its
  increments. No names, no rooms. The counted energy is written at most
  every 15 minutes, and at shutdown and backup.

`backup` copies both. A file that cannot be read leaves the module without
devices, its health `degraded` with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Devices | 200 |
| Homes read | 20 |
| Requests to Tuya | 200 at once, then 1 a second; one at a time, 32 more waiting |
| One request | 10 s to connect, 30 s in all; an answer at most 2 MiB |
| Push service | 512 topics, 20 to a SUBSCRIBE; a message at most 64 KiB; a ping every 60 s, 90 s of silence ends it |
| Push service again | 1 s doubling to 60 s, from 1 s after a session of 5 minutes |
| Device list again after a failure | 1, 5, 15, then 60 minutes |
| At home | one connection per device; a heartbeat every 10 s, 30 s of silence ends it; again after 5 s, 30 s, 2 and 5 minutes; a frame at most 8 KiB; 16 commands waiting per device |
| The question to 3.5 devices | at start and when a device is lost, once a minute at most |
| Commands waiting for their outcome | 64; an outcome waited for 60 s at most |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory cap | 64 MiB |

## How it is verified

- **Unit tests,** against published vectors and an implementation written
  apart: AES-128 (FIPS-197, appendix C.1), AES-128-GCM (the GCM
  specification's test cases 3 and 4), HMAC-SHA256 (RFC 4231, case 2), MD5
  (RFC 1321), CRC-32 (`123456789`), the broadcast key. Frames of 3.3, 3.4
  and 3.5, the session handshake and keys of 3.4 and 3.5, and the cloud's
  request key, secret, encrypted body and signature, byte for byte against
  `crates/homesm-tuya/tests/vectors/`, which `tests/vectors.mjs` writes
  with Node's own AES, GCM, HMAC and CRC-32 from the framing as published.
  Also: a device's push and a heartbeat's answer read, a changed byte and
  another key refused, broken streams and lengths, broadcasts of every
  shape; the device list, specifications, local numbers and enumeration
  tables, custom types; push messages; the categories and data points above
  for a plug with energy, a power strip, a colour light, a curtain, a
  thermostat and an air conditioner, fans, and the six kinds of sensor,
  with their commands and refusals; the files round trip, the secrets file
  0600, tokens and keys never in what is printed.
- **End to end, the test acting as the core** against fakes on this
  machine written apart from the module: Tuya's API (plain HTTP; every
  request's signature checked and its query and body opened), its push
  service (MQTT, plain TCP), and three devices speaking 3.3, 3.4 and 3.5 on
  127.0.0.2 to 127.0.0.4. A user code refused, then taken; a code shown,
  not scanned, a new code; signed in; five devices with their kinds, parts
  and suggested names; the token renewed before its end; the secrets file
  0600, `devices.json` without names or keys; values from the list; the
  push service's login and topics, a value pushed; each device heard by its
  broadcast, connected (with the session key for 3.4 and 3.5), asked, and
  commanded at home and confirmed; energy counted from pushed increments; a
  thermostat commanded through the cloud and confirmed by the push service
  in local numbers through an enumeration's table; commands refused; the
  plug lost at home and commanded through the cloud; a device added in the
  app arriving by itself and subscribed, one deleted leaving; offline from
  the cloud; the push service broken, back, and the list asked again; a
  backup; a restart with the devices back at once without names, the
  energy kept, and no device asked about again; signing out. And without a
  client id: signing in not offered, Tuya not asked.
- **Not verified:** anything against Tuya itself: there is no account and
  no client id. The API's paths, its signing and encryption, its answers'
  shapes and the push service's messages are as Tuya's
  `tuya-device-sharing-sdk` 0.2.15 sends and reads them; the error codes
  that mean a sign-in has ended are from Tuya's documentation of its cloud
  API, not seen. Whether Tuya accepts `homesm.<id>` as the push link id.
  Real devices at home: the framing is as published and as tinytuya (MIT)
  implements it, and the vectors agree with an implementation written
  apart, but no device answered; nor did a 3.3 device of the kind that
  answers "data unvalid", nor a 3.5 device's answer to the question on port
  7000. That the devices need a heartbeat every 10 seconds, and how often
  they broadcast. The data points of real products beyond Tuya's standard
  codes. A phone app scanning the QR code the UI shows: the core's codes
  decode with another decoder (`rqrr`), but no Smart Life or Tuya Smart
  app has scanned one. Memory, CPU and size on a small board, and the
  time a command takes at home or through the cloud: nothing was measured.

## What it does not cover

- Cameras, door locks, alarm panels, robot vacuums, humidifiers, heaters'
  own settings, scenes and automations of the app, a device's timers and
  countdowns, a light's scenes and music mode, a fan's direction and
  oscillation, a device's own settings (power-on state, child lock,
  indicator light).
- Devices behind a Tuya gateway at home: they are reached through the cloud.
- Local protocol 3.1 and 3.2: such devices are reached through the cloud.
- Rooms from the app; a device's name changed in the app later.
- Signing in without the app's QR code (a Tuya developer account).
