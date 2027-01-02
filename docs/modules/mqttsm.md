# mqttsm, the MQTT broker

mqttsm is HomeSM's own MQTT broker: the place where MQTT devices, bridges such
as Zigbee2MQTT, HomeSM's MQTT modules and other systems on the home network
meet. It is a role of the HomeSM executable, so its code is in the same
program file as HomeSM's MQTT clients and its pages are shared with them in
memory. It runs in two ways:

- **As a module** (`homesm module mqttsm`): the core starts it when the home's
  broker is turned on, and HomeSM manages its accounts and permissions.
- **On its own** (`homesm mqttsm --config <file>`): a broker for any home,
  set up with a YAML file.

Its priorities, in order: it keeps running and loses nothing it promised to
keep; it uses little memory, with every queue bounded; it uses little
processor time; its code is small.

## Where it belongs

mqttsm is a process of its own and never shares one with other modules: every
MQTT device in the home depends on it, and it reads input from every one of
them. A fault in another module never stops it, and a fault in it never stops
another module. The core supervises it like any module.

It is written from scratch on HomeSM's own MQTT crate, `homesm-mqtt`, which
holds the packets of MQTT 3.1.1 and 5 and their encoding. The same crate is
the one HomeSM's MQTT clients use, so the protocol code is in the program
once.

## What it speaks

| | |
|---|---|
| Protocol versions | MQTT 3.1.1 and MQTT 5, on the same port; MQTT 3.1 is refused with the 3.1.1 return code 1, a version after 5 with MQTT 5's reason 0x84 |
| Quality of service | 0, 1 and 2, in both directions |
| Retained messages | kept, given to new subscriptions, and kept on disk across restarts |
| Last will | sent when a client goes without disconnecting; MQTT 5's will delay is honoured |
| Sessions | clean and persistent; MQTT 5's session expiry; a persistent session's subscriptions survive a restart of the broker |
| MQTT 5 | reason codes and reason strings, session and message expiry, topic aliases from clients and to the clients that allow them (the first 16 topics of a connection), receive maximum, maximum packet size both ways, subscription identifiers, no local, retain as published, retain handling, shared subscriptions (`$share/<group>/<filter>`), user properties, response topic and correlation data passed on, server keep alive, assigned client identifiers |
| Not offered | MQTT 5's enhanced authentication (`AUTH`), which is refused with "bad authentication method"; MQTT over WebSocket; bridges to other brokers |
| Transport | TCP, on the address set (`0.0.0.0:1883` unless set); TLS 1.2 and 1.3 on a port of its own once a certificate is set (8883 unless set); a Unix socket for HomeSM's own modules |

## How it is built

- **One thread.** The broker runs on one Tokio runtime thread. All its state
  (clients, subscriptions, retained messages) lives in that thread, without
  locks. Each connection is a task that reads packets and writes what is
  queued for it.
- **A message is stored once.** A published message (its topic, payload and
  properties) is one allocation, shared by every queue it is put in and by the
  retained store. Fanning a message out to a hundred subscribers costs a
  hundred small queue entries, not a hundred copies.
- **Packets are encoded when they are written.** A queue holds messages, not
  packets: packet identifiers and topic aliases differ per client, so each
  packet is encoded into the connection's write buffer as the socket takes it.
- **Retained messages are sent as the socket takes them.** A subscription that
  matches 2,000 retained messages queues one entry per message (a pointer),
  and the writer encodes them as fast as the client reads. No subscription
  builds 2,000 packets at once.
- **Buffers shrink.** A connection's read buffer starts at 1 KiB, grows to the
  largest packet it meets and shrinks back once that packet is handled. A
  connection with nothing left to write keeps no write buffer, and a queue
  that ran dry gives its room back, so that a burst to many subscribers
  leaves nothing behind once it is delivered.
- **Bounded everywhere.** Clients, sessions, subscriptions per client, queued
  messages and bytes per client, in-flight messages, packet size, topic length
  and depth, retained messages and their bytes: each has a limit below, and
  what happens at the limit is written down.

## Accounts and permissions

Every client logs in with a user name and a password, except on the Unix
socket, whose clients are the machine's own and are named by the socket. A
client with no login, or a wrong one, is refused (3.1.1 return code 4 or 5;
MQTT 5 reason 0x86 or 0x87), counted, and named in the log at most once a
minute for each account and once for all clients without one. Anonymous clients
are allowed only when the standalone file says so.

