# The UPnP module

The module `upnp` connects devices on the home network that speak UPnP:
Sonos speakers, other UPnP and DLNA media players (TVs, receivers,
network players), Denon and Marantz AV receivers over their own control
protocol beside UPnP, DLNA media servers and their libraries, and routers
with UPnP's Internet Gateway Device. It is a role of the HomeSM executable
(`homesm module upnp`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup`,
`remove` and `library`, and one set-up flow, `add` ("Add a speaker, media
player or router").

A router's view here is what every router with UPnP shares: whether it is
connected and its internet address, and its traffic. What a FRITZ!Box tells
beyond that (its line's speeds, its uptime, the guest Wi-Fi, the devices it
sees, a restart) is the [FRITZ!Box module](fritz.md)'s, over TR-064, which
leaves the traffic and the address to this module; a UniFi gateway's is the
[UniFi module](unifi.md)'s.

| Family | Recognised by (its description) | Kind | Capabilities |
|---|---|---|---|
| Sonos speaker | root device `ZonePlayer:1` with a Sonos id (`RINCON_…`) and a `MediaRenderer` inside it | `speaker` | `media_playback`, `volume` |
| Media player | a `MediaRenderer:1` or later, root or inside another device, with AVTransport (and RenderingControl for the volume) | `media_player` | `media_playback`, `volume` |
| Denon or Marantz receiver | a media player whose `manufacturer` is Denon or Marantz (not a HEOS or Denon Home speaker), whose control port answers ([below](#denon-and-marantz-receivers)) | `media_player` | `onoff`, `media_playback`, `volume`; `choice` for the input and the sound mode; zones 2 and 3 with `onoff`, `volume` and `choice` |
| Router | root device `InternetGatewayDevice:1` or `:2` with a `WANIPConnection` or `WANPPPConnection` | `router` | `internet_connection`, `data_rate` |
| Media server | a `MediaServer:1` or later with ContentDirectory, in a device that is no media player (a NAS, a computer that shares its music: MiniDLNA, Plex, Jellyfin, Emby, Universal Media Server, Serviio, Synology, QNAP, Windows) | `media_server` | `media_library` ([below](#media-servers)) |

## How it talks to a device

- **Its description.** Each time the module connects to a device it reads
  the description at the device's address (`LOCATION`) and finds the
  services it uses and their control and event addresses (UPnP Device
  Architecture 2.0, section 2). For a media player that is not a Sonos it
  also reads the descriptions of AVTransport and RenderingControl: which
  actions the player has (`Next`, `Previous`, `Pause`, `SetAVTransportURI`,
  `GetMute`, `SetMute`), and the range of its volume.
- **Changes are pushed (GENA).** The module subscribes to the services
  whose changes it reports: AVTransport and RenderingControl of a media
  player, the connection service of a router. It asks for 1,800 s; the
  device says how long it grants, and the module renews when half of that
  has passed, on a timer set for that moment. A renewal the device refuses
  (it started again and forgot the subscription) is replaced by a new
  subscription, whose first change says everything. Each change carries a
  sequence number; a gap (a change lost) also gives a new subscription.
  Nothing is polled.
- **One small HTTP server takes every device's changes.** It listens on
  every address of the machine, on a port the system chooses
  (`--events-port` fixes one). Each subscription has its own callback
  address with a random token (`http://<this machine>:<port>/e/<token>`);
  the address of this machine is the one its connection to the device
  used. A change is taken only for a known token, from the device's own
  address, with the subscription's id once the device has named it;
  anything else is answered 412, which makes a device drop a subscription
  it should not have. One request per connection, then it closes.
- **Commands are SOAP actions** (section 3), one connection each: `Play`,
  `Pause`, `SetVolume` and the others below. The device's own error (such
  as 701, "Transition not available") ends the command as `failed` with
  that error.
- **A router's byte counters are read every 15 s.** Routers do not push
  `TotalBytesReceived` and `TotalBytesSent`: UPnP does not send events for
  them. So the module reads both on an exact timer and reports the data
  rate since the reading before, in bits per second. Many routers count in
  32 bits, which wrap after 4 GiB. A 32-bit counter that goes from its
  upper half to its lower half has wrapped; any other counter that goes
  back started again (the router restarted or connected again) and gives
  no rate for that reading, as does a rate above 10 Gbit/s. 15 s is short
  enough that a 32-bit counter moves less than half its range between two
  readings up to 1.1 Gbit/s, so that a wrap is told from a new start on a
  gigabit connection, and long enough that the reads cost a router and the
  machine almost nothing (two small requests). The first rate comes one
  interval after the module connects.
  A router that refuses event subscriptions has its connection state and
  address read with its counters, on the same timer.
