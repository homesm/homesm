# The camera module

The module `camera` connects cameras on the home network: Reolink cameras
and doorbells through Reolink's HTTP API, any camera of ONVIF's
Profile S or T (Hikvision, Dahua, Amcrest, Axis, TP-Link Tapo and others)
through ONVIF, and any other camera, or anything else, by the address of
its still picture or of its video stream
([below](#a-camera-by-its-address)). It reports what a camera detects
(motion, a person, a vehicle, an animal), a doorbell's press, and the
addresses of its video streams for other programs, takes still pictures
for notifications, and it switches a Reolink camera's spotlight and siren.
It is a role of the HomeSM executable (`homesm module camera`) and speaks
the [module protocol](../contracts/module-protocol.md). It offers `setup`
and `remove`, and one set-up flow, `add` ("Add a camera").

Cameras and doorbells of UniFi Protect are reached through their console,
with the same capabilities, by the [UniFi module](unifi.md).

## How it talks to a camera

### Reolink

- **Reolink's HTTP API:** JSON commands posted to `/cgi-bin/api.cgi`, a
  list of `{"cmd", "action", "param"}` in each request, answered in the
  same order. The module logs in (`Login`) and carries the token it gets
  as `token=` in the query; it logs in again when less than five minutes
  of the token's lease (usually an hour) are left, or once when the camera
  says "please login first" (`rspCode` -6). It keeps one token per camera,
  since a camera allows only a few sessions, and logs out with it when it
  stops or the camera is removed.
- **HTTPS first.** The API is tried on port 443 with HTTPS, then on 80
  with HTTP; HTTPS keeps the password off the network. A camera's
  certificate is signed by itself, so no authority vouches for it. The
  module checks that the camera holds the certificate's key (TLS 1.2 or
  1.3), and that the certificate is the very one (its SHA-256) it showed
  when it was added. A camera that shows another one is refused until it
  is added again.
- **What it is and can do,** in one request: `GetDevInfo` (model, name,
  serial number, versions, and whether it is a recorder), `GetLocalLink`
  (its MAC address), `GetNetPort` (whether RTSP and ONVIF are on, and
  their ports), `GetAbility` (`floodLight` or `supportFLswitch` for a
  spotlight, `supportAudioAlarm` or `alarmAudio` for a siren, `mainEncType`
  for an H.265 main stream, `rtsp` version 3 for its own stream
  addresses), `GetMdState`, `GetAiState` and `GetEvents` (the detections
  it has, by their `support` flag, and their state now; `visitor` for a
  doorbell). Then `GetWhiteLed` for the spotlight's state, and
  `GetRtspUrl` where the camera tells its stream addresses.
- **Its events through ONVIF,** below: Reolink's cameras send their
  motion, person, vehicle, animal and doorbell events as ONVIF events.
  Reolink's own push, its Baichuan protocol on port 9000, is not
  published and is not used.

### ONVIF

- **SOAP 1.2** to the camera's services, each call with a WS-UsernameToken
  in its header: the user name, `Base64(SHA-1(nonce + created + password))`
  with a fresh 16-byte nonce, and the time as the camera counts it. The
  camera's clock is read first (`GetSystemDateAndTime`, which needs no
  login), so that a camera whose clock is wrong does not refuse the token.
  A camera that answers `401` with a digest challenge gets HTTP digest
  authentication besides (RFC 7616, MD5 or SHA-256, `qop=auth`); its
  challenge is kept and answered at once on the next requests, each with
  the next counter, until the camera refuses it.
- **What it is:** `GetServices` (or `GetCapabilities`, for a camera that
  has no `GetServices`) for the media, Media2 and event services;
  `GetDeviceInformation` (maker, model, firmware, serial number, hardware);
  `GetNetworkInterfaces` (its MAC address).
- **Its streams:** the first two profiles of Media2 (`GetProfiles`,
  `GetStreamUri` with `RtspUnicast`) where the camera offers it, otherwise
  of Media (`GetStreamUri` with `RTP-Unicast` over `RTSP`): the main
  stream, then a smaller one.
- **Its events:** `GetEventProperties` lists the events it can send; the
  detections among them become the part's values.
- **Addresses a camera names** (its services, its pull point, its
  streams) are used on the host it was added with, keeping their port and
  path: a camera that names an address of another network card, or of
  none, is still reached.

### A camera by its address