An account holds:

| Field | |
|---|---|
| `name` | the user name |
| `secret` | how its password is checked: a SHA-256 of a random password of at least 32 bytes that HomeSM made (for devices and bridges), or an Argon2id hash of a password a person chose |
| `publish`, `subscribe` | topic filters the account may publish to and subscribe to, with `%u` for the user name and `%c` for the client id; an empty list allows nothing. A client whose id is not one plain level (it holds `/`, `+` or `#`, or begins with `$`) gets none of the filters with `%c`, which its id would widen |
| `max_packet` | the largest packet the account may send, when it needs more than the broker's limit (a bridge's device list) |
| `note` | what the account is for, shown in HomeSM |

A publish to a topic the account may not publish to is dropped: MQTT 5 clients
get reason 0x87 in the acknowledgement of a QoS 1 or 2 message; MQTT 3.1.1
gives no way to say so, so the message is dropped silently and counted. A
subscription to a filter the account may not use is refused: 3.1.1 return
code 0x80, MQTT 5 reason 0x87. A filter is allowed only when every topic it
can match is allowed.

Argon2id checks use 4 MiB of memory and one runs at a time, so a crowd of
clients reconnecting together never needs more than that. Once a person's
password has passed, the broker knows it until it stops or the accounts change,
and so it does the last one of each account that did not pass: a device that
tries the same password again costs no check. SHA-256 checks of random
passwords cost nothing.

**As a module**, the accounts are HomeSM's: the module role keeps them in its
data folder, and HomeSM adds and removes them as devices, bridges and other
systems are added and removed. **On its own**, they are in the YAML file.

## Accounts for devices

HomeSM's own modules make the accounts of the devices and bridges they add,
so that nobody types a password: on the machine's socket, a module publishes
a JSON request to `$CONTROL/mqttsm/v1`, and the module role answers on the
topic the request names under `$CONTROL/mqttsm/v1/response/`.

| Request | Fields | Answer |
|---|---|---|
| `set_account` | `request` (an id the answer repeats), `reply`, `account`: `name`, `publish`, `subscribe`, `max_packet`, `note` | `ok`, `account`, `password` (32 random characters, new each time; the account keeps its SHA-256), `port` (the one the broker listens on) |
| `remove_account` | `request`, `reply`, `name` | `ok`, `removed` |

A request that fails answers `ok: false` and the `error` in plain words. An
account set again keeps its name and gets a new password and the new rights;
its clients are disconnected, as for an account changed by hand. Only clients
of the machine's socket may publish to the control topic or subscribe under
`$CONTROL/`: a network client is refused, whatever its account allows, so no
one on the network reads a password the broker gives. On its own, without
the module role, the broker refuses control requests.

