# The Roborock module

The module `roborock` ("Roborock") brings in the robot vacuums of the
Roborock app: their state, battery, suction, mop water and mopping, errors,
the brushes, filter and sensors they wear out, and their rooms, with
commands to start, pause, send to the dock, clean rooms and change the
levels. It is a role of the HomeSM executable (`homesm module roborock`) and
speaks the [module protocol](../contracts/module-protocol.md). It offers
`setup` and two set-up flows: `sign_in` ("Sign in with the Roborock app's
account") and `sign_out` ("Sign out of Roborock"). Like every module it is
off until someone turns it on, under "Add a device › An account or a
service".

The person signs in with the e-mail address of their Roborock account and a
code Roborock mails to it; HomeSM never asks for the account's password.
Roborock's cloud lists the robots, their local keys and the home's rooms.
A robot that answers on the home network is asked there, in its own
messages; one that does not is reached through Roborock's MQTT broker,
which also carries every robot's pushes. A rule that uses a robot is marked
as needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)):
signing in, the list of robots and their pushes come through the cloud.

## Signing in

1. **The address.** A form asks for the e-mail address of the Roborock app's
   account. The module asks the regions' servers in turn (Europe, the United
   States, China, Russia: `…iot.roborock.com/api/v1/getUrlByEmail`) which
   one holds the account.
2. **The code.** That server mails a code (`/api/v1/sendEmailCode`, type
   `auth`); the next step asks for it. At most three codes are asked for in
   ten minutes, as Roborock limits how often it sends them.
3. **Signed in.** The code is taken (`/api/v1/loginWithCode`, type
   `AUTH_EMAIL_CODE`) for the account's token and the keys of Roborock's
   IoT service (`rriot`: an id, three keys, the addresses of its API and its
   broker), then the home's id (`/api/v1/getHomeDetail`) and its robots. The
   flow ends with how many robot vacuums were found.

