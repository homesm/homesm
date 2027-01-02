# The Google Cast module

The module `cast` connects devices that speak Google Cast: Chromecasts,
Google and Nest speakers and displays, TVs and speakers of other makers
with Cast built in, and the speaker groups made in the Google Home app.
It is a role of the HomeSM executable (`homesm module cast`) and speaks
the [module protocol](../contracts/module-protocol.md). It offers `setup`
and `remove`, and one set-up flow, `add` ("Add a Chromecast, a Google
speaker or a speaker group").

| What | Recognised by (its mDNS answer) | Kind | Capabilities |
|---|---|---|---|
| A device that shows a picture: a Chromecast, a TV with Cast, a Nest Hub | the bit "video out" (1) in its `ca` entry, or a model known as one | `media_player` or `tv`, by its model | `onoff`, `media_playback`, `volume` |
| A speaker: Google Home, Nest Mini, Nest Audio, Chromecast Audio, speakers of other makers | no "video out" bit | `speaker` | `media_playback`, `volume` |
| A speaker group | the model `Google Cast Group`, or the bit "multizone group" (32) in `ca` | `speaker` | `media_playback`, `volume` |

## How it talks to a device

- **One TLS connection per device,** to its Cast port: 8009, or the port
  its mDNS answer gives (a speaker group has a port of its own on the
  speaker that leads it). It is opened with rustls (TLS 1.2 or 1.3); the
  device's certificate is checked as below.
- **The Cast channel.** Every message is a protocol buffers
  `CastMessage` after its length (four bytes, big-endian): the protocol
  version (0), the sender's and the receiver's ids, a namespace, and a
  JSON text. The module writes its messages as `sender-0`; binary
  messages and namespaces it does not use are passed over.
- **The receiver's status is pushed.** At each connection the module opens
  a virtual connection to the device's receiver (`receiver-0`, namespace
  `urn:x-cast:com.google.cast.tp.connection`, `CONNECT`) and asks its
  status once (`GET_STATUS` on `urn:x-cast:com.google.cast.receiver`).
  From then on the device sends `RECEIVER_STATUS` whenever something
  changes: the app that runs, the volume, mute. The device is `online`
  once its first status arrives.
- **What an app plays is pushed.** When the app that runs has a media
  session (it lists `urn:x-cast:com.google.cast.media`), the module opens a
  virtual connection to the app's `transportId`, asks its status once, and
  the app sends `MEDIA_STATUS` on every change from then on. A status that
  leaves out what plays keeps the title, artist, album and art of the same
  session. When another app starts, the module closes its connection to the
  old one and opens one to the new. The backdrop (app `E8C28D3C`) and any
  app marked `isIdleScreen` count as nothing cast.
- **The heartbeat.** The module sends `PING` on
  `urn:x-cast:com.google.cast.tp.heartbeat` every 10 s, on an exact timer,
  and answers the device's `PING` with `PONG`. A device that sends nothing
  for 20 s is taken to be gone. Nothing is polled.
- **A device that goes away** is reported `offline` and its values
  `unavailable`, and tried again after 1 s, 5 s, 30 s, 2 minutes and then
  every 5 minutes. From its second failure in a row the module also asks
  the network for Cast devices (at most every 5 minutes) and follows a
  device that answers with the same Cast id at another address or port,
  as a speaker group does when another speaker comes to lead it; a device
  that answers is tried again at once.

## The device's certificate

A Cast device presents a certificate it makes and signs itself: it is
signed by no authority the module could check, names no address, and is
short-lived. The module checks:

