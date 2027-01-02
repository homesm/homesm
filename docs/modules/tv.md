# The TV module

The module `tv` connects the three most common families of televisions:
LG webOS TVs, Samsung Tizen TVs, and Android TV and Google TV devices (TVs
of Sony, Philips, TCL and others, the Chromecast with Google TV, the Nvidia
Shield). It is a role of the HomeSM executable (`homesm module tv`) and
speaks the [module protocol](../contracts/module-protocol.md). It offers
`setup` and `remove`, and one set-up flow, `add` ("Add a TV"). Each TV is
paired once: an LG or Samsung TV asks the person on its screen, an Android
TV shows a code that the person types.

| Family | Found by | Kind | Capabilities |
|---|---|---|---|
| LG webOS (2014 on) | SSDP: `urn:lge-com:service:webos-second-screen:1`; at an address, port 3001 or 3000 | `tv` | `onoff`, `volume` (with `muted`), `media_playback`, `tv_remote` (features `apps`, `inputs`; values `app`, `input`) |
| Samsung Tizen (2016 on) | SSDP: `urn:samsung.com:device:RemoteControlReceiver:1`; at an address, its device information on port 8001 | `tv` | `onoff`, `tv_remote` (feature `apps` when the TV lists its apps) |
| Android TV, Google TV | mDNS: `_androidtvremote2._tcp.local`; at an address, port 6467 | `tv` | `onoff`, `volume` (with `muted`), `tv_remote` (feature `apps`; value `app`) |

## How it talks to a TV

### LG webOS

LG's Second Screen Application Protocol (SSAP): JSON messages over a
WebSocket, on port 3001 with TLS or on port 3000 without.

- **Connecting.** A TV is added over TLS where it answers on port 3001,
  else on port 3000. One added over TLS is reached only over TLS, with its
  pinned certificate. One added on port 3000 is tried there first, then
  over TLS (newer software closes port 3000); the certificate it shows
  there is then pinned.
- **Pairing.** After `hello`, the module registers (`pairingType`
  `PROMPT`) with the permissions it uses: audio, display, input, media
  playback, the TV's tuner, mouse and keyboard, power, screen, launching
  apps, and reading the apps, the app in front, the inputs, the current
  channel, the network, the power state and the software. The TV asks the
  person; when they accept it answers with a client key. The key is kept in
  `secrets.json` and sent at every connection after; it is never written to
  the log. A TV that asks the person again for a kept key has forgotten it:
  the module then stops connecting to it, keeps that in `tvs.json` and asks
  for it to be added again, rather than putting the question on the screen
  at every connection or restart.
- **What it is** is read at each connection: its model
  (`system/getSystemInfo`), its software (`getCurrentSWInformation`) and the
  network addresses of its wired and Wi-Fi interfaces
  (`connectionmanager/getinfo`).
- **Changes are pushed.** The module subscribes to the power state
  (`getPowerState`), the volume and mute (`audio/getVolume`,
  `audio/getStatus`), the app in front (`getForegroundAppInfo`), the apps
  (`listLaunchPoints`, with apps added and removed later), the inputs
  (`tv/getExternalInputList`) and what the app in front plays
  (`com.webos.media/getForegroundAppInfo`). Nothing is read on a timer.
- **Keys** go to the pointer input socket, a second WebSocket whose address
  the TV gives (`getPointerInputSocket`), opened at the first key, as
  `type:button`, `name:<button>`. The TV does not answer a key.

### Samsung Tizen

- **Device information.** `GET http://<tv>:8001/api/v2/` answers the TV's
  name, model (`modelName`), network address (`wifiMac`), whether it takes a
  token (`TokenAuthSupport`), whether it is a Frame TV, its UPnP id, and on
  newer models its power state (`PowerState`: `on` or `standby`).
