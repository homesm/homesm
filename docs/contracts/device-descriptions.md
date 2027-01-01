# Device descriptions

A device description says, as data, what one device model is and does: how it
is recognised, its kind, its parts and capabilities, and how each value is
read and each command sent. The module for its protocol reads it. Most
devices need no code at all; this is the first way HomeSM supports a new
device ([architecture.md, "Data before code"](../architecture.md#data-before-code)).

The shape is defined in
[`contracts/schemas/device-description.schema.json`](../../contracts/schemas/device-description.schema.json).
Examples are in [`contracts/examples/device-descriptions/`](../../contracts/examples/device-descriptions/):
a Zigbee lamp, a Zigbee leak sensor, a plug over HTTP, a plug over HTTPS
with a key in a header that is found on the network by mDNS, a sensor over MQTT and an energy meter over Modbus.

## What a description holds

| Field | What it holds |
|---|---|
| `id` | `<maker>.<model>`, unique in the catalogue |
| `maker`, `model`, `title` | as people know the device |
| `protocol` | `zigbee`, `matter`, `http`, `mqtt` or `modbus`: which module reads it. `http`, `mqtt` and `modbus` are read by the [described-devices module](../modules/described.md) |
| `kind` | the declared kind ([capabilities](capabilities.md#kinds)) |
| `match` | how the module recognises the model, at most 50 entries, each for one way of finding it: Zigbee manufacturer and model strings; Matter vendor and product ids; an mDNS service type, a pattern over the instance's name and TXT values ([below](#finding-a-device-on-the-network)). Left out for devices that are only added by hand |
| `settings` | what a person enters when adding it (an address, a password), as set-up form fields |
| `connection` | for HTTP, MQTT and Modbus: the base address, authentication, the Modbus address and line settings, the MQTT base topic and availability |
| `polls` | requests repeated on a timer, for devices that do not report by themselves |
| `parts` | each part with its kind if it differs, its Zigbee endpoint, and its capabilities |
| `notes` | shown to the person adding it: how to pair it, known quirks |

The `connection`, by protocol. Every text in it may hold `{setting}`
placeholders, filled from what the person entered:

| Protocol | Fields |
|---|---|
| HTTP | `base` (`http://{host}` or `https://{host}`, with a path prefix if the device needs one); `auth` (`none`, `basic`, `bearer`, `header`) with `user` and `password`, or `token`, or `header` and `key` ([below](#https-and-a-secret-header)); no authentication is sent when they are empty after filling; `timeout` (5 s when left out, at most 30 s) |
| Modbus | `transport`: `tcp` (when left out) reaches `host` and `port` (502 when left out) over Modbus TCP, the device itself or a gateway in front of its serial line; `rtu` is a serial line of the machine. `unit` is the device's Modbus address. `baud` and `parity` are the serial line's settings: the machine's own line for `rtu`, the gateway's serial side for `tcp`. `word_order` for values over two registers, `big` when left out |
| MQTT | `base_topic` (`tele/{topic}`); `availability`: a topic and a `map` to true (online) and false (offline). The broker is not part of a description: it is the same for every MQTT device and set once in the module |

Each capability a part uses may carry:

- `features` and `limits`: what this model supports, inside the catalogue's
  ranges;
- `reports_every`: how often the device reports at the latest; a value older
  than that is shown as stale;
- `values`, `commands`, `events`: how each is read, sent or recognised, in the
  description's own protocol.

## How a value is written

A description's file, and every other YAML file of a marketplace item, holds
values written in one of these ways, and nothing else:

- in quotes (`"..."` or `'...'`) or as a block (`|`, `>`): a text;
- without quotes, a number in plain decimal: an optional `-`, digits with no
  leading zero (a lone `0` is one), and optionally `.` and digits. No `+`, no
  exponent, no `_`, no octal or binary, no `.inf` or `.nan`;
- without quotes, a whole number in hex: `0x` and one to eight hex digits, in
  either case (`0x0156`, `0x1f`), with nothing before it. No `0X`, no sign,
  no `_`;
- without quotes, `true` or `false` in lower case: a truth;
- without quotes, a text that is not empty, begins with none of `0` to `9`,
  `+`, `-`, `.`, `~`, and is none of `true`, `false`, `yes`, `no`, `on`,
  `off`, `y`, `n`, `null` in any case;
- empty, only in a payload or a body.

No tag, no anchor, no alias and no merge key (`<<`). The rule looks at how a
value is written, never at how a YAML reader reads it, and holds for values,
not for the names of fields: `"on":` and `on:` are both a key. A key is a
name whatever its form, written plainly, in quotes, after `?`, or even as a
list or a mapping; of a key only a tag, an anchor, an alias or a plain `<<`
is refused, said at its mapping's place. A key that is a list or a mapping
has no place of its own, so its value is said at its mapping's place too. So
`model: "3EM"`, `offset: -0.5`, `address: 0`, `address: 0x1F`,
`mireds: true`, `path: /relay?on=1` and `model: Plug One` are taken, and
`1_000`, `+12`, `0X1F`, `-0x1F`, `+0x1F`, `0x`, `0x1G`, `0x1_F`,
`0x123456789`, `0o17`, `0b101`, `1e3`, `.5`, `010`, `.inf`, `~`, `Yes`,
`ON`, `Null`, `2021-03-04`, `12:30`, `1.2.3`, `192.168.1.5` and `-x` without
quotes are not. A register
or a cluster that a manual gives in hex is written as the manual writes it.
Hex stands wherever a number may, with a fraction or without (`scale: 0x3E8`,
a setting's `minimum: 0x1`), and each side's reader reads it there as that
number.

The module for described devices (for every description it reads, the
home's own, a built-in one and one from the marketplace), Share, the
marketplace's check and the description editor each apply the rule before
their YAML reader's own rules; what breaks it is refused as `schema`, at the
value's place and line (an empty value of a key at its key's line). The
schema then says which kind a place takes: at every place where it takes
only a text, outside a payload or a body (where an argument's `$arg` takes
only a text), a number or a truth (`model: 1000`, `mdns_txt: {ver: 2}`,
`transport: 1`, `firmware: 0x1F`), and every value the rule refuses there
but for a tag, an anchor, an alias or a merge key (`model: 1_000`,
`model: 3EM`, `model: yes`, `title:` with no value), is refused with the
fourth sentence. The sentence of plain digits is said only where a number
may stand. Each side derives those places from the schema; the module holds
them as a list its tests compare with the schema. Each says one of four
sentences, after the field:

| What | The sentence |
|---|---|
| a text the rule does not take without quotes, and an empty value outside a payload or a body, where a number or a truth may stand | "{field}: write this value in quotes. A text that begins with a digit, +, -, . or ~, or is yes, no, on, off, true, false, y, n or null, needs quotes." |
| a number written otherwise than in plain decimal or in hex, where a number may stand | "{field}: write this number in plain digits, such as 8080 or -0.5." |
| a tag, an anchor, an alias or a merge key | "{field}: a description holds no tag, anchor, alias or merge key." |
| where only a text may stand: a number, a truth, or any other value the rule refuses | "{field}: a text belongs here: put the value in quotes." |

Each side learns how a value is written from the file's own text: the
module and Share from the events of the parser its YAML reader is built on
(`granit-parser` under `serde-saphyr`), which give each scalar's style, its
tag and anchor, each alias, and the bytes the scalar stands on; the
marketplace's check from its reader (`js-yaml`), which tells it where each
node opens and closes in the text; the editor from its own reader, which
keeps each value's text as written. The three are held together by the
[shared cases](marketplace.md#sharing-from-the-app), which hold each form
above, taken and refused, with each refusal's place, line and sentence.

The rule holds for a description of every protocol. Share and the
marketplace's check hold a Zigbee or a Matter description to it as well, and
then refuse it as `protocol_not_open`, since the marketplace takes HTTP or
HTTPS, MQTT or Modbus descriptions only: a cluster written `0X0500` is
refused as `schema` first. The module for described devices reads
only those three protocols; a Zigbee description is read by the Zigbee
module, with its own reader.

## HTTPS and a secret header

- **HTTPS.** `base` may begin with `https://`. The kind of address decides
  which certificate is accepted, and no field says it. An address the person
  enters (`https://{host}`): the certificate the device shows when it is
  added is accepted, and its SHA-256 is kept for that device; from then on
  only that certificate is, and the handshake's signature is checked with
  its key. A device that later shows another certificate is offline with
  that problem until the person accepts the new one (it happens after a
  reset or a firmware update). A device added over HTTPS whose description
  later says `http://` is not asked over plain HTTP until the person
  confirms it, and one added over HTTP whose description later says
  `https://` is not asked until the person accepts the certificate it
  shows. A host the description writes out (`https://api.example.com`): its
  certificate is checked against the machine's root certificates and never
  pinned.
- **A secret header** is the fourth sign-in, `auth: header`, with `header`,
  the header's name, fixed text of letters, digits and hyphens, at most 64;
  and `key`, its value: a template that holds exactly one setting of the
  password type, with fixed text around it if needed (`{api_key}`,
  `Token {api_key}`), at most 1,024 characters, with no line end and no
  other control character. One header.
  These names are refused, in any case, since they say how a request is
  carried: `host`, `content-length`, `content-type`, `connection`,
  `transfer-encoding`, `te`, `trailer`, `upgrade`, `expect`, `keep-alive`,
  `accept-encoding`, `user-agent`, `cookie`, `forwarded`, and a name that
  begins with `proxy-` or `x-forwarded-`. A value that, filled in, holds a
  line end or another control character is never sent: the request is
  refused before anything leaves.
- **A host is one setting or written out.** In every description the host
  of `base`, and a Modbus `host`, is exactly one setting (`{host}`: the
  address the person enters) or fixed text with no setting at all (a host
  written out). A host put together from a setting and fixed text
  (`https://{account}.example.com`) is refused when the description is
  read.
- **Three rules hold for a host written out**, HTTP's or Modbus's, in
  every description, the person's own too:
  - it is sent no setting: not in the port or the path its address adds,
    the path or query of a poll, a sign-in, the header's key or a Modbus
    unit;
  - it is asked at most once a minute, by the host: whichever device asks
    it, and adding or trying a device too;
  - it is only read: the description has no commands, since nothing a
    person enters may go there and a command could then say nothing of
    whose it is.

  A description that breaks one is refused when it is read.
- **A redirect is never followed:** an answer 3xx is an error. An answer
  429 with `Retry-After` puts every request off until then: a command's,
  and asking the device again in Reconnect, adding it or trying it, too.

## Finding a device on the network

An HTTP or Modbus description may say how its device is found on the home
network, so that "Add a device" lists it and puts its address in the form.
Only mDNS is read for this (DNS-SD over multicast DNS); SSDP is not.

- **An entry of `match` is for one way of finding,** never mixed: Zigbee
  (`zigbee_manufacturer`, `zigbee_model`), Matter (`matter_vendor_id`,
  `matter_product_id`) or mDNS. An mDNS entry holds:
  - `mdns_service`, the service type without `.local` (`_example-plug._tcp`);
  - optionally `mdns_name`, a pattern over the instance's name, in the
    pattern subset of set-up fields
    ([described devices](../modules/described.md#its-descriptions)),
    anchored in each of its alternatives (`^example-plug-[0-9a-f]{6}$`,
    `^plug-a$|^plug-b$`; never `^a|b$`, which matches any name that begins
    with `a`), and small: 200 instructions compiled at most;
  - optionally `mdns_txt`, at most 16 TXT keys in lower case, each with a
    value that is `*` (the key is there, with any value), a pattern written
    so (`^EP[0-9]+$`), or the exact value (`EP1`). TXT keys are compared
    without case, values as they are.

  An instance matches an entry when its service type is the entry's, its
  name fits the pattern and it carries every TXT key the entry names, each
  with a fitting value.
- **The found address fills the one setting that is the whole host,** as
  the address the person enters does: a description with an mDNS entry
  takes its host whole from one setting (`https://{host}:8443`, a Modbus
  `host` of `{host}`). The announced port fills a whole-number setting that
  is the whole port (`http://{host}:{port}`, a Modbus `port` of `{port}`)
  when the description has one, and is not used otherwise.
- **A generic service type is narrowed.** The service types that many kinds
  of device announce (`_http._tcp`, `_https._tcp` and the others listed in
  [`contracts/mdns-services.json`](../../contracts/mdns-services.json)) are
  taken in an entry only with an exact value of `mdns_txt`, or a pattern of
  `mdns_name` or `mdns_txt` that begins with at least 3 fixed characters in
  each of its alternatives (`^acme-p1-.*$`; not `^.*$`, `*` or `^pl.*$`),
  in every description. A description from the marketplace names none of
  the service types HomeSM's own modules find, which the same file lists by
  module, nor a generic one with the start of a name such a module takes
  as its devices' (the file's `named`: `_http._tcp` named `tasmota…` or
  `shelly…`, compared without case), and an entry on such a type with no
  name could be any of them
  ([marketplace](marketplace.md#a-description-from-the-marketplace)).
- **When two descriptions match one device,** each gives an entry of its
  own: the home's own description first, then a built-in one, then one
  from the marketplace. The person chooses. A device that is added already
  is listed once, as added, under the description it was added with:
  another description that matches it at the same address and port gives
  no entry for it. The same address at another port is another device.
- **Who listens, and when:** the module for described devices, only inside
  a conversation that is open (adding a device, Reconnect, trying a
  description on a device), and only when a loaded description, or the
  draft being tried, has an mDNS entry. It asks once for the service types
  and listens for 3 s. Nothing listens between conversations, and the core
  does not listen.
- **A changed `match` is a change of reach:** what a description from the
  marketplace reaches has a line for each mDNS entry of its match (its
  service type, and the name's pattern and the TXT entries as its detail:
  "looks on your network for ..."), and an update that changes them asks
  again.

## Bindings

A binding says where a value comes from or where a command goes, and how the
device's encoding becomes the catalogue's.

| Protocol | A value comes from | A command goes to |
|---|---|---|
| Zigbee | a cluster and attribute (with a manufacturer code if needed), and the reporting to set up | a cluster command with a payload, or an attribute write |
| Matter | a cluster and attribute | a cluster command |
| HTTP | a poll and a JSON Pointer into its answer | a request: method, path, body |
| MQTT | a topic and a JSON Pointer into its payload | a topic and a payload |
| Modbus | a register table, address and type, read on a timer | a coil or holding register |

**For standard Zigbee and Matter clusters no binding is written:** the module
knows how On/Off, Level Control, Color Control and the measurement clusters map
to their capabilities, and the description only says which capabilities the
model has and its limits. Bindings are for what is not standard: a value in a
maker's own attribute, a sensor that reports through a cluster meant for
something else (a leak sensor through IAS Zone).

**Conversions** are declared, never programmed: `scale` and `offset` (device
value × scale + offset), `map` for enumerations and booleans (`"ON"` → true),
`bit` to take one bit of an integer, `mireds` for colour temperature. A
command's payload is a template in which `{"$arg": "level"}` is replaced by the
argument, converted the other way. There is no script language here, as
there is none in rules.

- **Reading, in order:** `bit`, then × `scale` + `offset`, then `mireds`
  (to kelvin), then `map`. A number written as text (`"23.5"`) is read as a
  number. A value that then does not fit the catalogue's type and range is
  not reported.
- **A template's `{"$arg": name}`** becomes the argument: through `map`
  (the catalogue's value to the device's), or to mireds when `mireds` is
  true, then × `scale` + `offset`, then rounded when `round` is true. A
  duration argument is put in as seconds. An optional argument that was not
  given leaves its object member out, and is `null` in an array.
- **An HTTP path** may hold `{name}` placeholders for a command's arguments
  or for settings, URL-encoded when filled; a poll's path, for settings. A
  setting that is not of the password type may stand in any path; a
  description from the marketplace sends a password only in the sign-in
  ([marketplace](marketplace.md#a-description-from-the-marketplace)). A
  body that is a string is sent as text, anything else as JSON.
- **An MQTT topic** (of a value, an event, the availability or a command)
  is under the base topic, or absolute when it starts with `/`
  (`/cmnd/{topic}/POWER`), with `{setting}` placeholders. A payload that is
  a string is published as that text, anything else as JSON. A message that
  is not JSON is read as its text, so a plain `ON` is read with no pointer.
- **A command is confirmed** by the state it leads to: `turn_on` by `on`
  becoming true, an argument named like one of the capability's values
  (`level`, `kelvin`) by that value. An HTTP command's answer is read with
  the pointers of the capability's values, as a poll's would be; otherwise
  the module reads the value again, and over MQTT it waits for the device's
  message.

## Checks

The contract check (`tools/contracts/validate.mjs`) refuses a description
whose kind, capabilities, values, commands, events or features do not exist
in the catalogue; whose bindings are in another protocol than its own; whose
polls, settings or command arguments are named but not defined. The module
checks the rest when it loads it: a cluster it does not support, a host put
together from a setting and fixed text, the three rules of a host written
out ([above](#https-and-a-secret-header)), an entry of `match` that mixes
ways of finding, a pattern outside the subset, a generic service type that
is not narrowed, and an mDNS entry in a description whose host is not one
setting ([above](#finding-a-device-on-the-network)).

The module and Share hold every value to the rule of how it is written
([above](#how-a-value-is-written)) before their own checks, by one function
(`written::refused`); the examples are held to it by the module's tests.

## Where descriptions come from

- **The project** writes the descriptions for the devices it tests, and
  ships them with the module.
- **Anyone** can share one in the marketplace: the automatic check decides,
  and it is listed as Community, with its author's name. A description from the marketplace is held to rules of its own on
  the addresses it reaches and on where a password goes
  ([marketplace](marketplace.md#a-description-from-the-marketplace)).
- **A person** can write one for their own device in the description editor,
  test it against the device, and keep it in their home
  ([described devices](../modules/described.md#describing-a-device)).

A module reports which description matched a device (`description` in the
[module protocol](module-protocol.md#devices-parts-capabilities)), so the
device page can say what the device is known as and where that knowledge came
from.
