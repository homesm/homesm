# The Broadlink module

The module `broadlink` connects Broadlink's universal remotes on the home
network: the RM4 pro, RM4 mini, RM4C, RM mini 3, RM pro and RM pro+, RM2
and the others of the RM family that speak the same local protocol. They
learn the buttons of infrared remotes and, on the radio models, of 433 and
315 MHz radio remotes, and send them; the remote-controlled things become
devices with one part per learned button, as the hub module's do. The
remotes that measure report their temperature and humidity. It is a role
of the HomeSM executable (`homesm module broadlink`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and four set-up flows: `add` ("Add a Broadlink remote"), `learn`
("Learn a button"), `forget` ("Forget a learned button") and `reconnect`
("Reconnect a Broadlink remote"). It connects `lan` and `infrared`; its
brand is Broadlink.

## Where it belongs

Broadlink's remotes are network devices with one protocol of their own: a
small integration for the local network, built into HomeSM's program and run
as a process of its own, by the rules of
[architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives).
It is a module of its own because no other module speaks the protocol. It
keeps its buttons in the hub module's form ([below](#codes-and-the-hubs-form)),
and compiles the hub module's infrared codes (`crates/homesm-hub/src/codes.rs`)
from that module's own file, so that both decode and build a button the
same way.

## The remotes

A remote is known by the type code it gives in its answer to the hello;
the table of codes is python-broadlink's (MIT licence).

| Remotes | Requests framed as | Learns and sends | Measures |
|---|---|---|---|
| RM4 pro, RM4C pro | RM4 | infrared, 433 and 315 MHz radio | temperature and humidity with the HTS2 cable sensor plugged in |
| RM4 mini, RM4C mini, RM4 TV mate, RM4C mate, RM4S | RM4 | infrared | temperature and humidity with the HTS2 cable sensor, on the models with its port |
| RM mini 3 on its newer firmware | RM4 | infrared | nothing |
| RM mini 3 on its first firmware, RM mini | RM | infrared | nothing |
| RM pro, RM pro+, RM2, RM plus, RM home | RM | infrared, 433 and 315 MHz radio | temperature, its own thermometer |

Other Broadlink devices (plugs, the A1 sensor, lights, curtain motors)
answer the hello too; the search counts them and does not list them.

## How it talks to a remote

UDP, to port 80 of the remote, as python-broadlink (MIT licence) describes
the protocol:

- **The hello:** 48 bytes with command 6 at 0x26, the time (UTC) and the
  checksum. Broadcast to 255.255.255.255 it is heard by every Broadlink on
  the network; sent to one address, by that one. A remote answers with its
  type code (0x34, 16 bits), its MAC address (0x3a, six bytes in reverse),
  the name it was given in Broadlink's app (from 0x40) and whether it is
  locked there (0x7f).
- **A command packet:** a 56-byte header (a fixed magic, the checksum of
  the whole packet at 0x20, the type code, the command at 0x26, a packet
  counter that starts at random and always has its high bit set, the MAC
  address in reverse, the session id at 0x30, the checksum of the plain
  payload at 0x34), then the payload encrypted with AES-128 in CBC mode
  from Broadlink's fixed IV, padded with zeros to whole blocks. A
  checksum adds the bytes up from 0xbeaf, in 16 bits. An answer's error
  code is at 0x22; its payload, decrypted, after the header.
- **Signing in:** command 0x65, encrypted with Broadlink's well-known
  default key; the answer gives the session's id and key, which every
  later packet (0x6a) uses. A session is made anew whenever the module
  starts or the remote ended it: a request refused with -7 (the key
  expired), -2 (logged out) or -1 is signed in again once and asked again;
  the remote refused it, so it did nothing.
- **The remotes' requests** travel inside command 0x6a: a 32-bit request
  code and its data, and in the RM4 family a 16-bit length before them;
  an answer's data follows the request code (in the RM4 family within the
  length it gives). The firmware's version is asked outside this framing
  (one byte, 0x68).

| Request | What it does |
|---|---|
| 0x01 | the remote's state; an RM pro's first two bytes are its temperature |
| 0x02 | sends a code |
| 0x03 | learns an infrared button |
| 0x04 | the code learned; error -10 (or -5) while there is none |
| 0x19 | radio: looks across the bands for a button held down (the sweep) |
| 0x1a | radio: whether the sweep found it, and its frequency in kHz |
| 0x1b | radio: learns the button on that frequency |
| 0x1e | radio: ends a sweep |
| 0x24 | RM4 family: the cable sensor's temperature and humidity |