- **Pairing.** A TV that takes tokens is opened at
  `wss://<tv>:8002/api/v2/channels/samsung.remote.control?name=<"HomeSM" in base64>`.
  It asks the person to allow the remote; when they do it answers
  `ms.channel.connect` with a token, which the module keeps in
  `secrets.json` and adds (`&token=`) at every connection after. A new token
  the TV gives replaces the kept one. A TV without tokens is opened on port
  8001 without TLS. A TV that asks the person again, or refuses, must be
  added again, as for LG.
- **Keys** are `ms.remote.control` messages (`Click`; for a Frame TV's
  power, `Press`, 3 s, `Release`, since a short press only shows art).
  **Apps** are listed at each connection (`ed.installedApp.get`) and opened
  (`ed.apps.launch`: a deep link for apps of type 2, a native launch for
  type 4); the TV answers the opening.
- **The power state is read every 15 s** while the TV is connected, from
  the device information: Samsung's remote socket pushes nothing about the
  TV's state. 15 s is short enough that a TV switched off with its own
  remote shows off within a quarter of a minute, and the read is one small
  HTTP request (at most 16 KiB). While a command to switch it on or off
  waits for the result, it is read every 2 s.
- The remote socket can only press the volume keys: it gives no volume, so
  the TV has no `volume` capability; `volume_up`, `volume_down` and `mute`
  are keys of `tv_remote`. Nor does it say which app is in front.

### Android TV and Google TV

The Android TV Remote protocol v2, which Google's own remote apps use:
protobuf messages, each after its length as a varint, over TLS with a
client certificate. The messages are Rust types written for `prost`
(`proto.rs`), following the protocol's published descriptions.

- **This module's identity.** The first time an Android TV is paired the
  module makes its own certificate: a 2048-bit RSA key and a self-signed
  certificate (`identity.rs`), kept in `secrets.json`. One identity serves
  every Android TV of the home. The key must be RSA: the pairing hashes
  both sides' RSA keys. The `rsa` crate makes the key, on a blocking
  thread, and is used for nothing else: `aws-lc-rs`, under rustls, loads
  the key, checks it and makes every
  signature ([dependencies](../development/dependencies.md)).
- **Pairing, port 6467.** A pairing request, the options (a code of six
  hexadecimal digits, the module as the input), the configuration; the TV
  then shows its code and the person types it. The secret sent back is
  SHA-256 over the module's RSA modulus and exponent, the TV's, and the last
  four digits of the code as two bytes. Its first byte must be the code's
  first two digits: a mistyped code is caught there and asked for again
  before anything is sent. The TV answers with an acknowledgement and from
  then on knows the module's certificate. The module then connects to the
  remote once, to pin the certificate the TV shows there and to read what
  it is.
- **The remote, port 6466.** The TV says what it is (maker, model) and what
  it allows; the module answers with what it uses: keys, power, volume, app
  links, pings, and the input method messages that carry the app in front.
  After `remote_set_active` the TV pushes its power (`remote_start`), its
  volume (`remote_set_volume_level`: the level, the TV's own maximum, and
  mute) and the app in front (its package, in `remote_ime_key_inject`), and
  pings every 5 s; each ping is answered with its value. A connection on
  which nothing arrives for 16 s is dead.
- **Keys** are `remote_key_inject` with Android's key codes, pressed once
  (`SHORT`). **Apps** are opened by an app link: `market://launch?id=<package>`.
  The protocol does not list a TV's apps: the module offers well-known ones
  (YouTube, Netflix, Prime Video, Disney+, Spotify, Plex, Kodi, YouTube
  Music, Apple TV, Twitch) and adds each app it sees in front, named by its
  package. The home screen and the settings are not apps: the value `app`
  is no value while they are in front.
- The protocol does not say what plays, so an Android TV has no
  `media_playback`; its playback keys are keys of `tv_remote`.

### Every family

- **Certificates are pinned.** Every TV signs its own certificate, so no
  authority vouches for it and its name says nothing of its address. The
  module checks that the TV proves it holds the certificate's key (TLS 1.2
  or 1.3, aws-lc-rs's signature algorithms) and that the certificate is the very
  one (its SHA-256) it showed when it was added. A TV that shows another one
  is not connected until it is added again. While a TV is added any
  certificate is accepted and recorded. Not checked: names, dates and
  revocation. An Android TV that refuses the module's certificate (it was
  unpaired on the TV) is also to be added again.
