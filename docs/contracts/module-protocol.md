# The module protocol

How the core and a device module talk. Version 1. The machine-readable
definition is [`contracts/schemas/module-protocol.schema.json`](../../contracts/schemas/module-protocol.schema.json);
examples are in [`contracts/examples/module-messages/`](../../contracts/examples/module-messages/).

A module connects one kind of device or service to HomeSM: a radio protocol
(Zigbee), a brand's network protocol (WLED), a bridge. It runs as its own
process. It speaks only this protocol to the core, and the core speaks only
this protocol to every module.

## Transport

- **JSON-RPC 2.0 over a WebSocket.** One connection per module.
- **On one machine:** the module listens on a Unix socket,
  `<runtime dir>/modules/<module id>.sock`, and the core connects to it. The
  socket's file permissions and the connecting process's user id are the
  authentication: only the core's user may connect. A developer module's
  socket is in a folder of its own, `<runtime dir>/developer/`
  ([below](#a-developer-module)). A module replaces a socket left at its
  path when it starts, and takes its own away when it stops in order (the
  kit's listener does both): a module that stopped leaves no socket, and
  one that crashed leaves one at which nothing answers.
- **Between machines** (designed, not built): the same messages travel
  inside a link between them
  ([architecture](../architecture.md#more-than-one-machine)).
- **Text frames, UTF-8 JSON, one message per frame.** A frame is at most
  1 MiB. Byte streams (camera video, audio, firmware images) never travel in
  this protocol; they get a channel of their own. A still picture is served
  by the module that took it, over HTTP on this machine
  ([Pictures](#pictures)), and so is a speech clip by the module whose voice
  made it ([Speech clips](#speech-clips)).

## Who asks whom

The core sends **requests**; the module answers each with a **response** and
sends **notifications** on its own: value changes, events, inventory changes,
operation progress.

| Request (core → module) | Answer | What it does |
|---|---|---|
| `hello` | protocol version, the module's id, name, version, what it offers, its set-up conversations, how its devices connect and the names people look for | first message on every connection |
| `health` | `starting`, `ok`, `degraded` or `failing`, with its networks | asked at start and whenever the core wants it; `health.changed` reports changes |
| `inventory.snapshot` | every device with its parts and capabilities, and a cursor | |
| `values.snapshot` | the last reading of every value, and a cursor | optionally for some devices only |
| `subscribe` | empty | starts the notifications, from a cursor if the core has one |
| `command` | `accepted` | sends a command to a device; the outcome follows as `operation.updated` |
| `operation.start` | `accepted` | long work: a pairing window, an interview, a firmware update, diagnostics |
| `operation.cancel` | empty | |
| `setup.start`, `setup.step` | a set-up step | a conversation of steps for joining a network, entering a key, pairing, bringing back a device that does not answer ([below](#reconnecting-a-device)); in a building, with `possession` ([below](#who-holds-the-device)) |
| `device.remove` | empty | removes a device from its network |
| `device.refresh` | empty | reads one device's values again, once, when it is back after it could not be reached, or when a person asks (a calendar's "Sync now"); only to a module that offers `refresh` ([below](#a-device-that-is-back)) |
| `device.replaced` | empty | one of the module's devices takes the place of another of its devices; only to a module that offers `replace` ([below](#a-device-replaced-by-another)) |
| `firmware.check` | `accepted` | looks for firmware updates for one device or all of them; only to a module that offers `firmware` ([below](#firmware-updates)) |
| `library.browse` | a page of a folder | one page of a folder of a media library, for a screen that browses it; only to a module that offers `library` ([below](#media-libraries)) |
| `weather.forecast` | the forecast's steps over a span | the weather at a point over at most 10 days, for an event's place and time; only to a module that offers `forecast` ([below](#the-weather-at-a-place)) |
| `calendar.range` | a page of occurrences, or per-day counts | one calendar's occurrences in a range, or one event whole; only to a module that offers `calendar` ([below](#calendars)) |
| `calendar.watch` | empty | a person looks at these calendars: they are read more often for a while; only to a module that offers `calendar` |
| `calendar.configure` | empty | a calendar's interval between reads and whether it is written; only to a module that offers `calendar` |
| `calendar.handover` | the calendars it hands over, or empty | what a module's calendars need for another to keep them, or that it forgets them; only to a module that offers `calendar_handover` ([below](#calendars-handed-over)) |
| `calendar.adopt` | each calendar's new device | to `calsync`: the calendars another module handed over |
| `backup` | the files written, with sizes and hashes | the module writes a consistent copy of its data into a folder the host gives it, never its `private/` folder ([below](#what-a-module-must-also-do)) |
| `shutdown` | empty | the module saves what it must and exits |

| Notification (module → core) | Carries |
|---|---|
| `values.changed` | up to 500 readings: value, time, quality, and the cause when known |
| `events` | up to 100 events: a button press, a doorbell; and the cause when known |
| `calendar.horizon` | what the core's index holds of one calendar: occurrences added, changed and removed ([below](#calendars)) |
| `calendar.state` | how one calendar stands with its account: its state, when it was read, what the account allows |
| `inventory.changed` | devices added, updated, removed |
| `operation.updated` | an operation's state, progress, outcome and evidence |
| `setup.updated` | the next step of a set-up conversation that changed by itself (progress) |
| `gap` | changes were lost; the core asks for new snapshots |
| `health.changed` | a new health state |

## A connection, start to end

1. The core connects and sends `hello` with the protocol versions it speaks,
   the catalogue version it knows and the values of later releases it reads
   (`reads`). The module answers with the version it
   chose. If there is none in common, the module answers with error 1006 and
   the core reports the module as incompatible.
2. The core asks `values.snapshot`, then `inventory.snapshot`, then
   `subscribe` from the cursor of the values. A device may join or go between
   the two answers: whatever changed after the values' cursor is sent again.
3. From then on the module sends notifications. Each carries the cursor after
   it, so the core always knows where it is.
4. **A module that says nothing is asked whether it is there.** The core
   sends a WebSocket ping to a module it has heard nothing from for 60 s,
   and a second one when nothing comes within 30 s; any frame is an answer.
   A module that says nothing for 30 s after the second is frozen: the core
   ends the connection, and what follows is what follows a crash; a module
   the core did not start is connected to again, never ended. The same holds
   for a module that does not take a message of the core within 30 s.
   The module kit answers a ping by itself, as a WebSocket library does
   while its connection is read.
5. On `shutdown`, or when the connection drops, everything stops. The core
   reconnects with growing pauses; the module host restarts a module that
   exited or froze (architecture.md, "What the host gives a module, and what
   it watches").

## Devices, parts, capabilities

A device has a stable id within its module, one or more identifiers (a Zigbee
IEEE address, a MAC address), a maker, a model, versions, an availability, and
one or more **parts**. A part has capabilities from the shared catalogue
([capabilities](capabilities.md)), with the features it supports and its own
limits (a lamp that goes from 2,200 K to 4,000 K). A camera part whose
stills cost more than a request on the home's own network says how often
one may be taken while someone looks: `still_every_s` beside its feature
`snapshot`, in seconds, 10 to 3,600 (a camera behind its maker's cloud: 60;
left out: 10; [Pictures](#pictures)).

- **The declared kind** comes from the device when it says what it is (a
  Matter device type, a model in a device description). A module never
  guesses a kind from capabilities; if it does not know, it leaves `kind` out
  and the core asks the person.
- **Names, rooms and rights belong to the core.** A module never stores them.
  A name or a room the person gives in a module's set-up conversation goes
  to the core once, as the device's `suggested_name` or `suggested_room`; the
  core uses it when the device first appears. Labels a device itself carries
  (its buttons', its outputs') are the part's `label`, which the person can
  override in the core.
- **A service, not a thing in the home** (a weather forecast, energy
  prices, an AI model, a message channel, an export of values, a speed
  test) says so with `service: true`. It stands in no room: the core puts
  it in the whole home when it first appears, and never asks the person for
  a room ([API](api.md#where-a-new-device-goes)).
- **A new device's name** in the core is its `suggested_name`, else the
  name the device carries (a part's `label`), else its `model`. When
  another device of the home has that name already, the core appends
  " 2", " 3" … to it, the first keeping it plain ("TRETAKT smart plug",
  "TRETAKT smart plug 2"), shortening it so that it stays within 60
  characters. So `model` is the product as people know it ("TRETAKT smart
  plug"), and `model_id` the maker's code for it ("E22x4").
- **Device ids are stable** across restarts of the module and across a move to
  another machine.
- **A component with a firmware or an availability of its own**, such as
  each radio chip of a gateway, is a device of its own that names the
  device it is built into: `part_of`, the id of a device of the same
  module. The core keeps it in that device's home and room and shows it as
  a part of that device ([API](api.md#a-device-built-into-another)). `via`
  says only that a device is reached through another, as a light through
  its bridge; such a device has a room of its own.
- **The network a device is on** is its `network`: the id of one of the
  module's networks ([Networks](#networks)). A device that leaves it out is
  on its module's network when the module has exactly one network of a kind,
  and on none otherwise (a Wi-Fi device, a service).
- **A device reached at home** by a module whose devices otherwise get what
  they report from the internet (a value read from an address on the home
  network) says `local: true`: a rule that uses it does not need the
  internet ([rules](rules.md#where-it-runs-what-it-needs)).
- **Joining and leaving** are two instants of a device on a network:
  `joined_at`, when it last joined it or joined it again, and `left_at`,
  when it left it (it announced leaving, as a Zigbee device does, or was
  told to). `left_at` is left out while the device is on its network, and
  again once it joins it again. A module sends both in its inventory
  updates as they change; a device that left is `offline` too. A module
  that does not know them leaves them out.

## Reconnecting a device

A device that does not answer (it is offline, or it left its network) is
brought back by one conversation, the same for every kind of device: the
module's set-up conversation with the purpose `reconnect`. The core starts
it for one device when a person asks ([API](api.md#reconnecting-a-device)),
with `setup.start`'s `device`, the device's id within the module, and the
UI shows its steps as it shows any conversation's.

- **Offering it.** A module lists the conversation in `hello`'s `setup`
  with `purpose` `reconnect`: for every one of its devices, or, with
  `networks`, for the devices on those of its networks. It answers
  `setup.start` with 1002 for a device it cannot bring back, 1001 for one it
  does not know, and an `error` step when no `device` is given. Where no
  conversation applies, the UI shows a checklist instead (power, batteries,
  distance, the Wi-Fi) and "Search again" where the module adds devices,
  but not for a device that is `none` (below).
- **A device says more where it needs to.** A device of the inventory may
  carry `reconnect`: `needed` when the module holds it back, sending
  nothing with its sign-in, until a person has been through the
  conversation (something about how it is reached changed, and the person
  decides); `none` when the conversation does not apply to it (it has no
  address of its own to look for). Left out, the listed conversation
  applies as for any device that does not answer. A device that is
  `needed` is shown as waiting for the person, with Reconnect and no
  checklist; one that is `none` gets the checklist, and neither Reconnect
  nor "Search again", which would add the device a second time. The
  module sends the device again in `inventory.changed` when it changes.
- **The steps** are the usual ones: `progress` while the module waits for
  the device, saying what the person does, for the device's model when the
  module knows it (switch it off and on again, the steps that reset it); a
  `choice` when a wait ends without it ("Open again", "Stop"); a `qr` or a
  `table` where they help. Each way of connecting waits its own way:

| Connects | What the module does |
|---|---|
| `zigbee` (`thread` and `zwave` alike) | opens pairing on the device's network for at most 254 s, Zigbee's longest permit to join, says how the model is reset, and waits for the same device, by its IEEE address, to join again |
| `lan` | searches the home network for the device by its hardware address, which finds it at a new IP address too |
| `bluetooth` | listens for the device's address through every adapter and proxy |
| `service` | signs in to the service again, or asks for what changed there |

- **One window at a time.** A wait lasts at most 4 minutes. When it ends
  without the device, the module asks; the person opens the next window
  ("Open again"), never the module by itself.
- **The device comes back as itself:** with the same id within the module
  (a Zigbee device its IEEE address, a Wi-Fi device its hardware address,
  whatever address it has now), reported `online` again (with `joined_at`
  when it joined its network again), so the core keeps everything the home
  has of it: its name, room, rules, cards and history.
- **The end** is a `done` step whose `device` names the device that
  answered: the one the conversation was started for, when it is back; a
  different one, when another device joined instead (reported with
  `inventory.changed` before the `done` step), which the core offers to put
  in the old one's place ([below](#a-device-replaced-by-another)); none,
  when the person stopped or the device did not come back.

## A device replaced by another

A person who replaces a broken device with a new one keeps the old
device in the home, its name, room, rules and history: the core links it
to the new hardware ([API](api.md#replacing-a-device)). The module of the
new device sees nothing new: the device stays one of its devices, with
its own id and parts. When the old device and the new one are of the same
module, and the module offers `replace` in `hello`, the core tells it
first, so that the module can carry over what it keeps for the old one:

1. **`device.replaced`** with `old` and `new`, the two devices' ids within
   the module, and `parts`, which of the new device's parts takes the
   place of each of the old one's, by the module's part ids (a part of
   the old one that is not named has no successor). The module carries
   over what it keeps for the old device, part by part: for Zigbee its
   groups, the bindings of other devices to it, its reporting settings.
   It answers `{}` once it has taken note, within 5 s, and goes on with
   work that takes longer (a sleeping device that must wake first)
   afterwards. It answers 1001 when it does not know one of them (an old
   one it removed already: nothing to carry over); any other error is
   shown to the person, and neither stops anything.
2. **`device.remove`** for the old device follows, as for any device the
   module still knows, whether or not it offers `replace`. A module that
   knows the old one no longer answers 1001, and a broken device that
   cannot be reached is removed from the module's records all the same.

The old device's values, events and inventory updates are no longer read
from the moment the core links the new hardware, so a module may send
`inventory.changed` with the old one removed at any time. A module that
does not offer `replace` gets `device.remove` alone; a module whose
devices replace another module's gets nothing.

## How a module's devices connect

A module says in `hello` how a person connects its devices, so that "Add a
device" can ask "How does it connect?" and turn on what it needs without
naming modules:

- **`connects`**, at most 8: `zigbee`, `bluetooth`, `lan` (Wi-Fi or cable:
  the home network), `infrared`, `service` (an account or a service on the
  internet), `home` (something of the home's own); `thread`, `matter` and
  `zwave` are kept for those networks. A reader ignores a value it does not
  know, so a new way of connecting needs no new version.
- **`brands`**, at most 40 of 40 characters: the names people look for when
  they add one of its devices (makers, product lines, services: "Shelly",
  "Sonos", "Smart Life").
- **A set-up conversation's `purpose`:** `network` sets up a network
  (forms it, takes one over or restores it, adds what listens), the
  conversation "Add a device" leads to while a way of connecting has no
  network yet; `add` adds devices; `reconnect` brings back one of the
  module's devices that does not answer ([below](#reconnecting-a-device));
  `channel` finds the best channel of a running network and moves the
  network to it, listed in that network's `setup` and started with its id,
  so that a network's page offers "Find the best channel" beside the
  channel it uses; left out for anything else, such as moving a running
  network to another radio, which its network lists in `setup`. Its
  **`connects`** names the way of connecting it belongs to, for a module
  that has several.
- **A conversation that adds devices it searches for** answers with a
  `choice` of what it found, each entry's `id` being the device's id within
  the module, and an entry `address` ("Enter an address") for one it did not
  find; it may offer `url` ("Enter a picture or stream address", the camera
  module) for one entered by another kind of address. "Add a device"
  searches through every such conversation of the home network at once,
  lists what was found under "Found on your home network", and leaves both
  entries out of what was found. An entry stands under its `group`, at most
  60 characters, when it carries one (the module for described devices
  gives the maker of the description that matched), and under the module's
  first brand otherwise. An entry of the module for described devices
  carries `description`, the id of the device description it would be
  added with: "Add a device" shows that description's label on the entry
  as it does on a brand ("Yours" for one of `own_brands`, the item's label
  with its author for one of `market_brands`, none for a built-in one), and
  the entry's own text, its address and the name it announced in quotes,
  says nothing of whose it is.

The core knows the `connects` and `brands` of the modules it offers before
they run, so that a module that is off can be turned on by the way of
connecting a person chooses; a module's own `hello` says the same.

## Networks

`health` lists the module's networks: each with an `id`, a `state`
(`starting`, `running`, `stopped`, `failed`) and an optional `detail`, and,
for a network devices are on:

| Field | Holds |
|---|---|
| `type` | `zigbee`, `bluetooth`; `thread`, `matter`, `zwave` and `lan` are kept for those |
| `title` | its name for people, at most 60 characters |
| `radios` | what it runs on or is heard through, at most 16: a Zigbee network's coordinator, the Bluetooth adapters and proxies that listen; each an `id`, a `title` ("SMHUB radio 1 (TI CC2652P)", at most 100 characters) and an optional `state` and `detail` |
| `channel` | its radio channel (Zigbee 11 to 26) |
| `devices` | how many devices are on it, as the module counts them |
| `pairing` | true when new devices join through a pairing window opened on it; a module that offers `pairing` and has one network pairs on that one |
| `backup` | true when its keys and devices are in the module's backup, so the home's backup keeps it |
| `control` | true when the module stops, starts and restarts it on request ([below](#stopping-and-starting-a-network)) |
| `map` | true when the module reads who hears whom on it on request ([below](#a-networks-map)) |
| `setup` | the module's set-up conversations that apply to it, by id: its settings, its radio, its best channel (`purpose` `channel`), removing it; the core starts them with the network's id (`setup.start`'s `network`) |

A network without `type` is a connection of the module's own (an MQTT
broker, a cloud service), not a network devices are on; the UI shows it on
the technical page of modules, and that of a connection tool (`tailscale`,
`wireguard`, `ddns`) on Settings › Connection too, its `detail` as the
card's line and its `setup` as the card's conversations
([UI](../development/ui.md)). A module that connects to one kind
of radio network alone (`zigbee`, `bluetooth`, `thread`, `matter`,
`zwave`) and leaves `type` out has networks of that kind. A module reports
at most 32 networks; it sends `health.changed` when one appears, changes or
goes.

Each network is its own thing for people: the UI has a card per network
with its devices, and a device's page names the network it is on. The
Bluetooth module reports one network, `bluetooth`, whose radios are this
machine's adapter and the proxies it listens through.

### Stopping and starting a network

A person stops a network to free its radio for a while (to update the
radio's firmware on the device's own page, to try another program on it)
and starts it again, or restarts one that misbehaves, without turning the
whole module off. A network with `control` takes it:

1. The core sends `operation.start` with the kind `network_stop`,
   `network_start` or `network_restart` and the network's id as
   `options.network`.
2. The module answers `accepted`, or refuses: 1001 for a network it does
   not have, 1002 for one without `control`, 1004 while something else
   holds the network (its radio's firmware being updated, a set-up
   conversation changing it).
3. It reports the end with `operation.updated`: `done` once the network is
   `stopped` (stop) or `running` (start, restart), `failed` with `error` in
   plain words when it could not be, such as a radio that does not answer
   (the network is then `failed` too, with its `detail`). A network already
   as asked ends `done` at once; restarting a stopped network starts it. It
   sends `health.changed` as the network's state changes (`starting` while
   it starts).

**A stopped network stays stopped** when the module or the machine starts
again, until a person starts it. While it is stopped the module holds
nothing of its radio (the port is closed, so another program may open it),
its devices are `offline` with their values `unavailable`, commands to them
are answered 1006 and a pairing window on it is refused with 1006. Its
devices, keys and settings stay; starting it brings them back as they were.
Changes made meanwhile on the radio itself (another network formed on it)
are the module's to find when it starts, as after any restart.

### A network's map

A network with `map` tells who hears whom on it: a Zigbee module asks the
coordinator and every router for its neighbour table. The Plan page draws
it ([UI](../development/ui.md)).

1. The core sends `operation.start` with the kind `network_map` and the
   network's id as `options.network`, when a person asks.
2. The module answers `accepted`, or refuses: 1001 for a network it does
   not have, 1002 for one without `map`, 1004 while it reads that
   network's map already, 1006 while the network does not run.
3. It ends the operation with `operation.updated` `done` and `map`
   (`network_map`): when it was read (`read_at`), its links, at most 2000,
   and `truncated` when not every device answered or there were more. Each
   link is what `from` says it hears of `to`: each end a device of the
   module (`{"device": id}`) or one of the network's radios (`{"radio":
   id}`), with how well (`lqi`, 0 to 255) and what `to` is to `from`
   (`relation`: `parent`, `child`, `sibling`, `none`, `previous_child`).
   A link says the two hear each other; the routes frames take may differ.
   `failed` with `error` in plain words when no device answered.

A map is read on request only: reading one sends a request to every router
of the network, so the module keeps no schedule of its own, reads one map
of a network at a time, and gives up within two minutes. The core keeps
the last map of each network in memory, never on disk.

## Values and quality

A reading is: device, part, capability, value, the data, the time it was
observed (milliseconds since 1970, UTC), and a quality:

| Quality | Meaning |
|---|---|
| `fresh` | reported recently |
| `stale` | older than the device's reporting interval |
| `unknown` | not reported since the module started |
| `unavailable` | the device cannot be reached |

- **Data is in the catalogue's unit.** A module converts from the protocol's
  encoding (Zigbee's 0–254 levels, mireds, hundredths of a degree) before it
  sends.
- **A module sends a reading when the device reports,** even when the value
  did not change: the time and the quality are part of what the core keeps.
  The core decides what is stored (architecture.md, "Storage").
- **Batches:** a module may collect readings for up to 100 ms before sending
  them, to save work on a busy network. A reading that follows a quiet
  spell of 100 ms goes out at once, so a lone report (a motion sensor that
  fires) is not delayed; the module kit does it this way.
- **Live values** (`live` in the catalogue: where a radar sees someone) go
  out at most every 200 ms per device, the latest of each: a radar that
  reports ten times a second sends every second report's values, and the
  last one always. The module kit holds them back for this; other readings
  are not held with them. The core passes them to screens at the same pace
  and keeps none of them ([capabilities](capabilities.md#peoples-positions)).
- **A device that cannot be reached** is `offline`, and its values are
  `unavailable`. A module may send them with no data (`null`), as the
  module kit does: the core keeps what the device last said, and when.
- **While a module starts**, a device whose state it does not know yet is
  `unknown`, not `offline`. The core holds an `offline` said within 30 s of
  a module's start for 30 s: when the device is `online` again by then,
  nothing is recorded and no rule hears of it; otherwise it is recorded
  then, as "cannot be reached", and rules hear `device_unavailable`.
  `unknown` in between is no news either way: the core compares what it
  says next with what was last known, so a device that was offline,
  unknown while its module started, and offline again records nothing, and
  one that answers after it records "can be reached again".

## A device that is back

When a device's availability turns to `online` again (from `offline` or
`unknown`), what it said before it went away still holds as its last known
state:

- **The core keeps its values** that were `unavailable` with their last
  data and time, as `stale`, until the device reports again. The module kit
  does the same with the readings it keeps for snapshots.
- **The core asks the module to read them** with `device.refresh` and the
  device's id, when the module offers `refresh` in `hello`: once each time
  the device is back, and at most once a minute for the same device (a
  device that comes and goes is not read on every return). A person may
  ask it too, within the same once a minute: a synced calendar's "Sync
  now" (`POST /calendars/{id}/sync`), which reads the calendar's account
  at once. Nothing reads values on a timer.
- **The module answers** `{}` once it has asked the device, within 5 s, and
  sends what the device answers as readings (`values.changed`), as any
  report. It answers 1001 for a device it does not know, 1002 for one that
  cannot be read on request (a battery device that sleeps and reports when
  it wakes) and 1006 while the device's network is not running. A device
  that does not answer the read sends nothing, and its values stay as they
  are. Errors are not shown to people: the device's values say how far
  they can be trusted.

## Commands and their outcome

1. The core sends `command` with an operation id it chose, the target (device,
   part, capability), the command and its arguments, a deadline, and the
   cause (a person, a rule).
2. The module checks it at once. A command the device's capability does not
   have, one that needs a feature the part does not list (the catalogue's
   `feature` on the command), or arguments out of range, are refused with
   an error (1002, 1003) and never sent. The core makes the same checks
   before it sends.
3. Otherwise the module answers `accepted` and works on it. It reports the
   end with `operation.updated`:

| State | Meaning |
|---|---|
| `confirmed` | the device reported the new state, or acknowledged a command that has no state |
| `sent` | the command went out, and this protocol or device gives no confirmation |
| `failed` | the device or the network refused it; `error` says why |
| `unknown` | no answer before the deadline |
| `stored` | the module holds the write durably and delivers it: the result shows later as a calendar change, or after 24 hours as the event `write_failed` ([Calendars](#calendars)) |

`stored` ends only a calendar write, of a module that offers `calendar`,
and only for a core that lists `stored` in `hello`'s `reads`; for a core
that does not, the module ends such a write as any command, once the
account has it or at its deadline. A command ended `stored` ends there, so
the deadline rule (1005, `unknown`) no longer applies to its delivery, and
it no longer counts against the 64 commands in progress; its own limits
are the outbox's ([Limits](#limits)).

`evidence` says in plain words what the outcome rests on ("the lamp reported
on", "the radio acknowledged; the device does not confirm"). A rule and the
activity log show it.

A command whose capability declares a `result` in the catalogue gives it
with its `confirmed` outcome: `result`, the values by name (a camera's
`snapshot`: `{"picture": "http://127.0.0.1:41873/p/….jpg"}`; an AI model's
`ask`: `{"answer": "Yes, until early afternoon."}`; a voice's `speak`:
`{"clip": "http://127.0.0.1:41877/s/….mp3", "duration": 2.3}`), at most 8. It
is for the core's own use (the picture for a notification's channels, the
answer for the rule that asked, the clip for the speakers) and is in no
answer of the API.

A command whose deadline has passed is never sent late (error 1005). Nor does
the core send one, or any other request, that nobody waits for any more
because it waited too long for the module: while the module's snapshots were
read, or for its next connection. It is told as failed then and never reaches
the module; one that waited and is still in time is sent with what is left of
its `deadline_ms`. A command that was sent and gets no answer is not told as
failed, since the module may carry it out yet: its `operation.updated` ends
it, or its deadline does, as `unknown`.

## Pictures

A still picture never travels in a frame. The module that took it (the
camera module, on `camera.snapshot`) keeps it in memory and serves it over
plain HTTP on the loopback address of this machine, at the address its
command's `result` names:

- **`http://127.0.0.1:<port>/p/<token>.jpg`**, the port one the system
  gives the module when it takes its first picture, the token 32 random
  characters (160 bits). `GET` answers the JPEG (`image/jpeg`, `Cache-Control:
  no-store`), and `DELETE` lets the picture go at once (204); anything else
  answers 404. Only programs on this machine reach it, and only with the
  address.
- **For a short time:** a picture is served for 10 minutes, then let go on an
  exact timer; a module keeps at most a few at once and lets the oldest go
  for a new one. Its limits are on its page.
- **Who fetches it:** the core gives the address to the program that needs
  the picture, as an argument of its command (`messaging.send`'s
  `picture`); that program fetches it once, within a size limit. The core
  itself never reads the picture, with two exceptions, below.
- **Into a conversation of Chat:** a camera's still that a rule's
  `send_message` carries ([API](api.md#chat-kept-in-homesm)) is one that
  the core fetches itself. It takes only an address of exactly the
  shape above, fetches it once with a `GET` whose answer must be
  `image/jpeg`, and copies it in a stream, at most 2 MiB, among the
  conversation's pictures, in the folder `pictures/` of the home's chat
  folder `chat/<home>/` ([architecture](../architecture.md#storage)), as the module gave
  it less its location and device data: never whole in memory, with no
  small form, its APP1 blocks of Exif and XMP left out and no other byte
  changed, so that a module serves its camera's JPEG as the camera gives
  it. A larger answer, another type or a picture no longer there leaves the
  message without it, and the message says that the camera did not answer.
- **For a camera card:** the still of a camera someone looks at
  ([API](api.md#a-cameras-still)). The core asks the module with
  `camera.snapshot` as for any still, with a cause of its own (`by`
  `system`, `id` `camera_card`), at most once every 10 s for a camera (3 s
  when a person asks for a new picture or the camera reported something),
  as seldom as the part's `still_every_s` says, and never by the clock for
  a camera on a battery. It fetches the address by the rules above (the exact shape,
  one `GET`, `image/jpeg`, 2 MiB, without Exif and XMP), into its memory
  and never to the disk, and then lets the module's copy go with `DELETE`,
  so that a card never pushes out a picture another program has yet to
  fetch.

Between machines (designed, not built) the address is of the machine
the module runs on, inside the link between them.

## Speech clips

A spoken clip does not travel in a frame either. The module whose voice made
it (`speech.speak`, such as the online module's voice from ElevenLabs) keeps
it in memory and serves it over plain HTTP on the loopback address, at the
address its command's `result` names (`clip`, with `duration` in seconds):

- **`http://127.0.0.1:<port>/s/<token>.mp3`**, the port one the system gives
  the module when it keeps its first clip, the token 32 random characters
  (160 bits). `GET` and `HEAD` answer the MP3 (`audio/mpeg`, `Accept-Ranges:
  bytes`, `Cache-Control: no-store`), and one byte range (`Range: bytes=…`,
  206, or 416 for one that does not fit) as speakers ask; anything else
  answers 404.
- **For at least 10 minutes** after the command that gave it; a module
  keeps at most a few clips and bytes at once, and lets the oldest go for a
  new one. Its limits are on its page.
- **Who fetches it:** the core, unlike a picture. Speakers on the home
  network cannot reach this machine's loopback address, so the core gives
  each clip an address of its own on its listener for 10 minutes
  (`/clips/<token>.mp3`, another token of 160 bits;
  [API](api.md#speech-clips-for-speakers)) and passes each speaker's request
  on to the module's address as it is read, `Range` included. The core
  takes as a clip only an address of exactly the shape above, passes on
  only an answer of `audio/mpeg`, so no other address of this machine
  reaches the home network, and keeps no clip itself.

## Media libraries

A part with `media_library` is a library of music, films and pictures that
a screen browses folder by folder (a media server's, such as a NAS's DLNA
server). A module that has such parts offers `library` in `hello`, and the
core asks it for one page at a time, when a person browses
([API](api.md#a-media-library)):

- **`library.browse`** with `device`, `part`, an optional `container` (a
  folder's `id` from an earlier page; the top folder when left out),
  `start` (from 0) and `count` (1 to 100, 50 when left out). In Rust a
  module answers `Request::LibraryBrowse` with a `LibraryPage`.
- **The answer:** the folder's id as `container`, how many entries it holds
  as `total`, the `start` of the page, and its `items`: each with an `id`
  and a `title`, `folder` true for a folder (with `count`, its entries,
  where the library tells), otherwise something to play, with its `kind`
  (`audio`, `video`, `image`, `other`), its `url` (`http` or `https`), its
  `mime` type and, where the library tells, `artist`, `album`, `duration_s`
  and `art`, the address of its picture.
- **Errors:** 1001 for a device or part that is no library, 1003 for a
  folder the library does not have, 1006 while the library cannot be
  reached. Within the 5 s of every request: a module that asks a server
  on the network gives it less, and answers 1006 when it does not answer.
- **Nothing is kept or pushed:** the module asks the library for each page
  and remembers nothing of it. What a person plays from it goes to a
  player as `media_playback.play_url` with the entry's `url`, through the
  core's one command path.

## The weather at a place

A module that can tell the weather at any point offers `forecast` in
`hello`, and the core asks it when someone opens an event, for the
weather at the event's place ([API](api.md#the-weather-at-an-event)):

- **`weather.forecast`** with `latitude` and `longitude`, numbers of at
  most 2 decimals (the core rounds the point to about a kilometre), and
  `from` and `to`, RFC 3339 instants at most 10 days apart. More decimals,
  or a longer span, are refused with -32602 (invalid params) before the
  module sees the request; the module kit checks them. In Rust a module
  answers `Request::WeatherForecast` with a `WeatherForecast`.
- **The answer:** `points`, the forecast's own steps (hourly, then
  six-hourly, as the forecast has them) that overlap the span, as far as
  it reaches, each with `starts`, `ends`, `condition` (the vocabulary of
  [`weather`](capabilities.md#the-catalogue)'s `condition`), and, where
  the forecast has them, `temperature` (°C at its start), `precipitation`
  (mm in the step) and `wind_speed` (m/s at its start); at most 240; and
  `until`, the end of the forecast.
- **Errors:** within the 5 s of every request: a module that asks a
  service gives it less, and answers 1006 when the service does not
  answer, 1004 when its requests are queued full. A module that offers
  `forecast` but cannot answer now (the online module without a forecast
  from MET Norway) refuses it with -32601, as a module that does not offer
  it does through the module kit, and the core asks the next module that
  offers it.
- **Nothing is kept on disk:** a module keeps what it was given for a
  point in memory only, and the request carries no title, place's text or
  person.

## Calendars

A module that keeps calendars of accounts and links (`calsync`) offers
`calendar` in `hello`. Its calendars are devices with the capability
[`calendar`](capabilities.md#the-catalogue); their events stay in the
module's own store, and the core keeps only an index of what happens from
one day back to 37 days ahead, from which it makes every calendar's values
(`event`, `next_event`, `next_starts`, `today`) and the events `started`,
`ended`, `soon` and `reminder`, at their exact moments, for its calendars
and its own alike ([API](api.md#calendars)). So the module sends no
`values.changed` for a calendar's part, and of its events only `added`,
`changed` and `removed`, which come from its store, and `write_failed`.
The module knows no levels: the core applies them to all it sends before
any of it reaches a person, a log or a topic, and an event's data there
keeps its title only where the item is `full` for the whole household and
not private ([API](api.md#owners-levels-and-rights)).

- **`calendar.horizon`**, a notification from the module, keeps the index:
  `calendar` (the device), `version`, the stretch `from` and `to`, and the
  occurrences that are new or changed (`upsert`) and the ids of those gone
  (`remove`), at most 500 of each. `version` goes up by one with every
  message of that calendar. A **full set** replaces what the core held of
  the calendar: one message or more, the first with `full`, each but the
  last with `more`, and `left_out` when the calendar has more than the 500
  occurrences the index takes of one. A message with `full` starts the
  count anew: the core takes its version whatever it held, so a module
  that restarted begins again with a full set. Any other version than the
  one after the last (a message lost) makes the core ask `calendar.range`
  for the whole stretch; the last page of that answer carries the
  calendar's `version`, and the core takes the message after it next. The
  module sends a full set after each `subscribe` and after each full sync,
  and at each midnight of the home's time zone (`calendar.configure`'s
  `zone`) the day that comes into the stretch; while no core is subscribed
  it sends none.
- **`calendar.state`**, a notification from the module, says how one
  calendar stands with its account: `calendar`, `state` (`ok`,
  `too_large`, `stale`, `sign_in_again` or `unreachable`, the most urgent
  that holds), `synced_at` (when it last read the account), `objects` (how
  many objects it keeps of the calendar), `left_out` (with `too_large`:
  those past the 5,000 it keeps), and `account`: `id` (the module's own id
  of the account, the same for each of its calendars), `provider` (`link`,
  `google`, `microsoft`, `icloud`, `caldav`), `write` (`granted`: the
  account gave HomeSM the permission to write; `not_granted`: it allows
  reading only until its owner gives that permission; `password`: CalDAV
  or iCloud, whose password writes as `edit` chooses; `none`: never
  written, a link or a calendar shared with the account to read only),
  `app` (Google and Microsoft: `built_in` or `own`) and `own` (true for a
  calendar of the account itself; left out for one shared with it, which
  starts as seen by its linker alone). The module sends it for each
  calendar after each `subscribe` and whenever any of it changes. The core
  keeps it beside the device: `GET /calendars` answers `synced_at`,
  `state`, `left_out`, `account` and `writable` from it, the core refuses a
  write that `write` does not allow (`account_write_needed`) before it
  sends one, and it tells the calendar's owner when the state becomes
  `sign_in_again`.
- **`calendar.configure`**, a request from the core, with `calendar`,
  `every` (minutes between reads, 5 to 60), `edit` (a CalDAV or iCloud
  calendar written as well as read) and `zone` (the time zone of the
  calendar's home): what the calendar's owner chose, and the midnights the
  index follows. The core's stretch starts at the start of the day before
  the home's today, so the module's `calendar.horizon` starts there too
  and moves on at the home's midnight; while it has no `zone`, the
  calendar's own zone stands in. The core sends it for each calendar after
  each `subscribe`, when it first holds the calendar, whenever `every` or
  `edit` changes and when the home's time zone does; the module keeps all
  three in its store and answers `{}`, or 1001 for a calendar it does not
  have.
- **An occurrence** is `occurrence` (the event's id, `~` and the
  occurrence's original start in iCalendar's UTC form or as a date; a
  single event's is its event id), `event`, the iCalendar `uid`, `starts`
  and `ends` (instants; an occurrence of whole days is `all_day`, from its
  first midnight to the midnight after its last day in `zone`), `zone`,
  `title`, `place`, `tags`, `status` (`confirmed` when left out),
  `busy` (true when left out), `private`, `meeting`, `declined` (a
  meeting the account's own attendee declined: iCalendar's `PARTSTAT`
  `DECLINED`, Google's and Graph's `responseStatus` `declined`),
  `repeats`, `changed` (an occurrence changed on its own), `reminders`
  (minutes before it starts), `colour` (one of the colours people have),
  `copy_of` (the HomeSM event it is a copy of), `origin` (the rule and run
  that wrote it, as a cause) and `attendees` (the `account.id`s of the
  module's own accounts among its attendees). Never the people it is for, and never an
  address: the core keeps the people of a synced event itself, and fills
  them with the owners of those accounts' calendars until someone sets
  them.
- **`calendar.range`**, a request from the core, with `calendar`, `from`,
  `to` and `mode`: `items` answers a page of the range's occurrences, paged
  like `library.browse` (`start` from 0, `count` 1 to 500, 500 when left
  out; the answer's `total`, `start` and `items`), and without `event` the
  calendar's horizon `version` as the module holds it; `days` answers the
  days that have occurrences in the range, with how many each has, by the
  dates of `zone` (the calendar's own when left out), at most 400 days.
  With `event`, the answer is that event's occurrences in the range and
  the event whole (`whole`): its `notes`, its `repeat` rule, the dates it
  leaves out and its `other` version, the one HomeSM kept when a change
  from both sides clashed. A range that reaches past the module's window
  (35 days back to 13 months ahead) is answered for the part inside it,
  and the answer's `from` and `to` (both modes) say which stretch that is:
  what lies outside them was left out, not found empty. They are left out
  of an answer that covers the whole range asked. The module answers from
  its store, within the 5 s of every request; 1001 for a calendar it does
  not have, 1003 for a range wholly outside its window or an event it does
  not have, 1006 while it cannot read its store.
- **`calendar.watch`**, a request from the core, with `calendars` and
  `until`: a person is looking at them, so they are read every 2 minutes
  until `until` (at most 5 minutes ahead), then at their own interval
  again. The core sends it when the Calendar tab asks (`POST
  /calendar/watch`, while a person touches it), at most once a minute per
  calendar; a screen nobody touches never does. `{}` at once. "Sync now"
  is `device.refresh` ([A device that is back](#a-device-that-is-back)),
  which a person asks with `POST /calendars/{id}/sync`.
- **Events from the store.** `added`, `changed` (its data's `changed`
  says which fields) and `removed` are sent as `events` when the module's
  store takes a change from the account, and never for an occurrence that
  enters or leaves the stretch: a full sync, a sync after a new sign-in,
  the midnight's new day and a calendar handed over send none. The echo of
  the module's own write (the object read back with the ETag or the
  sequence it wrote) sends none either. An occurrence with `copy_of` sends
  no events at all: a copy is never an event of its own, and the core
  applies a change found in it to the original, which fires the
  original's events, and goes on to the other copies. Their cause:
  [Events and their cause](#events-and-their-cause).
- **Writes** are commands on the existing path (`add_event`,
  `change_event`, `remove_event`): `op` is the write's key, which the
  module keeps with it so that a command sent twice writes once, and
  `cause` the origin it stores with the event it writes. Their arguments
  are the capability's ([calendar](capabilities.md#the-catalogue)),
  `except`, `status`, `busy` and `private` included, without `people`,
  which the core keeps for a synced event itself and never sends. The
  module answers `accepted`, keeps the write durably in its store (its
  outbox) and ends the command `stored` (for a core that reads it); it
  writes it into the account with retries from 1 minute to 1 hour. A write
  the account still has not taken after 24 hours is given up: the event
  goes back to the account's version, HomeSM's is kept as the other
  version, and the module sends the event `write_failed` on the calendar's
  `main` part, with `op`, `event`, `occurrence` when it named one, and
  `reason` (`refused`, `unreachable`, `sign_in_again`, `conflict`), from
  which the core tells the calendar's owner. "This and following" (end the
  series, start a new one) is one write, retried as a whole. `private` is
  written as the provider's private mark (Google's `visibility` `private`,
  Graph's `sensitivity` `private`, `CLASS:PRIVATE`), and `private` `false`
  takes the mark away. `copy_of` comes only from the core, which sends it
  for an event's "Also in" with the original's `private`, and sends
  `change_event` with `private` to each copy when the original's changes,
  so a copy of a private event keeps the mark. A `change_event` or
  `remove_event` with `copy_of` and no `event` reaches the copy the module
  made of that HomeSM event, found in its own record (1003 when it has
  none): the core keeps no copy's id of its own.
- **Refusals.** A write into an account that has not given the permission
  to write is refused with 1007 and `data` `{"reason":
  "account_write_needed"}`, a change to a meeting with 1007 and
  `{"reason": "meeting"}`, a write past the outbox's limits with 1008. The
  core answers the first two as the API's `account_write_needed` and
  `meeting` (409).
- **Set-up conversations.** `calsync` offers these in `hello`'s `setup`:

| Conversation | `purpose` | What it does |
|---|---|---|
| `link_calendar` | `add` | links an account's calendars, or a calendar's shared link; the core starts `calsync` for it when it is stopped |
| `allow_writing` | `write` | asks a Google or Microsoft account for the permission to write (their second consent), started with `setup.start`'s `device`, one of its calendars; its `done` step comes once the module has sent that calendar's `calendar.state` with `write` `granted` |
| `sign_in_again` | `reconnect` | signs the account of `device` in again after it refused its sign-in |
| `own_app` | none | the household's own Google or Microsoft app (a client id, and Google's secret), kept in the module's `private/`, under More options |

### Calendars handed over

A module that gives its calendars to another (the online module to
`calsync`) offers `calendar_handover` in `hello`, and does it through the
core, which keeps every device's id, name, room, rights, rules and cards;
neither module reads the other's folder. `calendar.handover` goes only to
a module that offers it.

1. The core asks `calendar.handover` with no `drop`. The module answers
   its calendars as `entries`: each one's device id, `kind` (`link`,
   `google`), `time_zone`, `every` (minutes between reads), `soon` (the
   minutes before an event its `soon` comes, as the person chose them) and
   what reading it needs, secrets included (the link; Google's calendar id,
   refresh token, the client it was issued to, and whether it may write).
   It stops announcing them, and keeps them.
2. The core sends them to `calsync` with `calendar.adopt`, which answers
   each entry's device at `calsync`; taking an entry it has already taken
   answers the same device, so the move can run twice. In one `home.db`
   transaction the core then moves each device to its new hardware, as a
   device replaced by new hardware is moved
   ([API](api.md#replacing-a-device)), and writes each entry's `soon` and
   `every` into the device's calendar.
3. The core then sends `calendar.handover` with `drop`, the entries moved,
   and the module forgets them for good.

## Events and their cause

An event (`events`) carries what led to it as `cause`, when the module
knows it, as a reading does. The core feeds it into the rules' chain limit
and their guard against starting themselves
([rules](rules.md#causes-and-loops)), as it does for a change of a value.
A module that does not know the cause leaves it out, and the event starts
every rule that waits for it. A calendar's events:

- **`added`** carries the cause of the command that wrote the event: a
  rule, its id and its run as `parent`.
- **`changed` and `removed`** carry the cause of that change: the
  command's that made it, and none for a change a person made on a phone,
  in the account or in another program.
- **The core's own `started`, `ended`, `soon` and `reminder`**, and the
  moments of a calendar trigger, carry none: what wrote the event is its
  `origin`, which a rule's filter `skip` reads.
- **Origins and copies are the module's own record.** A module takes an
  event's `origin` and a copy's `copy_of` only from its own store, where
  it put them when it wrote the event, never from a property it reads in
  the account (`X-HOMESM-ORIGIN`, `X-HOMESM-EVENT`, Google's private
  extended properties): anyone who may write into the account can set
  those.

## Long operations

Pairing windows, interviews of a new device, firmware updates, diagnostics and
stopping, starting and restarting a network
start with `operation.start` and report `operation.updated` with progress
until `done`, `failed` or `cancelled`. A pairing window says how long it
stays open (at most 10 minutes); `options.network` names the network to open
it on, for a module with several. The devices that join arrive as
`inventory.changed`, each naming its network, and the window's
`operation.updated` may say which joined ("“Aqara temperature sensor”
joined."). A firmware update is described [below](#firmware-updates).

## Firmware updates

A module that can update the firmware of its devices offers `firmware` in
`hello`. Each device it can update carries `firmware` in its inventory
entry; a device without it is not updated through HomeSM, and a home whose
modules report none shows nothing of updates.

**Why the inventory and not a capability.** The firmware a device runs,
and whether a newer one exists, is what its module knows of the device, as
its maker, model and versions are, and the inventory already carries the
installed version (`versions.software`), is pushed with
`inventory.changed` and is kept by the core. A capability does not fit it:
capabilities are what a device's parts measure and do, their values are
numbers with a unit and a quality that rules read and history keeps, and
their commands are sent by anyone who may control the part. An update
belongs to the whole device, is a version, a text and a link, is installed
by a person who may configure the device (not by a rule, and not by someone
who may only switch it), and takes minutes to hours.

| `firmware` | Holds |
|---|---|
| `installed` | the installed firmware as updates name it (a Zigbee image's file version, `0x23087631`), when that is not `versions.software`, which stays the version people recognise |
| `update` | the newest update the module found, when it is newer than what is installed (below) |
| `checked_at` | when the module last looked for updates for the device |
| `updating` | while an update runs: its operation (`op`) and the `version` it installs |

| `firmware.update` | Holds |
|---|---|
| `version` | the version it installs, in the form of `installed` (or of `versions.software` when `installed` is left out); required |
| `size` | its size in bytes, when known |
| `notes` | what it changes, in plain words |
| `notes_url` | the maker's page about it, an `https://` address |
| `duration_s` | about how long it takes, in seconds, when the module can tell |
| `sleepy` | true for a device that sleeps most of the time (most battery devices): it fetches the update when it wakes up, which may take hours |
| `keep_powered` | true when the device must stay powered until it is done: not switched off at the wall, its battery not taken out |
| `may_unpair` | true when the update may make the device leave its network, so that it has to be added again |

A module reports what it learns when it learns it, with
`inventory.changed`: an update a check found, one a device announced by
itself, one that is gone. In Rust a device gets it with
`Device::firmware(Firmware::new().installed(..).update(FirmwareUpdate::new(version).size(..)))`.

**Checking.** `firmware.check` has the operation's id `op` and, for one
device, `device`; without it the module looks for every device it can
update. It answers `accepted` within 5 s, as for `operation.start`, and
then looks where it finds updates (its own update sources, the maker's
service, the devices themselves). It reports every device it looked up
with a new `checked_at`, and its `update` as it is now, in
`inventory.changed`, and then ends the check with `operation.updated`:
`done` with `evidence` saying what it found ("23 devices looked up; 2
updates found."), or `failed` with `error` (the update source could not be
reached). A module may refuse a second check while one runs, with 1004.
The core asks when a person asks and once a day ([API](api.md#firmware-updates));
a module needs no timer of its own to look.

**Installing.** `operation.start` with the kind `firmware_update`, the
`device`, and `options.version`: the version of `firmware.update` the
person chose. The module refuses it at once with 1001 for a device it does
not know, 1002 for a device it cannot update, 1003 when it offers no update
of that version (the offer changed in the meantime) and 1004 while the
device is updated already. Otherwise it answers `accepted`, reports the
device with `firmware.updating`, and the update runs:

| State | When |
|---|---|
| `queued` | waiting: for a sleeping device to wake up ("Waiting for the sensor to wake up."), or for another update on the same network to end |
| `running` | the update is sent to the device, with `progress` from 0 to 100; at 100 the device installs it and restarts |
| `done` | the device runs the new version |
| `failed` | the device did not take it; `error` says why in plain words, and the device keeps the version it had |
| `cancelled` | stopped on `operation.cancel` |

- **Progress** is reported when its whole per cent changes, at most once a
  second.
- **When it ends**, the module reports the device without `updating`; once
  `done`, with the new `versions.software` (or `installed`) and without
  that `update`. The end and the device may arrive in either order.
- **Stopping:** `operation.cancel` stops an update that is waiting or still
  being sent. One the device is installing already cannot be stopped: the
  module answers 1004 and the update goes on.
- **Restarts:** the module keeps reporting `updating` for as long as the
  update runs, so a core that restarted takes the operation up again by its
  id and follows it to its end. A module that restarts and cannot carry an
  update on reports the device without `updating`; when the core then reads
  a snapshot without it, it ends the operation, as `done` when the device
  reports the version that was installed and as `unknown` otherwise.
- **One update per device at a time.** A module that updates several devices
  of one network one after another reports those that wait `queued`.
- **Only the module touches the image.** It fetches it, checks it and sends
  it to the device; firmware images never travel in this protocol.

## Firmware too old

A module may need a lowest firmware for a kind of device: the version that
brought the interface the module speaks. A device whose firmware is older is
shown, never used, and the person is told in plain words what to do. The
module marks it with `firmware_required`, the same object wherever it
appears, and only while the device is too old:

| `firmware_required` | Holds |
|---|---|
| `version` | the lowest firmware the module works with, written as the device's maker writes its versions (`v3.4.5`); required |
| `installed` | the firmware the device runs, in the same form, when the module could read it |
| `name`, `model` | on a step: the name the device carries and its product, where nothing else on the step names the device |
| `help_url` | the maker's instructions for updating the firmware, an `https://` address |

It appears in three places:

- **An entry of a `choice`** of a conversation that adds the devices it
  found. The entry is listed with its name and what the module read of it;
  the UI shows it with its own words and does not let it be chosen. "Add a
  device", which searches through every module's conversations at once,
  shows it under its brand like any device found.
- **An `error` step**, for a device the person typed in by its address, or
  chose anyway. A module refuses such a choice whatever the core showed (a
  core of an earlier release drops the field and offers the entry) and
  answers with this step.
- **A device** in the inventory: one added already whose firmware is now
  too old, because a person put an older firmware on it or a new release of
  the module needs a newer one. The module does not use it: its values are
  `unavailable` (sent with no data), its commands are refused with 1006, and
  it keeps its id, so the core keeps its name, room, rules and history. Its
  availability says whether it answers, as for any device. Once it runs a
  firmware the module works with, the module reports it without the field,
  reads its values and uses it again.

The rules:

- **The words are the UI's.** Neither the module nor the core writes the
  message: the UI builds it from the fields, in the person's language
  ([API](api.md#firmware-too-old)). The `title` and `text` of an `error`
  step are the module's words for a core of an earlier release, which drops
  the field.
- **The module decides.** It knows how its maker numbers versions and what
  each brought; the core never compares versions. A module that tells it by
  what the device answers (the interface it needs is missing) decides by
  that, and names its minimum for the person.
- **Only where the device can be recognised.** A device the module cannot
  tell from others without the newer firmware is not one of its devices: the
  search does not list it ([SMLIGHT devices](../modules/smlight.md#which-devices-get-the-message)).
- **When the module can update it itself** (it offers `firmware`, and the
  device carries `firmware.update`), the device's page offers that update
  beside the message ([above](#firmware-updates)).
- **Who uses it:** a module page says its minimum, for each kind of device
  it has one for, such as SLZB devices on SLZB-OS without API v3
  ([SMLIGHT devices](../modules/smlight.md)). It serves the same for a
  Zigbee coordinator whose firmware speaks an older protocol than its
  module's, or a WLED light, a Shelly or an ESPHome device whose firmware
  lacks the interface its module uses; a module page that names no minimum
  has none.

In Rust a module gives it with
`FirmwareRequired::new(version).installed(..).help_url(..)`, on a device
(`Device::firmware_required`), a choice's entry (`Choice::firmware_required`)
or a step (`Step::firmware_required`).

## Set-up conversations

Joining a network, choosing a radio, entering a key: anything a person must
answer is a conversation of steps, drawn by the core's UI. A module starts one
when asked (`setup.start` with the id of a flow the module listed under
`setup` in its `hello` answer) and answers
each step with the next.

A conversation is its module's. The id a module's answer to `setup.start`
or `setup.step` names (`flow_id`, at most 128 characters) is bound to that
module when the answer is read: `setup.updated` moves only a conversation
of the module that sends it, and a step for another module's conversation,
or for one nobody began, is dropped. An answer that names a conversation of
another module is an error to whoever asked, and that conversation stays
where it was: what the person types next goes to the module they chose.
The core remembers 64 conversations, and one step each that moved by
itself.

A conversation for one network carries that network's id (as in `health`)
as `setup.start`'s `network`: a conversation a network lists in its `setup`
is started with it, and one that sets a new network up (`purpose`
`network`) without. A module that offers several networks uses it for the
conversations listed in a network's `setup`; with one network it may ignore
it. In Rust a module reads it with `SetupStartParams::network_id`. A
conversation for one device, a `reconnect` conversation or a `write`
conversation, carries the device's id within the module as `setup.start`'s
`device` (`SetupStartParams::device_id`); a `reconnect` conversation's
`done` step names the device that answered as the step's `device`
(`Step::device`).

A device a conversation adds names it, by its `flow_id`, as the device's
`flow` in the announcement that adds it (`Device::flow`), while the
conversation is open: the core puts it in the home the conversation was
started in, and a calendar `calsync`'s `link_calendar` adds is the person's
who started it, or the home's when they chose the home
([Calendars](#calendars)). `setup.start` of `link_calendar` carries `room`,
how many more calendars the home may link (20 a home, less those it has):
the conversation adds at most that many.

`setup.start` also carries `client_address`, the IP address the person's
device reached the core from, when that device came straight from the home
network: not through a tunnel module ([the tunnel door](#the-tunnel-door))
or Remote Link's relay, and not from this machine itself. A module that finds devices on the home network uses it to point at
the device in the person's hand (the phones module marks the phone a person
adds from that phone, [phones](../modules/phones.md#adding-a-phone)); others
ignore it, and none keeps it. In Rust a module reads it with
`SetupStartParams::client_ip`.

### Who holds the device

In a building ([API, "A building"](api.md#a-building)) several homes share
a module's networks, and a set-up conversation that adds devices adds them
to the home it was started in. A flat's people may start one only when the
device itself proves that the person holds it: it joins in the
conversation's window, takes an install code, or rejoins the network while
the person waits. A search of the network, or a list of what is heard,
proves nothing: such conversations are the building's administrators'. A
module says which of its conversations prove it, per conversation, in
`hello`'s `setup`:

| `possession` | Means |
|---|---|
| `always` | every device the conversation adds proves it is held: what joins in its window, what takes an install code |
| `on_request` | the conversation proves it when `setup.start` carries `possession: true`: it then lists and adds only what the person just showed (the phone they add it from, the device that rejoined while they waited), and refuses a choice it did not list |
| left out | it proves nothing; in a building only the building's administrators start it |

- **The core** starts an `on_request` conversation for a flat's people with
  `possession: true`, and for the building's administrators without it; it
  never sends `possession` for an `always` conversation, nor outside a
  building. In Rust a module offers it with
  `SetupFlow::possession(possession::ON_REQUEST)` and reads it with
  `SetupStartParams::possession_asked`.
- **A module that does not know `possession`** leaves it out of `hello`
  and ignores it in `setup.start`, as a reader ignores any field it does
  not know: its conversations stay the building's administrators', as
  before.
- **Nothing of another home is shown to a flat.** In a building the core
  drops, from every step it passes to a home (the answers to `setup.start`
  and `setup.step`, and `setup.updated`), each entry of a `choice` whose
  `id` is the module's id of a device of another home, so a list of what
  is heard never names the neighbour's thermometer. A module needs to do
  nothing for it.
- **A device that joins** is the home's whose conversation it joined in,
  as in a household; one that is a home's already stays in it.

### Steps

A step is one of:

| Step | The UI shows |
|---|---|
| `form` | fields described by a JSON Schema subset: `string` (with `enum`, `minLength`, `maxLength`, `pattern`, and `format` `password` or `multiline`), `integer` and `number` (with `minimum`, `maximum`), `boolean`, and `title`, `description` and `default` on each |
| `choice` | a list to pick one from |
| `progress` | a progress bar with `progress` (0 to 100), or without it a sign that the module is at it; the next step arrives as `setup.updated` |
| `done` | the end |
| `error` | what went wrong, and a way back |

The answer to a step is its `input`: for a `form`, the fields' values by
name; for a `choice`, `{"choice": "<id of the chosen entry>"}`; for a
`progress`, `done` or `error` step, `{}` (from an `error` step it goes back).
A module reads an answer as an answer to the step it last sent in that
conversation, in its reply to `setup.start` or `setup.step` or in
`setup.updated`: fields are read as a form's only while that step is the
form. A module keeps to three rules besides:

- **An answer to a `progress` step changes nothing.** The module answers
  with the conversation's current step, and the step it moves on to still
  arrives as `setup.updated`.
- **An answer to a `done` step changes nothing.** The module answers with
  that step again, or, once it no longer keeps the conversation, with an
  `error` step that says the conversation has ended.
- **Going back from an `error` step does nothing by itself.** It saves
  nothing and changes nothing at a device, a service or an account: it
  leads to a step before the error, to the conversation's beginning, or to
  the error again, and what the person does there is a new answer.

The first and the last keep "Ask again" harmless. The UI sends `{}` when a
person presses it on a progress step shown for a minute, and that `{}` can
cross a `setup.updated` that ended the step with an error: the module, which
sent the error first, reads the `{}` as Back from it. The core keeps the
last step each conversation moved to by itself; the next answer drops it,
and when that answer is `{}` the core answers it with that step and does
not pass it on. So a `{}` crosses a `setup.updated` only when it reaches
the core before that update does.

The fields of a form are shown in the order of the form's `order` list
(property names) when it has one, otherwise in the order the module lists
them under `properties`. A string field's `format` says how it is drawn:
`password`, a secret, hidden as it is typed; `multiline`, text of several
lines that a person pastes or types, such as a configuration file, drawn as
a text area of about 10 lines in a fixed-width font with spell checking and
correction off; its line ends arrive as LF or as CRLF (a browser's text
area sends LF), and the module takes both. Neither is shown again after
the step is sent. The core passes either value as it passes any string, and
`maxLength` is the field's own limit, which the module checks again; it
counts Unicode characters (code points), as JSON Schema does, never bytes
and never UTF-16 units, in the UI and in the module alike. A value is
bounded otherwise only by the API's 1 MiB for a request's body and this
protocol's 1 MiB frame. A UI that does not know a format draws a plain
field of one line, which drops the line ends of a pasted text: a module
that asks for a multiline field answers a value without them with an error
that says so. An entry of a `choice`, and an `error` step, may
carry `firmware_required`: a device whose firmware is too old for the module
([above](#firmware-too-old)).

Any step may also carry a link, a QR code, a table and a text to copy, shown
below its text:

- **`link`**, an address the person opens: `url`, an `https://` address
  (or a plain `http://` one on this machine, `127.0.0.1` or `localhost`,
  as the tests' fakes are), and `text`, what the link says ("Open Spotify's sign-in page"). The UI
  offers it as a link that opens in a new tab of the browser; nothing opens
  by itself. A module that signs a person in on a maker's own page (OAuth)
  links to that page, and the step's form takes what the maker gives back
  ([cloud modules](../development/modules.md#signing-in-to-a-makers-cloud)).
- **`qr`**, a QR code for the person to scan with a phone: `text`, what it
  holds, and `caption`, a short line saying what scans it ("Scan it with the
  Smart Life app"). The core draws the picture, as SVG with the `qrcode`
  crate (`POST /api/v1/qr`, [API](api.md)), and the UI shows it as an
  image, never as markup. When the text is an address (`https://…`, or an
  app's own `scheme://…`), the UI also offers it as a link, for a person
  whose phone with the app is the one showing the step.
- **`table`**, results in columns: `columns`, each with an `id`, a `title`
  and an optional `key`, and `rows`, each holding its cells by column id (a
  column a row leaves out is empty there). Cells are typed, and the UI
  formats them for the person's language, region and units:

| Cell | Holds | The UI shows |
|---|---|---|
| `{"kind": "text", "text": "…"}` | a text | the text |
| `{"kind": "number", "number": 12.5, "unit": "watt"}` | a number, with a unit of the catalogue or none | the number in the person's units |
| `{"kind": "duration", "ms": 38}` | a duration in milliseconds | the duration |
| `{"kind": "status", "status": "ok", "text": "…"}` | `ok`, `warning` or `failed`, with an optional text | a mark in that state's colour, with the text or the state's name |

- **`copy`**, a text the person carries by hand to another place: `text`,
  the value exactly as it is to arrive, and `caption`, a short line saying
  what it is and where it goes ("Public key, for the server's [Peer]
  section"). It is for values another system needs from this one, such as
  this machine's public key for a WireGuard server. It is **never a
  secret**: the UI keeps it on the screen for as long as the step is open
  and puts it on the clipboard, where other programs can read it, so a
  module never shows a private key, a password or a token this way. The UI
  draws the caption, then the text in a fixed-width box that cannot be
  edited and that wraps a long value within the page, then a **Copy**
  button. Copy puts the text on the clipboard and the button says "Copied"
  for a moment, which a screen reader announces. Where the browser refuses
  the clipboard (a page on plain `http://` opened from another machine, as
  through a tunnel, is one such case), the UI selects the whole text instead
  and says so in a short line, so that the person copies it with the
  keyboard or the browser's menu. The text is one line and not only
  spaces, since a browser's copy turns line ends into its own; the UI
  changes nothing in it. A module's builder (`Step::with_copy`) leaves a
  text out that is empty, only spaces, of more than one line or over the
  limit rather than cut it.

A column's `key` asks for a title the UI has in every language: `value`
(what was read), `result`, `read` (as it was understood), `sent` (what the
device sent), `source` (where it came from) and `time`. For a key it does not
know, and for a column without one, the UI shows `title`.

Texts in steps are in the language the core asks for (`language` in
`setup.start`), or in English. The core asks for the language by the API's
one rule ([api.md](api.md), "One rule for the language of a text the core
makes for the person who asks"): the first tag of the request's
`Accept-Language`, in written order and with q-values not read, that means
[a language HomeSM is shown in](api.md#languages), as HomeSM names it
(`de-AT` is asked as `de`, `zh-CN` as `zh-Hans`); else the person's stored
language; else it names none. The app sends the language it is shown in on
every call, so a conversation is in the language the app is shown in. A
conversation started by `POST /devices/{id}/reconnect` is asked for the
same way.

## Gaps and restarts

- If a module cannot keep up and drops changes, or the core subscribes from a
  cursor the module no longer has, the module sends `gap`. The core asks for
  new snapshots, and sends no other request until it has them. An answer to
  an earlier request may come between them and counts as any other. A `gap`
  sent after the first of them was answered has the core ask for both once
  more, after the requests that waited meanwhile had their turn.
- A module that restarts starts a new session; its cursors start from 1. The
  core sees the new session in the snapshot and replaces what it held.

## Errors

JSON-RPC's own codes for malformed messages, and these:

| Code | Meaning |
|---|---|
| 1001 | unknown device |
| 1002 | the device does not have this command |
| 1003 | invalid arguments |
| 1004 | busy: try again later |
| 1005 | the deadline has passed |
| 1006 | not ready, or no protocol version in common |
| 1007 | not permitted: by the module's manifest, or by the account or the object (`data.reason`: `account_write_needed`, `meeting`; [Calendars](#calendars)) |
| 1008 | a limit was reached |

## Limits

| Limit | Value |
|---|---|
| A frame | 1 MiB |
| What the core reads one module's frames into | 16 KiB at first, grown as far as its largest frame |
| `hello`'s `reads` | 16 values of 32 characters |
| Readings in one `values.changed` | 500; a message with more is refused whole, with a line in the log at most once a minute |
| Names one device reports readings under (a part, its capability and its value) | 2,000, ever; a reading under a further name is left out, the rest of its message taken |
| Live values (positions) | at most every 200 ms per device, the latest of each |
| Events in one `events` | 100; a message with more is refused whole, as for readings |
| Commands in progress per module | 64; a command ended `stored` no longer counts |
| Calendar writes held (`stored`, the outbox) | 500 a calendar, 2,000 a module; past them a write is refused with 1008; each given up after 24 hours |
| A command's `result` | 8 values |
| Time to answer a request | 5 s, `backup` 60 s; other long work is an operation |
| Pairing window | at most 10 minutes |
| A form's string field | its own `maxLength`, in Unicode characters; a step's answer within the API's 1 MiB body and the 1 MiB frame (a pasted configuration file of 4,096 characters fits many times over) |
| The tunnel door | a PROXY line of at most 107 bytes within 5 s; 64 connections waiting for their line at once, and 64 more whose line was read waiting for the server; a request's head (its line and headers) whole within 30 s after the server took the connection, once its PROXY line was read, and on a kept-alive connection after the previous answer was flushed, or the connection is closed; a request whose body sends nothing for 30 s given up and its connection closed; at the core's stop a request is waited for at most 5 s, then cut off |
| A step's QR code | 500 characters of text, a caption of 120 |
| A step's link | an `https://` address of 2,000 characters, a text of 80 |
| A step's text to copy | 1 to 500 characters of text on one line, a caption of 1 to 120; in Unicode characters |
| A step's table | 8 columns, 200 rows; 300 characters in a cell's text, 60 in a column's title |
| How a module's devices connect | 8 ways (`connects`), 40 brands of 40 characters |
| Networks in `health` | 32, each with 16 radios; a network's id, a device's `network` and `setup.start`'s `network` 64 characters |
| A device's `firmware` | versions of 64 characters (`installed`, `update.version`, `updating.version`, `options.version`); `notes` 500 characters, `notes_url` 300; `duration_s` at most 604,800 (a week) |
| `firmware_required` | `version` and `installed` 64 characters, `name` 60, `model` 100, `help_url` 300 |
| `device.refresh` | once each time a device is back, or when a person asks; at most once a minute per device; the core keeps when it last asked for at most 2,000 devices |
| A reconnect conversation | one wait of at most 4 minutes at a time (Zigbee: one permit to join of at most 254 s), the next opened by the person; `networks` 32 |
| A conversation's `possession` | `always` or `on_request`; `setup.start`'s `possession` only for `on_request` |
| A still copied into a conversation of Chat | one `GET`, 2 MiB, in a stream, never whole in memory |
| A still for a camera card | one `GET` of 2 MiB into memory and a `DELETE`; 3 cameras asked at once, one every 10 s (3 s on a person's word); 10 s for the camera and 11 s for the fetch |
| A page of a library | 100 entries; an id or a `container` of 256 characters, a title, artist or album of 256, a `url` or `art` of 1,024, a `mime` type of 100 |
| `weather.forecast` | a point of 2 decimals, a span of 10 days; 240 points in an answer |
| `calendar.horizon` | 500 occurrences in `upsert` and 500 ids in `remove` a message; one day back to 37 days ahead; 500 occurrences a calendar |
| `calendar.range` | pages of 500 occurrences; `days` over at most 400 days; answered within the module's window (35 days back to 13 months ahead), a range past it cut to it |
| An occurrence | an event id of 256 characters, an occurrence id of 280, a title of 100, a place of 200, 10 tags of 32, 3 reminders |
| `calendar.watch` | 20 calendars, `until` at most 5 minutes ahead; at most once a minute per calendar |
| `calendar.state` | an account's `id` of 64 characters; `objects` and `left_out` up to the 5,000 objects a calendar keeps |
| `calendar.configure` | `every` 5 to 60 minutes; `zone` 64 characters |
| An occurrence's `attendees` | 10 accounts |
| `calendar.handover`, `calendar.adopt` | 16 calendars; `soon` 0 to 1,440 minutes |

## Starting a module

The core starts each of HomeSM's own modules as a process of its own,
`<program> module --endpoint <socket or pipe> --data <folder> --memory-mib
<cap>` (a role of the HomeSM program as `homesm module <role> ...`), and
stops it by closing its standard input. The core's module table (`KNOWN`,
`homesm-core`'s `host.rs`) gives some modules more:

| Flag | Given to | Holds |
|---|---|---|
| `--id <module id>` | a module whose program serves more than one module: `wireguard`, of the program `tssm`, which without it is the module `tailscale` | the module it is started as |
| `--core-tunnel <ip:port>` | a tunnel module: `tailscale`, `wireguard` | where [the tunnel door](#the-tunnel-door) is |
| `--core-http <ip:port>` | `influxdb` | the core's own listener (`--listen`), whose API it reads with a person's token |
| `--mqtt <socket>` | `described`, `tasmota`, `mqtt`, on Linux and macOS | HomeSM's own broker's socket |

A program takes a flag the kit does not know as its own (`Args::rest`).
A program started with `--id` answers `hello` with that id; one that
answers with another (a program older than the core, which does not know
the flag) is not taken for the module: the core ends the connection and
shows the module as incompatible, with the reason. A program that serves
more than one module exits with an error on an `--id` it does not know. A
module that a service manager runs, and a developer module, are started by
someone else and get none of these
([developer guide](../development/modules.md#a-module-the-core-does-not-start)).

### The tunnel door

A tunnel module carries visitors in from a tunnel to HomeSM's web page (the
Tailscale module from a tailnet, the WireGuard VPN from a WireGuard
server). It passes each visitor's connection to the core at the address
`--core-tunnel` names: the tunnel door, a second listener of the core on
`127.0.0.1` (on `[::1]` on a machine whose loopback has no IPv4; the flag
is then `[::1]:<port>`) and a port the system picked when the core
started, which serves the same pages and API as the home's own listener.
The door is open whenever the core runs. One that cannot be opened does not
stop the core: it runs without it, and a tunnel module then fails to start,
with "the tunnel door is not open" as its reason. At the core's stop the
door takes no new connection and ends each open one when its request is
answered, before the core stops its modules; an event connection is closed
at once with the code 1001 (going away), and a request still open 5 s
after the stop was asked is cut off, as on the home's own listener
([API](api.md#conventions)).

- **A PROXY line first.** The module begins each connection with a PROXY
  protocol line, version 1, naming the visitor's address in the tunnel:
  `PROXY TCP4 <visitor> <local> <visitor's port> <local port>\r\n`, or
  `TCP6` with IPv6 addresses. Without a valid line within 5 s (`UNKNOWN`,
  no line, a line of more than 107 bytes) the core closes the connection.
- **Away, whatever the address.** The core judges every visitor through the
  door as away and counts their failed sign-ins under their address, apart
  from the home's ([API](api.md#hours-and-the-home-network)): a module
  names the visitor's real tunnel address and need not hide it. The AI
  connection reads that address: one of the tunnel's own network is near;
  a public one, which came from the internet through the far end of the
  tunnel, and a loopback one are refused
  ([MCP](mcp.md#when-the-home-answers-from-away)). A module names the
  address the tunnel gave it: when the far end rewrote the source of an
  internet visitor to its own tunnel address, that is the address named.
- **Limits**, the home's listener's own: 64 connections wait for their line
  at once, and one more is closed at once; 64 more whose line was read wait
  for the server; a request's head (its line and headers) must be whole
  30 s after the server took the connection, once its line was read, and
  on a kept-alive connection 30 s after the previous answer was flushed,
  or the connection is closed without an answer; a
  request whose body sends nothing for 30 s is given up and its connection
  closed, while a body that keeps coming is read to its end
  ([API](api.md#conventions)).

The home's own listener reads a PROXY line from this machine as well
([API](api.md#hours-and-the-home-network)), and judges it by the address
it names; a tunnel module the core starts never uses it. The Tailscale
module run by a service manager with a tun device is not started by the
core and has no door: its visitors reach the home's own listener directly,
where Tailscale's own ranges (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`) count
as away and any other address, a Headscale tailnet's own prefix among them,
counts by the address
([Tailscale](../modules/tailscale.md#two-ways-to-be-on-the-tailnet)).

## What a module must also do

- Read its connection at all times, so that a ping is answered: work that
  takes longer than a moment runs beside the connection, not in its way. A
  module that holds it up for a minute is taken as frozen and restarted
  ([above](#a-connection-start-to-end)).
- Open only its own device or ports (the manifest states them;
  [marketplace](marketplace.md)). Nothing on the machine holds it to that:
  a module the core starts runs as the user the core runs as, and no module
  has a user of its own.
- Stay within the memory cap in its manifest; the host enforces it.
- Keep its own data (network keys, a device's interview) in its own data
  folder, and answer `backup` with a consistent copy of it, written into the
  empty folder the request names, while it keeps running. The copy must be
  enough to restore the module on another machine with the same radio type.
  To restore, the host stops the module, replaces its data folder with the
  copy and starts it again.
- Keep its keys and tokens (a private key, a provider's password) in the
  subfolder `private/` of its data folder, written with mode 0600 from the
  first byte. **`private/` is in no backup:** the host does not copy it
  when it copies a stopped module's folder whole, the kit's backup helper
  (`copy_for_backup`) leaves it out, and the host drops it from what a
  running module copied. A machine's keys stay with the machine: a restore
  puts each module's `private/` folder of the home it replaces back into the
  restored folder, whichever machine the backup came from, so that a
  restore on the same machine keeps
  them, and no copy stays in the folder kept beside the restored home. So
  the settings and a key can come from two machines, or from two set-ups
  of one machine (a backup made before a later set-up): a module uses a
  key or token only with the settings it was given for, and keeps with it
  what it was given for (Dynamic DNS the provider, the host a token is sent
  to, the user name where the provider has one and the name it updates; the
  WireGuard VPN the public key of the private key its
  settings were made with, and with its pre-shared key the public key of
  the server it was given for). One that is not there, or was given for
  other settings, counts as missing: it is never used, and the module's
  line says which is missing and what to do. While one is missing the
  network offers `connect` (Set up) and `forget` (Forget) alone, which
  give it again or remove it, and so it does while the module's settings
  cannot be read: Set up replaces them. No
  other way out of the machine carries a module's data folder: a home's
  package and its export hold none, and there is no diagnostics bundle.
- Never store names, rooms or rights.

## A developer module

A developer module is a module program of the administrator's own, attached
to their own home ([architecture.md, A8](../architecture.md#the-main-decisions);
[running](../running.md#a-program-of-your-own-as-a-module)). It speaks this
protocol and nothing else, in any language. What differs from a module the
core starts:

- **The core connects to it and never starts it.** The person starts the
  program, by hand or as a service of their own, and names its id when
  HomeSM starts. The core starts no program for it, passes it no option and
  holds no pipe to it: the program runs until the person stops it, and
  keeps listening while no core is connected. A program on the module kit
  takes `--service` for this.
- **Its id** is a lower-case letter followed by at most 31 lower-case
  letters, digits and underscores, and is none of HomeSM's own: not the id
  of a module this version of HomeSM knows, installed or not, and not one
  of the core's own (`calendars`, `helpers`, `lists`, `machine`, `radar`).
- **Its socket** is `<runtime dir>/developer/<module id>.sock`, apart from
  the sockets of HomeSM's own modules in `<runtime dir>/modules/`. The core
  makes the folder `developer` when it starts with a developer module named,
  for the one user the programs run as: with mode 0700 for the core's own
  user, or, where another user is named for them, with that user's group
  and mode 0770. The core takes the folder only as a directory of its own
  user that is no link. The program makes its socket there with mode 0660,
  and where it runs as another user than the core it accepts the core's
  user (the kit's `--core-uid`; the kit takes a connection from its own
  user, from that one and from root). Where another user is named, its
  group must be that user's own: of the user's name, with no member but
  that user and the core's (a folder given to a shared group would be open
  to everyone in it); and the folders above the socket folder that the core
  looks at, the runtime folder and the data folder when the runtime folder
  is in it, must let that user pass. The core opens the runtime folder to
  pass through, which it made itself; it changes nothing of the data
  folder's rights and attaches no module while they stand in the way. On
  Windows the endpoint is the pipe
  `\\.\pipe\homesm-<hash>-developer-<module id>` and no user is checked.
- **Who listens is checked.** On Unix the core reads the user of the
  process at the other end of the socket and goes on only when it is the
  user the folder was made for. Any other is refused before `hello`.
- **`hello` is checked.** The `module.id` the program answers must be the
  id it was named with; a program that says another is reported as
  incompatible and nothing more is asked of it.
- **What it says of itself is bounded,** since nobody checked the program
  and its words are shown to people. Its `name` is cut to 60 characters and
  its `version` to 32. Control characters are taken out of both, and so are
  the characters nobody sees that change how a text reads: the marks that
  turn the direction of writing (U+202A to U+202E, U+2066 to U+2069, U+061C),
  the ones of no width (U+200B to U+200F, U+2060 to U+2064, U+00AD, U+180E)
  and the byte-order mark. A name that is empty then, that holds "HomeSM",
  or that is the name of one of HomeSM's own modules (letters
  and digits compared, in any case) is not kept: the module is shown under
  its id. Of `offers` the first 16 words are kept, each cut to 32
  characters; of `setup` the first 16 conversations whose id is at most 64
  characters, each title cut to 80; a name people look for (`brands`) is
  cleaned as the name is; what it says of its state (`detail`), and why a
  connection to it failed, is cut to 300 characters. The activity log names
  the program by its id ("Your own program (nimbus) started"), never by the
  name it gave itself.
- **What the core takes from it** is what it takes from any module: that
  module's own devices, values and events, kept under its id; an operation
  is moved only by the module it was started in, and a set-up conversation
  only by the module that began it
  ([Set-up conversations](#set-up-conversations)). The protocol has no
  request by which a module reads or commands another module's devices, and
  the core hands a developer module nothing else: no address of the API, no
  token, no socket of the home's broker.
- **No memory cap, no data folder, no backup.** The core gives it no cap
  and no folder, and never sends it `backup`: the program's memory and its
  data are the person's own business, and a backup of the home holds none
  of its data. `shutdown` is not sent either: stopping the module in
  HomeSM ends the connection.
- **A program that is away is waited for.** While no program listens at
  its socket, the connection is refused or a connection ends, the module is
  `waiting`: the core tries once, then again after 5 s, after 30 s and then
  once a minute, for as long as the module is named and turned on, and
  counts no failure. A program that went away less than a minute after
  it started is looked for at the next of these pauses, not the first,
  and its start is written in the activity log and told to the rules
  (`module_recovered`) once, when that run has lasted a minute: a program
  that keeps crashing is looked for once a minute and gives one row. The
  core measures a run's minute with one timer of its own, never with the
  wall clock. A restart looks at once and starts the pauses from 5 s
  again. Turning the module off and the safe mode end the waiting at
  once; a name taken out of `developer-modules` ends it at HomeSM's next
  start, the only time the names are read.
- **A program that answers wrongly fails** as any module: another id in
  its `hello`, a user the folder was not made for, an answer that cannot be
  read or none within 10 s, or no answer to a ping (one that a debugger
  holds, too). It is tried again after 5 s and 30 s and left
  after three failures within ten minutes until an administrator restarts
  the module.
- **Not in the safe mode, not while it is turned off, not in a demo.** The
  core connects to no developer module in the safe mode and to none that an
  administrator turned off, whoever asks; it looks at both again before
  every try to connect and before `hello`. HomeSM does not start as a demo
  with one named.

| Limit | Value |
|---|---|
| Developer modules attached to one HomeSM | 4 |
| A developer module's id | 32 characters |
| Its name and version, as shown | 60 and 32 characters |
| What it offers (`offers`) | 16 words of 32 characters |
| Its set-up conversations (`setup`) | 16, an id of 64 characters, a title of 80, 32 networks named by one |
| What it says of its state, and why a connection failed | 300 characters |
| The file `developer-modules` in the data folder | 4 KiB, read once at the start |
| Tries to connect to one that is away | after 5 s, after 30 s, then one a minute, counted as no failure; a run shorter than a minute does not start them from 5 s again |
| Its devices, values and messages | the limits of this protocol, as for any module |
| Its memory | no cap: the program is the person's own |

## How a module builds messages

A module in Rust builds its messages with `homesm-protocol`'s types and
answers the core through `homesm-modkit` ([writing a
module](../development/modules.md)). An addition to the protocol never
stops a module's code from compiling:

- **Every message a module builds is made with its constructor**, whose
  arguments are the fields every such message needs (`Device::new(id,
  identifiers, availability, parts)`), **and the setters of its optional
  fields** (`.network(..)`, `.suggested_name(..)`). The structs are
  `#[non_exhaustive]`: a module cannot write them out field by field, so a
  field added later is one a module's code never named. Their fields stay
  public, to read and to change.
- **A setter of an optional field takes the value or an `Option` of it**
  (for a text, a `&str` or a `String`); `None` leaves the field out.
- **The protocol adds a field with a setter, never a constructor
  argument.** A constructor's arguments change only with the protocol's
  version.
- **What a module matches has an arm for the rest:** the kinds of long
  operation (`OperationKind`), the reasons for a shutdown
  (`ShutdownReason`) and the kit's requests (`Request`) are
  `#[non_exhaustive]`. A request a module does not handle is answered with
  `other => other.refuse()` (error -32601).

## Versions

The protocol has one number. A change that an older core or module would
misunderstand raises it: a field it must read, a new value in a list of
states or kinds (of a step, a cell, an operation); both sides then announce
the versions they speak in `hello`, and a module may speak two for a while.
Adding an optional field or a new notification does not raise it, so a core
and a module of different releases keep working together:

- **A reader ignores a field it does not know,** in every message and at
  every level, both ways: the core in what a module sends, a module in what
  the core sends. It neither refuses the message nor passes the field on:
  the core hands a module's set-up steps to the UI with only the fields it
  knows. A notification or a value of `connects`, `offers`, a network's
  `type` or a column's `key` that a reader does not know is ignored too, and
  a set-up conversation whose `purpose` it does not know is offered for none
  of the purposes it knows.
- **A sender may rely on that and on nothing more:** a field it adds is not
  read by an older reader, so a message must mean the same to a reader that
  skips it.
- **A new value a core must read is announced, not assumed.** The core
  lists in `hello`'s `reads` the values of later releases it reads (the
  operation state `stored`), and a module sends such a value only to a core
  that lists it; so an older core is never sent one, and the protocol keeps
  its number.
- **Closed:** a colour (`data` that is an object) has exactly one of its
  forms, `xy`, `hs` or `rgb`, and nothing else
  ([`common.schema.json`](../../contracts/schemas/common.schema.json)); a
  value with any other field is not a colour and is refused.
- **The schema is stricter than a reader** (`additionalProperties: false`):
  it states exactly what this version sends, and the examples are checked
  with it. A sender of this version sends nothing else; a reader does not
  rely on the schema to refuse what a later release adds.
