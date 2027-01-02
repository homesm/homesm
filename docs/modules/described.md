# The described-devices module

The module `described` runs simple devices that need no code of their own:
devices on HTTP or HTTPS, MQTT or Modbus TCP, each read from a
[device description](../contracts/device-descriptions.md), and MQTT topics
a person adds by their name. It is a role of
the HomeSM executable (`homesm module described`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup`,
`remove` and `descriptions`, and five set-up flows: `add` ("Add a described
device"), `broker` ("Set the MQTT broker"), `topic` ("Add an MQTT topic":
[MQTT topics](#mqtt-topics), with no description), `describe`
("Describe a device"), which the UI's description editor speaks, and
`reconnect` ("Reconnect a described device", purpose `reconnect`:
[a device that does not answer](#a-device-that-does-not-answer)).

## Its descriptions

- **Built in:** the HTTP, MQTT and Modbus examples of the contract: a
  Tasmota plug with energy monitoring over HTTP, a Tasmota board with an
  AM2301 sensor over MQTT, and an Eastron SDM120 energy meter behind a
  Modbus TCP gateway. None of them has an mDNS entry of `match`: the
  Tasmota module finds Tasmota devices.
- **The person's own:** every `*.device.yaml` file in `descriptions/` in the
  module's data folder, written by the `describe` flow or put there by
  hand. A file there replaces a built-in description with the same id. The
  folder is read when the module starts and again each time the `add` or
  `describe` flow starts, so a new file is offered without a restart.
- **Checked when read.** Each file is read into the format's types, unknown
  fields refused, then checked against the catalogue: the kind, every
  capability, value, command, event and feature, that each transform fits
  the value it feeds (`bit` gives true or false, `mireds` gives kelvin,
  `scale` needs a number, a `map` gives what the value can hold), that
  every `{placeholder}` names a setting or an argument, that every `$arg`
  is an argument of its command, that intervals are at least 1 s, that a
  host is one setting or written out (never put together from both), and
  that a host written out is sent no setting and has no commands
  ([device descriptions](../contracts/device-descriptions.md#https-and-a-secret-header)),
  that each entry of `match` is one way of finding the device, an mDNS
  entry with a pattern written anchored and a generic service type narrowed
  by a name or a TXT entry, in a description whose host is one setting
  ([device descriptions](../contracts/device-descriptions.md#finding-a-device-on-the-network)),
  and, before all of these, that every value is written by the rule of
  [how a value is written](../contracts/device-descriptions.md#how-a-value-is-written):
  a value that breaks it is refused with its field and the rule's sentence.
  This holds for every description it reads, the person's own, a built-in
  one and one from the marketplace, by the one function Share's check calls
  too (`written::refused`, `written.rs`), which reads the file's events with
  the parser under the module's YAML reader; the reader's strict mode then
  reads the file as a second guard. A file of the home's own that breaks it
  does not load, and its devices wait for it with their ids. A
  file that fails is skipped and named in the module's health with its
  first problem (the description editor's list names up to three); it never
  stops the module. Descriptions for the Zigbee and Matter
  modules are passed over.
- A setting's `pattern` uses a small subset of regular expressions, run
  without backtracking: literals, `.`, classes such as `[a-z_-]` and
  `[^...]`, `\d \w \s` and their negations, groups `( )` and `(?: )`, `|`,
  `* + ?`, counts `{n}`, `{n,}`, `{n,m}` up to 100, and `^ $`, compiled to
  at most 2,000 instructions with groups nested at most 16 deep
  ([Limits](#limits)). A description whose pattern needs more is refused.

## Adding a device

The `add` flow:

1. **A search of the network,** first, when a loaded description says how
   its device is found ([below](#finding-a-device)): a `progress` step
   without a number, then, as `setup.updated`, a `choice` of what was found
   and `address` ("Enter an address"), which leads to the list. Without
   such a description the flow starts at the list.
2. **A choice** of every description, listed by maker and model, with its
   title and how it is reached: its protocol, and HTTPS for one whose
   `base` begins with `https://`. A description's id is taken at the
   search's step too, so that a maker picked in "Add a device" reaches its
   form: with the address the search found for that description when it
   found a device not added yet, otherwise empty.
3. **A form** built from the description's settings: text, whole numbers,
   numbers and yes-or-no fields with their titles, descriptions, ranges,
   patterns and defaults; a password field is shown as one. A setting
   without a default is required, except passwords and yes-or-no fields. The
   form's text says how the device is reached and carries the description's
   notes. Under a password field stand the description's own explanation
   of the setting, when it has one, and then where it is sent, in the
   module's own words after "HomeSM:", which no explanation replaces
   ("Sent only to the address you enter, over HTTPS, in the header
   X-Api-Key"; "in the sign-in"; "in the address of a request", each place
   the description puts it; or that the description sends it nowhere). For a device chosen from
   what was found, the found address stands in the field of the setting
   that is the whole host, and the announced port in a whole-number
   setting that is the whole port: the person sees them and may change
   them, and they count as entered when the person presses Add.
4. **The module tries the device**, within 4.5 s: over HTTP, every poll must
   answer with a success and at least one of the description's values must
   be in the answers; over Modbus, the first value is read; over MQTT, the
   module subscribes to the device's topics and listens for 3 s. The
   address's pace holds for the try as for a device's own requests: while
   an answer 429's wait holds, or within a minute of the last request to a
   host written out, nothing is asked and the step says when it may be
   ([Limits](#limits)). Then:
   - `done`: the device is added and appears in the inventory. Over HTTPS
     to an address the person entered, the certificate the device showed
     while it was tried is remembered for it, and the step says so.
   - `error` with the reason in plain words ("The device did not accept the
     API key (HTTP 401).", named by the title of the sign-in's setting, both
     titles joined by "or" when it holds two, "the sign-in" when it holds
     none; "the device behind the gateway did not answer; check the Modbus
     address"), and nothing more: the app's buttons say how to go on.
     Answering it goes back to the form, filled in again except for
     passwords. A sentence never begins with a host name, and a host
     name is never given a capital letter: "The device at plug.local:8443
     did not finish TLS within 3 s.", "Could not connect to the device at
     plc.local:502 (unit 1)."; what the operating system said goes to the
     log only.
   - For an MQTT device that said nothing (one that reports every few
     minutes): a choice, "Add it anyway" or "Go back". Added anyway, the
     done step does not say it answered: "The Tasmota sensor is added.
     Nothing was heard from it yet: its values appear when it reports. It
     is listed with the other devices, where it can be given a name and a
     room."

An MQTT device cannot be chosen before the broker is set: the flow says so
and goes back to the choice. The same description with the same settings
(passwords aside) is refused as a device already added.

The `broker` flow starts with a choice when HomeSM's own broker,
[mqttsm](mqttsm.md), is on this machine (the core names its socket with
`--mqtt <socket>`, on Linux and macOS): `home` ("HomeSM's MQTT broker"),
reached on the socket with no password, or `other` ("Another broker"). Without
the socket it starts at the form. The form: the broker's address, port (1883),
user name and password. The module connects and waits for the broker's answer
before it saves either; a refused password or an unreachable broker is an
`error` step that goes back to the form, or to the choice for HomeSM's broker
(whose module "MQTT broker" must be on). An empty password keeps the saved one
for the same broker and user. Every MQTT device moves to a new broker at
once.

A choice is answered with `{"choice": "<id>"}`, a form with its fields, an
error step with anything (`{}`).

## Finding a device

A description may say how its device is found on the home network: the
mDNS entries of its `match`
([device descriptions](../contracts/device-descriptions.md#finding-a-device-on-the-network)).
The module listens only inside a conversation that is open, `add`,
Reconnect and "Try on a device", and only when a loaded description (for
Reconnect, the device's own; for a try, the draft) has such an entry.
Nothing listens between conversations, and with no such description the
conversations are as they would be without finding.

- **One question at a time.** The module asks once for the distinct
  service types of the descriptions the conversation looks with, within
  the limit of service types (the others are named in its health), through
  the module kit's mDNS question with unicast answers, and listens for the
  whole wait. One search is under way at a time: conversations that start
  one meanwhile wait and share the next question, so a burst of
  conversations asks the network twice at most. A search whose
  conversations all ended stops, unless another waits for the next.
- **What is taken from an answer.** An answer is input from anything on the
  network. It is taken only from an IPv4 address of the home network,
  private or link-local, that is not one of this machine's own; an answer
  from any other address, or over IPv6, is left out. An instance's name
  that is more than one DNS label or longer than one, or holds a control
  or hidden character, is left out and never shown. Each answer is matched
  as it comes, in the search's own task and never on the module's loop,
  within a budget of steps for the whole search: an instance no
  description matches is not kept and does not count, and the same
  instance answering again from the same address replaces what it said.
  Every size is bounded by the kit's limits and the module's
  ([Limits](#limits)).
- **The found entries,** never stored: one for each description that
  matches an instance, the home's own first, then a built-in one, then one
  from the marketplace. Each is titled by the description's maker and
  model, and its text is its address and its announced name between
  quotes, with no word of whose description it is. It carries `group`,
  its description's maker, under which "Add a device" lists it, and
  `description`, the description's id, by which "Add a device" shows
  that description's label on it as on a brand ("Yours", the item's
  label with its author, none for a built-in one); a control or hidden character in a maker or a model is left
  out of both. Its id is made from the description, the address, the port
  and the name; it is never stored and is taken only from a search's list.
  A device already added with that description at that address and port
  (the port of its setting, or the port the description writes out, which
  must be the one announced) is listed by its own id, which the app shows as added, and refused when it is
  chosen. It is listed once: another description that matches it at that
  address and port gives no entry for it. A device not added yet keeps an
  entry for each description that matches it.
- **What is kept.** Nothing from an answer is stored until the person
  presses Add; then only the announced name, beside the device in
  `devices.json`, and only when it is added at the address it was found
  at.
- **Reconnect** for such a device that does not answer looks for its
  announced name with its own description first
  ([below](#at-its-address-not-answering)).
- **"Try on a device"** in the editor first offers what the draft's match
  finds, and its report begins with what was found.

## MQTT topics

The `topic` flow ("Add an MQTT topic") adds a topic on the broker that no
description is needed for: a device of the kind `message_topic` with the
capability of the same name
([capabilities](../contracts/capabilities.md#message-topics)), for rules
that start on a topic's messages and publish to it. Without a broker the
flow says to set one first and ends.

1. **A form**: the topic to listen to (`listen`), the topic to publish to
   (`publish`, empty for the same one) and whether what is published is
   retained (`retain`, no). The spaces around a topic are dropped. The
   topic listened to may hold MQTT's wildcards, each alone between
   slashes: `+` for any one level, `#`, last, for its own level and every
   one below it (`home/+/state`, `zigbee2mqtt/#`). Its first level is
   written out, so that no topic asks the broker for everything it
   passes. A topic with a wildcard publishes only to a topic written out
   in `publish`; without one it only listens: its part lacks the feature
   `publish` and the command is refused with 1002.
2. **`done`**, or an `error` step that goes back to the form as it was
   filled in: a topic that breaks MQTT's rules, is longer than 256
   characters or holds a control character, a topic to publish to with a
   wildcard, a topic listened to already by another topic device, or one
   of the limits below.

The topic is added at once, without listening first: a topic may be quiet
for hours. Its device, part `main`:

- **`text`** is the last message, read as UTF-8 (a byte that is not is
  shown as �) with the spaces and line ends around it taken off. It is at
  most 1,000 characters: a longer message is cut to 999 and ends with
  "…". A JSON message is its JSON text as it was sent; a value inside it
  is read with a description's pointer.
- **`number`** is that text as a number when it is one as JSON writes
  numbers (`21.5`, `-3`, `1e3`; not `+1`, `21,5` or `23 °C`), and no value
  after a message that is not one. A topic whose messages are never
  numbers never reports it.
- **Values at most once a second.** The first message after a quiet
  second sets `text` and `number` at once; those that follow within the
  second wait, the latest replacing the one before, and the latest is
  reported, with the time it arrived, when the second ends, which starts
  the next one. So a chatty topic writes at most one change of each value
  a second into history, and its last message is never lost.
- **`received`** comes with each message that arrives while HomeSM
  listens, with its `text` (as above) and its `topic`, the one it came on,
  which tells the topics of a wildcard apart. A retained message the
  broker hands over because the topic was just subscribed to (the topic
  added, the module started, the broker connection back) sets `text` and
  `number` and is no event, so that a restart starts no rules; nor is
  HomeSM's own message coming back (below). Each message is an event at
  once, also while its values wait for the end of the second. A rule
  that starts on it has the message's text as `trigger.item`
  ([rules](../contracts/rules.md#reading-the-home), as for any event
  with a `text`).
- **`publish`** sends its `text` as the message to the topic to publish
  to, at QoS 0, retained when its `retain` says so, else as the topic was
  added. When the topic listened to covers the one published to, HomeSM
  hears its own message: that confirms the command at once, also while
  the values wait (`unknown` when it is not heard before the deadline),
  and it is no `received`, so a rule that
  publishes where it listens does not start itself. Otherwise the command
  ends `sent`.
- **`dropped`** counts the messages that came faster than a topic takes
  them: 10 a second, and 10 at once after a quiet spell. The broker
  connection drops the others, and those that find the device's waiting
  places full, before they reach the device; the device reports the count
  at most once a second while it grows, and again whenever the broker
  connects. It starts at 0 when the module starts; a warning is logged
  when it grows, at most every 10 minutes for a topic.
- It is online while the broker connection is. Its name, for the core, is
  its topic (`suggested_name`, cut to 60 characters); maker `MQTT`, model
  `Topic`, no description.

**Overlapping topics.** A broker may send a message once for each of a
client's subscriptions it matches (Mosquitto does), so that with `home/#`
and `home/door` both subscribed a message on `home/door` arrives twice.
The broker connection passes each message once to every device it belongs
to: when a message matches several of its subscriptions, the same message
(topic, payload and retain flag) arriving again within 100 ms, up to once
for each other subscription, is a copy and is dropped. So a device that
publishes the same message twice within 100 ms on such a topic, to a
broker that sends one copy, is heard once.

## Describing a device

The `describe` flow writes, tries, saves and removes the person's own
descriptions. The UI's description editor answers its steps; every step
also works on its own in a set-up dialog.

1. **A choice** of "A new description" (`new`, a small HTTP plug to change),
   every loaded description with its protocol and how many devices use it,
   the person's own as `own:<id>`, those the marketplace installed and
   nobody changed since as `market:<id>`, and the built-in ones as
   `built-in:<id>` (also those an own description replaces), and every own
   file that was not loaded as `file:<name>`, with why. The description
   editor lists the three under "Yours", "From the Marketplace" (each with
   its item's label) and "Built in"; saving one of the marketplace's from
   the editor makes it the person's own.
2. **A form** with one field, `document`: the whole description as text,
   its current text as the default. For the person's own file a second
   field, `remove`, deletes the file instead. The answer is read and
   checked as a file is, and every problem comes back in one `error` step,
   one per line with its place (`parts/0/capabilities/0: unknown capability
   onof`); answering it goes back to the form with the text kept. A
   description for Zigbee or Matter is refused: their own modules read
   them.
3. **A choice** once it is correct: `try`, `save` or `edit`.
4. **Trying** needs no device to be added and sends nothing to the core.
   When the draft has an mDNS entry of `match`, the network is asked first
   for what it finds ([Finding a device](#finding-a-device)): a choice of
   the instances found and "Enter an address", and the report's text
   begins with what was found ("The draft's match found on your network:
   192.168.1.30 (example-plug-1a2b3c)."). A form of the description's
   settings, as `add` asks them, a found address in it, then the
   module reads every value once, within 4.5 s, and answers with a
   `choice` whose title counts the values read and the time it took. Its
   text has a line per request, and its table
   ([module protocol](../contracts/module-protocol.md#set-up-conversations))
   a row per value: the value (`power (main, power_measurement)`), the
   result (`ok`; `failed` with why: `Does not fit: the map has no entry for
   "MAYBE"`, `Not in the answer`, the device's error; `warning` with
   `Nothing heard`), the value as read (a number with the catalogue's
   unit, which the UI shows in the person's units), what the device sent,
   where it came from, and the time:
   - HTTP: each poll's request, its status and time and the answer (up to
     2,000 characters) in the text; each of its values in the table with
     the poll and pointer it came from (`energy at
     /StatusSNS/ENERGY/Power`) and the poll's time. The values of a poll
     that failed are rows that say why.
   - Modbus: each value read on its own, its row with its table, address,
     the registers as read and the type (`input register 0 (0x0000) =
     0x4366 0x199A (f32)`), the time and the device's exception in words.
   - MQTT: the module listens on the device's topics for 3 s and lists
     what it heard in the text (retained messages arrive at once); the
     availability, each value and each event are rows, as read from the
     last message on its topic, with when it was heard.

   - HTTPS: the certificate the device shows is accepted for the try and
     the report says so with the start of its SHA-256; nothing of it is
     stored. A host written out is checked against the machine's root
     certificates, and the report says that too.

   Passwords that were entered never appear in a report. The report's
   choices: `read` again; `cmd:<part>/<capability>/<command>` sends one of the description's
   commands, after a form of its arguments when it has any (checked as a
   command's are), and reports the request and the answer, the values read
   from it or read back over Modbus as rows, or what was heard over MQTT
   within 3 s; `settings`; `edit`; `save`.
5. **Saving** writes the text as it was written (comments kept) to the
   person's own file with the description's id, else to the file not loaded
   it was opened from, else to `descriptions/<id>.device.yaml`, through a
   temporary file. A built-in description is never changed: saving one
   keeps an own copy, which replaces it. Changing the id saves a new
   description beside the old one. Every device that uses the description
   runs with the new version at once and its parts follow it. Before it is
   saved, a device that could not run with the new version (it was added
   without a setting the new version needs, or its address no longer
   fills in) is named with the reason in a choice, `save` anyway or
   `edit`; the `done` step names the parts and capabilities the devices
   lose, as rules that use them stop working.
6. **Removing** deletes the file. Its devices use the built-in description
   with the same id again; without one, a choice says first that they stop
   (`remove` or `edit`), and they wait, named in the health, until a
   description with that id is saved again.

Steps name the module's own device ids (`dev_…`); the UI shows the
devices' names for them. Descriptions are part of the module's data
folder, so every backup holds them and a restore brings them back.

## A description from the marketplace

A description that the Marketplace installed is held to rules that a
description of the person's own is not, beside the rules every description
holds to, which this section names too
([marketplace](../contracts/marketplace.md#a-description-from-the-marketplace);
[device descriptions](../contracts/device-descriptions.md#https-and-a-secret-header);
`guard.rs`).

- **How the module knows one.** The core saves an item's description
  through the `describe` conversation, as the description editor does, and
  answers the document's form with `marketplace: true` beside the text. The
  module then checks the description by the rules below as well, and keeps
  its file's name in `descriptions/from-marketplace.json`
  (`{"format": 1, "files": ["shelly.plug_s.device.yaml"]}`). A file named
  there is held to the rules every time it is read, when the module starts
  and after every change. A description saved from the description editor
  loses the mark: it is the person's own from then on. The mark fails
  closed: for a description of the marketplace's it is written before the
  description's file, and for a person's save the file is written before
  the mark is taken off, so that no file of the marketplace's is left
  without it; and when the marks file is there and cannot be read, every
  description of the folder is held to the rules, the module's health says
  so, and the next save writes the marks anew.
- **Its address** is exactly one setting that a person types, text with no
  default and no password format (`http://{host}`, `https://{host}`, a
  Modbus `host` of `{host}`), with a port that is a number or a setting; or
  a host the description writes out. Anything put together from a setting
  and other text is refused, and so is a host written out that is this
  machine: `localhost`, a name under it, `127.0.0.0/8`, `0.0.0.0/8`,
  `::1`, `::`.
- **A host written out** is reached over `https://` only, and is a DNS
  name in lower case of two labels or more, at most 253 characters, with no
  IP address and no label that begins with `xn--`
  (`guard::fixed_host_problem`). At every connection every address it
  resolves to must be public (`guard::public`): not private,
  carrier-shared, link-local, loopback, multicast, reserved (documentation,
  benchmarking, 240.0.0.0/4, the broadcast address, 2001::/23, 100::/64,
  3fff::/20), unspecified, unique-local or site-local, nor a form of IPv6
  that carries one of these IPv4 addresses (IPv4-mapped, IPv4-compatible,
  IPv4-translated `::ffff:0:a.b.c.d`, NAT64's `64:ff9b::/96`, 6to4's
  `2002::/16`), nor NAT64's local-use `64:ff9b:1::/48`, which reaches IPv4
  behind a translator of the home's own.
- **A setting of the password type** is allowed only where everything the
  description sends goes to the address the person entered: an HTTP or a
  Modbus description whose address is a setting. A description that writes
  its host out, and an MQTT description, have none.
- **A host written out is sent nothing a person entered**, as for every
  description ([device descriptions](../contracts/device-descriptions.md#https-and-a-secret-header)):
  one that writes its host out names no setting in the port or the path its
  address adds, in its sign-in (user, password, token, the header's key) or
  in the path and query of a poll or a command, or it is refused when it is
  read; a command's own arguments are no settings, and a request's body
  holds arguments only. A device keeps what was entered for it under the
  settings' names, whatever a later version of its description calls them.
- **It looks for no service type of HomeSM's own modules.** An mDNS entry
  of its `match` that names a type `contracts/mdns-services.json` lists for
  a module (`_shelly._tcp`, `_hue._tcp`, ...) is refused
  (`module_service`): those devices are that module's to find.
- **A description in place keeps its passwords as passwords.** When a
  description with the same id is kept or built in, the one checked holds
  as a password every setting that one holds as a password, or has no such
  setting: otherwise a new version could show a stored password in a form
  or put it into a path.
- **At every connection** the module resolves the host itself, once, and
  connects to an address it found (the first that accepts, of at most 16).
  For a device whose description is marked it checks every address first:
  at the address the person entered, none may be loopback, unspecified, or
  one of this machine's own, which it tells by trying to bind a socket to
  it (the system allows that for its own addresses only, and nothing is
  sent); at a host written out, every one must be public (above).
- **What it reaches** is the table of the conversation's checked step, for
  the core to show before an install and to compare at an update: one row a
  line, `what`, `name`, `header` and `detail`.

  | `what` | `name` |
  |---|---|
  | `entered_address` | the setting's title between angle quotes, with the scheme before it and the port and the path the description adds: `http://‹Address of the plug›:8080/api`; a Modbus address has no scheme |
  | `fixed_address` | a host the description writes out, with its scheme, port and path: `https://api.example.com/v1` |
  | `entered_topics` | the base topic, and each topic that starts with `/`, with each setting's title in its place, when a setting a person types names it: `tele/‹Device topic›` |
  | `fixed_topics` | such a topic that no setting a person types names |
  | `secret` | the title of a setting of the password type, which goes to the entered address in the sign-in (basic or bearer) |
  | `secret_header` | the title of a setting of the password type that goes to the entered address in the header the description names; the row's `header` is that header's name (`X-Api-Key`) |
  | `looks_for` | an mDNS entry of its `match`: its service type, `_example-plug._tcp`; the row's `detail` is what else the entry asks, as its author wrote it (the name's pattern, then each TXT entry as `key=value`, separated by spaces: `^example-plug-[0-9a-f]{6}$ model=EP1`), so that a changed match is a change of reach. One line for each entry |

  A description that would reach more lines than the limit ([Limits](#limits)) is refused. A setting the person fills in stands in a name as its
  title between angle quotes; a setting the description fills in for them,
  one with a default, stands as that default, which is used unless the
  person changes it when adding a device (the add form shows it, filled
  in): a
  topic `/{t}/set` whose `t` has the default `zigbee2mqtt/front_door` is
  the line `fixed_topics`, `zigbee2mqtt/front_door/set`, and a port given
  by such a setting is its number. No name carries a control character or
  one that changes the direction of what is read.

  Two more rows of that table are no lines of a reach, and the core does
  not compare them between versions: `devices`, whose name is the number of
  devices that use a description with this id now and would run with the
  checked one at once (left out when none does), and `built_in`, present
  when the id is that of a description built into the module. The core
  takes a description with a built-in id only from an Official item, and
  shows both before an install.
- **Why one is refused, for the core.** A description from the marketplace
  that the module refuses is answered as the `error` step of every
  problem, with a table of one row, `code`: the first problem's code as the
  marketplace's check names the same problem in an Official item
  (`this_machine`, `address_put_together`, `host_written_out`,
  `address_not_entered`, `port_not_allowed`, `password_elsewhere`,
  `module_service`, else `schema`). The core answers the install or update with it
  ([API](../contracts/api.md#the-marketplace)).
- **Only the core marks.** An answer of a person's conversation that
  carries `marketplace` or `share` is refused by the core before it reaches
  the module (`POST /setup/{flow_id}/step`).

### The home's own, for "Add a device"

The core asks the module for its list with the answer `{"list": true}` at
the conversation's list: the module reads the folder again and answers the
list, the conversation staying there. The core takes the person's own
descriptions from it (`own:<id>`, each titled with its maker and model) for
"Add a device" (`Module.own_brands`), in the conversation it keeps for
sharing: when the module starts, and after a step of one of the module's
conversations answered with a `done` step.

### Checked for sharing

The core asks the module to check a description of the person's own for
sharing (`POST /marketplace/share`;
[marketplace](../contracts/marketplace.md#sharing-from-the-app)) with the
answer `{"share": "<id>"}` at the conversation's list. The module reads its
folder anew, as the core keeps the conversation for the next check, then the
stored file of that id, or, when no loaded description has it, the first
file by name of the person's own that was not loaded and whose `id` reads
as it (only the id is read, so a file refused for a value that needs quotes
gets the same verdict from Share as from the editor and the module's
check), and checks it as the marketplace takes it (`share.rs`): read as
every description is read ([above](#its-descriptions)), its own check of a description, then the rules above in
their strict mode (`guard::strict`), which refuses a host written out, a
port over 65535, a topic that no setting the person types names as a whole
level, a default on a password, a password anywhere but in the sign-in (the
header's key is the sign-in too), and a password, token or key written out
in the sign-in, then the texts a community item shows
and their lengths. It answers the stored text as the document's form, with a
table of what is refused, a row each: `code`, `line`, `column`, `length` and
`at`, at most 100. A description that is built in or from the marketplace
(a file that was not loaded included, when the marketplace's mark holds
it), or not there, is answered as an error step with one row, `not_yours` or
`not_found`. The conversation stays at its list either way, so that the core
keeps one for the next check.

## A device that does not answer

Reconnect is the module's `reconnect` conversation for one device. What it
does depends on why the device does not answer, and the device says it in
the inventory ([module protocol](../contracts/module-protocol.md#reconnecting-a-device)):

| The device | `reconnect` | Reconnect |
|---|---|---|
| held back for a certificate problem (below) | `needed` | says what changed and asks the person |
| at an address of its own (HTTP or Modbus TCP, the address the person entered) that does not answer | left out | says where it was asked and offers another address, once more, or to stop |
| at a host its description writes out, that does not answer | left out | says where it was asked and offers once more, or to stop |
| with no address at all: an MQTT device or topic | `none` | does not apply (`setup.start` answers 1002); the app shows what the person checks |

### Held back for a certificate problem

A device at an address the person entered is offline at once, with nothing
sent to it, in three cases, each a problem of its own:

| Case | The problem the module's health names it with |
|---|---|
| Over HTTPS, it shows another certificate than the one remembered for it | "it shows another certificate than when it was added; this happens after a reset or a firmware update" |
| Its description now says `https://`, and it was added over HTTP: no certificate is remembered | "its description now reaches it over HTTPS, and no certificate of it is remembered yet" |
| Its description now says `http://`, and it was added over HTTPS: what is sent would go unencrypted | "its description no longer reaches it over HTTPS, so what is sent to it could be read on the network" |

The health names the device as the person knows it: the description's
maker and model and the address that was entered ("The Acme Plug One at
192.168.1.20:8443: ..."). In the first case the handshake fails before
anything of a request leaves, so neither its password nor its key is sent;
it is tried again at the poll's pace and comes back by itself if it shows
the remembered certificate again. In the other two nothing is asked until
the person decides. The description editor names such devices among those
that stop when the change is saved. While one of the three holds, the
device says `reconnect: needed`, and its page shows "Waiting for you" with
Reconnect.

Reconnect for it:

1. **A choice** that names the device and says what happened, for its
   case. Another certificate: "this happens after a reset or a firmware
   update; if neither happened, something else may be answering at its
   address", with `accept` ("Accept the new certificate"). At a new address
   the person entered it is a step of its own, "Another certificate at the
   new address", which names the new address and the old one, says that it
   may be another device, and puts `stop` first. A found address never
   leads to it ([below](#at-its-address-not-answering)). No certificate
   remembered: its description now reaches it over HTTPS, with `accept`
   ("Accept the certificate it shows"). Plain HTTP: what is sent to it, its
   password or key too, could be read on the network, with `accept` ("Use
   plain HTTP"). Each has `stop` ("Stop"). Nothing is sent to the device
   before the person accepts.
2. **Accepting** is answered at once with a `progress` step; the outcome
   follows as `setup.updated`, within 7.5 s (the handshake's 3 s and the
   try's 4.5 s). Over HTTPS it learns the certificate the device shows by a
   handshake alone, then asks it with only that certificate accepted, as
   `add` tries a device: what answers the asking is what showed the
   certificate, or the asking fails. Over plain HTTP it asks the device so.
   When it answers, `devices.json` keeps the new SHA-256 (none over plain
   HTTP) and the device runs with it: the same device, with its id, so the
   home keeps its name, rules and history. The `done` step names the
   device. When it does not answer in time, an `error` step says why and
   goes back to the choice; nothing is kept.
3. **Stop** ends it with nothing changed.

### At its address, not answering

A device that has an address of its own and does not answer, and is not
held back, gets:

1. **For a device added from what a search found,** a search first: a
   `progress` step while the module asks the network for the device's
   description's service types for 3 s, then the choice below as
   `setup.updated`. An instance with the device's announced name (compared
   without case) that its description matches, at another address than the
   device has and where no other device of the module with that description
   is, is offered first as `found` ("Use 192.168.1.31:8443"). For a
   device with a remembered certificate the module first completes a
   handshake at each such address, at most 4, all together and within the
   handshake's 3 s, and offers only the first, in the order found, that
   shows the remembered certificate: "Found on your network under its name
   example-plug-1a2b3c, where it shows its remembered certificate." A
   handshake alone is made there: no request and nothing of the sign-in.
   Something that announces the device's name and shows another
   certificate is not offered. Over plain HTTP with a sign-in, choosing a
   found address sends the sign-in there, which the person confirms by
   choosing. Nothing else is asked there before. When nothing was found,
   the step says that the module looked for the name.
2. **A choice** that names the device where it was asked ("The Example
   HTTPS plug at 192.168.1.20:8443 does not answer: HomeSM asked it
   there."), with `address` ("Enter another address"; over plain HTTP with
   a sign-in it says that the sign-in goes to the address entered), `again`
   ("Try again") and `stop` ("Stop"). For a device whose secure connection
   failed it is "The device's secure connection failed": it answered, but
   not securely, nothing was sent, and something else may be answering at
   its address. A device at a host its description writes out gets `again`
   and `stop` only: there is no other address to enter.
3. **Enter another address:** a form of the one setting that is the
   device's whole host, filled with what it is now; its text says that the
   new address is taken only when the device answers there, and that the
   device keeps the one it has otherwise. An address taken by another
   device of the module with the same description is refused.
4. **Asking**, at the found address, at the new one or once more at its
   own, within 4.5 s, as `add` tries a device: over HTTPS with only the
   remembered certificate accepted, otherwise every poll must read
   (Modbus: the first value). The device's pace holds: while an answer
   429's wait holds nothing is asked and the step says for how long; while
   its floor holds (5 s over HTTPS) the step answers at once with a
   `progress` step and the outcome follows as `setup.updated`, and its own
   task asks nothing meanwhile, so one request is under way at a time. A
   new address is taken only when the device answers there: `devices.json`
   keeps it, and the device runs with it, with its id, its name, its rules
   and its history; the `done` step names the device. Another certificate
   at an address the person entered leads to "Another certificate at the
   new address", which names both addresses and no announced name, says it
   may be another device and has Stop first; accepted, the new address is
   kept with the certificate. A found address never leads to it: one that
   shows another certificate when it is asked (it showed the remembered one
   at the handshake) gets an `error` step, "Another certificate at that
   address", and is not offered again. A device that does not answer gets an
   `error` step with the reason, which goes back to the choice it was made
   from (with the address found under its name, when that was it).
5. **Stop** ends it with nothing changed.

A secure connection that fails for another reason than another
certificate (the remembered certificate shown without its key, a broken
handshake) sends nothing; the module's health names the device with "its
secure connection failed", the library's words go to the log only, and the
device is one that does not answer.

An answering device and one with no address of its own are answered 1002;
an unknown device is 1001; no device at all is an `error` step.

## How each protocol is run

Each device is one task. It sleeps until its next poll, a command's
deadline or a value turning stale; nothing is read more often than the
description says, but for one retry after a failed request.

| Protocol | Values | Commands |
|---|---|---|
| HTTP | each poll at its interval, the first at once, one request for each device at a time; HTTP/1.1 or HTTPS (TLS 1.2 and 1.3), one connection per request; basic, bearer or header authentication; a JSON answer read with JSON Pointers (a plain text answer is read with the pointer ""); an answer 3xx is an error and its `Location` is never read; an answer 429 with `Retry-After` puts every request off until then, commands too | a request with its method, path and body, to the address the person entered (a description that writes its host out has no commands); a 2xx answer is the device's acknowledgement, and the answer is read with the capability's pointers; when it does not show the new state, the polls it comes from run as soon as the device may be asked. A command during a wait an answer 429 asked for fails at once and says when the device can be asked again |
| Modbus TCP | function codes 1–4 at each value's interval; values with the same table and interval within 8 unused registers of each other are read together, at most 64 registers, and one by one from then on if the device refuses such a read; `bool`, `u16`, `i16`, `u32`, `i32`, `f32`, `u64`, `f64` with the description's word order; one connection per device, kept open | a coil (code 5), one register (code 6) or several (code 16), from the template's value; the device's answer is its acknowledgement, then the value is read back |
| MQTT | one connection to the broker for all devices and [topics](#mqtt-topics) (MQTT 3.1.1, QoS 0, keep-alive 30 s); each device's topics subscribed again after every reconnection, a described device's without wildcards; a JSON payload read with a pointer, a plain one as its text; events matched by topic, pointer and `equals` | published at QoS 0, `retain` as described; MQTT gives no acknowledgement, so the device's own message must show the new state |

**Outcomes.** A command is checked at once against the catalogue and the
description's limits, and refused with 1002 or 1003 if it does not fit.
Otherwise:

| Outcome | When |
|---|---|
| `confirmed` | a reading after the command shows the state it leads to (`on` true after `turn_on`; the `level` that `set_level` asked for, within a hundredth of the value's range or its step), or the device acknowledged a command that has no state (`identify`) |
| `sent` | published over MQTT with nothing to show it, or acknowledged by a device whose description has no value that shows the new state |
| `failed` | the device could not be reached, or refused (an HTTP error, a Modbus exception), with the reason |
| `unknown` | nothing showed the new state before the deadline |

**Reachability.** An HTTP or Modbus device is `offline` after two failed
requests in a row, and its values `unavailable`; the first failure is
retried within 5 s, then every interval but at least every 10 s and at most
every 60 s. An MQTT device follows its availability topic when it has one
(Tasmota's retained `LWT`), and otherwise is online while the broker
connection is and it is heard. When the broker connection drops, every MQTT
device is offline; the module reconnects after 1 s, doubling to 60 s. A
device that answers again is read in full at once.

**Stale values.** A reading older than the capability's `reports_every` is
sent again as `stale`; for a polled value, older than two intervals and the
time-out.

## The device

| Field | From |
|---|---|
| id | `dev_` and 10 random letters and digits, given when it is added and kept in the module's file |
| identifier | HTTP: `ip` and the address, or `vendor` `http:<host>`; Modbus: `vendor` `modbus:<host>:<port>/<unit>`; MQTT: `vendor` `mqtt:<base topic>`; an MQTT topic: `vendor` `mqtt:<topic listened to>` |
| maker, model, kind, description | the description; an MQTT topic: `MQTT`, `Topic`, `message_topic`, none, and its topic as `suggested_name` |
| reconnect | `needed` while it is held back for a certificate problem; `none` with no address at all (MQTT, a topic); else left out ([a device that does not answer](#a-device-that-does-not-answer)) |
| parts | the description's parts with their kinds and titles; each capability with its features (a command it maps brings the feature that command needs), limits and the optional values it reads |

## Its file

`devices.json` in the data folder, format 1: the broker (address, port,
user, password) and each device's id, description and settings, and, for a
device over HTTPS at an address the person entered, `tls_sha256`: the
SHA-256 of the certificate it showed when it was added or when the person
last accepted a new one, 64 lower-case hexadecimal digits; for a device
added at the address a search found it at, `mdns_name`: the name it
announced there, by which Reconnect looks for it. An MQTT
topic is a device with the description `mqtt-topic`, which no description
file can have (an id is `<maker>.<model>`), and the settings `listen`,
`publish` (left out when empty) and `retain`. The file is written whole,
through a temporary file and with access for the module's
user only, at every change; `backup` copies the whole data folder,
descriptions included. A file that cannot be read is kept as
`devices.json.broken` and the module starts without devices, its health
`degraded` with the reason. A device whose description is no longer loaded
stays in the file, is named in the health and comes back with its
description.

## Health

`ok`, or `degraded` with every problem in the detail. The files that were
not loaded come first: "{n} descriptions not loaded:" ("1 description not
loaded:" for one), then each file with its first problem on a line of its
own. The other problems follow on the line after them, divided by
semicolons: a device that cannot run, has a certificate problem or whose
secure connection failed (named by its maker, model and address), the
file, and the service types a search does not ask for, past the first 16.
When a broker is set, the network `mqtt` is `starting`, `running` or `failed` with the
reason.

## What it was verified with

- **Stand-ins** for devices over HTTP, HTTPS, MQTT and Modbus TCP, added
  through the set-up conversation, read and commanded; one of them a Tasmota
  plug with energy metering.
- **Not verified:** a real device, also over HTTPS or found by mDNS
  ([targets](../targets.md#not-shown-on-real-hardware)).

## Limits

| Limit | Value |
|---|---|
| Devices | 100 |
| Description files read, and the size of one | 200; 256 KiB |
| Settings, polls, parts per description | 10, 10, 64 (the format's own) |
| Shortest interval of a poll or a Modbus read | 1 s |
| An HTTP answer | 64 KiB |
| An HTTP request | 5 s, or the description's time-out up to 30 s, for the whole exchange; connecting and the TLS handshake 3 s each within it |
| Polls of a device over HTTPS at an address the person entered | at most every 5 s (the cost of a handshake on a small board is not measured), counted from the asking that added or reconnected the device, whose answers are its first values; a command goes when it is sent |
| Requests to a host written out, HTTP or Modbus, for every description | at most once a minute, by the host, whichever device, Add or "Try on a device" asks it, counted from the asking that added or reconnected the device, whose answers are its first values; such a description has no commands and sends no setting there, its port and Modbus unit included |
| A wait an answer 429 asks for | `Retry-After` in seconds or as a date, at most 1 hour; it holds commands, Reconnect, Add and "Try on a device" too |
| These two, when the device's task starts again (a new certificate, a changed description) | kept; a new start of the module begins them anew |
| Addresses whose pace is kept beside the devices' (an address asked from a conversation, a host written out) | 100; those whose waits are over go first |
| Requests under way for one device | 1; one connection for each request |
| The header sign-in's name; its key | 64 characters; 1,024 characters, no control character |
| A host written out | 253 characters |
| Addresses a name resolves to, kept for one connection | 16 |
| A Modbus request, connecting included | 3 s |
| An MQTT packet; a message a device reads | 128 KiB; 64 KiB |
| Topics per MQTT device | 32 |
| MQTT topics added with "Add an MQTT topic" | 50, among the 100 devices; one subscription each |
| A topic, listened to or published to | 256 characters |
| A topic's message as `text` | 1,000 characters; a longer one is cut and ends with "…" |
| Messages one topic takes | 10 a second, 10 at once; the others dropped and counted in `dropped`, reported at most once a second and logged at most every 10 minutes |
| A topic's values (`text`, `number`) | at most once a second: the first message at once, the latest of the second when it ends; `received` for every message taken |
| Copies of a message matching several subscriptions | dropped when they arrive within 100 ms, up to one per other subscription |
| Messages and commands waiting for one device | 16 |
| Requests waiting for the broker connection | 64 |
| Trying a device or a broker in a set-up step | 4.5 s; MQTT listens 3 s; Reconnect's asking at an address the same |
| Accepting a certificate in Reconnect | 7.5 s: the handshake's 3 s and the try's 4.5 s; the step answers at once, the outcome follows |
| Handshakes at addresses found under a device's announced name in Reconnect | 4 addresses at most, all together, within the handshake's 3 s, for a device with a remembered certificate; a handshake alone |
| Entries of a description's `match` | 50; a service type 70 characters; an mDNS entry's TXT keys 16 of at most 32 characters, each value or pattern 120 characters, a name's pattern 200 characters |
| A setting's pattern | 2,000 instructions compiled, groups nested 16 deep, counts up to 100 |
| A pattern of an mDNS entry (a name, a TXT value) | 200 instructions compiled, each alternative anchored; for a generic service type, an exact TXT value or a pattern that begins with 3 fixed characters in each alternative |
| A search of the network | 16 service types in one question, the others named in the health; it listens the whole 3 s; one search under way at a time, the conversations that ask meanwhile sharing the next |
| Matching the answers of one search | 2,000,000 steps of the patterns, all answers together, in the search's task; the answers past them are left out and the log says so |
| What a search takes from an answer | an IPv4 address of the home network, not this machine's; a name of one DNS label, at most 63 bytes, with no control or hidden character; the kit's 9,000 bytes read, 32 questions skipped, 64 records, 64 name pointers followed, 32 TXT entries of 120 characters, 64 instances kept (only those a description matches count) |
| Found entries in one conversation | 64, never stored; a device added from one keeps its announced name |
| A reach of a description from the marketplace | 48 lines, one for each mDNS entry among them; one that reaches more is refused |
| Trying a description: messages kept, an answer shown, rows of the report | 64; 2,000 characters; 200 |
| Open set-up conversations | 8; one left alone for 10 minutes ends |
| A text reading or setting | 256 bytes |
| A command's text | 256 bytes, or the longest the catalogue gives the argument, in characters (`publish`'s 1,000) |

## What it does not cover

Client certificates, HTTP/2, a redirect (never followed), Modbus RTU on a
serial line of the machine itself (a meter on RS-485 is reached
through a Modbus TCP gateway), MQTT over TLS or WebSocket, MQTT 5 (its
"no local" would leave HomeSM's own messages out; HomeSM tells them apart
as above), QoS 1 and 2, finding a device by SSDP or by an mDNS answer over
IPv6 (only mDNS over IPv4 is read), a device that announces itself without
being asked (the module asks and listens for 3 s, and nothing more), and
templates inside text (a text payload is a constant; arguments go in through
`$arg` and HTTP path placeholders).