- **TCP keep-alive** on every connection (30 s idle, then 3 probes 10 s
  apart): a TV that loses its power or its network while the home is quiet
  is noticed within about a minute.
- **Announcements.** The module listens on port 1900 for SSDP `NOTIFY`
  messages, sharing the port with other programs. An LG or Samsung TV that
  announces itself (it came on, or moved to another address) and is not
  connected is connected at once; one at a new address is followed there.
  Android TVs do not announce themselves this way.

## A TV that is off

Most TVs that are off are not on the network at all, and some keep it in
standby (a Samsung TV's `standby`, an LG TV's `Active Standby`, an Android
TV that pushes `started` false).

- **Wake-on-LAN** turns on a TV that cannot be reached: the magic packet
  (six bytes of `0xff`, then the network address sixteen times) is sent as a
  UDP broadcast to port 9, twice for each address. The addresses are learned
  while the TV is on: an LG TV's wired and Wi-Fi addresses from its
  connection information, a Samsung TV's from its device information, an
  Android TV's from its certificate's common name (`…/<address>`), else
  from this machine's neighbour table (`/proc/net/arp` on Linux) for the
  address it was reached at. The TV must allow it ("Turn on via Wi-Fi" or
  "Mobile TV On" on LG, "Power On with Mobile" on Samsung, network standby
  on Android TVs). After the packet the TV is tried every 2 s until the
  command's deadline; the command is `confirmed` when the TV reports on.
