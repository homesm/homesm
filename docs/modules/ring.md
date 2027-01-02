# The Ring module

The module `ring` ("Ring") brings in a person's Ring doorbells and cameras
(their still pictures, lights, sirens and batteries) and the Ring Alarm with
its contact and motion sensors. It is a role of the HomeSM executable
(`homesm module ring`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
two set-up flows: `sign_in` ("Sign in to Ring") and `sign_out` ("Sign out
of Ring"). Like every module it is off until someone turns it on, under
"Add a device › An account or a service".

Ring publishes no interface for other programs. The module speaks to Ring's
cloud as Ring's own app does, from the shape of Ring's answers; nothing of
Ring's libraries for other languages is used. Everything a Ring device does
reaches HomeSM through Ring's cloud, so a rule that uses one of its devices
is marked as needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)).

**Rings and motion are not received.** Ring tells its app of a ring or a
motion only through Firebase Cloud Messaging, Google's push service for
phones ("Rings and motion" below). The module does not receive those
messages, so a doorbell has no `doorbell` part and a camera reports no
`motion`: a rule cannot start on a ring.

## Signing in

1. **The account.** The flow asks for the e-mail address and the password
   of the Ring account. The module sends them to Ring's token endpoint in
   one request; the password is held in memory for the conversation only,
   until the sign-in ends or fails, and is never written or logged.
2. **The code.** Ring answers that it sent a code (by text message, by
   e-mail, or from an authenticator app) and says where: the step shows
   that ("Ring sent a code to +xxxxxxxxx12") and asks for the code. The
   module sends the e-mail address and the password again with the code. A
   code Ring does not take asks again; a refused password goes back to the
   first step with Ring's words.
3. **The tokens.** Ring gives an access token (an hour) and a refresh token.
   The module tells Ring of this installation (`POST /clients_api/session`,
   with the installation's id, a UUID made at the first sign-in and sent with
   every token request), reads the devices and ends with how many it found.

Every step that asks Ring answers at once with a progress step; the next
step follows as `setup.updated`.

**A client id.** Ring's token endpoint takes the id of the program that signs
in. Ring offers no registration for it; HomeSM takes the id it was built
with (`HOMESM_RING_CLIENT_ID` at build time; the same variable at run time
takes precedence). Without one, the `sign_in` flow says that signing in is not
available and asks Ring nothing.

**Signing out** forgets the tokens, the devices and what was known of them;
they stay in Ring's app, and the installation stays in the list of
authorised devices of the account's Control Center until it is removed
there. A device is removed in Ring's app: the next device list no longer has
it and it leaves HomeSM. The module does not offer `remove`.

## Ring's cloud

