# The home servers module

The module `servers` ("Home servers") connects servers of the home's own
that each have an account and an interface of their own:

- a **Synology NAS**, over the DSM Web API: how busy it is, its memory, how
  long it has run and its temperature; each volume's space and health; each
  disk's health and temperature; it is restarted and shut down on a command;
- a **UPS through Network UPS Tools** (NUT): whether it runs on mains or on
  its battery, how long the battery lasts, its load, charge and power, and
  the power failing, coming back and the battery running low as events for
  rules;
- **AdGuard Home**, the home's DNS filter: how many names it looked up and
  blocked, and its protection, filtering, safe browsing, parental control
  and safe search switched on and off.

It is a role of the HomeSM executable (`homesm module servers`) and speaks
the [module protocol](../contracts/module-protocol.md). It offers `setup`
and `remove`, and one set-up flow per kind of server: `synology` ("Add a
Synology NAS"), `nut` ("Add a UPS through Network UPS Tools") and `adguard`
("Add AdGuard Home").

## Where it belongs

Each of the three is a small integration: a server on the home network
with an account of its own, read through its own published interface on an
exact timer, as none of them pushes anything, and needing nothing but the
home network. So the three are one module, built into HomeSM's program and
run as a process of its own, by the rules of
[architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives):
they share one store of servers and accounts and one task loop (a timer,
commands between reads, the session kept). Each server is its own task, so one that
does not answer holds up no other. A UniFi console and a FRITZ!Box, which
have many devices behind one account and push changes, are modules of
their own ([UniFi](unifi.md), [FRITZ!Box](fritz.md)).

## How each is read

Every server is read on an **exact timer**, counted from when the read was
due: at once when it is added or the module starts, then every interval. A
failed read is tried again after 5 seconds, then on the timer; a server is
`offline` after two failed reads in a row, at once when it refuses the
account or shows another certificate. A command waits for a read under
way, runs between reads (one at a time, at most 4 waiting), and the server
is read again at once after it.

| Server | Read every | Why |
|---|---|---|
| Synology NAS | 60 s | space, use and health change slowly; one read is three small requests |
| UPS | 10 s | a power cut must reach rules within seconds; one read is one line out and some 40 lines back on a kept connection |
| AdGuard Home | 60 s | its figures are counts over 24 hours; its switches change when a person or a rule changes them, and a command reads it at once |

### A Synology NAS: the DSM Web API

- **Where the APIs answer:** `GET /webapi/query.cgi?api=SYNO.API.Info&method=query`
  for `SYNO.API.Auth`, `SYNO.DSM.Info`, `SYNO.Core.System`,
  `SYNO.Core.System.Utilization` and `SYNO.Storage.CGI.Storage`, each with
  its path and the newest version both sides speak (sign-in 6, information
  2, the others 1). A NAS without the sign-in or the information API is not
  added.
- **A session:** `SYNO.API.Auth` `login` with `format=sid` and the session
  name `homesm`, sent as a `POST` whose body carries the account, so the
  password never appears in an address. The session id goes in the query of
  each request (`_sid`). When the NAS says the session ended (error 106,
  107 or 119), the module signs in again once and asks again. Removing the
  NAS, or stopping the module, ends the session (`logout`).
- **Each read:** `SYNO.DSM.Info` `getinfo` (model, serial number, DSM's
  version, temperature, uptime), `SYNO.Core.System.Utilization` `get`
  (processor and memory) and `SYNO.Storage.CGI.Storage` `load_info`
  (volumes and disks). An account that may not read the storage or the
  use (DSM's error 105, an account outside the administrators group) reads
  the rest; the NAS keeps the volumes and disks it had.
- **Commands:** `SYNO.Core.System` `reboot` and `shutdown`. The outcome is
  confirmed when DSM accepts it; a NAS that breaks off before its answer
  gives `unknown`. The NAS then does not answer until it is back (restart)
  or started again (shut down: its power button, or
  [Wake on LAN](nettools.md)). The screens ask before both, as for every
  `restart` and `shutdown`.
- **Over HTTPS** (port 5001) the NAS shows a certificate it made itself;
  the module checks the handshake and pins the certificate's SHA-256 when
  the NAS is added (`homesm_modkit::local`). Another certificate later
  makes it `offline` and the health `degraded` naming it, until it is added
  again. Over HTTP (port 5000) nothing is encrypted on the home network.

### A UPS: Network UPS Tools

NUT's network protocol on TCP port 3493, one line per request:

- **One kept connection per server.** Where the person gave a user, the
  module sends `USERNAME` and `PASSWORD` once per connection; most servers
  let any client on the home network read without one. `LIST UPS` when it is
  added; `LIST VAR <ups>` for each UPS followed at each read. A connection
  that breaks is opened again at the next read; `LOGOUT` ends it when the
  module stops.
- **Answers:** the lines between `BEGIN LIST` and `END LIST`, each split into
  words, a word in double quotes with `\"` and `\\` escaped; `ERR <word>`
  for an error. A UPS whose driver has nothing fresh (`ERR DATA-STALE`,
  `DRIVER-NOT-CONNECTED`) or that the server no longer serves
  (`UNKNOWN-UPS`) is `offline` while the server answers for the others.
  `ACCESS-DENIED` (the server's `LISTEN` and ACLs leave this machine out),
  a user or password asked for or refused are the account refused.
- **It sends nothing to a UPS:** no instant commands, no settings, no
  `LOGIN` (which would count HomeSM as a client of the UPS's shutdown).

### AdGuard Home: its REST API

HTTP basic authentication with the person's AdGuard Home account, over
HTTP or over HTTPS with its certificate pinned as for a NAS.

- **Each read:** `GET /control/status` (version, protection),
  `/control/stats` (the figures), `/control/filtering/status`,
  `/control/safebrowsing/status`, `/control/parental/status` and
  `/control/safesearch/status`. A request an older AdGuard Home lacks (HTTP
  404 or 405) leaves out what it tells.
- **Switching:** protection with `POST /control/protection {"enabled"}`
  (before 0.107, `POST /control/dns_config {"protection_enabled"}`);
  filtering with `POST /control/filtering/config {"enabled", "interval"}`,
  the update interval as read; safe browsing and parental control with
  `POST /control/safebrowsing/enable|disable` and
  `/control/parental/enable|disable`; safe search with
  `PUT /control/safesearch/settings`, the search engines' settings as read
  and `enabled` changed (before 0.107.27, `POST /control/safesearch/enable|disable`).
  The module reads AdGuard Home at once after: the command is `confirmed`
  when it reports the new state, `sent` when it took the change but does not
  report it yet. `toggle` turns to the opposite of the last state read.

## Adding a server

- **A NAS:** `setup.start` with `synology` answers a form: the address (an IP
  address or a host name; `:5000` or `http://` for plain HTTP, else HTTPS at
  5001), a user name and a password. The text asks for an account of the
  NAS for HomeSM **without 2-step verification**, in the **administrators
  group** to restart and shut it down and to read the volumes and disks, or a
  plain one to read the rest only. The module answers with a progress step,
  signs in and reads the NAS once as it will later, ends that session, and
  the outcome arrives as `setup.updated`: `done` ("Added Synology DS1821+",
  and how it is reached and read, with a note when the account may not read
  the storage), or `error` in plain words: "The NAS refused the user name or
  password.", "This account signs in with a second step…", nothing answering
  at the address with the ports DSM uses. A NAS already added, by its serial
  number or its address, takes its new address, certificate and account.
- **A UPS:** `nut` answers a progress step while the module asks the network
  for `_nut._tcp.local` (one mDNS question, 3 seconds), then, as
  `setup.updated`, a choice of the servers found (their name and address,
  "already added") and "Enter an address". A server picked is asked without
  an account; one that asks for one gives the form again with its address
  and the reason. The form takes the address (with `:port` when it is not
  3493), and a user and password of the server's `upsd.users` only where it
  asks. Every UPS the server serves is added, up to 8: "Added 2 UPSes" with
  their names. A server already added gets the UPSes it did not have.
- **AdGuard Home:** `adguard` answers a form: the address of its web
  interface (`192.168.1.2:3000`; `https://` in front for HTTPS) and the
  user name and password it asks for there. The outcome is `done` ("Added
  AdGuard Home") or `error` ("AdGuard Home refused the user name or
  password.", "…answered HTTP 404: it is not AdGuard Home's web interface.").

A choice is answered with `{"choice": "<id>"}`, a form with
`{"address": "…", "user": "…", "password": "…"}`.

## The devices

| Field | A NAS | A UPS | AdGuard Home |
|---|---|---|---|
| id | `nas_` and its serial number in lower case; without one, `nas_` and 12 random letters and digits | `ups_` and its serial number; without one (or one of zeros), `ups_` and 12 random letters and digits | `adguard_` and 12 random letters and digits |
| identifier | `serial`; without one, `ip` and its address | `serial`; without one, `vendor` `nut:<host:port>/<ups name>` | `ip` and its host |
| maker, model | Synology, `model` (DS1821+) | `ups.mfr`, `ups.model` (or `device.mfr`, `device.model`) | AdGuard, AdGuard Home |
| versions | software: `version_string` (DSM 7.2.2-72806 Update 3) | software: `ups.firmware` | software: its version |
| kind | `nas` | `ups` | `dns_filter` |
| suggested name | Synology and its model | the description the server gives the UPS, else its maker and model | AdGuard Home |

Every device says it is reached at home (`local`).

## Parts and capabilities

**A NAS**

| Part | Capabilities | From |
|---|---|---|
| `main` | `processor` (usage, load_1, load_5, load_15), `memory` (used, total, usage), `uptime` (since), `temperature_measurement` where it tells one, `restart`, `shutdown` | usage: user, system and other load, %; the load averages DSM gives times 100, divided by 100; memory: `total_real` and `avail_real` (KiB) and `real_usage` %; uptime from its seconds, the same start kept while it moves by less than 10 s |
| `volume_N` for each volume, labelled with its description, else "Volume N" | `storage` (free, used, total, usage), `storage_health` | `size.total` and `size.used` (bytes); its `status` |
| `disk_<id>` for each disk (`disk_sata1`), labelled "Drive 1 (Seagate ST24000NT002-3N1101)" | `storage_health`, `temperature_measurement` where it tells one | its `status`, `smart_status`, `overview_status`, `exceed_bad_sector_thr` and `below_remain_life_thr`; `temp` °C |

A volume's health: `normal` (and the work DSM does in the background:
optimising, data scrubbing, expanding, migrating) is `healthy`; `degraded`;
`repairing`, rebuilding or a RAID resync is `repairing`; `crashed` or
`failed` is `failed`; a status the module does not know is `attention`. A
disk's: `failed` when its status, SMART status or overview says crashed,
failing, failed, damaged or critical; `attention` for a warning, an
abnormal SMART status, or bad sectors or remaining life past DSM's
thresholds; `healthy` otherwise.

**A UPS:** one part, `main`:

| Capability | Values | From |
|---|---|---|
| `ups` | state, runtime, load, replace_battery; events on_battery, on_mains, battery_low | state from `ups.status`: `OFF` off, `BYPASS` bypass, `LB` low_battery, `OB` on_battery, `OL` on_mains, in that order; runtime `battery.runtime` (s); load `ups.load` %; replace_battery from `RB` |
| `battery` | level, low, voltage | `battery.charge` %, `LB`, `battery.voltage` |
| `power_measurement`, where it tells its power | power, voltage | `ups.realpower` W, else `ups.load` × `ups.realpower.nominal` / 100; `input.voltage` |

The optional values listed are those the UPS reported when it was added.
**Events** come from a change of state between two reads, never at the
first: on battery (or low battery) from on mains is `on_battery`; low
battery from anything else is `battery_low`; on mains from on battery or
low battery is `on_mains`. A UPS that goes from on mains to low battery
between two reads gives both `on_battery` and `battery_low`. A UPS takes
no commands here (1002).

**AdGuard Home**

| Part | Capabilities | From |
|---|---|---|
| `main` | `dns_queries` (queries, blocked, blocked_share, response_time) | `num_dns_queries`, `num_blocked_filtering`, their share (%, one decimal), `avg_processing_time` (s); counts over AdGuard Home's own statistics period |
| `protection`, `filtering`, `safe_browsing`, `parental`, `safe_search`, labelled Protection, Filtering, Safe browsing, Parental control, Safe search | `onoff` (on; turn_on, turn_off, toggle) | `protection_enabled`, and `enabled` of each status |

## Its files

In the data folder, format 1, each written whole through a temporary file:

- `servers.json`: each server's id, kind, address and port, the SHA-256
  of its certificate for HTTPS, the UPSes followed on a NUT server (name,
  device id, description), and what each was when last read (model,
  serial, version, the volumes and disks with their labels, which values a
  UPS reports), so that its devices are described the same while it cannot
  be reached.
- `secrets.json`, readable by the module's user only (mode 0600, created
  so): each server's user name and password.

`backup` copies both. A file that cannot be read leaves the module without
servers, its health `degraded` with the reason, and the files untouched.

## Privacy

- Passwords are kept only in `secrets.json`, and never logged: errors and
  logs name a server's address and a request's path, never its query (a
  NAS's session id), a header (AdGuard Home's basic authentication) or a
  body (a NAS's sign-in).
- Over HTTPS the account is encrypted on the home network. Over plain
  HTTP (a NAS at port 5000, AdGuard Home without HTTPS) and over NUT, which
  this module speaks without TLS, a user name and password cross the home
  network as they are: the set-up texts say which ports use HTTPS, and a
  NUT server needs no account for reading unless its owner set one.
- The module keeps no names, rooms or rights, and reads nothing it does
  not show.

## Health

`ok`, or `degraded` naming each server that refuses its account ("Synology
NAS at 192.168.1.20:5001: The NAS refused the user name or password."), a
NUT server that does not let this machine read it, or a server that shows
another certificate than when it was added. It is `ok` again once the
server answers as before, or is removed.

## Limits

| Limit | Value |
|---|---|
| Servers, of all kinds | 16 |
| UPSes per NUT server | 8 |
| Volumes; disks per NAS | 16; 32 |
| An answer: a NAS; AdGuard Home | 512 KiB; 256 KiB |
| A NUT line; lines of one list | 512 bytes; 1,024 |
| A request to a NAS or AdGuard Home | 3 s to connect and finish TLS, 10 s in all |
| A NUT request | 5 s to connect, to send and to answer |
| A user name; a password | 64; 128 characters (NUT: 64 each) |
| A name or label kept | 60 characters |
| Commands waiting for one server | 4 |
| Messages queued for one server's task | 8 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| NUT servers found in one search | 64 |
| Memory | the module's cap, 32 MiB |

## How it is verified

| What | On what |
|---|---|
| DSM's API list read with versions (a range it does not speak, a path that is not one refused); answers and error codes told apart; the sign-in's refusals in plain words; volume and disk health from their status words; a NAS described and read from the volumes and disks of an open-source DSM integration's tests (load averages, memory in KiB, free space, the start time kept within 10 s) | unit tests (`synology.rs`) |
| NUT lines split into words (quotes, escapes, an open quote); words quoted for sending; `ERR` answers and which mean a refused account; states and events from status flags (none at the first read, both on a jump to low battery); ten UPS models' recorded variables (Eaton, APC, CyberPower, a `blazer_usb` UPS, an ePDU with no status): maker, model, a serial of zeros left out, power from load and nominal power | unit tests (`nut.rs`), `tests/fixtures/nut/` |
| AdGuard Home's figures and switches read (a share kept within 100 %, a status an older version lacks left out); its basic authentication | unit tests (`adguard.rs`) |
| Addresses with their ports and TLS for each kind; a NUT server found by mDNS; the store and the accounts' file written and read back, the password never in `Debug` | unit tests (`setup.rs`, `store.rs`) |
| The module as the core sees it: a NAS over HTTPS with a certificate it made itself: a wrong password said so; added with its certificate pinned and the conversation's session ended; described, read (processor, memory, temperature, a volume's space, a disk's temperature); a volume turning degraded; its session ending and signed in again by itself; restarted and shut down (confirmed), a command it lacks refused (1002); not answering (offline) and back; its password changed on the NAS (health `degraded`, offline) and back; kept over a restart of the module; removed with its session ended and its account forgotten | `tests/e2e.rs`, a fake DSM on a local port over TLS |
| A NUT server that lets only a user read: the search, an address, the form again with the reason, then the account; two UPSes added with their recorded variables (one with a serial number for its id, one with a description for its name); read as on mains with no event; the power failing (on_battery), the battery running low (battery_low, low), the power back (on_mains); the server not answering (offline) and back; one UPS removed and the other read on | `tests/e2e.rs`, a fake upsd on a local port |
| AdGuard Home: a wrong password said so; added and read (lookups, blocked share, answer time, the switches); protection turned off, safe search toggled with the search engines' settings kept, filtering off with its interval kept, safe browsing on, each confirmed by the next read; not answering (offline) and back | `tests/e2e.rs`, a fake AdGuard Home on a local port over HTTP |

It has not run against a real NAS, UPS or AdGuard Home; the fakes are
written from Synology's DSM Web API, NUT's network protocol and AdGuard
Home's OpenAPI description, with recorded answers where an open-source
integration's tests hold them. Not verified: DSM 6's answers (older paths, other field
names in the storage list), which status words real volumes and disks
report beyond those mapped, a NAS that closes the connection while it
restarts, real `upsd` servers' ACLs and how they answer `USERNAME` and
`PASSWORD`, NUT over TLS, AdGuard Home versions before 0.107, and the
memory the module holds with many servers.

## What it does not cover

- A NAS's shared folders, users, packages, backups, cameras (Surveillance
  Station) and the 2-step sign-in; Synology routers (SRM).
- A UPS's instant commands (a battery test, switching its outlets) and its
  settings; UPSes reached by SNMP or USB without a NUT server.
- AdGuard Home's query log, its lists of the most asked and blocked names,
  adding filter lists, the clients it knows, and turning protection off for
  a while only; Pi-hole.