1. **The handshake:** the device proves that it holds the private key of
   the certificate it presents. Its signature over the TLS handshake is
   checked with the public key read from that certificate (X.509 version
   1 or 3; RSA or elliptic-curve keys, with ring's algorithms).

Not checked: who signed the certificate, its dates, the names in it, and
that the device is a genuine Cast device: Google's own device
authentication (`urn:x-cast:com.google.cast.tp.deviceauth`) is not done,
as Google's published Cast documentation describes neither it nor the
certificates it rests on. So the connection is encrypted against anyone
who only listens on the network, but a machine on the home network that
pretends to be a Cast device is not told apart from one. Nothing secret
travels to a device: the module sends commands and the addresses it is
asked to play, and receives what plays.

## Adding a device

1. `setup.start` with `add` answers a progress step while the module asks
   the network: one mDNS question for `_googlecast._tcp.local`, sent to
   224.0.0.251:5353 from an ordinary port with the "unicast response" bit,
   and 3 seconds of listening (the module kit's `mdns`). One answer may
   name several instances: a speaker answers for itself and for the
   speaker groups it leads.
2. The next step arrives as `setup.updated`: a choice of the devices found
   (the name the device carries; its model, or "Speaker group", and its
   address; "already added"), "All N new ones" when more than one is new,
   and "Enter an address".
3. "Enter an address" gives a form for an IP address or a host name. The
   same question is sent to that address, port 5353, which a device
   answers straight back (RFC 6762, 5.5), for 2 seconds. The answer
   arrives as `setup.updated`: `done` when one device answered, a choice
   when several did (a speaker and its groups), or the form again when
   none did.
4. A device that is already added gets what was found: its address, port,
   name and model.

Nothing is paired: a Cast device accepts any sender on its network. The
name the device carries labels its part.

A choice is answered with `{"choice": "<id>"}` (or `"all"`, `"address"`),
the form with `{"address": "192.168.1.40"}`.

## The device

| Field | From its mDNS answer |
|---|---|
| id | `cast_` and its Cast id (TXT `id`, 32 hexadecimal digits, in lower case, dashes left out): `cast_8d4d1e1b6b7a4f1d8b7d1a0bcd123456`, the same across restarts and new addresses |
| identifiers | `vendor` `cast:<Cast id>` |
| model | TXT `md`: `Chromecast`, `Google Nest Mini`, `Google Cast Group` |
| maker, kind | from the model, for the models below; otherwise neither, and the core asks the person what the device is |
| label of the main part | TXT `fn`, the name set in the Google Home app |

The models known, from public information about Cast devices:

| Kind | Models |
|---|---|
| `media_player` | Google Chromecast, Chromecast HD, Chromecast Ultra, Eureka Dongle, Nest Hub, Nest Hub Max; NVIDIA SHIELD Android TV; Xiaomi MITV-MSSP2; WNC Stream TV; Lenovo Smart Display 7 and 10; Pioneer VSX-831, VSX-1131, VSX-LX305 |
| `tv` | Sony BRAVIA 4K GB, 4K GB ATV3, 4K VH2, 4K VH21; Philips TPM191E; Vizio V705-H3, D24F-J09 |
| `speaker` | Google Chromecast Audio, Google Home, Home Mini, Home Max, Nest Mini, Nest Audio, Nest Wifi point, and speaker groups (`Google Cast Group`); Sony C4A; Bose Smart Ultra Soundbar; JBL Link 10, 20, 300, 500, Portable, Playlist; Lenovo CD-24502F; LG WK7 ThinQ Speaker; Marshall Stanmore II; Canton Smart Soundbar 10; SVS Pro SoundBase |

A device has `onoff` when its `ca` entry has the "video out" bit, or,
without a `ca` entry, when its model is known as a media player or a TV.

One part, `main`:

| Capability | Values | From the device |
|---|---|---|
| `onoff` (devices that show a picture) | on | an app runs that is not the idle screen: something is cast |
| `media_playback` (feature `play_url`) | state, title, artist, album, art | `off` while nothing is cast; `stopped` while an app runs with no media session, or its player is `IDLE`; `PLAYING` playing, `PAUSED` paused; `BUFFERING` gives no reading: the state it settles in follows. The title is the metadata's `title`; the artist its `artist`, else `albumArtist`, else `subtitle` (a video's channel); the album its `albumName`, else a TV show's `seriesTitle`; the art the address of its first image. A value the app does not give is reported as no value |
| `volume` | volume, muted | the receiver's `volume.level` (0 to 1) as 0–100 %, and `volume.muted`: the device's own volume, or a speaker group's |

Playback is reported once the app has said what it plays, or 3 seconds
after the module connected to it. A reading is sent when it changes; one
that a command caused carries the command's cause.

## Commands

| Command | Sent | Confirmed by |
|---|---|---|
| `play` | `PLAY` to the app, with its `mediaSessionId` | the app's `PLAYING` |
| `pause` | `PAUSE` to the app | `PAUSED` |
| `stop` | `STOP` to the receiver, with the app's `sessionId`: the app ends and nothing is cast | the receiver's status with nothing cast |
| `next`, `previous` | `QUEUE_UPDATE` to the app with `jump` 1 or −1 | the app's answer: they have no state of their own |
| `play_url` | `LAUNCH` of the Default Media Receiver (`CC1AD845`) unless it runs; once it runs, a virtual connection to it and `LOAD` with the address (`contentId` and `contentUrl`), its content type and stream type guessed from its ending (`audio/mpeg` and `LIVE` for an address with no known ending, such as a radio stream), its file name as the title, and `autoplay` | `PLAYING` |
| `set_volume` | `SET_VOLUME` to the receiver with `volume.level` | the receiver's answer to that request, or its status at that level |
| `mute` | `SET_VOLUME` with `volume.muted` | the receiver's answer, or its status |
| `turn_on` | `LAUNCH` of the Default Media Receiver when nothing is cast, so the device shows that it is ready | an app runs |
| `turn_off` | as `stop` | nothing is cast |
| `toggle` | `turn_on` or `turn_off` | as those |

Each request carries a `requestId`; the device's answer carries it back,
and an error with it (`LOAD_FAILED`, `LAUNCH_ERROR`, `INVALID_REQUEST`,
`INVALID_PLAYER_STATE`, `LOAD_CANCELLED`) ends the command as `failed`.

Every command is checked first: a command the device does not have (`onoff`
on a speaker, a command outside the catalogue) is refused with 1002;
arguments that are missing, of the wrong type, out of range, or an address
that is not `http://` or `https://` (at most 1,024 characters) with 1003;
a command whose deadline has passed with 1005; one for a device that cannot
be reached with 1006. What depends on the moment ends as `failed` with the
reason, and nothing is sent: `play`, `pause`, `next` and `previous` when no
app plays anything; `pause` when the app's `supportedMediaCommands` lack
pause (1), `next` and `previous` when they lack "queue next" (64) or "queue
previous" (128); `set_volume` when the device's volume is fixed
(`controlType` `fixed`: it follows what the device is connected to). A
command that is already done (`play` while playing, `turn_off` with nothing
cast) is `confirmed` at once. A device that answers but does not report the
result before the deadline gives `sent`; no answer gives `unknown`.

## Speaker groups

A speaker group made in the Google Home app is a device of its own: it
answers mDNS with its own Cast id and port, on the address of the speaker
that leads it, and is connected to like any device. Its volume is the
group's, and what it plays is what the group plays. When another speaker
comes to lead the group, the old address stops answering and the module
finds the group again by asking the network.

Groups are not changed by the module: which speakers are in a group, and
making or removing groups, are left to the Google Home app. A speaker that
plays as a member of a group reports what its own receiver says.

## In the web UI

A device with `onoff` gets a switch tile: on while something is cast,
tapped to stop casting or to start the Default Media Receiver; its media
controls and volume are on its sheet. Speakers and groups get the media
tile. Every Cast device plays an address, so its controls offer the home's
radio stations ([online services](online.md#internet-radio)). The album art
is not shown, as for every media player (the UI loads nothing from the
internet); its address is still reported as the value `art`.

## Its file

`devices.json` in the module's data folder, format 1: for each device its
Cast id, the name it carries, its model, its address and port, and its
`ca` bits, as last seen. It is written whole, through a temporary file,
when a device is added, removed, or answers a search with something new.
`backup` copies it. A file that cannot be read leaves the module without
devices, its health `degraded` with the reason, and the file untouched.

## Health

`ok`; `degraded` when the file cannot be read.

## Options

| Option | Default | What it does |
|---|---|---|
| `--discovery-ms <ms>` | 3000 | how long a search listens |
| `--mdns-to <address:port>` | 224.0.0.251:5353 | where searches go (the tests point it at a fake) |
| `--mdns-port <port>` | 5353 | the port an entered address is asked on |
| `--heartbeat-ms <ms>` | 10000 | the heartbeat (at least 100; the tests make it short) |
| `--search-every-ms <ms>` | 300000 | how often, at most, the network is asked for devices that went away |

## Limits

| Limit | Value |
|---|---|
| Devices and speaker groups | 32 |
| Connections | one per device |
| Commands queued for one device | 16; waiting for the device's answer, 16 more |
| A message from a device | 64 KiB; a longer one is read past and dropped, as is one that is not a `CastMessage` |
| Connecting | 3 s for TCP, 5 s for the TLS handshake, 5 s for the receiver's first status; 5 s to send a message |
| The heartbeat | a `PING` every 10 s; gone after 20 s without a message |
| Trying again | after 1 s, 5 s, 30 s, 2 minutes, then every 5 minutes |
| Searches for devices that went away | at most every 5 minutes |
| One search | 3 s of listening (2 s for an entered address); 64 answers, 64 devices; the module kit's limits for each answer |
| TLS sessions kept for a quick reconnection | 32 |
| A title, artist or album | 256 characters; an album art address, 1,024 (a longer one is left out) |
| An address to play | 1,024 characters, `http` or `https` |
| A command's deadline | at most 10 minutes |
| A device's name and model | 100 characters |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| An entered address | 253 characters |

## How it is verified

| What | On what |
|---|---|
| `CastMessage` written byte for byte as the protocol buffers encoding has it (the required version and payload type present when 0), read back, a field a newer device adds passed over; messages split across reads and several in one read; a message over 64 KiB and one that is not a `CastMessage` dropped; JSON that is not an object refused | unit tests (`proto.rs`) |
| The receiver's status with the backdrop, an idle screen, an app with a media session, a fixed volume, values left out; media status of a music track, a TV show, a video, a status without the media keeping the session's title, another session not keeping it, texts and addresses over their limits, no session; content types from an address's ending; the `LOAD` request | unit tests (`status.rs`) |
| mDNS answers of a Chromecast and a speaker group read (the Cast id with and without dashes, a group's own port, names from the instance), answers without a valid Cast id left out; the module kit's question sent to one address | unit tests (`found.rs`; `homesm-modkit`'s `mdns.rs`) |
| Kinds, makers and parts by model and `ca` bits; command checks (1002, 1003); `devices.json` and its format; options; the public key read from RSA and EC certificates, and from a certificate in the form of X.509 version 1 | unit tests (`model.rs`, `lib.rs`, `store.rs`, `tls.rs`; the certificates of `tests/certs/make.sh`) |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; the `add` flow finding a Chromecast, a Nest Mini and the speaker group it leads in two mDNS answers, and adding all three; their kinds, makers, parts and labels; the readings each reports, the speaker's music app's track; the device's `PING` answered; commands confirmed by the answers and pushes (volume, mute, pause, play, next, `play_url` through `LAUNCH` and `LOAD` with the receiver's buffering, stopping the app, `toggle` starting the receiver), confirmed at once (`turn_off` with nothing cast), failed with the reason (no next track, nothing loaded, a receiver that cannot skip, a fixed volume, `LOAD_FAILED` from a receiver that runs already); every immediate refusal (1001, 1002, 1003, 1005) with nothing sent; a volume, a new app and a pause made elsewhere and pushed; the module's heartbeat, a device that stops answering reported `offline` with its values `unavailable` and back once it answers; a device that closes its connection and comes back with another certificate on TLS 1.3 (it had an expired one on TLS 1.2); a speaker group that moves to another port, found again by a search, with the new port kept; adding by address; backup; removal closing the device's connection; a restart that connects from `devices.json` | `tests/e2e.rs`, against fake Cast devices on local ports (`tests/fake/`) that present certificates they signed themselves, write and read `CastMessage`s with their own protocol buffers code, and answer the connection, heartbeat, receiver and media namespaces as Google's published Cast documentation and the PyChromecast library (MIT) show them, and an mDNS responder on a local port |

A read-only look from a PC on 2026-11-07: the module's mDNS question (the
"unicast response" bit) sent on each of its networks, and the same
question asked for multicast answers, heard on port 5353 shared with
Windows: no Cast device answered.

Not verified, because no Cast device was at hand: a real device's answer
to a question from an ordinary port and to one sent to its address; real
devices' certificates (their key types and X.509 version), TLS versions
and cipher suites, the oldest Chromecasts' among them; that a device
accepts the module's short `CONNECT` (with no sender information); the
order in which real devices answer and push around `LAUNCH`, `STOP` and
`LOAD`; real apps' media status (which fields Spotify, YouTube and others
fill, and their `supportedMediaCommands`); real devices' `ca` bits, and
the models in the table above, which come from public information only;
what `turn_on` does to a TV a Chromecast is plugged into; a real speaker
group's leader changing.

## What it does not cover

- Google's device authentication, and the device's own settings and
  information (its HTTP set-up API): names, Wi-Fi, updates, alarms and
  timers, the Assistant.
- Seeking, the position in a track, shuffle, repeat, the queue, the
  playback rate, subtitles; starting apps other than the Default Media
  Receiver; which app runs is not reported as a value.
- Making and changing speaker groups, the members of a group, and a
  member's share of the group's volume.
- Whether the TV a Chromecast is plugged into is on or shows it
  (`isStandBy`, `isActiveInput`).
- A device that answers mDNS only by multicast, neither to a question from
  an ordinary port nor to one sent to its address, cannot be added.
- IPv6, and more than one home network: searches go out on the interface
  the system chooses for multicast and on the default route's (the home
  network's where a VPN or a virtual adapter would take the system's
  choice), not on every interface.