A wrong code shows the code step again; an address Roborock does not know,
or too many codes, the address step again with the reason; an account whose
user agreement is not accepted (Roborock's codes 3009, 3006) an error step
that says to accept it in the app first. Every step answers at once with a
progress step; the next follows as `setup.updated`.

Each request to the account's server carries `header_clientid`, the Base64
of the MD5 of the address and a random id this installation makes once and
keeps with the sign-in. **Signing out** forgets the sign-in, the keys and
the robots; they stay in the app. A robot is added or removed in the app:
the module asks for the home's robots at each start and once a day, and
signing in again brings a new one at once. The module does not offer
`remove`.

**What HomeSM must register:** nothing. Roborock gives no developer
registration for its app's cloud; the module signs in as the app's own
e-mail code does. Whether Roborock allows a program other than its app to
sign in this way is for the project to ask Roborock.

## Roborock's cloud

HTTPS with rustls on `aws-lc-rs` and the machine's own root certificates, through
the module kit's client, one connection per request. The home's robots
come from Roborock's IoT API (`rriot.r.a`, `GET /user/homes/<id>`), signed
with Hawk: `Authorization: Hawk id, s, ts, nonce, mac`, the MAC the
HMAC-SHA256 with the key `h` over the id, `s`, the nonce, the time and the
MD5 of the path. Its answer lists the devices (each with its id, name,
local key, product, firmware and protocol version), the products (name,
model, category) and the home's rooms (id and name). Only robot vacuums
(category `robot.vacuum.cleaner`) of protocol version `1.0` become devices;
the others (wet-dry vacuums, washing machines) are counted in the health.

| Request | When | Requests |
|---|---|---|
| `getUrlByEmail`, `sendEmailCode`, `loginWithCode`, `getHomeDetail` | signing in | 4 to 7 |
| `GET /user/homes/<id>` | after signing in, at each start, once a day; after a failure again in 1, 5, 15, then 60 minutes | 1 |

A 401, or Roborock's code 2010, makes the health `degraded` with "Sign in
again with the Roborock app's account".

## The broker

One MQTT 3.1.1 connection over TLS to the broker Roborock names
(`rriot.r.m`, port 8883), as the user that is the 3rd to 10th hexadecimal
digits of the MD5 of the id and the key `k`, with the password the last 16
of the MD5 of `s` and `k`; QoS 0; a ping every 45 seconds; 67 seconds
without anything heard ends it. It subscribes each robot's topic
`rr/m/o/<id>/<user>/<robot>`; a request through the cloud is published to
`rr/m/i/<id>/<user>/<robot>`. The packets are HomeSM's own MQTT
packets (`homesm-mqtt`, shared with the broker,
[mqttsm](mqttsm.md)), on the module kit's TLS connection. A connection that fails
or breaks is tried again after 1 s, doubling to 60 s, from 1 s again after
one that lasted five minutes; it is made again after each reading of the
home's robots, so that its topics follow them.

## The robots' messages

The same messages cross the broker and the home network:

```text
"1.0" | seq u32 | random u32 | timestamp u32 | protocol u16 | length u16 | payload | CRC-32 u32
```

big-endian, the CRC-32 over everything before it. The payload is JSON,
encrypted with AES-128 ECB (PKCS#7) under a key made for each message: the
MD5 of the timestamp's eight hexadecimal digits in the order 5, 6, 3, 7, 1,
2, 0, 4, the robot's local key, and the salt `TXdfu$jyZ#TZHsg4`. A hello or
a ping has no length and no payload, and its CRC-32 over the header.

A request's payload is `{"dps": {"101": "<request>"}, "t": <time>}`, the
request `{"id", "method", "params"}` as text; the answer comes as
`{"dps": {"102": "<answer>"}}` with `result` or `error`. A request through
the broker is of protocol 101, at home of protocol 4.

**Nothing polls.** A robot pushes each change of its state, battery,
suction, mop water, error and wear by itself, as data points of their own
numbers (120 to 127). When its state changes the module reads its status
once (`get_status`), and its consumables (`get_consumable`) when it is back
at the dock; a command that was acknowledged is followed by one reading of
the status two seconds later. The rooms (`get_room_mapping`, the map's
segments by the home's room ids) are read when a robot is first reached
after they are a day old.

## At home

A robot is asked where it is on the home network (`get_network_info`
through the broker); its address is kept. The module then holds one TCP
connection to its port 58867: a hello of protocol `1.0` with the module's
random number, which the robot answers; then requests, answers and pushes,
each message after its length (u32); a ping every 10 seconds; 30 seconds
without anything heard ends it. A connection that fails is tried again
after 5 s, 30 s, 2 and 5 minutes; meanwhile, and for a robot that does not
answer the greeting of protocol `1.0` (newer robots speak `L01` at home),
the robot is reached through the broker.

## The devices

Each robot is a device of kind `vacuum`, maker Roborock, its product's name
as model ("Roborock S7") and its model code as model id
(`roborock.vacuum.a15`), with the identifier `vendor` `roborock:<id>`. The
name the person gave in the app goes to the core once, as
`suggested_name`; it is not kept.

| Part | Capabilities | From |
|---|---|---|
| `main` | [`vacuum`](../contracts/capabilities.md#the-catalogue) (state, error, fan_speed, water_level, mop_mode), `battery`, `identify` | `get_status` and the pushes |
| `main_brush`, `side_brush`, `filter`, `sensors` | `supply_level` (state, level) | `get_consumable`: the hours used of 300, 200, 150 and 30 |

| Value | From |
|---|---|
| `state` | the robot's state code: charging, charged, emptying the bin, washing the mop are docked; starting, cleaning, spot, zone, room and mapping runs, going to a target are cleaning; 10 paused; returning, docking, going to wash the mop are returning; 12 and a charging problem error; others idle |
| `error` | the error code in words ("Main brush jammed", "Clean water tank empty"; others "Error 42"); no value for none |
| `fan_speed` | the suction: Quiet, Balanced, Turbo, Max (the robot's codes 101 to 104, or 38, 60, 75 and 100 on older robots), Off (mopping only), Max+, Custom, Smart where it reports them |
| `water_level` | Off, Low, Medium, High (200 to 203), on a robot with a mop |
| `mop_mode` | Standard, Deep, Deep+, Fast (300, 301, 303, 304), where the robot reports it |
| `battery` `level` | the battery |
| `supply_level` | the share left; `low` below 10 %, `empty` at none |

The part's limits list the levels the robot offers and the rooms of its map
(`room`, the names from the app); the features `rooms`, `fan_speed`,
`water_level` and `mop_mode` are there for what it has.

## Commands

| Command | Sent as | Confirmed when |
|---|---|---|
| `vacuum` `start` | `app_start` | the state is cleaning |
| `pause` | `app_pause` | paused or idle |
| `return_to_dock` | `app_charge` | returning or docked |
| `clean_rooms` (rooms: names of the limit, joined with commas) | `app_segment_clean [{"segments": […]}]` | cleaning |
| `set_fan_speed`, `set_water_level`, `set_mop_mode` (a name of the limit) | `set_custom_mode`, `set_water_box_custom_mode`, `set_mop_mode` with the code | the value |
| `identify` `identify` | `find_me` | the robot acknowledged it |

A command goes at home while the robot is connected there, otherwise
through the broker; the evidence says which ("the robot reported the new
state at home"). It is checked at once: a part other than `main` or a level
the robot does not have is 1002, a room or level name it does not have
1003, a robot not known 1001, a robot reached neither at home nor through
the broker 1006. The robot's answer `ok` is its acknowledgement; without the
new state before the deadline (at most 60 s) the command is `sent`, `unknown`
without an answer, `failed` with the robot's words when it refused.

## Health

Three networks: `roborock_cloud` (the account and the IoT API),
`roborock_broker` (the MQTT connection), and `roborock_home` ("1 of 2
robots reached at home", and how many devices of the account are of kinds
this module does not cover). The module is `ok` when nothing failed, with
"Not signed in" while it is not, and `degraded` with the reason when the
sign-in was refused, the cloud or the broker failed, or a file cannot be
read.

## Its files

In the module's data folder, each written whole through a temporary file and
renamed into place:

- `secrets.json`, format 1, readable and writable by the module's user only
  (mode 0600): the account's address, its region's server, this
  installation's id, the token and the IoT keys, the home's id, and each
  robot's local key. Never logged.
- `robots.json`, format 1: for each robot its product, model, firmware,
  protocol version, its rooms (segment and name), its address at home and
  the levels it offers. No names.

`backup` copies both. A file that cannot be read leaves the module without
robots, its health `degraded` with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Robots | 16 |
| Codes e-mailed | 3 in ten minutes |
| Requests to robots waiting for an answer | 64; one waited for 10 s |
| One request to the cloud | 10 s to connect, 30 s in all; an answer at most 512 KiB |
| Broker | one connection; a message at most 64 KiB; a ping every 45 s; again after 1 s doubling to 60 s |
| At home | one connection per robot; a ping every 10 s, 30 s of silence ends it; again after 5 s, 30 s, 2 and 5 minutes; a message at most 64 KiB |
| The home's robots asked for again | once a day; after a failure in 1, 5, 15, then 60 minutes |
| Commands waiting for their outcome | 64; an outcome waited for 60 s at most |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory cap | 32 MiB |

## How it is verified

- **Unit tests,** against vectors `tests/vectors.mjs` writes with Node's
  own MD5, AES-128 ECB, CRC-32 and HMAC-SHA256 from the framing as
  described: a request framed byte for byte, read back across chunks; the
  timestamp's digits reordered; a hello with and without its CRC; another
  key, a changed byte, a length out of range refused; MD5 (RFC 1321); the
  Hawk header; the broker's login; requests, answers, errors and pushes;
  the states, errors and levels of new and older robots; a robot's parts,
  rooms, levels and supplies; the files round trip.
- **End to end, the test acting as the core** against fakes on this
  machine written apart from the module, with their own framing: the
  account's server (the region, the code, a wrong code then the right one,
  the home), the IoT API (the Hawk MAC checked), the broker (MQTT 3.1.1, its
  login checked), a robot answering at home on 127.0.0.2 and one not
  answering there. Signed in; two robot vacuums with names, kinds and models,
  a wet-dry vacuum left out; both robots' topics subscribed; the robot at
  home greeted, read there, its rooms, levels, battery and supplies; the
  other read through the broker; the secrets file 0600, `robots.json`
  without names or keys; start, pause, rooms by their names, mop water,
  identify and back to the dock at home, each confirmed; suction through
  the broker, confirmed; refusals; a pushed error read again; a restart
  with the robots back at once without names and read again; signing out.
- **Not verified:** anything against Roborock itself: there is no account.
  The sign-in, the IoT API, Hawk, the broker's login and topics, the
  messages, the commands and the codes are as python-roborock 7.22
  (Apache-2.0) reads and sends them; room cleaning as an open-source
  Roborock integration (Apache-2.0) sends it. That Roborock's broker takes
  MQTT 3.1.1 (python-roborock speaks 5). That the account's server still
  answers the version 1 sign-in by code (Roborock's newer app signs in at
  `/api/v4` with a signed key). That robots push their data points over the
  broker while they are also connected at home, and how robots of other
  generations name their levels. Memory and CPU on a small board: nothing was
  measured.

## What it does not cover

- The robots' maps and pictures, zones and spots, no-go areas, the dock's
  settings (auto-empty, mop washing and drying), do-not-disturb, the
  child lock, the volume, cleaning history, timers and routines of the
  app.
- Robots that speak `L01` at home are reached through the broker; robots of
  protocol versions `A01` and `B01` (wet-dry vacuums, washing machines,
  newer Q-series robots) are not covered.
- Signing in with the account's password.