- **Asked again:** a request without an answer after 1 s is asked again,
  three times in all. A code to send is asked once, as a code asked twice
  would press the button twice; its answer is awaited 1 s longer than the
  code lasts. An answer that arrives late for an earlier request is
  dropped before the next one is asked.

## Read every 60 seconds

A Broadlink pushes nothing: it has no subscription and no event. So each
remote is read on an exact timer, every 60 seconds counted from when the
read was due:

- **The heartbeat** goes first: a 48-byte packet with command 1, which
  gets no answer. Broadlink's firmware from v53 restarts when it cannot
  reach Broadlink's cloud unless it hears one at least every two minutes;
  a home that keeps its remotes off the internet relies on it.
- **One read:** an RM4's cable sensor (0x24), any other remote's state
  (0x01, with an RM pro's temperature). A room's temperature and humidity
  change over minutes, and what acts on them (heating, a fan, a
  dehumidifier) works over minutes; one read a minute is two packets of
  about a hundred bytes. The same read tells whether the remote answers.
- **Offline** after two failed reads in a row, its values `unavailable`
  and the devices it sends `offline` with it; a failed read is tried
  again after 5 seconds, then every 60.
- **Found again by its MAC address:** after three failed reads in a row,
  and after every 20 more, the module asks the network with the hello (at
  most every 5 minutes) and follows a remote that answers with the same
  MAC address at a new address. Every search does the same: "Add a
  Broadlink remote" and "Reconnect a Broadlink remote" too.

## A remote locked in the Broadlink app

Broadlink's app has "Lock device" in a remote's properties. A locked
remote refuses to be signed in to by anything but the app (error -1), so
the module cannot control it:

- **While adding:** the search lists it with "locked in the Broadlink
  app"; choosing it, or typing its address, ends with "The remote is
  locked": "In the app, open the device, tap ⋯ at the top right, scroll
  down and turn off “Lock device”; then try again."
- **Locked after it was added:** the next time the module signs in (the
  remote restarted, or ended the session) it is refused. It is `offline`, with the devices it sends; the module's health is
  `degraded` and says which remote and the same steps; its buttons are
  refused (1006, "locked in the Broadlink app"). Once it is unlocked, the
  next read signs in again and everything is back, with nothing to do in
  HomeSM.

The module never locks or unlocks a remote, nor changes its name.

## Adding a remote

A remote that is not on the Wi-Fi yet is set up in Broadlink's own app
first (BroadLink), on the same network as this machine; then it is found
here.

1. `setup.start` with `add` answers a progress step while the module asks
   the network: the hello broadcast once a second, and answers heard for
   3 seconds.
2. The next step arrives as `setup.updated`: a choice of the remotes that
   answered (the name given in the app, else the model; the model and the
   address; "already added"; "locked in the Broadlink app"), each entry's
   id the remote's device id, and "Enter an address". With none: "No
   Broadlink remote answered on this network. A remote that is not on the
   Wi-Fi yet is set up in Broadlink's own app first, on this network;
   then search again." Other Broadlink devices that answered are counted.
3. "Enter an address" gives a form for its IP address or host name (with
   `:port` for another port than the module's), which is asked with the
   hello.
4. The module signs in to it and reads its firmware's version. The
   outcome arrives as `setup.updated`: `done` ("Added Garage (RM4 pro)",
   with what it learns and what it measures), or `error` in plain words:
   nothing answered at the address, a Broadlink that is not one of the RM
   remotes, a locked remote. A remote already added gets its new address.

## Learning a button

"Learn a button" is the hub module's conversation:

1. **Which remote:** one learned before, shown with its buttons and the
   Broadlink that sends it ("TV: Power, Volume up", "2 buttons, through
   the RM mini 3"), or "Something new". For a new one: what it controls
   (TV, air conditioner, fan, light, speaker or sound system, media player
   or TV box, blind, curtain or shutter, garage door, gate, something
   else), which becomes its declared kind; its name ("Living room TV");
   which Broadlink sends it, when there are several; and, when that one
   has radio, how its remote sends: infrared, or radio at 433 or 315 MHz.
2. **Which button:** its label as the remote shows it ("Power"), and,
   instead of pressing it, its code if the person has one: a Pronto code
   (the raw form, beginning `0000`) for infrared, or a Broadlink code in
   base64 (as other programs keep them; `Jg…` for infrared, `sg…` for
   433 MHz).
3. **Press it:**
   - **Infrared:** the remote is told to learn (0x03) and asked every
     second (0x04) for at most 30 s: "Press Power on the remote. Point the
     remote at the RM mini 3, from a metre or so, and press the button
     once."
   - **Radio:** first the sweep (0x19): "Hold Open down on the remote",
     near the Broadlink, while it looks for the remote's frequency; it is
     asked every second (0x1a) for at most 30 s. Once found: "Found it at 433.92
     MHz. Let go of the button, then press it once, briefly"; a second
     later the remote learns on that frequency (0x1b) and is asked every
     second (0x04) for at most 30 s more. A sweep that finds nothing is
     ended (0x1e).
   - A press too short to be a button, or a learned infrared code longer
     than 1,024 timings, is asked for again. Nothing within the time ends
     with what to try ("In 30 seconds the RM mini 3 heard no press. Point
     the remote at it, from closer, and try again."), and the conversation
     goes back to the button.
4. **Learned:** what it is ("It is an NEC code (address 4, command 8).",
   "It is a 433.92 MHz radio code of 150 timings; it is sent as it was
   learned."), then learn another button, send it once to try, or done.

These polls are the only requests made more often than the timer, and
only while a person waits for a button. One conversation learns with a
Broadlink at a time; a new one takes it over, and the other is told.

The module keeps no names, so its conversations show a learned remote by
what it controls and its buttons' labels as learned; the name given in
HomeSM is shown everywhere else. "Forget a learned button" removes one
button, or a whole remote-controlled device; a device whose last button
goes is removed. A button's name is changed in HomeSM, as any part's.

## Reconnecting a remote

The `reconnect` conversation, for a Broadlink or a device it sends: a
progress step while the module asks the network for the Broadlink by its
MAC address (the search's hello, and its last address), then signs in
where it answers. Back, it ends with `done` and the device it was started
for ("The RM mini 3 is back. It answers at 192.168.1.41."); not found, or
refused because it is locked, it asks "Search again" or "Stop". "Stop"
leaves it as it is, and the module goes on reading it by itself.

## The devices

Each Broadlink remote:

| Field | Value |
|---|---|
| id | `broadlink_` and its MAC address's 12 hexadecimal digits: `broadlink_34ea34c43f31`, the same across restarts and new addresses |
| identifier | `mac`, `34:ea:34:c4:3f:31` |
| maker, model | Broadlink, the model of the table above ("RM4 pro") |
| model id | its type code: `0x6026` |
| versions | software: the firmware's version ("52") |
| kind | `other` |
| availability | `online` while it answers and lets the module sign in, else `offline` |

| Part | Capabilities | From |
|---|---|---|
| `main`, labelled with the name given in Broadlink's app | `network_link`: medium `wifi`, address | the address it answers at |
| `sensor`, kind `climate_sensor`, once it has shown a value | `temperature_measurement`; `humidity_measurement` on an RM4 | the read every 60 s ([below](#temperature-and-humidity)) |

Each remote-controlled thing, as the hub module's:

| Field | Value |
|---|---|
| id | `rc_` and 8 random characters |
| identifiers | `vendor`: `broadlink:<id>` |
| model | Infrared remote, or Radio remote |
| kind | what the person said it is |
| via | the Broadlink that sends it |
| suggested name | the name given while learning, sent until the module restarts and never written: names belong to the core |
| availability | its Broadlink's: `online` while that one can be used, else `offline`; `offline` too once that Broadlink was removed, until it is added again (it is the same one by its MAC address) |
| parts | one per button: id `b_` and 6 random characters, the label given when it was learned, capability `infrared` for an infrared button and `radio_button` for a radio one |

`radio_button` is the radio remote's counterpart of `infrared`: the same
command, `send` with `repeat`, for a remote whose buttons go out at 433 or
315 MHz (a gate's, a blind's, a ceiling fan's), which `infrared`'s meaning
does not cover.

## Temperature and humidity

- **An RM4's cable sensor** (0x24): the temperature's whole degrees and
  hundredths (both signed), then the humidity's. All four 0 is no sensor:
  the `sensor` part appears with the first value, and once there, a
  sensor unplugged makes its values `unavailable`. A remote that does not
  know the request (error -4: an RM4C without the port) is read with 0x01.
- **An RM pro's thermometer:** the first two bytes of its state, whole
  degrees and tenths.
- **-7 °C:** some remotes now and then say exactly -7 °C. Such a reading
  more than 3 degrees from the one before, or with none before it, is
  passed over.

The part is remembered in the module's file, so a remote is described the
same while it cannot be reached and after a restart.

## Commands

| Command | What goes out |
|---|---|
| `infrared` `send` (`repeat`: presses, 1 to 20, 1 unless given) | the button's frame, built from the decoded code with the protocol's own timings or the learned timings, with the silence after each frame (each starts 110 ms after the last, RC-5 and RC-6 114 ms; Sony three frames a press, 45 ms apart, as Sony devices want), the frames in the code's repeat count: one packet |
| `radio_button` `send` (`repeat` the same) | the radio code as learned, its type byte and timings, its learned repeat count multiplied by the presses |

Codes go out one after another, at most 16 waiting per Broadlink. The
outcome is `sent` once the Broadlink took the code, with "The RM4 pro sent
Power by infrared; infrared gives no answer, so it is not confirmed." (or
"by 433.92 MHz radio; a radio remote's signal gives no answer"); `unknown`
when it did not answer ("it is not known whether it sent Power"); `failed`
with the Broadlink's error. A command for a button the module does not
have is refused (1001), another command or a capability that is not the
button's (1002), a `repeat` out of range (1003), a deadline already passed
(1005), every command while its Broadlink does not answer or is locked or
was removed (1006), and one more while 16 wait (1004). The Broadlink
itself takes no commands (1002).

A Broadlink never says what it hears outside learning, so its buttons have
no `received` events: a rule cannot start from a remote's press through
it.

## Codes and the hub's form

A Broadlink code is a type byte (0x26 for infrared; 0xb2 for 433 MHz and
0xd7 for 315 MHz radio, and 0xb1 and 0xb4, which radio models also give for
learned codes), a repeat count (0: once, 1: twice …), the length of what
follows (16 bits), and the durations of the signal's on and off in turn,
each in units of 2^-15 s (30.52 µs): one byte, or 0 and two bytes for 256
units or more. A learned infrared code ends with an off of about 102 ms.

The module keeps every button in the hub module's form: durations in
microseconds, with the common infrared protocols (NEC, Samsung, Sony,
RC-5, RC-6) decoded from them by the hub's own code. The two convert both
ways, and losslessly, as microseconds are finer than Broadlink's units:

- **Learned:** the Broadlink's code becomes the hub's frame (its last
  silence dropped); a decoded code keeps its first frame, as the hub's
  receiver does.
- **Sent:** the hub's frame becomes a Broadlink code, the silence after
  each frame and the repeats added as above.

So a button is kept the same way whichever module learned it: a hub's
button converts to a Broadlink code, and a Broadlink's infrared button to
the hub's frame. A Pronto code's carrier is kept as the hub keeps it; a Broadlink sends
infrared at its own 38 kHz.

## Compared with the hub's own infrared

| | An SMHUB's infrared (the hub module) | A Broadlink |
|---|---|---|
| Where it sends from | the hub | each Broadlink, one per room if there are several |
| Radio remotes (433, 315 MHz) | no | the RM pro family and the RM4 pro |
| Learning | the hub's receiver reads raw timings | the Broadlink learns and gives the code |
| A remote's presses seen (`received` events) | yes, every press of a learned button | no: only while learning |
| Buttons kept as | timings in microseconds, with the common protocols decoded | the same, beside its Broadlink and, for radio, its type and frequency |
| Measures | nothing | temperature, and humidity with an RM4's cable sensor |
| Reached | the kernel's LIRC devices, on the hub | UDP on the home network, read every 60 s |

## Its files

Both in the data folder, format 1, written whole through a temporary file
and a rename:

- `devices.json`: each Broadlink added: its id, MAC address, address, type
  code, and what it was when last read (the name given in the app, its
  firmware's version, whether it has shown a temperature and a humidity).
- `buttons.json`: the remote-controlled devices in the hub module's shape
  (`infrared.json`): per device its id, kind and buttons (id, label, the
  decoded code if any, the timings in microseconds, the carrier), and
  beside them the Broadlink that sends it, whether its remote is infrared
  or radio, and for a radio button the code's type, its repeat count and
  the frequency the sweep found.

Neither holds a name a person gave, nor a secret: a session's key is made
anew at each sign-in. `backup` copies both. A file that cannot be read
leaves the module without what it holds, its health `degraded` with the
reason, nothing written and nothing learned until it is fixed or removed.

## Health

`ok`; `degraded` with every problem in the detail: a file that cannot be
read, and each Broadlink locked in the Broadlink app, with the steps that
unlock it.

## Options

| Option | Default | What it does |
|---|---|---|
| `--port <n>` | 80 | the remotes' port, for an address typed in without one and for the search |
| `--search <address:port>,…` | `255.255.255.255:<port>` | where the search's hello goes (the tests give their fakes' addresses) |
| `--discovery-ms`, `--interval-ms`, `--answer-ms`, `--learn-ms`, `--poll-ms`, `--lost-ms` | 3,000; 60,000; 1,000; 30,000; 1,000; 300,000 | how long a search listens, how often a remote is read, the wait for one answer, how long learning waits, how often it asks, how often a remote that stopped answering is looked for (shorter in the tests) |

## Limits

| Limit | Value |
|---|---|
| Broadlink remotes | 32 |
| Remote-controlled devices | 64 |
| Buttons per device | 100 |
| Timings in a learned infrared code | 1,024 (a press of up to 2,048 is read) |
| Timings in a learned radio code | 2,048 |
| A code given as text; a button's label; a name; an address | 8,000; 30; 60; 253 characters |
| An answer from a remote | 4 KiB; a longer one fails its checksum |
| A request | asked 3 times, 1 s apart; a code to send once |
| Codes waiting to be sent, per Broadlink | 16 |
| Other messages waiting for a Broadlink's task; notes from the tasks and searches | 8; 64 |
| A command's deadline | as given, at most 10 minutes |
| Learning | one conversation per Broadlink at a time; 30 s for a press, 30 s for the sweep and 30 s more for the radio packet, asked once a second |
| Remotes found in one search | 64 |
| A search | 3 s, the hello every second |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Reading a remote | every 60 s with the heartbeat; 5 s after a failure; offline after 2 failures |
| Looking for a remote that stopped answering | after 3 failed reads and every 20 more, at most every 5 minutes |

## How it is verified

| What | On what |
|---|---|
| Checksums from 0xbeaf; AES-128-CBC against a vector made with Node.js's own AES (OpenSSL) and Broadlink's key and IV; the hello and its answer (type, reversed MAC, name, lock); a command packet's header, both checksums and its encrypted payload; the sign-in's answer; refusals and damaged answers; both families' framing of requests and answers; the firmware's answer | unit tests (`packet.rs`) |
| Broadlink's units and back for every value; long durations in three bytes; codes damaged or of another type refused; a Samsung TV's button as an RM learned it, recorded in an open-source Broadlink integration's tests (Apache-2.0), read as the hub's frame and decoded (Samsung, address 7, command 153); the hub's NEC and Sony frames as Broadlink codes with their silence and repeats, and back; a Pronto RC-5 code as a Broadlink code; radio codes told by their type and rebuilt byte for byte; the hub's own decoding tests, run here too | unit tests (`code.rs`, `codes.rs`) |
| The type codes; the cable sensor and the thermometer read, below zero, without the sensor; the -7 °C reading; the devices described with the catalogue's capabilities and kinds; the files; the options | unit tests |
| The whole module as the core sees it, against a fake RM4 pro (RM4 framing, radio, cable sensor), a fake RM mini 3 (RM framing) and a fake locked RM mini 3, on local UDP ports, written from the protocol: the search listing all three (the locked one marked), the RM4 pro added from it and the RM mini 3 by address, the locked one refused with the steps; the cable sensor's part appearing with its first values, read again on the timer, unplugged (unavailable), the heartbeat sent; an infrared button learned (NEC), tried and sent twice by a command (the code the fake received decoded), the refusals; buttons given as a Pronto code and as a Broadlink code, a radio code refused for an infrared remote, a label already used; a radio button learned with the sweep (sweep, its check, the packet on 433.92 MHz) and sent as it was learned; a button forgotten; the RM4 pro restarted and locked in the app (offline, its gate offline, the health naming it, its button refused) and unlocked (back by itself); the RM mini 3 gone (offline with its TV, a command refused) and found again by its MAC address at another port, then the `reconnect` conversation; a restart with everything kept (the sensor part, the buttons, no names), removal and backup; learning that hears nothing within its time | `tests/e2e.rs` |

It has not run against a real Broadlink: none was on the development
network. Not verified: a real remote's answers (the lengths and padding of
its state and of a learned code, whether every firmware echoes the packet
counter, the RM4C mini's answer to 0x24), the sweep's frequency on the RM
pro family's firmware, how long a remote takes to answer a long code,
codes longer than one datagram of the network, the heartbeat's effect on
firmware cut off from the cloud, and the 433 and 315 MHz type bytes 0xb1
and 0xb4 on real learned codes.

## What it does not cover

- Broadlink's other devices: the SP plugs, the A1 and A2 sensors, the MP1
  power strip, the LB lights, the S3 hub, curtain motors and thermostats
  that speak the same protocol.
- Putting a remote on the Wi-Fi (Broadlink's access-point set-up), locking
  or unlocking it, and its name: Broadlink's app does those.
- Remotes of newer types than the table (the RM5 plus among them), whose
  framing is not known.
- A remote's presses outside learning: a Broadlink does not report them.
- Moving a remote-controlled device between this module and the hub's
  infrared: their buttons convert, but no conversation carries them over.
- Broadlink's cloud, its scenes and its timers.