Any camera that gives a still picture at an `http://` or `https://`
address (a JPEG, as most cameras' `snapshot.cgi` or `snapshot.jpg` do),
a video stream at an `rtsp://`, `rtsps://`, `http://` (MJPEG) or
`https://` (HLS) address, or both. Such a camera tells nothing of itself:
no maker, no model, no detections.

- **The picture** is a `GET` of its address, one connection per picture.
  HTTP digest authentication (MD5 or SHA-256, as for ONVIF) answers a
  camera that asks for it, and HTTP Basic one that asks for Basic and
  offers no digest. Neither is sent before the camera asks; a challenge
  is kept and answered at once on the next pictures. A refused password
  is not tried again on the same picture, since a camera counts failed
  logins.
- **HTTP Basic** sends the password itself, readable on the network over
  plain HTTP. An ONVIF camera that asks for it for its pictures gets none,
  since the module learned that address from the camera; a camera added
  by its picture address gets it, as the person entered that login for
  that address and many such cameras know nothing else. The set-up says
  so when it happens over plain HTTP.
- **HTTPS:** with "Check the certificate" (the default), the certificate
  must be signed by an authority among this machine's root certificates,
  be valid now and name the address's host, as a browser checks a
  website: for a picture address on the internet or a camera with a
  certificate of its own domain. Without it, the camera's own certificate
  is taken when it is added and pinned, as Reolink's are ([above](#reolink)):
  a camera that shows another one later is refused until it is added
  again. The machine's root certificates are read for each such picture
  and let go after it.
- **The stream** is never played: the module only opens a connection to
  its host and port, at set-up and to check it (below). Its address
  becomes the value `stream` without the user name and password of its
  authority (`rtsp://admin:…@`) and without the query parameters that
  carry a login or stand for one (`user`, `username`, `usr`, `login`,
  `loginuse`, `pwd`, `pass`, `passwd`, `password`, `loginpas`, `token`,
  `access_token`, in any case); a program that plays it signs in with an
  account of the camera, as for any camera's stream.
- **Redirects** are not followed: an address that sends to another (HTTP
  3xx) gives no picture, and is refused at set-up with its status, so
  that the person enters the address it sends to.

**Online or not, without polling pictures.** Such a camera pushes
nothing, and a picture is up to 2 MiB that a camera takes time to make,
so pictures are taken only when asked. Every 5 minutes, on an exact
timer, the module opens a TCP connection to the host and port of the
picture's address (of the stream's, for a camera without one) and closes
it at once without sending a byte: accepted within 3 s, the camera is
`online`; refused or not answered, `offline`. No request is made, so no
password crosses the network and the camera counts no failed login; it
proves the camera is there, not that its picture works, which the next
picture shows. Every picture asked for is taken whether the last check
found the camera or not, and what comes of it counts too: a picture, or
an answer of any kind, is `online` at once; nothing answering is
`offline` at once. So a notification never waits for the next check, and
a camera that went away is known within 5 minutes even when nobody asks
it for a picture.

### Events: one pull point per camera

Cameras push their events without the module listening on the network and
without a public address: the module opens one **pull point**
(`CreatePullPointSubscription`, ending after 10 minutes unless renewed)
and asks it for events with `PullMessages` (a timeout of 60 s, at most 32
events), a request the camera holds open until something happens or the
minute has passed. The answer comes as soon as there is an event, so a
person at the door is reported within the time the camera takes to see
them, and a quiet camera costs one request a minute. The subscription is
renewed (`Renew`) when less than 3 minutes of it are left, its end
reckoned from the camera's own `CurrentTime` and `TerminationTime` so that
the two clocks need not agree; a camera that lost it (it restarted) gets a
new one. `Unsubscribe` ends it when the module stops or the camera is
removed. The calls to the pull point carry WS-Addressing's `Action` and
`To`.

At the start of a subscription a camera reports the state of each event
(`PropertyOperation="Initialized"`); those are the detections' first
readings. A Reolink camera's present state also comes from `GetMdState` and
`GetAiState`.

### A camera that goes away