HTTPS through the module kit's client (`homesm_modkit::https`), with rustls
on `aws-lc-rs` and the machine's own root certificates, HTTP/1.1, JSON, one
connection per request. Plain HTTP is taken only for addresses on this
machine (the tests' fakes).

| Request | When | Requests |
|---|---|---|
| `POST oauth.ring.com/oauth/token` (`grant_type` `password`) | signing in, and again with the code | 2 or 3 |
| `POST oauth.ring.com/oauth/token` (`grant_type` `refresh_token`) | five minutes before the access token ends: about every hour | 1 |
| `POST api.ring.com/clients_api/session` | after signing in | 1 |
| `GET api.ring.com/clients_api/ring_devices` | at the start, every 10 minutes, 5 s after a command | 1 |
| `PUT api.ring.com/clients_api/doorbots/<id>/floodlight_light_on`, `…_off` | a light on or off | 1 |
| `PUT api.ring.com/clients_api/doorbots/<id>/siren_on?duration=<s>`, `…/siren_off` | a siren on or off | 1 |
| `GET app-snaps.ring.com/snapshots/next/<id>?extras=force` | a still picture | 1 |
| `POST app.ring.com/api/v1/clap/tickets?locationID=<id>` | each time the alarm's connection opens | 1 |

**Why every ten minutes.** Ring pushes a camera's battery, light, siren and
connection only to its own app, so the device list is read on an exact timer:
every ten minutes, and 5 s after a command, when Ring's list shows what the
command did. A day without commands costs about 170 requests: 144 lists and
24 renewals. A failed list is tried again after 1, 5, 15, then 60 minutes;
429 waits as `Retry-After` says. A request that Ring refuses with 401 renews
the token at once; a renewal Ring refuses (`invalid_grant`, 401) forgets the
tokens and makes the health `degraded` with "Sign in to Ring again"; other
failures are tried again after 30 s, 2, 10 and 30 minutes.

## The alarm

A location whose device list has a Ring Alarm base station (`base_stations`,
`beams_bridges`) gets one WebSocket, at the host and with the ticket Ring's
API gives (`wss://<host>/ws?authcode=<ticket>&ack=false`). On it the module
asks each base station the ticket names for its devices' documents
(`DeviceInfoDocGetList`), and the base station sends every change as it
happens (`DataUpdate`), so nothing about the alarm is polled. Each document
is merged into the one with its `zid`.

- **Arming and disarming** is a `DeviceInfoSet` to the base station the
  panel's documents came from, with the command
  `security-panel.switch-mode` and the mode `some` (at home), `all` (away)
  or `none` (disarmed). Ring answers the message; the outcome is
  `confirmed` when the panel's next update shows the mode ("The Ring Alarm
  reported armed away"), `failed` when Ring refuses it.
- **The connection:** a ping every 30 s; 90 s without anything heard ends
  it. A connection that fails or breaks is tried again after 1 s, doubling
  to 60 s, each time with a new ticket; the wait starts again at 1 s after a
  connection that lasted five minutes. A refused ticket renews the token. An
  alarm device is `offline` while its location's connection is down.

## Rings and motion

Ring sends a ring, a motion and a person seen to its app as a push message
through Firebase Cloud Messaging, Google's push service for phones, and
offers no other way to learn of them as they happen; its older list of
active rings no longer answers. The module does not receive those messages.
A doorbell is a camera with a still picture and its battery, and a rule
cannot start on a ring or a motion of a Ring device.

## The devices

| Ring's list | Kind | Parts |
|---|---|---|
| `doorbots`, `authorized_doorbots` (shared with the person) | `doorbell` | `main`: `camera` (feature `snapshot`), `battery` where it has one |
| `stickup_cams` | `camera` | `main` as above; `spotlight` (kind `light`, `onoff`) where it has a light; `siren` (kind `siren`, `siren`) where it has one |
| the alarm's `security-panel` | `alarm` | `main`: `alarm_panel` (modes `armed_home`, `armed_away`) |
| the alarm's `sensor.contact`, `sensor.zone` | `contact_sensor` | `main`: `contact`, `battery`; reached `via` the panel |
| the alarm's `sensor.motion` | `motion_sensor` | `main`: `occupancy`, `battery`; reached `via` the panel |

- **A camera's light** is there when Ring says one is installed or reports
  its state (`led_status`); **its siren** when Ring reports one
  (`siren_status`). `on` is `led_status` `on`; the siren is `active` while
  Ring counts seconds left.
- **The battery** is Ring's `battery_life` in percent; `low` at 20 % or
  less. An alarm sensor's `batteryLevel`, and `low` when Ring says `low` or
  `critical`.
- **The panel's state:** `disarmed` (`none`), `armed_home` (`some`),
  `armed_away` (`all`), `arming` while the exit delay runs, `pending` during
  an entry delay, `triggered` while an alarm sounds; `triggered` also
  happens as the event of the same name.
- **A contact sensor** is `open` while Ring says it is `faulted`; **a
  motion detector** is `occupied` while it is.
- **Not shown:** chimes, the alarm's keypads, range extenders, smoke
  listeners and flood sensors, intercoms.

Each doorbell and camera has the identifier `vendor` `ring:<id>` and the id
`ring_<id>`, each alarm device `ring:<zid>` and `ring_alarm_<zid>`; maker
Ring, the product as people know it for Ring's well-known codes (`doorbell_v3`
is "Video Doorbell 2") and Ring's code as model id. The name the person gave
in Ring's app goes to the core once, as `suggested_name`, when the device
first appears; it is not kept.

## Commands

| Part, capability | Commands | Outcome |
|---|---|---|
| `main`, `camera` | `snapshot` | `confirmed` with `picture`, the address on this machine of the JPEG Ring gave ("Still pictures"); `failed` with Ring's answer (a camera on a battery that does not wake) |
| `spotlight`, `onoff` | `turn_on`, `turn_off`, `toggle` | `confirmed` when the list 5 s later shows it; `sent` when Ring took it and the list did not show it by the deadline |
| `siren`, `siren` | `start` (`duration`, 1 s to 5 minutes, 30 s unless given; no `tone`), `stop` | as the light |
| the panel's `main`, `alarm_panel` | `arm` (`armed_home`, `armed_away`), `disarm` | `confirmed` by the alarm's update; `failed` when Ring refuses; `armed_night` is refused with 1003 |

A command is checked at once (1001 an unknown device, 1002 a command its
part does not have, 1003 its arguments, 1006 while not signed in or while
the alarm's connection is down, 1004 when 16 requests are running or 64
commands wait). Its outcome is waited for at most 60 s, or the command's
deadline when that is sooner.

## Still pictures