- **Devices announce themselves (SSDP).** The module listens on port 1900
  for `NOTIFY` messages, sharing the port with other programs
  (`SO_REUSEADDR`). An announcement from a device it serves that is
  unreachable, has a new address or started again (a new
  `BOOTID.UPNP.ORG`) makes it connect at once; `ssdp:byebye` reports the
  device `offline`. A device the module cannot reach is reported `offline`
  and its values `unavailable`, and tried again after 5 s, 30 s, 2 minutes
  and then every 5 minutes, or at once when it announces itself.

## Sonos groups

A Sonos speaker that plays in another speaker's group says so in its own
AVTransport: what it plays is `x-rincon:` and the id of the group's
coordinator. The module then:

- reports what the group plays (state, title, artist, album, art) from the
  coordinator's AVTransport, to which it subscribes as well;
- sends playback commands (play, pause, stop, next, previous, play an
  address) to the coordinator;
- keeps the volume and mute the speaker's own.

It finds the coordinator's address from the speakers' announcements and
search answers, or else asks the speaker for the household's group layout
(`GetZoneGroupState`). When the speaker plays on its own again, it reports
its own AVTransport. A speaker that is part of another (a sub, a surround,
the second of a stereo pair, marked `Invisible` in the group layout) is not
offered when adding devices.

Groups are not changed by the module: joining or leaving a group, the
group's volume (GroupRenderingControl) and the coordinator's queue are left
to the Sonos app.

## Denon and Marantz receivers

A Denon or Marantz AV receiver on the network is a UPnP media renderer
too, for what it plays from the network, and the module serves that part
of it as any media player. What only the receiver's own control protocol
has, the module takes from there: power, the volume and mute of each zone,
the input, the sound mode, and zones 2 and 3.

- **The protocol** is the one Denon and Marantz publish for their AV
  receivers: plain text on TCP port 23, each command and each answer a
  line ending in a carriage return (`ZMON`, `MV45`, `SICD`, `MSSTEREO`,
  `Z2TUNER`). The receiver sends a line for every change, whoever made it
  (its remote, its front panel, its app, this module), so nothing is
  polled. TCP keepalive (after 60 s of quiet, every 10 s) tells an
  unplugged receiver from a quiet one.
- **Which devices.** A media player whose description's `manufacturer` is
  Denon or Marantz, unless its model is one of their speakers (HEOS,
  Denon Home), is tried on its control port when the module connects to
  it. One that has never answered is left a plain media player after three
  tries, until the module starts again. A lost connection is tried again
  after 5 s, 30 s, 2 minutes and then every 5 minutes.