A pull that fails because the camera cannot be reached makes it `offline`
and its values `unavailable`; the module connects again after 1, 2, 5,
10, 30 and then every 60 seconds. A camera that refuses the user name or
password, or shows another certificate, is tried again only after 10
minutes, since a camera counts failed logins and may lock the account; the
module's health says which camera and why. A camera whose events cannot
be read (ONVIF is off, or it has no event service) is not watched: it is
found to be away only when a command is sent to it. A camera added by its
address is found away by its check every 5 minutes, or by a picture asked
of it ([above](#a-camera-by-its-address)).

## Pictures

A still picture never passes through the core or the module protocol,
whose messages are JSON text of at most 1 MiB. The module takes one on the
command `snapshot` of a camera's part `main` (the feature `snapshot`, which
every Reolink and ONVIF camera's part has, and a camera added by its
address when it has a picture address), keeps it in memory, and serves it itself on this
machine ([module protocol](../contracts/module-protocol.md#pictures)): the
outcome is `confirmed` with the address as its `result`, `picture`, and the
evidence "The camera took a picture of 182 KiB; it is kept for 10
minutes." The messages module fetches it from there for a notification's
picture ([rules](../contracts/rules.md#then-steps)), and the core for a
still in Chat and for a camera's card on a home screen
([API](../contracts/api.md#a-cameras-still)): while someone looks at such a
card, at most every 10 s, or 3 s when a person asks for a new picture or
the camera reports something. A still asked for by a card and none taken
leaves no entry in the activity log; the camera is `offline` after it as after any command that failed.

- **Reolink:** `GET /cgi-bin/api.cgi?cmd=Snap&channel=0&rs=<random>&token=…`
  over the camera's API (HTTPS with its pinned certificate where it has
  it), answered with the main stream's picture as JPEG; an answer that says
  "please login first" logs in again, once.
- **ONVIF:** `GetSnapshotUri` for the first profile (the main stream),
  of Media2 where the camera offers it, otherwise of Media, asked once per
  connection; the address it names is used on the camera's own host, as
  its other addresses are. The picture is a `GET` of that address with HTTP
  digest authentication where the camera asks for it. A camera that asks
  for its password in the clear (HTTP Basic) for its pictures gets none, as
  the module never sends the password itself over the network; the command
  fails and says so.
- **A camera by its address:** a `GET` of its picture address
  ([above](#a-camera-by-its-address)).
- **Checked:** the answer must be a JPEG (it starts with `FF D8 FF`) of at
  most 2 MiB; anything else fails the command with the reason, and a
  picture over the limit is not read further. A camera that cannot be
  reached fails the command and is `offline`, as with any command. A PNG,
  GIF or WebP picture is refused, and said to be one: the address the
  module serves is a JPEG's (`image/jpeg`), as the
  [catalogue](../../contracts/capabilities/camera.yaml) and the
  [module protocol](../contracts/module-protocol.md#pictures) say, and the
  messages module takes JPEG pictures only (it refuses another, and names
  the file `picture.jpg` for every channel). Most cameras that give a PNG
  give a JPEG at another address. The body of an MJPEG stream
  (`multipart/x-mixed-replace`) is not read: it never ends.
- **Served:** on `127.0.0.1` and a port the system gives when the first
  picture is taken, `GET /p/<token>.jpg` with a token of 32 random
  characters, for 10 minutes, then let go on an exact timer, or at once
  with a `DELETE` of the address. At most 4 pictures are kept; a fifth lets
  the oldest go. Only programs on this machine reach the address; one
  answer per connection, 4 connections at once.

A camera's tile and page show what the camera detects; its card on a home
screen shows its latest still ([UI](../development/ui.md#the-home-screen)). There is
no live view: the stream addresses are for programs that play or record
video themselves.

## Adding a camera

1. `setup.start` with `add` answers a progress step while the module asks
   the network: a WS-Discovery `Probe` for `dn:NetworkVideoTransmitter`
   and one for `tds:Device`, sent to 239.255.255.250:3702 from an
   ordinary port, on the interface the system chooses and on the default
   route's, and 3 seconds of listening for the `ProbeMatches`
   cameras send back to that port. A camera's name and model come from
   the scopes of its answer (`onvif://www.onvif.org/name/…`,
   `…/hardware/…`).
2. The next step arrives as `setup.updated`: a choice of the cameras that
   answered (name, model, address, "already added"), "Enter an address",
   for a camera that was not found or whose ONVIF is off, and "Enter a
   picture or stream address" (`url`), for any other camera (step 6).
3. A found camera gives a form for its user name (`admin` to start with)
   and password; "Enter an address" a form with the address (an IP address
   or a name, with `:port` when its web or ONVIF port is not the usual one)
   and the login.
4. The module answers with a progress step and finds out what answers:
   Reolink's API with the login (HTTPS on 443, then HTTP on 80, or both on
   the port given), then ONVIF (the device service the camera's answer
   named, or `/onvif/device_service` on port 80, 8000 and 8080, or the port
   given). The outcome arrives as `setup.updated`: `done` with the camera
   added ("Added Drive"), or the form again (a found camera's login, or the
   address) with the reason ("The camera refused the user name or
   password.", nothing answered, a recorder). A camera that is already
   added gets its new address and login.
5. **A Reolink camera with RTSP or ONVIF off** gives a choice first: "Turn
   on RTSP and ONVIF on the camera?" or "Leave them off". Only on the
   person's word does the module send `SetNetPort` with the camera's own
   port settings and those two turned on, then connects again. Left off,
   the camera is added without its stream addresses or its events.
6. **"Enter a picture or stream address"** gives a form: the picture's
   address, the stream's address (one of the two at least), a user name
   and password when the camera asks for one for its picture, "Check the
   certificate" (on to start with; it matters only for an `https://`
   picture address) and an optional name. A login in the picture's address
   (`http://admin:…@…`) is taken out of it and used when the fields are
   empty; one in the stream's address is taken out and not kept, as the
   module never plays the stream. The module answers with a progress
   step, fetches the picture once, and opens a connection to the stream's
   host and port; the outcome arrives as `setup.updated`: `done` ("Added
   Porch", or "Added the camera at 192.168.1.40" without a name), with a
   note when the camera asks for its password in the clear over plain
   HTTP, or the form again with the reason in plain words and what was
   entered (never the password, nor a picture address whose query carries
   a login):

   | What happened | The form says |
   |---|---|
   | a wrong password | "The camera refused the user name or password." (tried once) |
   | no login, and the camera asks for one | "The camera asks for a user name and password." |
   | a web page, a PNG, GIF or WebP picture, an MJPEG stream, an empty answer | "The address gives a web page, not a picture."; "… a PNG picture; this module takes JPEG pictures only, which notifications carry."; "… a video stream (MJPEG), not a still picture: enter it as the stream's address." |
   | over 2 MiB | "The picture is larger than 2 MiB." |
   | HTTP 404, 403, 3xx, another status | "There is no picture at this address (HTTP 404)."; "The camera refuses the picture to this user (HTTP 403)."; "The address sends to another one (HTTP 302): enter the address it sends to." |
   | nothing answering | "Nothing answers at 192.168.1.40:80: the connection was refused.", "Nothing answered at … in time.", "The name … is not known on this network."; for the stream, "The stream's address cannot be reached: …" |
   | a certificate no authority vouches for, with the check on | "The address's certificate is not signed by an authority this machine trusts (a camera's own certificate is not): turn off "Check the certificate" to take the camera's own."; or that it is for another name, has expired, is not valid yet |

   The same picture address added again (or the same stream, for a camera
   without a picture) is the camera already here, with its new login.

A camera by its address is a choice of `add`, not a conversation of its
own: a person adding a camera need not know beforehand whether it speaks
ONVIF, so one conversation shows the cameras that answered and offers
both ways to enter one that did not; and "Add a device" opens a module's
first conversation that adds devices, from its search and from the list
of brands ("IP camera", "RTSP" and "MJPEG" among the module's).

A choice is answered with `{"choice": "<id>"}`, the login form with
`{"user": "admin", "password": "…"}`, the address form with
`{"address": "192.168.1.30:8000", "user": "…", "password": "…"}`, the
picture or stream form with `{"picture": "http://192.168.1.40/cgi-bin/snapshot.cgi?channel=1",
"stream": "rtsp://192.168.1.40:554/stream1", "user": "admin", "password": "…",
"check_certificate": true, "name": "Porch"}` (each field may be left out
but one address).

## The device

| Field | From the camera |
|---|---|
| id | `reolink_` or `onvif_` and its MAC address: `reolink_ec71db123456`; its serial number where it tells no MAC address. A camera by its address: `url_` and 12 random characters, made when it is added and kept (`url_k3j4h5g6f7d8`), as its address may carry a password and says nothing stable |
| identifiers | `mac`, `serial`, `ip` (the address it was added with; for a camera by its address, the host of its picture's address, else of its stream's) |
| maker | Reolink; for ONVIF the camera's `Manufacturer`; none for a camera by its address |
| model | `model`; `Model`; none for a camera by its address |
| versions | `hardVer` and `firmVer`; `HardwareId` and `FirmwareVersion` |
| kind | `doorbell` for a doorbell (a Reolink model named "Doorbell", or one that reports a visitor); `camera` otherwise |
| part label | the camera's own name (set in its app), on the part `main` |
| suggested name | the name given when a camera by its address was added, sent once with its first description |

| Part | Kind | Capabilities | When |
|---|---|---|---|
| `main` | (the device's) | `camera`: the detections it reports, `stream` and `small_stream`; the feature `snapshot`. A camera by its address: `stream` when it has a stream address, the feature `snapshot` when it has a picture address, no detections | always |
| `spotlight` | `light` | `onoff`, `level` | a Reolink camera with a spotlight |
| `siren` | `siren` | `siren` | a Reolink camera with a siren |
| `doorbell` | `doorbell` | `button`: `pressed` | a doorbell |

The detections, from the events' topics (each topic matched on its last
two parts, in any case and without prefixes):

| Topic | Data item | Value or event |
|---|---|---|
| `tns1:VideoSource/MotionAlarm` | `State` | `motion` |
| `tns1:RuleEngine/CellMotionDetector/Motion` | `IsMotion` | `motion` |
| `tns1:RuleEngine/MotionRegionDetector/Motion` | `State` | `motion` |
| `tns1:RuleEngine/MyRuleDetector/PeopleDetect` (Reolink) | `State` | `person` |
| `tns1:RuleEngine/MyRuleDetector/VehicleDetect` (Reolink) | `State` | `vehicle` |
| `tns1:RuleEngine/MyRuleDetector/DogCatDetect` (Reolink) | `State` | `animal` |
| `tns1:RuleEngine/MyRuleDetector/Visitor` (Reolink) | `State` | the doorbell's `pressed`, when it turns true |
| `tns1:RuleEngine/PeopleDetector/People` (TP-Link Tapo) | `IsPeople` | `person` |

A message whose named item is missing gives the first true-or-false item
of its data. Other topics (inputs, tampering, line crossing, faces,
parcels) are passed over. A detection the camera did not list but reports
is added to its part. `stream` and `small_stream` are RTSP addresses
without a user name or password; for a Reolink camera that does not tell
its own they are `h264Preview_01_main` (`h265…` where the main stream is
H.265) and `h264Preview_01_sub` on its RTSP port. A camera by its address
has the `stream` it was added with, `rtsp://`, `rtsps://`, `http://` or
`https://`, without its login (`rtsp://192.168.1.40/live?channel=1` for
`rtsp://admin:…@192.168.1.40:554/live?user=admin&password=…&channel=1`).

## Commands

| Command | Sent to the camera |
|---|---|
| spotlight `turn_on`, `turn_off` | `SetWhiteLed` with `{"channel": 0, "state": 1}` or `0` |
| spotlight `toggle` | `GetWhiteLed`, then `SetWhiteLed` with the other state |
| spotlight `set_level` | `SetWhiteLed` with `state` 1 and `bright` 0–100: setting a level turns the spotlight on |
| siren `start` | `AudioAlarmPlay` with `alarm_mode` "manul" (Reolink's spelling) and `manual_switch` 1; with a `duration` (at most 30 minutes) the module switches it off when it has passed |
| siren `stop` | `AudioAlarmPlay` with `manual_switch` 0 |
| main `snapshot` | a still picture ([Pictures](#pictures)): Reolink's `Snap`; ONVIF's `GetSnapshotUri` and a `GET` of the address it names; a `GET` of a camera's picture address |

Every command is checked first: one a part does not have (any other
command to `main`, a spotlight's command to a camera without one,
`snapshot` to a camera added by its stream alone) is refused with 1002;
an argument that is missing, unknown (a `transition`, a siren's `tone`,
any argument of `snapshot`) or out of range with 1003; and none of them
is sent. An ONVIF camera and a camera by its address take `snapshot` and
no other command. A command to a Reolink or ONVIF camera that cannot be
reached is refused with 1006; a picture asked of a camera by its address
is taken whatever its last check found.

| Outcome | When |
|---|---|
| `confirmed` | the spotlight: the camera reports the state asked for, read back with `GetWhiteLed` ("The camera reported its spotlight on at 40 %."); a picture: taken and kept, its address the `result` |
| `sent` | the spotlight reports another state than asked; the siren: the camera accepted, and it reports no siren state ("The camera accepted the command; it does not report whether its siren sounds."). The siren's `active` is what the module asked |
| `failed` | the camera refused (its `rspCode`, or the user name or password), or cannot be reached; a picture that is no JPEG, larger than 2 MiB, or behind HTTP Basic (ONVIF); a certificate other than the one pinned, or one no authority vouches for. The error is in plain words, as at set-up, and never holds a picture's address |
| `unknown` | no answer before the deadline |

Readings that follow a command carry its cause.

## In rules

A detection starts a rule when it changes to true (`value_changes` of
`camera.person` to true), and a doorbell's press as an `event` of its part
`doorbell` (`button`, `pressed`);
[`someone-at-the-door.rule.json`](../../contracts/examples/rules/someone-at-the-door.rule.json)
does both: it tells everyone, with a picture from the camera (the
`notify` step's `picture`), and after dark turns the porch light on until
the camera has seen no motion for two minutes. The picture goes to the
channels that attach one (Telegram, Element, email, ntfy, Pushover), taken
when the notification goes ([Pictures](#pictures)).

## Its files

In the module's data folder, both format 1, written whole through a
temporary file:

- `cameras.json`: for each camera its id, family, address, how its API is
  reached (HTTPS or HTTP, its port, the SHA-256 of its certificate), its
  ONVIF device service, and what it was and could do when last seen
  (maker, model, versions, MAC address, serial number, its own name, its
  detections, spotlight, siren and doorbell, its stream addresses, and why
  it sends no events), so that it is described the same while it cannot
  be reached. A camera by its address (family `url`): its host, whether
  its picture's address is HTTPS, whether its certificate is checked or
  the SHA-256 of the one pinned, and its stream's address without its
  login; not its picture's address.
- `secrets.json`, readable by the module's user only (created with mode
  0600): each camera's user name and password, and a camera's picture
  address, whose query may carry a password (`?usr=admin&pwd=…`).
  Reolink's login, ONVIF's token and HTTP Basic need the password itself,
  so it is kept, not a hash of it; it is never written to the log or a
  step, and serves no other camera. A camera by its stream alone keeps
  nothing there.

`backup` copies both, keeping their permissions. A file that cannot be
read leaves the module without cameras, its health `degraded` with the
reason, and the files untouched.

## Health

`ok`; `degraded` when a file cannot be read, or with each camera that does
not work fully: it refuses its user name or password, shows another
certificate than when it was added, or reports no motion (ONVIF is off,
or it has no event service). A camera by its address is `degraded` when
its last picture asked was refused for its login (or asked for one it was
not given) or for its certificate, until a picture comes again; one that
is away is `offline`, not a fault, and it reports no motion by its
nature.

## Options

| Option | Default | What it does |
|---|---|---|
| `--discovery-ms <ms>` | 3000 | how long a search listens |
| `--discovery-to <address:port>` | 239.255.255.250:3702 | where probes go (the tests point it at a fake) |
| `--reolink-ports <https>,<http>` | 443,80 | the ports Reolink's API is tried on, for an address without one |
| `--check-ms <ms>` | 300000 | how often a camera by its address is checked for a connection (the tests check five times a second) |

## Limits

| Limit | Value |
|---|---|
| Cameras | 32 |
| Pictures kept | 4, each for 10 minutes; the oldest let go for a new one |
| A picture | 2 MiB, a JPEG; taken within its command's deadline (10 s for a notification's) |
| Serving pictures | on 127.0.0.1 only; 4 connections at once, one request each, 5 s for its head and 30 s in all |
| Connections to one camera at once | 2: the pull point's held request, and one other request; each connection carries one request. A camera by its address: 1, its check or a picture |
| Checking a camera by its address | a connection opened and closed every 5 minutes on an exact timer, 3 s to be accepted, no byte sent |
| Subscriptions | one pull point per camera |
| A pull | 60 s at the camera, 75 s in all; 32 events read from one answer |
| An answer | 256 KiB (SOAP and Reolink's API); a WS-Discovery answer 8 KiB |
| One request | 3 s to connect (and 3 s for TLS), 10 s in all |
| Commands queued for one camera | 16; run one after another |
| Pulls waiting for a camera's task | 8 |
| Sessions on a Reolink camera | 1 token, kept for its lease |
| One search | 2 probes; 3 s; 64 cameras |
| A user name, a password, an address | 64, 128, 259 characters |
| An address kept; a picture's or a stream's address entered | 1,024 characters |
| A name given to a camera by its address | 60 characters |
| Open set-up conversations | 8; one left alone for 30 minutes ends |

**What a camera costs.** One held HTTP request at the camera, answered at
least once a minute; each answer is read whole (at most 256 KiB, a few
kilobytes when a minute passes quietly), parsed in one pass and let go.
Nothing of a camera is kept in memory but its description and its open
pull point; the pictures it took, at most 4 of 2 MiB (8 MiB) for 10 minutes,
and the one being read. A camera by its address holds no connection: its
task waits on its timer, keeps its description and its digest challenge,
and opens a connection every 5 minutes; the machine's root certificates
are read only while a checked HTTPS picture is taken, and let go after
it. The module's memory cap is 32 MiB. Neither the module's memory
nor its processor time has been measured on a small board.

## How it is verified

| What | On what |
|---|---|
| HTTP digest answers for MD5 and SHA-256 (the examples of RFC 2617 and RFC 7616), challenges chosen and refused; the WS-UsernameToken digest (the example of ONVIF's Application Programmer's Guide) | unit tests (`digest.rs`) |
| The SOAP envelope (the token, WS-Addressing, escaping, the camera's time), faults; the clock, services, capabilities, profiles, topic sets and pulled events read from ONVIF answers; the topics' detections; WS-Discovery's probe and answers; Reolink's answers into what a camera is and can do (a floodlight camera, a doorbell, a recorder, older firmware); stream addresses without their login and on the camera's host; command checks; the files, with `secrets.json` at mode 0600 and logins kept out of the debug output | unit tests |
| The pictures kept and served: an answer that is no JPEG and one over 2 MiB refused, the address on 127.0.0.1 with its 32-character token, the JPEG at it and 404 for another token, at most 4 kept (the oldest gone), each let go after 10 minutes | unit tests (`pictures.rs`) |
| A camera by its address: picture and stream addresses read, their login taken out (of the authority, percent-decoded, and of the query's `user=`, `pwd=` …), the usual ports; the form's checks (one address at least, the fields' login before the address's, none kept for a stream alone, limits) and what it shows again (never the password, nor an address with a login in its query); a PNG, GIF, WebP, web page, MJPEG stream and empty answer said for what they are; failures said without the address (a request that took too long names it in its own text); the health's problems; where it is checked; the check opens a connection and sends no byte; HTTP Basic (RFC 7617's example) sent only after the camera asks and only by a login that allows it; a certificate's refusals in plain words; its device: `snapshot` only with a picture, `stream` only with a stream, no maker, model or detections; `snapshot` refused (1002) for a stream alone; the files with the picture address in `secrets.json` only | unit tests (`address.rs`, `http.rs`, `tls.rs`, `camera.rs`, `store.rs`, `lib.rs`) |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`. A Reolink camera found with WS-Discovery, a refused password and the right one, its API over HTTPS with the certificate pinned, its parts (with the feature `snapshot`) and stream addresses, a person, motion and their end pushed through the pull point, the spotlight set and switched off (confirmed by what the camera reports, with the command's cause), the siren for a second (`sent`, then off), a still picture (`Snap` with the token; confirmed, the address in the result, the same JPEG fetched from it, 404 for another token), refusals (1001, 1002, 1003), backup, the camera gone and back with another certificate (refused, no login sent, health `degraded`), removal. An ONVIF camera that wants HTTP digest authentication added by address, Media2, its addresses moved to its own host, a doorbell's presses (one event per press), a person, two still pictures (`GetSnapshotUri` of Media2 for the first profile, its address on the camera's own host, the JPEG fetched with HTTP digest), gone and back, unsubscribed when the module stops, and started again from the files with the kept login. A Reolink doorbell with RTSP and ONVIF off, turned on only when the person says so, its other ports sent back as they were, logged out when the module stops. A Reolink camera whose RTSP and ONVIF are left off: added without stream addresses or events, health `degraded`, a command confirmed, then failed and the camera `offline` once it is gone, and the next refused (1006). A camera by its picture address with HTTP digest: "Enter a picture or stream address" beside "Enter an address", nothing entered, a wrong password (refused, tried once, the form again with the address and the user but no password), no login where one is asked, a web page, a PNG, an MJPEG stream, a 404 and a port where nothing answers refused with their reasons; then added with a name (its suggested name, the `ip` identifier, the feature `snapshot` alone), online by its check, a picture confirmed and the same JPEG fetched from the module's address, `record` refused (1002), its picture address and login in `secrets.json` only, the same address again the same camera, gone (`offline` by the check), a picture asked of it all the same and failed with its reason, health `ok`, back (`online`), started again from the files with the kept address and login, removed with its secrets. A camera by its stream alone: added with `rtsp://admin:…@…?user=…&password=…&channel=1`, its `stream` value without the login, nothing kept in `secrets.json`, `snapshot` refused (1002), checked on its timer with no byte sent, gone (`offline`, its value unavailable). A camera that asks for HTTP Basic over plain HTTP: added with the note, a picture with Basic. An HTTPS picture address: the camera's own certificate refused with the check on, pinned with it off, a picture over HTTPS, then another certificate refused (no picture asked of it, health `degraded`) | `tests/e2e.rs`, against fake cameras on local ports that answer as ONVIF's specifications and Reolink's published API describe (and as the MIT-licensed client `reolink-aio` reads them): HTTP and HTTPS, SOAP, a pull point held open, WS-Discovery, `Snap` and a snapshot address answered with a JPEG; and a camera's web server that gives its picture with HTTP digest (RFC 7616), HTTP Basic (RFC 7617) or no login, over HTTP or HTTPS with a certificate of its own, beside a port that takes connections as a stream's does |

Not verified: the module has not run against a real camera, so what real
cameras send beyond what the fakes send (their exact answers, the topics
and data items each model and firmware uses, how long they hold a pull,
whether a Reolink camera accepts `AudioAlarmPlay` over HTTP on its current
firmware, how many sessions it allows, how large and how quick their
pictures are, whether a Reolink camera takes `Snap` with a token over HTTPS
on its current firmware, which ONVIF cameras ask for HTTP Basic for their
pictures) is checked only against the fakes. For a camera by its address
that includes which picture addresses cameras give, what they answer at
them (their status, their media type, a redirect, a picture larger than
2 MiB), whether their digest challenges are as the RFCs write them, and
whether their web servers take a connection opened and closed without a
request every 5 minutes without harm. A certificate checked against the
machine's authorities was refused in the tests (the fake's own); one an
authority signed was not tried, as no test has one.
A read-only WS-Discovery probe from a PC on its wired
network, for network video transmitters, for devices and
for any type, got no answer: no camera there answered, and a firewall
dropping answers on that PC was not ruled out. The module's memory and
processor time have not been measured on a small board, and the camera's tile
was built and checked against the size budget, not looked at in a
browser.

## What it does not cover

- **Video** ([above](#pictures)): no live view and no recording; still
  pictures only, and none from an ONVIF camera that wants HTTP Basic for
  them, nor from a camera of another home shown here through Multihome (its
  picture stays on the other home's machine).
- **A camera by its address:** what it detects (motion and the others: it
  tells nothing), pictures other than JPEG (PNG, GIF, WebP; no picture is
  converted), a picture taken from a frame of its stream, redirects, a
  stream checked beyond a connection to its host and port (the module
  never plays it, so a wrong path or login in it is not found), logins
  other than HTTP digest and Basic (a picture address that carries its
  login in its query is fetched as the person entered it), a login in a
  stream's query under another name than those above, and changing a
  camera's addresses other than by adding it again (a new picture address
  is a new camera).
- **Reolink recorders and the Home Hub** (the cameras behind them, and
  battery cameras that are reached only through them): each camera is
  added by its own address. Reolink's Baichuan protocol, its cloud, its
  privacy mode, its other settings (infrared lights, the status light,
  recording, push to its app), pan, tilt and zoom.
- **ONVIF:** commands (relays, pan, tilt and zoom, presets, imaging),
  Profiles G, M and C, analytics beyond the topics above, events of
  cameras that offer only WS-BaseNotification's push to an address the
  module would have to listen on, and pull points whose reference
  parameters must be sent back (some Axis and Bosch cameras).
- Two-way audio, a doorbell's chime, cameras behind a camera (multi-lens
  and multi-channel cameras report their first channel), IPv6, and
  cameras that answer the probe only by multicast (they are added by
  address).