As the camera module serves them ([module protocol](../contracts/module-protocol.md#pictures)):
the JPEG is kept in memory and served at
`http://127.0.0.1:<port>/p/<token>.jpg` for 10 minutes, or until a `DELETE`
of the address, at most 4 at once, each at most 2 MiB; Ring's answer must
be a JPEG. Each one is asked of Ring's cloud, also for a camera's card on a
home screen ([API](../contracts/api.md#a-cameras-still)): at most one a
minute while someone looks at the card, not one every 10 s as for a camera
on the home's own network, and for a camera on a battery only when a person
asks for a new picture or the camera reports something.

## Health

`ring_cloud` (the API: failed with what went wrong and when it tries
again) and `ring_alarm` ("the alarm's connection is open at 1 of 1
locations"). The module is `ok` with "Not signed in" while it is not, and
`degraded` with the reason when Ring refused the sign-in, the cloud or every
alarm connection failed, or a file cannot be read.

## Its files

In the module's data folder, each written whole through a temporary file and
renamed into place:

- `secrets.json`, format 1, mode 0600 from the moment it exists: the
  installation's id and the tokens. Never the e-mail address or the
  password. None of it is ever logged.
- `devices.json`, format 1: for each doorbell and camera what Ring's list
  said it is (its id, code, location, light, siren, battery), and the alarm
  devices already announced. No names, no rooms.

`backup` copies both. A file that cannot be read leaves the module without
devices, its health `degraded` with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Doorbells and cameras | 64 |
| Locations with an alarm | 8, each with 128 devices and 8 base stations |
| Requests to Ring | at most 16 at once; a command waits for none of the others |
| One request | 10 s to connect, 30 s in all; an answer or a picture at most 2 MiB |
| The alarm's connection | a message at most 1 MiB; a ping every 30 s, 90 s of silence ends it; again after 1 s doubling to 60 s |
| The device list | every 10 minutes and 5 s after a command; again after 1, 5, 15, then 60 minutes after a failure |
| Commands waiting for their outcome | 64; 60 s at most |
| Still pictures | 4, 10 minutes each |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory cap | 32 MiB |

## What HomeSM must register

- **A client id for Ring's token endpoint** (`HOMESM_RING_CLIENT_ID`): Ring
  gives none for it; the id Ring's Android app uses is the one other programs
  use. Whether HomeSM may use it, or Ring gives one of its own, is for the
  project to settle with Ring.
- **Or Ring's own programme**, which this module does not use: since May 2026
  a registered app links accounts over OAuth and reads cameras, doorbells,
  sensors, switches and chimes through Ring's Partner API
  ([Ring's questions and answers](https://developer.amazon.com/docs/ring/developer-faq.html)).
  A private app is meant for home projects: up to 10 accounts, each with a
  paid plan. Every app needs public HTTPS addresses of its maker's for linking
  an account and exchanging its token, so a module that uses it needs a
  service on the internet beside HomeSM.

## How it is verified

- **Unit tests:** Ring's device list (doorbells, shared doorbells, cameras
  with a light and a siren, a duplicate, chimes left out) and what each
  becomes; the battery and its low mark; the product names; the alarm's
  documents merged with updates, the panel's states from mode, exit delay,
  entry delay and alarm; Ring's modes; where Ring sent the code; Ring's
  hosts checked; the alarm's messages read and written; the pictures served
  and let go; the files round trip.
- **End to end, the test acting as the core** against fakes on this
  machine: Ring's cloud (plain HTTP: the token endpoint with its code step,
  the session, the list, the light, the siren, the still picture, the
  ticket) and the alarm's connection (a WebSocket). A wrong password, the
  code asked for, a wrong code, signed in; one installation id throughout;
  the password only in the token requests and in no file; the secrets file
  0600 with the refresh token and without the e-mail address; the doorbell
  and the camera with their kinds, parts and suggested names; the battery;
  `devices.json` without names; the light and the siren confirmed by the
  list; commands refused; a picture served and fetched, and one Ring could
  not give; the alarm's connection opened with the ticket, its documents
  asked for, the panel and a contact sensor (the keypad left out), the
  sensor opening, arming away confirmed by the update, `armed_night`
  refused, an alarm as the event `triggered`; the token renewed half way
  through a 30-second token and the new one used and kept; a restart with
  the devices back at once without names; signing out. A refused renewal
  asks to sign in again and forgets the tokens. Without a client id,
  signing in is not offered and Ring is not asked.
- **Not verified:** anything against Ring itself: there is no account and no
  client id. The endpoints, the token endpoint's answers (412 for a code,
  400 for a wrong one), the device list's fields, the alarm's ticket, its
  messages and its documents' fields are as Ring's answers are described in
  public, not seen. Whether Ring takes the session's metadata as sent;
  whether a camera's light and siren show in the list within 5 s; the
  product names of codes not seen. Memory, CPU and size on a small board:
  nothing was measured.

## What it does not cover

- Rings, motion and people seen, as they happen ("Rings and motion").
- Video: live view and recordings (Ring's video goes through its own
  servers with WebRTC).
- Chimes, intercoms, the alarm's keypads, smoke and flood sensors, Ring's
  lights (the Smart Lighting bridge), Ring's modes for cameras, motion
  zones and a device's own settings.
- Signing in without a code where Ring asks for one.
