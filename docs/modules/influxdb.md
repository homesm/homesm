# The InfluxDB export module

The module `influxdb` ("InfluxDB export") copies the home's readings, and
each hour's statistics, to an InfluxDB of the person's own: for detail kept
for years and for tools such as Grafana. HomeSM's own history stays as it
is; the home's screens and rules never depend on the database
([An external database](../architecture.md#an-external-database)). It is a
role of the HomeSM executable (`homesm module influxdb`), speaks the
[module protocol](../contracts/module-protocol.md) and offers `setup` and
`remove`, with one set-up flow, `influxdb` ("Send readings to InfluxDB").
It shows under "Add a device › Wi-Fi or cable" and "› A service on the
internet", and under the brand InfluxDB.

The module is a consumer of the [API](../contracts/api.md), as any tool is:
the core starts it with the address it listens on (`--core-http`; `0.0.0.0`
is reached at `127.0.0.1`, `::` at `::1`), and each export reads the home
with a HomeSM token. What the token's person may see is what is sent.

## Setting up an export

One form, with these fields:

| Field | Meaning |
|---|---|
| Name | the export device's name, `InfluxDB` by default |
| Address | where InfluxDB answers, `http://` or `https://`, such as `http://192.168.1.20:8086` (versions 1 and 2) or `http://192.168.1.20:8181` (version 3); a path is kept, for a database behind a proxy |
| Version | `v1` InfluxDB 1.x; `v2` InfluxDB 2.x and Cloud 2 (the default); `v3` InfluxDB 3 Core, Enterprise and Cloud |
| Database | versions 1 and 3 |
| Organisation, bucket | version 2: the organisation by its name or id, and the bucket |
| User | version 1 with authentication; empty when the database asks for none |
| Password or token | version 1: the user's password; versions 2 and 3: a token that may write (a password field) |
| HomeSM token | a token made under Settings › Tokens for tools with the right to see what is sent; with "reads everything" (`read_all`) it reads the whole home, else each device it may see (a password field) |
| Only these devices | device ids (`d_…`) separated by commas; every device when empty (at most 200) |
| Only these capabilities | capability ids such as `temperature_measurement, power_measurement`; every one when empty (at most 200) |
| Each hour's statistics | on by default: each hour's statistics too, into `homesm_hourly` |

The form checks what it can read; it does not reach the database or the
API while it asks. An export starts with what happens from then on; a
refusal shows in the device's state and the module's health. At most 8
exports. Nothing else is changed afterwards: an export is removed and added
again.

## What is written

The line protocol, with times in milliseconds:

```text
homesm,device=d_hall,name=Hall\ climate,part=main,capability=temperature_measurement,value_id=temperature,room=Living\ room,unit=celsius value=21.5 1794312000000
homesm,device=d_lamp,name=Lamp,part=main,capability=onoff,value_id=on state=true 1794312004000
homesm,device=d_tv,name=TV,part=main,capability=media_playback,value_id=state option="playing" 1794312009000
homesm_hourly,device=d_hall,name=Hall\ climate,part=main,capability=temperature_measurement,value_id=temperature,room=Living\ room,unit=celsius mean=21,min=20,max=22.5 1794308400000
homesm_hourly,device=d_meter,name=Meter,part=main,capability=energy_meter,value_id=energy,unit=wh sum=120 1794308400000
```

- **The measurement `homesm`** holds every reading: a number in the field
  `value`, true or false in `state`, an option or a text in `option`. A
  colour is not sent. Its tags: `device` (the id, which never changes),
  `name` (the device's name), `part`, `capability`, `value_id` (the
  value's id, such as `temperature`: InfluxDB 3 keeps tags and fields as
  columns of one table, so it is not called `value`, which the number's
  field is), `room` (the
  name of the device's place, when it has one) and `unit` (the catalogue's,
  when the value has one). A device renamed or moved is a new series from
  the next hour on (names and rooms are read again each hour, and when a
  reading names a device not known yet, at most once a minute); `device`
  stays the same, so a query by it spans both.
- **The measurement `homesm_hourly`** holds each hour's statistics, at the
  hour's start: `mean`, `min` and `max` of a measurement, `sum` of a total,
  as the built-in history keeps them (`/history/samples`, `resolution=1h`,
  with the hours the core has not written yet). They are read two minutes
  after each hour ends. A meter's energy over a
  gap without readings is spread back over the hours of the gap and the
  hour of the reading before it, up to 7 days, when its next reading
  comes, whether or not those hours are flagged `spread`: hours already
  written change. The newest hour of a total written with a row is the
  hour of the reading before any gap still to end, so each reading of the
  hours reads a total from that hour, at most 7 days back, to the hour
  that ended, and writes them over (the database keeps the last point
  written at a time); that is one hour more a total each time. After the
  module starts, what it wrote before is not known: until a total has an
  hour read with a row, each reading of the hours reads it from 7 days
  back (of a new export, from when it began), so a gap that ends after the
  start reaches the hours it is spread over, however long after them it
  ends within those 7 days. An hour written again keeps the name and room
  its device had when it was first written (kept in `names.json`, written
  only when one changes), so a device renamed or moved is a new series
  from the next hour on here too, and a query by `device` counts each hour
  once.
- **Escaping** is the protocol's: commas, spaces and `=` in tags and the
  measurement with a backslash, quotes and backslashes in a text field;
  line breaks become spaces.
- **Writes:** version 1 `POST {address}/write?db=&precision=ms`, with basic
  authentication when a user is given; version 2
  `POST {address}/api/v2/write?org=&bucket=&precision=ms` with
  `Authorization: Token`; version 3
  `POST {address}/api/v3/write_lp?db=&precision=millisecond` with
  `Authorization: Bearer`. Each request is private: described by its host
  alone, never logged with its secret.

## Readings as they happen

- **The event connection:** each export opens `/ws/v1/events` with its
  token and subscribes to `values:all`; when the token may not read
  everything, to each device it sees (at most 200, the connection's limit).
  The answer to the subscription, every current value, is written first.
- **Batches:** lines are written at most 10 seconds after the first of a
  batch, or at once when 5,000 wait; a write holds at most 5,000 lines.
- **Waiting:** when a write fails, the lines wait, the export's state is
  `waiting` and the module's health says why, with the database's own
  words; it is tried again after 10 seconds, then twice as long each time
  up to 5 minutes. At most 20,000 lines wait; past them the oldest are
  dropped and read again from the built-in history once the database
  answers.
- **Catching up:** how far each export has written is kept in
  `state.json`. After a restart, after the event connection was lost or told
  to subscribe again, or after lines were dropped, the export reads what it
  missed from the built-in history (`/history/samples`, raw, a page of
  10,000 points at a time) for each number and on/off value it follows, at
  most 10 days back (what the history keeps by default), and writes it while
  live readings go on arriving; its state is then `catching_up`. Hours'
  statistics missed while the module did not run are read the same way.
  InfluxDB keeps one point per series and time, so what is written twice is
  kept once. Options and texts are not read from the history.
- **Limits:** 5,000 series an export follows; answers from the API of at
  most 16 MiB.

## The export's device

Each export is a device of kind `data_export` with one part, `main`, and the
capability `data_export`:

| Value | Meaning |
|---|---|
| `state` | `writing`; `catching_up` (reading what it missed from the history); `waiting` (for the database, or for HomeSM's API); `refused` (HomeSM refused the export's token, or its person may no longer read) |
| `written` | lines written since the module started |

Its maker is "InfluxDB", its model "Export to InfluxDB 2" (or 1, 3), and its
description says what it sends where. It takes no commands. It is a
service (`service: true`): the core puts it in the whole home, not in a room
([API](../contracts/api.md#where-a-new-device-goes)).

## Errors and health

| What | Shown |
|---|---|
| HomeSM refuses the token (401), or closes the connection because its person may no longer read | state `refused`; the health: make a new token and add the export again. It is tried again every 5 minutes |
| the token may not read the devices or places (403) | state `refused`, with the path |
| the database refuses the credentials (401, 403) | state `waiting`; the health with the database's words |
| no such database or bucket (404) | state `waiting`; the health says so |
| the database cannot be reached, or answers another status | state `waiting`; the health with the status and the database's words |
| `exports.json` cannot be read | no exports; the health asks to fix or remove the file |

## What it keeps

The data folder holds `exports.json` (format 1): each export with its
address, version and target, its secrets (the database's password or token
and the HomeSM token, kept only here, never shown, logged or sent anywhere
but to their own service), and what it sends; `state.json`, how far each
export has written (`written_to`, `hourly_to`, milliseconds since 1970),
written at most once a minute while readings are sent, and at once after a
catch-up, after an hour's statistics and when the module stops: after a
crash, the last minute is read again from the history and written over
itself; and `names.json`, the names and rooms each export wrote its hours
with, each device's from the hour it took them on (`from`), back to the
oldest hour it may write again (17 days). Names and rooms are the core's.
Removing an export removes all three.

## Memory

64 MiB. It holds at most 20,000 waiting lines per export, the names of the
devices and places, and one page of history at a time.

## How it is verified

- **Unit tests:** escaping in tags, fields and texts; each version's write
  request (address, precision, authentication); the form per version; the
  core's address from the one it listens on; how far an export has written,
  kept and read back without its secrets.
- **End to end** (`tests/e2e.rs`), the test acting as the core and as its API
  (catalogue, devices, places, history and the event connection on one
  port) beside a fake InfluxDB 2: an export set up and its readings written
  with names, rooms and units; a database that is down, the export waiting
  and the health saying why, then writing what waited; a capability it does
  not send left out; an export that was stopped catching up two hours of
  readings and four hours' statistics; a total's week before its first hour
  written again; a lost connection to the home, said until it is back; a
  refused token; the secrets in the data folder only.
- **The real databases** (`the_real_influxdb_versions_take_the_lines`, run by
  hand with their addresses and credentials in `HOMESM_REAL_INFLUX_*`), on
  2026-12-26 in Docker: InfluxDB 1.11.8 with authentication, 2.7.12 and 3
  Core 3.12.2, each with a database or bucket of the run's own; each held
  the export's 13 or 14 readings and its 4 hours' statistics, counted with
  its own query language (InfluxQL, Flux, SQL). InfluxDB 3 is why the value's
  id is the tag `value_id`: it refuses a line that uses one name for a tag
  and a field.