The [Tasmota module](tasmota.md#adding-a-device) asks for one account per
device it moves to the broker, `tasmota-<MAC>`, limited to that device's
topics, and removes it with the device.

## The home's rules at the broker

- **Retained commands are refused.** A retained message on a topic whose last
  level is `set` or `command`, or that starts with `cmnd/`, is not retained:
  it is passed on as an ordinary message. A retained command would run again
  every time its device reconnects.
- **An empty retained message clears** the retained message of its topic, as
  MQTT says.
- **A client that floods is slowed, then disconnected.** Each client on the
  network may publish 500 messages a second, with bursts of 5,000 (a bridge
  publishes all its discovery configs as it starts); above that the broker
  leaves its packets unread until the rate is back, and after 60 s above it,
  disconnects it and names it. HomeSM's own modules on the machine's socket
  are not held to a rate.
- **A slow subscriber loses messages, never memory.** Its queue holds 1,000
  messages and 1 MiB of payload; a message that finds it full is dropped and
  counted, at any QoS, as Mosquitto does. Retained messages a new
  subscription asked for wait apart, as pointers, and are never dropped. A
  persistent session that is offline keeps QoS 1 and 2 messages up to the
  offline limit.

## Keeping retained messages and sessions

Retained messages and persistent sessions (their subscriptions, and how long
each has left) are kept in `store.mqttsm` in the data folder: a journal of
records, each with its length and a CRC-32, written in one batch every 5 s and
when the broker stops. A topic that changed ten times in those 5 s is written
once, so a device that publishes its state every second wears the flash once
every 5 s, not every second, and a retained message equal to the one kept is
not written at all. When the journal has grown to twice its last snapshot (and
by 1 MiB), it is written afresh as a snapshot, through a temporary file.
Writing happens off the broker's thread. A write that fails (a full disk) is
made good by a snapshot a minute later, and by another every minute until one
succeeds; what the failed write left in the file is written over.

A broker that stops without warning loses at most the last 5 s of changes. A
record that was cut off, or whose CRC does not match, ends the reading and is
cut from the file. A file that is not a store is kept as
`store.mqttsm.broken` and the broker starts empty, its health `degraded`.
Messages queued for a persistent session that is offline are kept in memory
only: a restart of the broker loses them, as their senders were told they
were delivered to the broker.

## MQTT over TLS

Devices and bridges that support it reach the broker encrypted, on a port of
its own (8883 unless set) beside the plain one. They log in with their
account as on the plain port, with the same rights. TLS is rustls on `aws-lc-rs`,
which HomeSM's program already holds for its HTTPS clients, with the rules of
a server anything may reach (`homesm_tls::Link::Outside`).

- **The certificate is the home's own.** It comes as PEM: the server's
  certificate, then the rest of its chain, and its private key (PKCS #8,
  PKCS #1 or SEC 1). As a module it is pasted into the set-up conversation
  `tls`, and line breaks that a text field drops are put back. On its own it
  is in two files that the YAML file names. TLS stays off until a certificate
  is set: mqttsm makes none of its own.
- **A renewed certificate is served without a restart.** The files are read
  again when their contents change: every 30 s as a module, every 60 s on its
  own. Connections made before keep the certificate they got. When the files
  cannot be read, the certificate served before stays, and the health says
  why.
- **Its end is watched.** The health turns `degraded` 14 days before the
  certificate expires, with the date, and says so after.
- **Handshakes are bounded:** at most 64 at once (as many as connections
  waiting for their CONNECT), 10 s each. Connections beyond them are closed at
  once, and their clients try again. A client that speaks no TLS on the port
  is closed.

The certificate's SHA-256 is shown when it is set and is written in the log,
for clients that pin it.

## As a module

The module role speaks the [module protocol](../contracts/module-protocol.md)
and is in the core's list of modules as "MQTT broker" (64 MiB at most). It
keeps in its data folder `mqttsm.json` (the address it listens on, `0.0.0.0:1883`
unless set, its accounts, and the address of MQTT over TLS when it is on),
`tls-cert.pem` and `tls-key.pem` (readable by HomeSM's user only) while TLS is
on, the store, and on Linux and macOS the socket
`mqttsm.sock`, on which HomeSM's own modules connect with every right and no
password. The core names that socket to the modules that talk MQTT
(`--mqtt <socket>`: the [described devices](described.md#adding-a-device) and
[Tasmota](tasmota.md)), whose "Set the MQTT broker" then offers HomeSM's
broker first. A backup holds the folder.

Its set-up conversations:

| Conversation | What it does |
|---|---|
| `account` ("Add an MQTT account") | a choice: "A program of my own" or "Something else" ([below](#an-account-for-a-program-of-ones-own)); the account gets a random password of 32 characters, stored as its SHA-256 and shown once in the last step |
| `remove_account` ("Remove an MQTT account") | a choice of the accounts; the clients that used it are disconnected |
| `forget` ("Forget a retained message") | a form with the topic |
| `tls` ("Set up MQTT over TLS") | a form: the certificate, its private key and the port (8883); `done` with the port, the certificate's SHA-256 and the date it is valid until. A certificate set again on the same port serves new connections at once; another port is opened before the old one closes, so a port in use leaves everything as it was. An empty certificate turns TLS off and removes its files |

### An account for a program of one's own

The `account` conversation begins with a choice:

- **"A program of my own"** asks one thing, the program's name: lower-case
  letters, digits, `-` and `_`, a letter first, 32 characters at most. It is
  the account's user name and the start of the program's topics. The
  account may publish to `<name>/#`, `homeassistant/+/<name>/+/config` and
  `homeassistant/device/<name>/config`, and subscribe to `<name>/#`, written
  out in the account so that the person sees them; its note is "A program
  of my own". A name is refused whose topics are already someone's: the
  names of HomeSM's and the bridges' trees (`homeassistant`, `homesm`,
  `zigbee2mqtt`, `zwave`, `shellies`, `tasmota`, `tele`, `cmnd`, `stat`,
  `esphome`), and any name that is the first level of a filter of another
  account (`%u` counting as that account's name; a first level that is a
  wildcard or holds `%c` is no one's tree). So a program reads and writes
  only its own topics, and announces only under its own node, where the
  [MQTT devices module](mqtt.md#mqtt-discovery) keeps its devices
  apart from every other's. One account for each program.
- **"Something else"** asks the user name (letters, digits, `.`, `_` and
  `-`, 64 characters at most), the topic filters it may publish to and
  subscribe to, and what it is for (200 characters at most). Several filters
  are separated by commas, spaces or line ends, with `%u` for the user name
  and `%c` for the client's id; a topic level with a space in it cannot be
  written here. Each filter is checked, and one that is not a filter is
  named; a filter whose first level is a program's name is refused, as that
  tree is the program's.

The last step shows the user name, the password (once), the address (this
machine's address on the person's network) with the plain port and the TLS
port when TLS is on, and the two rules in words: where it may publish and
what it may subscribe to. A name already taken, one of the wrong shape, a
filter that is not one, or filters longer than 4,000 characters come back
as the form with the reason.

The words of this conversation are in
[every language HomeSM is shown in](../contracts/api.md#languages), by the
language the conversation starts with (`de`, `de-AT`); another language gets
English. The module's other conversations are in English.

An account that is removed or changed takes effect at once: its clients are
disconnected (MQTT 5 reason 0x98, administrative action), so their next login
is checked against the new one.

Health, sent again when a figure changes and at most every 30 s: `ok` with the
clients connected, the retained messages and their size, and the
subscriptions, and the TLS port when TLS is on; `degraded` with the reason
when the store could not be read (or lost its cut-off tail), `mqttsm.json`
could not be read, MQTT over TLS is set but cannot be served (its files or
its port), or its certificate expires within 14 days or has expired;
`failing` when the broker could not listen, such as another broker holding
port 1883.

## On its own

```yaml
listen: 0.0.0.0:1883
data: /var/lib/mqttsm
anonymous: false
refuse_retained_commands: true
accounts:
  - name: zigbee2mqtt
    password: "argon2id$m=4096,t=3,p=1$<salt hex>$<hash hex>"
    publish: ["zigbee2mqtt/#", "homeassistant/#"]
    subscribe: ["zigbee2mqtt/#", "homeassistant/status"]
    max_packet: 8388608
    note: the Zigbee bridge
tls:
  listen: 0.0.0.0:8883
  cert: /etc/mqttsm/fullchain.pem
  key: /etc/mqttsm/privkey.pem
```

Every field but `accounts` may be left out (`listen` is `0.0.0.0:1883`,
`anonymous` false, `refuse_retained_commands` true); without `data` nothing is
kept across a restart, and without `tls` there is no TLS port (its `listen` is
`0.0.0.0:8883` unless set; `cert` and `key` are needed). A field the file does not know is an error, so a typing
mistake is found at once. `homesm mqttsm hash` reads a password and prints its
Argon2id hash, in HomeSM's own format; a password HomeSM made is kept as
`sha256$<hex>`.

## Limits

| Limit | Value |
|---|---|
| Clients connected | 500 |
| A packet | 256 KiB, or an account's `max_packet` up to 16 MiB |
| A topic | 1,024 bytes, 32 levels |
| A client id, a user name | 128 bytes |
| Subscriptions per client | 128 |
| Messages queued for a client | 1,000, and 1 MiB of payload |
| Messages in flight to a client (QoS 1 and 2) | 32, or less when the client's receive maximum says so |
| Messages in flight from a client | 32 (the broker's receive maximum) |
| Topic aliases from a client | 32 |
| Messages a persistent session keeps while offline | 1,000, and 1 MiB |
| Sessions kept, connected and offline | 1,000; a new one past it ends the one offline longest |
| A session's expiry | at most 7 days |
| Retained messages | 20,000, and 32 MiB |
| Publishing rate per network client | 500 a second, bursts of 5,000; disconnected after 60 s above it |
| Keep alive | the client's, at most 1,800 s (an MQTT 5 client asking for more is told 1,800 in CONNACK); a client silent for 1.5 times it is disconnected; 0 means none, and TCP keep-alive on every socket (first probe after 120 s idle, then every 30 s) still finds a client that vanished |
| CONNECT after the connection opens | 10 s |
| TLS handshakes under way | 64, 10 s each |
| A certificate's chain, a key | 64 KiB each, a chain of 8 certificates |
| Journal written | every 5 s; 60 s after a write that failed |
| Accounts kept by the module role | 200 |
| A program's name; another account's user name | 32 characters; 64 |
| The topic filters as typed in the form; a note | 4,000 characters each; 200 |

## How it is verified

| What | How |
|---|---|
| Every packet of both versions: encoded, decoded, refused when malformed | unit tests in `homesm-mqtt` |
| Topic names and filters: validation and matching, shared subscriptions | unit tests |
| The broker: connect, subscribe, publish at QoS 0/1/2, retained, wills, sessions, takeover, expiry, limits, permissions, the store | integration tests with a test client over real sockets |
| Broken input | 100,000 mutated packets of every kind and 100,000 random ones with a fixed seed: none panics the decoder, and every packet it accepts survives a round trip (`homesm-mqtt/tests/robust.rs`); garbage before and after CONNECT ends only its own connection |
| Conformance | mqtt-lib's MQTT 5 conformance suite (194 tests for the specification's normative statements): 187 of 187 pass, run one test at a time; the 7 left out are for what mqttsm does not offer (WebSocket, `$SYS` topics, refusing client ids by their characters). Eclipse Paho's interoperability tests: MQTT 3.1.1 passes 9 of 10 and MQTT 5 passes 25 of 27; the others need settings of Paho's own test broker (a keep alive of at most 60 s, and the topic `test/nosubscribe` refused) |
| MQTT over TLS | HomeSM's own client through a TLS bridge: messages of 100,000 bytes (several TLS records) both ways with a client of the plain port, 50 small ones in order; a wrong password refused with its CONNACK, not a closed connection; a plain CONNECT and garbage on the TLS port closed, the port still serving; a certificate replaced while the port runs, new connections shown the new one and the old connection going on; files read again when their contents change, a key that does not fit refused; the `tls` conversation with a certificate pasted into one line, another on the same port, a key that does not fit, the plain port refused, and TLS off; DER times and a certificate's end, the warning 14 days ahead (`tests/tls.rs`, the module role's and `tls.rs`'s unit tests, with two certificates made for the tests (valid until 2126)) |
| The `account` conversation | "A program of my own" in German: its name of the wrong shape refused, the account made with the three publish filters and the one subscribe filter, its note, its password logging in over TCP; the same name refused in English; "Something else" in Ukrainian with filters separated by commas and spaces; each language's texts with their places; names and filters; the reserved trees and a tree another account has (a Zigbee2MQTT bridge's, one by `%u`) refused to a program, a wildcard or `%c` at the root no one's tree; another account's filter in a program's tree refused; a piece that is not a filter named; an empty input; a client id of `#`, `+`, `a/b` or `$x` given none of the filters with `%c` (the module role's, `account.rs`'s and `auth.rs`'s unit tests) |
| Memory and processor time | a load of 2,000 retained discovery configs of 640 bytes, 3 consumers reading them all, 100 devices each listening on its own topic with a will, then 5,000 messages, and a stress run of 100 clients reading every retained message, on one core, against Mosquitto 2.1.2 under the same load: mqttsm holds 0.1 MiB private idle, 1.3 MiB with the retained messages, 1.9 MiB at the home load (Mosquitto 1.9, 5.7, 6.4) and peaks at 4.5 MiB private in the stress run (6.3), using 0.30 s and 0.42 s of processor time (0.55 s and 1.02 s). A burst of 1,000 messages to 200 subscribers leaves 1.1 MiB private (Mosquitto 3.7). 100 subscribers over TLS beside 100 plain ones cost 12 to 16 KiB each (Mosquitto 37) and leave 2.0 MiB after the burst (6.7), with 0.15 s of processor time (0.72 s); TLS adds 211 KiB to the x86-64 program |

## What it does not cover

A certificate mqttsm makes itself, and client certificates (over TLS a client
logs in with its account's password, as on the plain port), clustering, bridges to other brokers, MQTT over
WebSocket, MQTT 5's enhanced authentication, `$SYS` topics (its figures are in
its health), and keeping the queues of offline sessions across a restart.