- **What it learns, once.** On connecting, the module asks for
  everything (`PW?`, `ZM?`, `MV?`, `MU?`, `SI?`, `MS?`, `Z2?`, `Z3?`, and
  `SSSOD ?` and `SSFUN ?` for the inputs in use and the names the person
  gave them), 60 ms apart as the protocol asks, and listens for 3 s. A zone
  that answered is the receiver's; an input marked `DEL` is left out; an
  input renamed on the receiver ("Cable box" for `SAT/CBL`) is offered by
  that name, others by a plain one ("Cable/Satellite", "Blu-ray", "Media
  player"); a receiver that lists none is offered the usual thirteen. What
  it learned is kept in the module's file and the device described again
  when it changes.
- **In standby.** A receiver whose network control stays on in standby
  ("Network control: always on") answers on its control port while its
  network player sleeps: it is `online` while either answers, and its
  power, volume and inputs work; what it plays is not read until its
  player answers again.
- **One controller at a time.** Many of these receivers take one
  connection on port 23 and drop the one before when another program
  connects. The module then connects again on its schedule; two programs
  that both control the receiver this way take turns. The maker's app uses
  another way in and is not affected.

| Part | Capabilities | From the receiver |
|---|---|---|
| `main` | `onoff`, `media_playback`, `volume` (with `muted`) | the main zone's `ZM` (on, off; `PWSTANDBY` turns every zone off), `MV` and `MU`; `media_playback` from UPnP as for any player. The volume is the receiver's scale of 0 to 98 in half steps as 0–100 %; RenderingControl's volume is not read on a receiver |
| `input`, label "Input" | `choice` | `SI`: the main zone's input, by the name above |
| `sound_mode`, label "Sound mode" | `choice`: Auto, Stereo, Direct, Pure Direct, Movie, Music, Game, Multi-channel stereo, Virtual | `MS`: the receiver names the mode it decodes now ("DOLBY ATMOS", "DTS NEURAL:X"); a Dolby, DTS or Auro mode is reported as Movie, the multi-channel and stereo variants as what they are; a mode of its own (a "Rock arena") gives no reading |
| `zone2`, `zone3`, labels "Zone 2", "Zone 3" | `onoff`, `volume` (with `muted`) | `Z2ON`, `Z2OFF`, `Z2<volume>` (0–98 in whole steps), `Z2MUON`, `Z2MUOFF` |
| `zone2_input`, `zone3_input` | `choice`: "Same as the main zone" and the inputs | `Z2<input>`; `Z2SOURCE` is the main zone's |

Commands go over the control protocol: `turn_on`, `turn_off` and `toggle`
(`ZMON`, `Z2OFF`), `set_volume` (`MV505`, `Z230`), `mute` (`MUON`,
`Z2MUOFF`), `choose` an input (`SISAT/CBL`, `Z2SOURCE`) or a sound mode
(`MSMOVIE`). Each is `confirmed` when the receiver answers with the state
it asked for (`MS` by the mode reported, which for Movie is the decoder's
mode), or at once when the receiver was in that state already; `sent` when
no answer comes before the deadline; `failed` when the control port cannot
be reached. An option the part does not list is refused with 1003.

## Media servers

A DLNA media server shares a library of music, films and pictures on the
home network: a NAS, a computer running MiniDLNA, Plex, Jellyfin, Emby or
Windows' media sharing. The module adds it as a device of kind
`media_server` whose part `main` has `media_library`, and browses its
library when a person does ([API](../contracts/api.md#a-media-library));
what they choose plays on any of the home's players that plays an address:
a Sonos speaker or another UPnP player of this module, a Chromecast or a
Google speaker of the [Cast module](cast.md).

- **Its ContentDirectory.** `Browse` with `BrowseDirectChildren`, `Filter`
  `*`, the page asked for (`StartingIndex`, `RequestedCount`), no sort: the
  server's own order. The answer's DIDL-Lite gives each folder
  (`container`: its id, title and `childCount`) and each item (`item`: its
  title, `upnp:class` as audio, video, image or other, `dc:creator` or
  `upnp:artist`, `upnp:album`, `upnp:albumArtURI`, and its first resource
  offered over HTTP, `res` with `http-get` in its `protocolInfo`: the
  address, the type of the file and its `duration`). An item with no
  resource over HTTP is left out: no player here could play it. Addresses
  are made absolute against the server's.
- **Within the protocol's 5 s:** the server has 4.5 s for a page; a server
  that does not answer gives 1006, a folder it does not have (UPnP's error
  701) 1003.
- **Nothing is polled or kept.** When the module connects to a server it
  reads how many entries its top folder holds (`items`, read again when
  someone browses the top folder) and keeps nothing of the library; it
  subscribes to nothing. The server is `offline` when it says it leaves
  (`ssdp:byebye`) or does not answer when the module connects again.
- **Playing it** is the player's `play_url` with the item's address,
  sent by the core with the rights of whoever plays it. A player plays what
  its own formats allow: the server's original file, as it offers it first
  (a FLAC file to a player that takes no FLAC fails on that player).
- **A device that is both** a media player and a media server (a TV, Kodi,
  a Sonos speaker) is added as the player: its library is not offered.
- **In the web UI** a player that plays addresses has **Library** in its
  controls beside **Radio**, a chunk of its own loaded then: the home's
  libraries, a folder at a time with its entries ("Up one folder", "Show
  more" for the next 50), and a play button on each item. Pictures from the
  library are not shown.

## Adding a device

1. `setup.start` with `add` answers a progress step while the module asks
   the network: an SSDP `M-SEARCH` for `ZonePlayer:1`, `MediaRenderer:1`,
   `MediaServer:1`, `InternetGatewayDevice:1` and `InternetGatewayDevice:2`, sent twice to
   239.255.255.250:1900 from an ordinary port, and 3 seconds of listening.
   The description of each device that answers is read. If a Sonos speaker
   answered, the household's group layout is read once from it, to leave
   out the speakers that are part of others.
2. The next step arrives as `setup.updated`: a choice of the devices found
   (the device's own name; "Sonos speaker", "Media player", "Media server" or "Router", the
   model and the address; "already added"), "All N new ones" when more than
   one is new, and "Enter an address".
3. "Enter an address" gives a form for an IP address or a host name, or the
   address of a UPnP description (`http://…`). A host is asked with an
   `M-SEARCH` sent to it directly (port 1900), and when nothing answers,
   as a Sonos speaker (`http://<host>:1400/xml/device_description.xml`).
   The answer arrives as `setup.updated`: `done` when one device answered,
   a choice when several did, or the form again with what went wrong.
4. A device that is already added gets its new address.

A Sonos speaker's room (its `roomName`) goes to the core as the device's
`suggested_room` when it is added, so that it lands in the room of that
name; it also labels the speaker's part, as the name the speaker carries.
Other devices' parts are labelled with their `friendlyName`.

A choice is answered with `{"choice": "<id>"}` (or `"all"`, `"address"`),
the form with `{"address": "192.168.1.20"}`.

## The device

| Field | From the description |
|---|---|
| id | `sonos_` and the speaker's MAC address from its id (`RINCON_48A6B8C3D2E101400` gives `sonos_48a6b8c3d2e1`); otherwise `upnp_` and the UDN's letters and digits (`upnp_75802409bccb40e7a19c7f9a2e1c0b33`), the same across restarts and new addresses |
| identifiers | `vendor` `upnp:<UDN>`; for Sonos also `mac` |
| maker, model, model id | `manufacturer` (Sonos for a Sonos speaker), `modelName`, `modelNumber` |
| versions | Sonos: software `displayVersion` (the version the Sonos app shows), hardware `hardwareVersion`; others: `softwareVersion`, `hardwareVersion` where given |
| kind | `speaker`, `media_player` or `router`, from the device type |
| label of the main part | a Sonos speaker's `roomName`; otherwise `friendlyName` |

One part, `main`:

| Capability | Values | From the device |
|---|---|---|
| `media_playback` (feature `play_url` when the player has `SetAVTransportURI`) | state, title, artist, album, art | AVTransport's `TransportState`: `PLAYING` playing, `PAUSED_PLAYBACK` paused, `STOPPED` and `NO_MEDIA_PRESENT` stopped; `TRANSITIONING` gives no reading, the state it settles in follows. The track's DIDL-Lite metadata (`CurrentTrackMetaData`): `dc:title`, `dc:creator`, `upnp:album`, `upnp:albumArtURI`, made absolute against the device's address. On Sonos a radio station's `r:streamContent` ("Artist - Title") gives the title and artist, and the station's name (the metadata of what was given to play) is the title between songs. A value the device does not give is reported as no value |
| `volume` (value `muted` when the player has `GetMute` and `SetMute`) | volume, muted | RenderingControl's `Volume` and `Mute` of the `Master` channel; the volume from the device's own range (0–100 on Sonos, as its description says on others) as 0–100 % |
| `internet_connection` | state, external_address | the connection's `ConnectionStatus` (`Connected`; `Connecting`, `Authenticating` connecting; `PendingDisconnect`, `Disconnecting` disconnecting; `Disconnected`; `Unconfigured`) and `ExternalIPAddress` (none when empty or `0.0.0.0`). A DSL router that lists an IP and a PPP connection is read on the one that is connected |
| `data_rate` (when the router has WANCommonInterfaceConfig) | received, sent | `TotalBytesReceived` and `TotalBytesSent`, as described above |

A reading is sent when it changes. One that a command caused carries the
command's cause.

## Commands

| Command | Sent to the device | Confirmed by |
|---|---|---|
| `play` | `Play` (speed 1) | `TransportState` `PLAYING` |
| `pause` | `Pause`; `Stop` when the device says it cannot pause what it plays (its `CurrentTransportActions` lack `Pause`, as for a radio stream on Sonos) or has no `Pause` | `PAUSED_PLAYBACK` (or `STOPPED`) |
| `stop` | `Stop` | `STOPPED` |
| `next`, `previous` | `Next`, `Previous` | the device's answer: they have no state of their own |
| `play_url` | `SetAVTransportURI` with the address and DIDL-Lite metadata (an audio broadcast; the kind of audio guessed from the address's ending, `audio/mpeg` otherwise), then `Play` | `PLAYING` |
| `set_volume` | `SetVolume` on `Master`, in the device's range and steps | `Volume` at that value |
| `mute` | `SetMute` on `Master` | `Mute` at that value |

Every command is checked first: a command the device does not have (a
player without `Next`, a router asked to play) is refused with 1002;
arguments that are missing, of the wrong type, out of range, or an address
that is not `http://` or `https://` (at most 1,024 characters) with 1003; a
command whose deadline has passed with 1005; one for a device that cannot
be reached with 1006. A device that answers but does not report the new
state before the deadline gives `sent`; no answer gives `unknown`.

## In the web UI

The media controls show the state, the title and the artist, the album
below them, and, on a player with the feature `play_url`, a field for an
address to play and the home's radio stations
([online services](online.md#internet-radio)). The album art is not shown:
its address points at the speaker on the home network or at a service on
the internet, while the UI loads nothing but its own files, is reached over
HTTPS (where a browser blocks an `http` image) and from away (where the
home network's addresses cannot be reached). The address is still reported as the value `art`.

A router's tile shows its connection and the data received, and warns
when the router is disconnected; the device page shows both rates, in
kbit/s, Mbit/s or Gbit/s as they grow.

## Its file

`devices.json` in the module's data folder, format 1: for each device its
id and what it was when last seen: its family, UDN, the address of its
description, its own name, maker, model and versions, the addresses of the
services the module uses, a media player's volume range and the actions it
lacks, a router's connection services, a media server's ContentDirectory,
and what a receiver's control protocol showed (its zones, its inputs and
their names). It is written whole, through a
temporary file, when a device is added, removed, moves or changes. `backup`
copies it. A file that cannot be read leaves the module without devices,
its health `degraded` with the reason, and the file untouched.

## Health

`ok`; `failing` when the port for the devices' changes cannot be opened
(no change would arrive); `degraded` when the file cannot be read, or when
port 1900 cannot be shared (devices are then not followed to a new address
by their announcements; they are still tried again on their schedule).

## Options

| Option | Default | What it does |
|---|---|---|
| `--events-port <port>` | chosen by the system | the port of the server for the devices' changes |
| `--ssdp-port <port>` | 1900 | where announcements are heard; `0` hears none |
| `--discovery-ms <ms>` | 3000 | how long a search listens |
| `--ssdp-to <address:port>` | 239.255.255.250:1900 | where searches go (the tests point it at a fake) |
| `--counters-ms <ms>` | 15000 | how often a router's counters are read (the tests make it short) |
| `--denon-port <port>` | 23 | a Denon or Marantz receiver's control port (the tests point it at a fake) |

On Windows the system asks once whether HomeSM may receive connections on
private networks; without that, no device's changes arrive.

## Limits

| Limit | Value |
|---|---|
| Devices | 64 |
| Commands queued for one device | 16; waiting for the device to report their result, 16 more |
| Changes queued for one device | 16; one that finds the queue full is lost, and the gap in its sequence numbers brings a new subscription |
| Subscriptions | 256 in all; per device, one per service it reports, and one for a Sonos group's coordinator |
| The events server | 8 connections at once; a request head of 8 KiB, a body of 128 KiB, 5 s per request; 64 variables per change |
| A description, a service description | 128 KiB; 16 devices and 64 services in one |
| An action's answer | 256 KiB (a large Sonos household's group layout) |
| One HTTP request to a device | 3 s to connect, 6 s in all |
| An SSDP message | 4 KiB, 32 header lines, 512 characters per value |
| One search | 5 device types asked for; 128 answers kept; 32 descriptions read |
| A page of a media server's library | 100 entries, asked within 4.5 s; an answer of 256 KiB; entries without an id of at most 256 characters, or without an address over HTTP, left out |
| Announcements queued for the module | 64; more are dropped (devices repeat them) |
| Sonos speakers whose address is kept for groups | 256 |
| A title, artist or album | 256 characters; an album art address, 1,024 |
| An address to play | 1,024 characters, `http` or `https` |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| A receiver's control connection | one per receiver; 3 s to connect; a line of 256 bytes (a longer one is dropped); 64 lines waiting for the device's task (when full, the newest are dropped) and 64 commands waiting to be written, 60 ms apart; 32 inputs; 3 s of first answers |
| XML | elements nest at most 32 deep; no entity a document declares is expanded |

## How it is verified

| What | On what |
|---|---|
| SSDP: search messages, answers and announcements read (and refused when malformed, too long or of an unknown kind), a search collecting each answer once, a listener that hears announcements and not searches | unit tests in `homesm-modkit` (`ssdp.rs`), with a fake device on this machine |
| Descriptions of a Sonos One and a FRITZ!Box 7590 (written from their published structure), relative and `URLBase` addresses, service descriptions with actions and a volume range; SOAP envelopes, answers and UPnP faults; GENA property sets, routes that check the sender and the subscription, granted times; Sonos `LastChange` events with DIDL-Lite metadata, a radio station's stream content and name, a group member's coordinator, the group layout with a satellite; volume scales; data rates across a 32-bit wrap and after a restart; command checks | unit tests |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; the `add` flow finding two Sonos speakers in one group (a sub of theirs left out), a media player and a router, and adding all four; the readings each reports, the grouped speaker reporting its group; commands confirmed by the changes pushed (pause, volume, mute), acknowledged (next), sent to the group's coordinator (play), an address played (`SetAVTransportURI` then `Play`), the device's refusal (701), and every immediate refusal (1001, 1002, 1003, 1005); a router's pushed address change and its data rates across the counter's wrap; renewals, and a renewal the device no longer knows replaced by a new subscription; a change sent with an unknown token refused with 412; a device announcing a new address and followed there; `ssdp:byebye` and the return; backup; removal ending the device's subscriptions; a restart that connects from `devices.json` with the new address kept and without the room | `tests/e2e.rs`, against fake devices on local ports that answer SSDP, HTTP, SOAP and GENA as the UPnP specifications and Sonos's published behaviour describe |
| A Denon receiver: the control protocol's lines read (power, zones, volume in half steps and its minimum, mute, inputs, sound modes, inputs in use and renamed, a zone's settings that are not inputs) and written; the sound modes grouped; the module adding an AVR-X2800H found by SSDP, learning its zone 2 (and no zone 3), its three inputs in use with the renamed one, describing it again; its state read; an input, a sound mode (answered by the decoder's mode), the volume, zone 2's power and input and the main zone's power each confirmed by the receiver's answer; an option it does not have refused (1003); a change at the receiver pushed by itself | unit tests (`denon.rs`), and `tests/e2e.rs` against a fake receiver that answers its control port as Denon's protocol describes and its UPnP renderer as above |
| A media server: DIDL-Lite pages read (folders with their counts, tracks with their first resource over HTTP, its type and duration, an album's art made absolute, a video, an item offered only over RTSP left out, a broken page); the module adding a MiniDLNA server found by SSDP as a `media_server`, its top folder's count as `items`, `library.browse` of the top folder, a folder, an album in two pages and an empty folder, a folder the server does not have (701, then 1003), a part or a device that is no library (1001), a command refused (1002) | unit tests (`library.rs`), and `tests/e2e.rs` against a fake server that answers ContentDirectory's `Browse` as the UPnP ContentDirectory specification describes |

Not verified: it has not run against a real Sonos speaker, media player,
media server, Denon or Marantz receiver, or router. A read-only look from
a PC (multicast `M-SEARCH` for
`ssdp:all` and the four types above on its wired network, a unicast
`M-SEARCH` to its router, and Windows' own UPnP device finder) got no
answer from any device. Multicast on a real network, the way real devices
time their first events, a real Sonos household's group layout, and
routers' real counters are therefore checked only against the fakes.

## What it does not cover

- Sonos group changes (joining, leaving), the group's volume, the queue,
  favourites, alarms, the sleep timer, bass, treble, loudness and the TV
  input of soundbars; Sonos's own cloud API.
- Seeking, the position in a track, shuffle and repeat; switching a
  player on or off (a UPnP renderer has no such action; a TV that is off
  is `offline`), except a Denon or Marantz receiver.
- Of a media server: searching its library (ContentDirectory's `Search`), its sort orders, the other resources of an item (a smaller or transcoded copy), its pictures shown, its subscriptions (a library that changes is seen when it is browsed again), and the library of a device that is also a player.
- Of a receiver: its tone controls, channel levels, dialogue and
  dynamics settings, the tuner's stations, the sleep timer, quick select,
  zone 4, the maker's HEOS control protocol (port 1255), and Denon's and
  Marantz's older receivers that have no network.
- A player that refuses event subscriptions shows what was read when it
  was connected, until it is connected again.
- Port mappings, which the module neither lists nor makes; a router's
  packet counters and its uptime.
- IPv6, and more than one home network: searches go out on the interface
  the system chooses for multicast and on the default route's (the home
  network's where a VPN or a virtual adapter would take the system's
  choice), not on every interface.