- **A TV that cannot be reached and can be woken** stays `online`: its `on`
  is reported false and its other values are no value, as `unavailable`,
  since `turn_on` still reaches it. A command to switch it off is
  `confirmed` at once ("it does not answer on the network, as when it is
  off"); any other command is refused with 1006.
- **A TV whose network address is not known** (it was never seen with one)
  is `offline` while it cannot be reached.
- **Tries.** A TV that cannot be reached is tried again after 5 s, 15 s,
  30 s and 60 s, then every 2 minutes, and at once when it announces
  itself; an Android TV after 5 s and 15 s, then every 30 s, as it does not
  announce itself.
- **In standby with its network on**, a TV is connected and reports off.
  `turn_on` then sends LG's `system/turnOn`, an Android TV's power key, or a
  Samsung TV's power key together with the magic packet.

## Adding a TV

1. `setup.start` with `add` answers a progress step while the module asks
   the network: an SSDP `M-SEARCH` for the LG and Samsung types, sent twice
   to 239.255.255.250:1900 from an ordinary port, and one mDNS question for
   `_androidtvremote2._tcp.local`, with 3 seconds of listening. An LG TV's
   name and model come from its UPnP description (`friendlyName`,
   `modelName`), a Samsung TV's from its device information, an Android
   TV's from its mDNS instance name.
2. The next step arrives as `setup.updated`: a choice of the TVs found (its
   own name; its family, model and address; "already added"), and "Enter an
   address". A TV that is off is not found: the text says to turn it on.
3. "Enter an address" gives a form for an IP address or host name. The
   module asks there at once, 2 s each: a Samsung TV's device information,
   an Android TV's pairing port, an LG TV's ports, and takes the first that
   answers in that order.
4. Pairing, as above: LG: "Accept on the TV" (60 s for the person);
   Samsung: "Allow on the TV" (30 s); Android: "Getting ready" the first
   time (the module's certificate is made), then "Connecting", then a form
   for the code, asked again while it is mistyped.
5. `done`: "Added …"; the TV's devices appear in a moment. A TV that is
   already added is paired again and keeps what it had ("… is added
   again"): this is how a TV that must be added again comes back.

The TV's own name goes to the core once, as the device's `suggested_name`;
the module does not keep it. A choice is answered with
`{"choice": "<id>"}` (or `"address"`), the address form with
`{"address": "192.168.1.30"}`, the code form with `{"code": "4A7C21"}`.

## The device

| Field | From the TV |
|---|---|
| id | `lg_`, `samsung_` or `android_` and the TV's network address without colons (`lg_a8237f123456`); without one, the letters and digits of its UPnP id (LG, Samsung) or of its certificate's SHA-256 (Android); the same across restarts and new IP addresses |
| identifiers | `mac` for each network address; `vendor` `upnp:<UDN>` when known |
| maker, model | LG Electronics and `modelName`; Samsung and `modelName`; an Android TV's vendor and model from the remote's configuration |
| versions | LG: software, its product name and version (`webOSTV 4.5 (05.30.25)`) |
| kind | `tv` |
| suggested name | the TV's own name, once, when it is added |

One part, `main`:

| Capability | Values | From the TV |
|---|---|---|
| `onoff` | on | LG: the power state (`Active` and `Screen Off` are on; `Active Standby`, `Suspend`, `Power Off` and a request to go there are off; a TV without a power state is on while it answers); Samsung: `PowerState`; Android: `remote_start`; false while it cannot be reached and can be woken |
| `volume` (LG, Android) | volume, muted | LG: `volume` (0–100) and `muteStatus`; Android: the level as a share of the TV's own maximum, and its mute |
| `media_playback` (LG) | state | `playing` when an app in front plays, `paused` when one is paused, else `stopped`; `off` while the TV is off |
| `tv_remote` | app (LG, Android), input (LG) | the app in front by its name; LG's input in front by its label, `TV` for the TV's own tuner; no value while the TV shows something else or is off |

The part's limits: `key` lists the keys the family takes (below); `app`
the apps by the names the TV gives them (a name two apps share is offered
once, for the first); `input` LG's inputs, the tuner first as `TV`, then
each input by its label (`HDMI 1`, or the name the person gave it on the
TV). A reading is sent when it changes; one that a command caused carries
the command's cause.

| Keys | LG | Samsung | Android |
|---|---|---|---|
| `up`, `down`, `left`, `right`, `ok`, `back`, `home`, `menu`, `info`, `guide`, `channel_up`, `channel_down`, `digit_0`–`digit_9`, `play`, `pause`, `stop`, `rewind`, `fast_forward`, `record`, `volume_up`, `volume_down`, `mute`, `power`, `input`, `red`, `green`, `yellow`, `blue`, `subtitles` | yes | yes | yes |
| `exit` | yes | yes | no |
| `previous_channel` | no | yes | yes |
| `play_pause`, `next`, `previous` | no | no | yes |

## Commands

| Command | LG | Samsung | Android | Confirmed by |
|---|---|---|---|---|
| `turn_on` | `system/turnOn` in standby; else Wake-on-LAN | the power key and Wake-on-LAN | the power key in standby; else Wake-on-LAN | the TV reporting on |
| `turn_off` | `system/turnOff` | the power key | the power key | the TV reporting off, or leaving the network |
| `toggle` | as `turn_on` or `turn_off`, by the state reported | | | |
| `set_volume` | `audio/setVolume` | — | volume up or down presses, as many as the steps between the two volumes on the TV's own scale (at most 100) | the TV reporting that volume |
| `mute` | `audio/setMute` | — | the mute key, sent only when it changes it | the TV reporting it |
| `play`, `pause`, `stop` | `media.controls/…` | — | — | what the app in front plays |
| `press` | the pointer socket | `ms.remote.control` | `remote_key_inject` | none: `sent` |
| `launch` | `system.launcher/launch` | `ed.apps.launch` | the app link | the app in front (LG, Android); the TV's answer (Samsung) |
| `choose_input` | `tv/switchInput`; the tuner by opening Live TV | — | — | the input in front |

Switching on a TV that is on, or off one that is off, is `confirmed` at
once, and so is an Android TV's volume or mute that is already as asked.
Every command is checked first: a command the TV does not have is refused
with 1002; arguments that are missing, of the wrong type, out of range, or
a key, an app or an input that is not among the part's options with 1003;
a command whose deadline has passed with 1005; any command but switching
on or off, for a TV that cannot be reached, with 1006; switching on a TV
that cannot be reached and whose network address is not known, with 1006.
A TV that acknowledges a command but does not report its result before the
deadline gives `sent`; no answer gives `unknown`; the TV's own refusal
gives `failed` with its words.

## In the web UI

A TV is a switch tile; its remote button opens the control sheet: on and
off, what plays and the volume where the TV has them, the app and the
input in front, and the remote, loaded when it is first shown (about
5 KB with its styles, apart from the first load). The remote lays out the
keys the TV takes as on its own remote: power, input, home and menu; back,
info, guide and exit; the arrows around OK between the volume and channel
rockers; the playback keys; the colour keys; the digits folded away. Below are the TV's apps and
inputs as chips, the one in front marked. A key press says nothing of what
the TV did, since a TV gives no answer to a key; the sheet says so. The
device page shows the same controls.

## Its files

Both in the module's data folder, format 1, written whole through a
temporary file when a TV is added, removed, moves or changes:

- `tvs.json`: for each TV its id, family, IP address, UPnP id, network
  addresses, maker, model and software, the SHA-256 of its certificate,
  how it is reached (LG: TLS or not; Samsung: with a token or not), whether
  it is a Frame TV, its apps and inputs as it names them, and why it must
  be added again when it must.
- `secrets.json`, readable by the module's user only (created with mode
  0600): each TV's key (LG's client key, Samsung's token) and the module's
  identity for Android TVs (its certificate and private key).

`backup` copies both, keeping their permissions. A file that cannot be read
leaves the module without TVs, its health `degraded` with the reason, and
the file untouched.

## Health

`ok`; `degraded` when a file cannot be read, when a TV must be added again
(it forgot the module's key, shows another certificate, or refuses the
module's own), or when port 1900 cannot be shared (TVs that come on are then
connected on their schedule only).

## Options

| Option | Default | What it does |
|---|---|---|
| `--discovery-ms <ms>` | 3000 | how long a search listens |
| `--ssdp-to <address:port>` | 239.255.255.250:1900 | where SSDP searches go (the tests point it at a fake) |
| `--ssdp-port <port>` | 1900 | where announcements are heard; `0` hears none |
| `--wol-to <address:port>` | 255.255.255.255:9 | where magic packets go |
| `--webos-ports <plain>,<tls>` | 3000,3001 | LG's ports |
| `--samsung-ports <http>,<tls>` | 8001,8002 | Samsung's ports |
| `--android-ports <remote>,<pairing>` | 6466,6467 | Android's ports |
| `--samsung-read-ms <ms>` | 15000 | how often a Samsung TV's power state is read (the tests make it short) |

## Limits

| Limit | Value |
|---|---|
| TVs | 16 |
| Commands queued for one TV | 16; waiting for the TV to report their result, 16 more |
| A message from a TV | LG 1 MiB (its pointer socket 8 KiB), Samsung 256 KiB, Android 64 KiB; Samsung's device information 16 KiB; an LG TV's UPnP description 32 KiB |
| Apps of one TV | 200; inputs 16; a name of an app or an input 60 characters; network addresses 4 |
| Connecting | 4 s each for TCP, TLS and the WebSocket; an HTTP request 3 s to connect, 6 s in all; a request to an LG TV 5 s |
| Registering with a kept key or token | 10 s |
| Pairing | LG 60 s for the person, Samsung 30 s; each answer of an Android TV's pairing 10 s, its end (the secret and the first connection to its remote) 60 s |
| An Android TV's connection | dead after 16 s without a message; 100 volume presses per command |
| TCP keep-alive | 30 s idle, then 3 probes 10 s apart |
| One search | 2 SSDP types and 1 mDNS service asked; 32 TVs listed |
| Announcements queued for the module | 64; more are dropped (TVs repeat them) |
| Open set-up conversations | 8; one left alone for 30 minutes ends |

## How it is verified

| What | On what |
|---|---|
| A new RSA key of 2048 bits with the exponent 65537, which aws-lc-rs loads and signs with, whose signature checks with its public key, and which differs from the next one; the certificate read back (its common name and RSA key) and its own signature checked with its key | unit tests (`identity.rs`, `der.rs`) |
| The Android TV messages' bytes on the wire, an unknown field skipped; lengths (complete, cut short, too long, malformed); the pairing secret computed independently and a mistyped code; a TV's certificate's common name | unit tests (`proto.rs`, `android.rs`) |
| LG's power states, apps, errors; Samsung's device information, its remote's address and apps; the keys of each family against the catalogue; the device and its part for each family; command checks; magic packets and the neighbour table; WebSocket and HTTP addresses; the files, with keys kept out of the log and `secrets.json` at mode 0600 | unit tests |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; an LG TV and a Samsung TV found by SSDP with their names; an LG TV paired with its prompt, its pushed power, volume, app and input, its limits; volume, mute, a key and a digit on the pointer socket, an app, playback, an input, each confirmed by what the TV pushes and carrying the command's cause; every immediate refusal (1001, 1002, 1003, 1005, 1006); off, confirmed and then reported off with its values unavailable; on by its own remote and its announcement heard, connected at once; on again by a magic packet received and the TV reconnected; backup; a restart from the files without a new prompt or a name; a TV that forgot the key, refused without prompting again, also after a restart; removal. A Samsung TV added by address, allowed on the TV, its token used after a restart without a new prompt, its apps, a key, an app confirmed by the TV's answer, off by its power key confirmed by the device information read on its timer, on by a magic packet and its power key. An Android TV added by address: the module's certificate made, the code shown, a mistyped code caught, the right one taken, the remote's configuration answered, pings answered, pushed power, volume and app; volume by five presses, mute, an app link, a key, off | `tests/e2e.rs`, against fake TVs on local addresses (127.0.0.2 to 127.0.0.4) that answer as the protocols' public descriptions and the Apache-2.0 clients `aiowebostv` and `androidtvremote2` describe: TLS with their own certificates (the Android one asking for the module's), WebSockets, protobuf, SSDP, HTTP |

Not verified: the module has not run against a real TV of any family, so
what real TVs send beyond what the fakes send (their exact messages, how
their certificates are made and whether they change, how long their
prompts stay, how they behave in standby, which keys each model takes,
whether Samsung's app list answers on a given model, whether Android TVs
accept app links for every app) is checked only against the fakes. A
read-only look on a wired network without a TV found, as it should, none: SSDP `M-SEARCH` for
the LG and Samsung types, for DIAL and for `ssdp:all`, and an mDNS question
for `_androidtvremote2._tcp`, `_googlecast._tcp` and `_airplay._tcp`, got no
answer from any device. Wake-on-LAN is checked as the packet that is sent,
not as a TV that wakes. The time to make the module's RSA key was measured
on a desktop PC (release build: 0.04 to
0.17 s for each of ten keys), not on a small board. The remote sheet was
built and checked against the size budget, not looked at in a browser.

## What it does not cover

- Samsung TVs of 2014 and 2015 (models with H or J in their name), which
  pair with a PIN over an encrypted protocol of their own; Samsung's
  absolute volume, which its remote socket does not give; which app is in
  front on a Samsung TV.
- Text input on the TV (on-screen keyboards), the pointer's movements and
  clicks, voice, notifications on the screen, the picture and sound
  settings, the sound output, 3D, LG's channel list and switching to a
  channel by its number (the digits are keys), screenshots.
- Philips, Sony and other TVs' own protocols (JointSpace, Bravia IP
  control); those running Android TV are covered here. Roku, Apple TV,
  Fire TV and Cast devices.
- An Android TV that moves to another IP address is not followed: it is
  added again. IPv6, and more than one network interface: searches and
  magic packets go out on the interface the system chooses.
