# The EV chargers module

The module `charging` ("EV chargers") brings chargers for electric cars,
wallboxes, into HomeSM without the car's own service:

- an **OCPP 1.6J central system**: wallboxes that speak OCPP (Alfen, ABB,
  Wallbox, go-e, Zaptec and Easee where they offer it, and most others)
  connect to HomeSM over the home network and report each connector's
  state, its power and energy and the sessions it charges; HomeSM starts
  and stops sessions, sets a current limit, takes a connector out of
  service and back, and restarts a charger;
- **evcc**, the charging manager, through its local API: each loadpoint
  evcc runs is a charger with evcc's modes, each vehicle evcc knows is a
  car with its charge and range while it is plugged in, and the site is
  one device, its grid meter, solar meters, home batteries and the home's
  use each a part of its own.

It is a role of the HomeSM executable (`homesm module charging`) and speaks
the [module protocol](../contracts/module-protocol.md). It offers `setup`
and `remove`, and three set-up flows: `add` ("Add an OCPP charger"),
`evcc` ("Add evcc"), both with the purpose `add`, and `settings` ("OCPP
settings"), the port charge points connect to. Its devices connect over
the home network (`lan`); the names people look for are OCPP, evcc,
Wallbox, Easee, go-e, ABB, Alfen and Zaptec.

## Where it belongs

Both are chargers on the home network described with the same capability,
[`ev_charger`](../contracts/capabilities.md), and neither needs the
internet. The module is one process with one store: the central system's
WebSocket server and its connections, and a task for each evcc. The
module's own task holds every charge point's state; each connection's
task only passes frames, so a charge point that does not answer holds up
no other, nor an evcc. A car's own service, which tells the car's charge
when no charger can, is the [cars module](cars.md)'s; a charger knows the car's
charge only through ISO 15118, which few wallboxes and cars offer, and
then evcc tells it.

## The OCPP central system

Charge points connect to `ws://<this machine>:8887/ocpp/<charge point id>`,
the port being the module's setting (`settings`). The id is the charger's
own, as set in it: letters, digits, `.`, `-` and `_`, at most 48. The
server listens on every IPv4 address of the machine.

- **The handshake.** A connection that offers WebSocket subprotocols must
  offer `ocpp1.6`, which the answer names; one that offers none is taken
  as OCPP 1.6 too, as some older chargers send none. Another address
  answers 404, another subprotocol 400.
- **Signing in** (OCPP's security profile 1). A charge point that is added
  signs in with HTTP Basic authentication: its id as the user and the
  password HomeSM made for it, 40 hexadecimal digits (20 random bytes).
  The password is taken as written, or as the 20 bytes it stands for, as
  OCPP's `AuthorizationKey` is read both ways by chargers. Without it, or
  with another, the handshake answers 401. A charge point that is not
  added connects without a password and waits.
- **One call at a time each way**, as OCPP-J asks: HomeSM's requests to a
  charge point wait in a queue of 8 and go out as the one before is
  answered, or after 30 s without an answer.
- **A charge point that goes away** is seen when its connection closes, or
  when a ping sent after 60 s of silence gets no pong within 20 s. It is
  `offline` and its values `unavailable` until it connects again; a new
  connection with the same id takes the place of an open one. Charge
  points that have not connected within 2 minutes of the module's start
  are `offline`.

### What a charge point sends

| Message | Answer | What HomeSM takes from it |
|---|---|---|
| BootNotification | `Accepted`, the time, heartbeats every 300 s; `Pending` with 20 s for one not added | vendor, model, serial number (the charge point's, else the charge box's) and firmware, for the device |
| Heartbeat | the time | |
| StatusNotification | `{}` | the connector's state and whether a car is plugged in; a power of 0 when it does not charge; connector 0 (the charger as a whole) and errors are logged |
| MeterValues | `{}` | the latest sample's power (`Power.Active.Import`) and energy register (`Energy.Active.Import.Register`, the default measurand), in W or kW and Wh or kWh: a total without a phase, else the sum of L1, L2 and L3; the session's energy from its start |
| StartTransaction | `Accepted` and the session's number | the session's start and the meter at its start; the session's energy 0 |
| StopTransaction | `Accepted` | the session's energy and the meter at its end; a power of 0 |
| Authorize | `Accepted` | nothing: who may charge is the charger's own matter (its cards, its lock) |
| DataTransfer | `UnknownVendorId` | nothing: no maker's extension is read |
| DiagnosticsStatusNotification, FirmwareStatusNotification | `{}` | nothing |
| anything else | `NotImplemented` | |

A frame that cannot be read is answered `FormationViolation` where its id
can be read; a charge point that is not added gets `SecurityError` for
anything but BootNotification, Heartbeat and StatusNotification. Sessions
are numbered by HomeSM from 1, kept across restarts. Readings carry the
time they arrive, not the charger's clock.

### What HomeSM sends

| Request | When | Its outcome |
|---|---|---|
| RemoteStartTransaction (the connector, the tag `homesm`) | `start` | `confirmed` when the session starts (StartTransaction on that connector); `sent` when the charger accepted and no session started before the deadline; `failed` when it refused. A session open already is confirmed at once |
| RemoteStopTransaction (the session) | `stop` | `confirmed` when the session ends; with no session open, at once |
| SetChargingProfile: a `TxDefaultProfile`, `Relative`, in amperes, from the session's start for as long as it lasts, with the connector's number as its id so that a new limit replaces the last | `set_current_limit` | `confirmed` when the charger accepts it, with the limit as the reading; `failed` when it refuses or takes no profiles |
| ChangeAvailability (the connector, `Inoperative` or `Operative`) | `disable`, `enable` | `confirmed` when the connector reports `Unavailable`, or another status; `sent` when it is `Scheduled` for the session's end |
| Reset (`Soft`) | `restart` | `confirmed` when the charger boots again |
| ChangeConfiguration (`AuthorizationKey`) | when a person adds the charger | the password it is given |
| TriggerMessage (`StatusNotification`) | when an added charger connects | its connectors' states, which a charger that reconnects without booting does not send by itself |

A command is checked first against the catalogue and the part: a command
of a feature the part does not have (`set_mode`) is refused with 1002, a
limit outside 6–32 A with 1003, and neither is sent. A charger that is
not connected fails the command; one whose queue is full refuses it with
1004. A command waits at most until its deadline, and at most 10 minutes.

### Adding a charge point

The `add` flow answers with a choice of the charge points that are
connected and wait, each listed by its vendor and model from its
BootNotification and its id and address, and "Look again". Its text says
where to point the charger: its OCPP server (central system) set to
`ws://<this machine's address>:<port>/ocpp/` with its own id, and no
password. A charge point that connects or boots while the list is open
updates it (`setup.updated`). Picking one adds it:

1. HomeSM makes its password, keeps it, and takes the charger's open
   connection as signed in; the next BootNotification is `Accepted`.
2. The step is a progress step while ChangeConfiguration gives the charger
   the password as its `AuthorizationKey`.
3. The `done` step, sent as `setup.updated` and naming the device: the
   charger took it and signs in with it from now on; or it takes it once
   it restarts (`RebootRequired`); or it did not take it, and the step
   shows the address, the user and the password to enter in the charger's
   own settings, which a charger that keeps its connection needs only when
   it next connects.

A choice is answered with `{"choice": "ocpp_<charge point id>"}`.

## evcc

An evcc is added by its address (`evcc`: a form with `address`, the port
7070 unless given). The module asks `/api/state` and adds it, or shows the
form again with what went wrong. Its task then reads `/api/state` and
keeps evcc's WebSocket `/ws` open: evcc sends its whole state when it
opens and every change after, as keys flattened by loadpoint
(`"loadpoints.0.chargePower": 7361`), and the site's objects whole under
their keys (`"grid": {"power": 820.5, …}`). Nothing is polled. Of a
loadpoint the module keeps only the keys it reads, and of evcc's state only
the loadpoints, the vehicles, the site's keys below, the site's title and
evcc's version. Both forms of `/api/state` are read, with and without the
older `result` wrapper, and evcc's older list of vehicle titles as well as
its vehicles by name.

| Loadpoint (`ev_charger`) | From evcc |
|---|---|
| state | `available` without a car (`connected` false); `charging` (`charging`); `suspended_by_car` when evcc lets it charge (`enabled`) and the car takes nothing; `suspended_by_charger` when evcc holds it back |
| plugged, power | `connected`; `chargePower` |
| session_energy | `sessionEnergy`, else `chargedEnergy` (Wh) |
| energy | `chargeTotalImport` (kWh), where the charger's meter gives it |
| current_limit | `maxCurrent` |
| mode | `mode`: off, now, minpv, pv (the part's limit) |

| Vehicle (`vehicle`) | From evcc |
|---|---|
| charge_level, range | `vehicleSoc` and `vehicleRange` (km) of the loadpoint it is connected at |
| charge_limit | the vehicle's `limitSoc`, else the loadpoint's `effectiveLimitSoc` |
| charging | `charging` at a loadpoint; `complete` when the charge has reached the limit; `plugged` otherwise; `disconnected` when it is at none |

A loadpoint's readings are sent with every change evcc pushes for it; a
car's, as they change. Commands:

| Command | evcc's request | Confirmed by |
|---|---|---|
| `set_mode` | `POST /api/loadpoints/<n>/mode/<mode>` | the pushed `mode` |
| `start`, `stop` | the modes `now` and `off` | the pushed `mode` |
| `set_current_limit` | `POST /api/loadpoints/<n>/maxcurrent/<amperes>`, not below the loadpoint's `minCurrent` (1003) | the pushed `maxCurrent` |

`n` counts from 1. An answer other than 2xx fails the command; an accepted
one whose state does not arrive before the deadline is `sent`. A car in
evcc takes no commands: its part has none of the `vehicle` features. These
requests are those of evcc's own main page, which need no sign-in.

An evcc that cannot be reached has its devices `offline`, and its task
connects again after 1, 2, 5, 10, 30 and then every 60 seconds; a ping
after 120 s of silence (evcc sends every cycle) must have its pong within
20 s. A loadpoint evcc no longer has is removed. A vehicle it no longer
lists stays, `offline`, until the person removes it. A part of the site
evcc does not list stays too, its values unavailable (sent with no data)
whenever evcc lists any of the site's parts: when it leaves one out, and
after evcc or the module starts again without it. The site's device is
`offline` while evcc lists none of them: while evcc starts it lists no
meter (its `grid` null, `pv` empty, `battery` null) until it has read
them. A part listed again has its values sent again, the device `online`.

### The site: grid, solar, batteries and the home

The site's meters, batteries and home use come from evcc's newer objects
where it sends them, else from its older flat keys, and are turned into
HomeSM's signs (power positive into the part: the grid's while the home
draws, a solar meter's below zero while it produces, a battery's while it
charges, the home's while it uses) and units (kWh to Wh). They are the
parts of one device, each of its own kind
([capabilities](../contracts/capabilities.md#energy-gas-water-and-heat),
"A source that knows only power"). evcc reads meters that HomeSM may read
itself (an inverter, a battery or a grid meter through the [solar
module](solar.md), a smart meter through the [P1 module](p1.md)): such a
thing is then two parts, one from each. Give the role to one of them and
answer "Not this one" to the other's question, or exclude it, so that it
is counted once.

| Part | From evcc 0.133 on (0.301 on for batteries) | From an older evcc | HomeSM |
|---|---|---|---|
| The grid meter, `grid_meter` | `grid`: `power`, `energy` (kWh drawn), `returnEnergy` (kWh returned, evcc 0.307 on) | `gridPower`, `gridEnergy` | `power` as evcc gives it (positive while drawing); `energy_meter` `imported` drawn, `exported` returned |
| A solar meter, `solar_inverter` | each entry of `pv`: `power`, `energy` (kWh produced), `title` | `pvPower`, `pvEnergy`, as one | `power` turned (below zero while producing); `energy_meter` `exported` produced |
| A home battery, `home_battery` | each entry of `battery.devices`: `power` (positive while discharging), `soc`, `capacity` (kWh), `energy` (kWh discharged), `returnEnergy` (kWh charged), `title`; the site's `batteryMode` | each entry of the list `battery` (0.114 to 0.300), else `batteryPower`, `batterySoc`, `batteryCapacity`, as one | `power` turned (positive while charging); `energy_storage` `level`, `capacity` in Wh, `state` from the power, `mode` evcc's `batteryMode` (`normal`, `holddischarge`, `charge`…; not `unknown`); `energy_meter` `imported` charged, `exported` discharged |
| The home's use, `home_meter` | `homePower`, each loadpoint's `chargePower` | `homePower`, each loadpoint's `chargePower` | `power`: their sum, never below zero (positive while the home uses); no total, as evcc gives none |

- A grid meter only where evcc has one: with `gridConfigured` false evcc
  estimates the grid's power, and no part is made; nor then a home part,
  since evcc's home power follows from that estimate. Solar meters and
  batteries likewise not with `pvConfigured` or `batteryConfigured` false,
  nor for an empty list, nor for a `battery` object without `devices`.
- **The home's use** is everything the home uses, the cars included:
  evcc's `homePower` (the grid's power, the solar's above zero and the
  batteries' together, less what the loadpoints charge) and each
  loadpoint's `chargePower`, each as evcc gives it, their sum never below
  zero, sent when any of them changes. A home part takes the role `home`
  by its kind while the home has no other home use meter; its energy is
  counted through an energy-from-power helper on it
  ([API](../contracts/api.md#energy), "Roles and the device tree").
- **A battery's state** comes from its power, since evcc gives none:
  `charging` above 10 W, `discharging` below −10 W, `idle` between, `full`
  at 100 % and `empty` at 0 % while idle.
- **Totals:** a battery's only where evcc gives both ways (`returnEnergy`,
  evcc 0.307 on), since a lone `energy` of older versions names no way; a
  device whose evcc gives no total has power alone, and its part no
  `energy_meter`. A total once given stays described. A total below zero
  is none.
- **Not taken:** the grid's phases
  (`powers`, `currents`); a battery's `minSoc` and `maxSoc` and evcc's
  buffer and priority charge levels (`bufferSoc`, `prioritySoc`), which
  are evcc's charging plan, not the battery's reserve for a power cut.
- **When:** each value goes out as it changes; a total also with the first
  message of each clock hour, so that the core's statistics hear it in
  every hour evcc is read; everything again once evcc is back after it
  could not be reached.
- The site's device takes no commands; evcc's battery control is evcc's.

## The devices

| Device | id | identifiers | maker, model, versions | kind |
|---|---|---|---|---|
| A charge point | `ocpp_<charge point id>` | `vendor` `ocpp:<id>`; `serial` when it gives one | its vendor, model and firmware from BootNotification; "OCPP charger" before it booted | `ev_charger` |
| A loadpoint | `evcc_<evcc>_lp<n>` | `vendor` `evcc:<evcc>:loadpoint:<n>` | evcc, "evcc loadpoint", evcc's version | `ev_charger` |
| A vehicle | `evcc_<evcc>_` and its name in evcc, other characters than letters, digits, `.` and `-` as `_`; `v_` before a name that starts as a loadpoint's or the site's (`lp`, `site`) | `vendor` `evcc:<evcc>:vehicle:<name>` | "Car in evcc" | `car` |
| The site | `evcc_<evcc>_site` | `vendor` `evcc:<evcc>:site` | evcc, "evcc site", evcc's version | `power_meter`, none of its parts' kinds |

`<evcc>` is six letters and digits HomeSM gives the evcc when it is added.
The site's parts, each with its kind:

| Part | Its key | Kind |
|---|---|---|
| The grid meter | `grid` | `grid_meter` |
| A solar meter | evcc's name for it (`pv1`; `pv_` before a name that does not start so, `pv_roof`), or `pv<n>` by its place in an older list without names | `solar_inverter` |
| A home battery | its key, the same way (`battery1`, `battery_<name>`, `battery<n>`) | `home_battery` |
| The home's use | `home` | `home_meter` |

A loadpoint's and a vehicle's part carry evcc's title as their label, and
so do the site's parts, else "Grid", "Solar", "Battery" and "Home". Each
part's kind suggests the role the person confirms once (grid, solar,
battery), and the home part takes `home` by its kind; the module sets no
role.

A charge point has a part per connector it reported, at most 4: `main` for
the first, `connector_<n>` for the others, labelled "Connector n" when it
has several. Each has `ev_charger` with the features `current_limit` and
`availability` and the values plugged, power, session_energy, energy and
current_limit; `main` also has `restart`. A loadpoint's `main` has
`ev_charger` with the features `current_limit` and `modes`, the values
plugged, power, session_energy, energy, current_limit and mode, and the
modes as the limit `mode`. A vehicle's `main` has `vehicle` with
charge_level, range, charge_limit and charging, and no features. The
site's grid part has `power_measurement`, and `energy_meter` once evcc
gave a total (with `exported` once it gave the total returned); a solar
meter's `power_measurement`, and `energy_meter` with `exported` once it
gave its total; a home battery's `energy_storage` (with `capacity` and
`mode` once given), `power_measurement`, and `energy_meter` with
`exported` once evcc gave both its totals; the home part
`power_measurement` alone.

## Its files

In the data folder, format 1, each written whole through a temporary file:

- `charging.json`: the OCPP port; each charge point's id, what it said at
  its last boot (vendor, model, serial number, firmware), its connectors,
  the current limit last set on each and its open sessions (number,
  connector, meter at the start, when); the number of the next session;
  each evcc's id, address and port, title, version, loadpoints, vehicles
  (evcc's name, the device's id, the title), the site's parts (the grid
  meter, solar meters, batteries and the home: each's title and which
  totals, capacity and mode it gave) and the devices removed from it.
- `passwords.json`, readable by the module's user only (mode 0600, created
  so): each charge point's password.

`backup` copies both. A file that cannot be read leaves the module without
chargers, its health `degraded` with the reason, and the files untouched.
A device removed is gone from the files: a charge point's password goes
with it, so that it waits to be added again when it connects; an evcc's
device is kept as removed and not reported again, and the evcc goes once
none of its devices is left.

## Privacy

- The passwords are kept only in `passwords.json` and never logged; the
  `done` step shows one only to a person who added a charger that did not
  take it.
- OCPP over `ws://` and evcc's API over HTTP are not encrypted on the home
  network, as these chargers and evcc speak them at home: a charge point's
  password crosses the home network in its Basic authentication.
- The module keeps no names, rooms or rights, and no id tags: a session
  is kept by its number, connector, meter reading and start.

## Health

`ok`, or `degraded` when the files cannot be read or the central system
cannot listen on its port ("Port 8887 cannot be used: …"). Its networks,
which are connections of the module's own: `ocpp`, the central system,
`running` with its port and how many charge points are connected and wait,
or `failed` with the reason, and offering `settings`; and one per evcc,
`evcc_<evcc>`, `running` with evcc's version and its loadpoints and
vehicles, or `failed` while it cannot be reached.

## Limits

| Limit | Value |
|---|---|
| Charge points added; waiting to be added | 16; 8 |
| Connections open at once, waiting ones included | 32 |
| Connectors of a charge point | 4 |
| A frame from a charge point | 256 KiB |
| Frames queued for one connection; from all connections to the module | 16; 256 |
| A handshake; a frame going out | 10 s; 10 s |
| Requests queued for one charge point; an answer | 8; 30 s |
| Commands waiting for what a charge point reports | 16 |
| A command's deadline | at most 10 minutes |
| A charge point id | 48 characters; vendor and model 20, serial 25, firmware 50, as OCPP 1.6 has them |
| evccs; loadpoints and vehicles of one | 4; 8 and 16 (32 vehicles kept) |
| Solar meters; home batteries of one evcc | 8 and 8 read from a message; 16 and 16 kept as parts of the site, listed or not, a new one beyond that left out |
| `/api/state`; a WebSocket message from evcc | 512 KiB each |
| A request to evcc | 3 s to connect, 10 s in all |
| Commands waiting for evcc's new state; messages queued for an evcc's task | 16; 16 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory | the module's cap, 32 MiB |

## How it is verified

| What | On what |
|---|---|
| OCPP-J frames read and built, with OCPP-J 1.6's examples of a BootNotification and its result; broken frames and the id to answer them by; the messages' payloads (boot, status, meter values, sessions); statuses as states and plugged; meter values in W and kW, Wh and kWh, as totals and as phases; the requests HomeSM sends | unit tests (`ocpp.rs`) |
| Charge point ids from the address, the password as text and as bytes, Basic authentication read; parts per connector; passwords of 40 hexadecimal digits; the files written and read back, the passwords' mode 0600 and never in `Debug` | unit tests (`server.rs`, `chargers.rs`, `store.rs`) |
| A fake charge point over a real WebSocket: it connects without a password and is told to wait; listed in `add` by its vendor and model; added, given its password with ChangeConfiguration, accepted at its next boot; signs in with the password (as text, as bytes), refused without it and with another; a status, a session started from HomeSM with meter values (power, energy, the session's energy), a current limit as a default profile, a session stopped from HomeSM, out of service, a restart confirmed by its boot, a start it refuses; kept over a restart of the module; removed and waiting again; another address, subprotocol and a broken frame refused | `tests/ocpp.rs` |
| evcc's state read (with and without its wrapper, the older list of vehicles), loadpoints' and vehicles' readings, states, pushed keys applied, commands as requests; the site of a day in evcc 0.320's objects (returning to the grid, producing, the battery charging, the home using with the cars' charge: signs turned, kWh in Wh, a battery's totals both ways, evcc's mode) and of a night pushed on the WebSocket (drawing, discharging), the older flat keys and lists (no battery total without its way, a solar meter without a total, a total below zero, no grid and no home without a meter, the home with the cars' charge never below zero, an empty site), a battery's state from its power and charge; the site one device, its parts' kinds and capabilities, totals kept described, a part's values as its unavailable readings name them; vehicle ids never the site's | unit tests (`evcc.rs`, `site.rs`); a state in the shape evcc 0.320 gives (`tests/fixtures/evcc_state.json`), built from evcc's published state reference (docs.evcc.io, "API State", and `server/openapi.state.yaml` in evcc's source) and its demo's answer, since no recorded answer of a real site with its totals is published |
| A fake evcc: a wrong address asks again; added with its two loadpoints, two vehicles and its site (one device: its grid meter, solar meter, battery and home, each of its own kind); their readings, the site's in HomeSM's signs by day and, pushed, by night; a battery evcc lists no more with its values unavailable and the site online, then listed again; the home's use following a car's charge pushed by evcc; the mode, the current limit, stop and start, each confirmed by the push that follows; a limit below the minimum, a mode evcc lacks, car commands and a battery command refused; a change pushed by evcc; evcc away (offline, the site too, a command failed) and back by itself, the site's values sent again; a vehicle removed and kept away over a restart; the evcc kept while one of its devices is left and gone with its last | `tests/evcc.rs`, over HTTP and a real WebSocket |

It has not run against a real wallbox or a real evcc; the fake charge
point is written from OCPP 1.6J's specification and its security
whitepaper, the fake evcc from evcc's API as its documentation, its source
and its web page use it. Not verified: real chargers' handling of the
`Relative` default profile and of `AuthorizationKey`, chargers that need
TLS (security profile 2) or a client certificate, evcc versions before
0.200, a real evcc's site values (a grid meter's `energy` and
`returnEnergy`, a solar meter's `energy` as what it produced, the older
lists and flat keys as their versions sent them, `homePower` without
the loadpoints' charge, as evcc's source works it out), and the memory
the module holds with many chargers.

## What it does not cover

- OCPP 2.0.1, OCPP over TLS (`wss://`, security profiles 2 and 3), and
  security events; smart charging beyond one default limit per connector
  (charging schedules, the charger's own maximum profile), reservations,
  local authorisation lists, firmware updates and diagnostics through OCPP.
- A car's charge from the charger (ISO 15118's `SoC` measurand) and
  managing several chargers' power together; that is evcc's or a rule's.
- evcc's settings and its sign-in, its plans, its battery control
  (`batteryMode` set, discharge control), tariffs and forecasts, the
  site's phases; a vehicle's commands through evcc.
- Makers' cloud services for wallboxes (Easee's, Zaptec's, Wallbox's own
  APIs): their chargers come in through OCPP where the maker offers it.
