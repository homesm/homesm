# The Home Connect module

The module `homeconnect` ("Home Connect") brings in the household
appliances of the Home Connect app: dishwashers, washing machines and
washer-dryers, tumble dryers, ovens, coffee machines, fridges and freezers,
hoods and hobs from Bosch, Siemens, Neff, Gaggenau, Thermador and the other
brands of BSH that use the app. It is a role of the HomeSM executable
(`homesm module homeconnect`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and two
set-up flows: `sign_in` ("Sign in with Home Connect") and `sign_out` ("Sign
out of Home Connect"). Like every module it is off until someone turns it
on, under "Add a device › An account or a service".

Home Connect offers no way to reach an appliance on the home network: the
module signs the person in on Home Connect's own page, reads the appliances
through Home Connect's API and hears every change on its event stream;
nothing is polled. A rule that uses one of these appliances is marked as
needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)).

## Signing in

With the device flow (RFC 8628), which Home Connect offers to programs that
have no address of their own on the internet
([writing a module](../development/modules.md#signing-in-to-a-makers-cloud)):

1. **A code.** The module asks Home Connect for a code
   (`/security/oauth/device_authorization`, with the client id and the
   scopes `IdentifyAppliance Monitor Control Settings`). The step shows the
   code, a link to Home Connect's page with the code filled in, and the same
   address as a QR code for a phone. The code lasts five minutes.
2. **Home Connect's page.** The person signs in there with the account of
   the Home Connect app and allows HomeSM to see and control the appliances.
   HomeSM never sees the password.
3. **Next.** The module asks Home Connect's token endpoint once
   (`grant_type=device_code`, as Home Connect writes it). Not yet entered:
   the same step again, saying so; the code ran out: a new code; refused:
   an error step. Signed in: an access token (24 hours) and a refresh token,
   the appliances are read, and the flow ends with how many were found.

Every step answers at once with a progress step; the next follows as
`setup.updated` when Home Connect has answered.

**Signing out** forgets the tokens and the appliances; they stay in the Home
Connect app. An appliance is removed in the app: the event stream says so
and it leaves HomeSM. The module does not offer `remove`.

## What HomeSM must register

Home Connect's developer portal (developer.home-connect.com) gives each
application a client id; HomeSM needs one application of its own:

- **An application with the OAuth flow "Device Flow"**, for the production
  server (`api.home-connect.com`), with the scopes above. Home Connect asks
  for the application's name and a contact; it reviews applications before
  people outside the developer's own account may use them.
- **Its client id and client secret** go into the build:
  `HOMESM_HOMECONNECT_CLIENT_ID` and `HOMESM_HOMECONNECT_CLIENT_SECRET`
  when HomeSM is built; the same variables at run time take precedence.
  The secret is needed to renew a token, as Home Connect's documentation
  writes the renewal. Without a client id, the `sign_in` flow says that
  signing in is not available and asks Home Connect nothing.

## Home Connect's API

HTTPS with rustls on `aws-lc-rs` and the machine's own root certificates, through
the module kit's client, one connection per request. Every request carries
`Authorization: Bearer …`, `Accept: application/vnd.bsh.sdk.v1+json` and
`Accept-Language: en-GB`, so that the programs' names come in English; a
body is `{"data": …}`.

| Request | When | Requests |
|---|---|---|
| `GET /api/homeappliances` | the device list | 1 |
| `GET …/{haId}/status`, `GET …/{haId}/settings` | each connected appliance in the list | 2 |
| `GET …/programs/available`, `…/programs/active`, `…/programs/selected` | an appliance that runs programs | 3 |
| `GET …/commands` | an appliance that runs programs, when not known or a week old | 1 |
| `GET …/settings/BSH.Common.Setting.PowerState` | once, to learn whether it turns off or to standby | 1 |
| `GET /api/homeappliances/events` | the event stream, held open | 1 each time it is opened |
| `PUT …/programs/active`, `DELETE …/programs/active` | a start, a stop | 1 |
| `PUT …/commands/BSH.Common.Command.PauseProgram` (`ResumeProgram`) | a pause, a resume | 1 |
| `PUT …/settings/{key}` | power, super cooling and freezing, a hood's light | 1 |
| `POST /security/oauth/token` | signing in; a renewal five minutes before the access token ends | 1 a day |

A **device list** is asked for after signing in and at each start of the
module. One appliance is read again when the event stream says it connected
(it may have changed while away) or was added, and every appliance when the
stream was broken and is back (changes may have been missed); each appliance
at most 8 times an hour. A day with three appliances and no breaks costs
about 15 requests at the start, one for the stream and one renewal.

**Home Connect's limits,** per client and account, are kept by the module
itself, so that a home is never blocked: at most 50 requests a minute,
1,000 a day, 5 program starts and 5 stops a minute. A command beyond them
fails at once with the time to wait; a 429 holds every request off for as
long as `Retry-After` says (a minute without it). A start that Home Connect
would refuse (remote start not allowed) is not sent, as ten failed requests
in ten minutes block a client for ten minutes.

A 401 renews the token once and sends the request again; a renewal Home
Connect refuses (`invalid_grant`) makes the health `degraded` with "Sign in
again with Home Connect". Other failures of the device list are tried again
after 1, 5, 15, then 60 minutes.

## The event stream

One request held open, `text/event-stream`: messages with `event:` (their
type), `id:` (the appliance's `haId`) and `data:` (`{"items": [{"key",
"value", "unit"}]}`).

| Type | What the module does |
|---|---|
| `KEEP-ALIVE` | nothing; Home Connect sends one every 55 s, and 120 s without anything heard ends the stream |
| `STATUS`, `NOTIFY` | the values change: operation state, door, remote start, power, the selected and the active program, the time left, the progress, an oven's temperature, settings |
| `EVENT` | `BSH.Common.Event.ProgramFinished` is the event `finished`; the alerts below are `alert`; only the state `Present` counts |
| `CONNECTED`, `DISCONNECTED` | the appliance is online or offline; on connecting it is read again |
| `PAIRED`, `DEPAIRED` | an appliance added in the app is read and appears; one removed leaves |

A stream that ends or breaks is opened again after 10 s, doubling to an
hour, from 10 s again after a stream that lasted five minutes; a 401 on
opening renews the token first.

## The appliances

| Home Connect's type | Kind | Parts |
|---|---|---|
| `Dishwasher` | `dishwasher` | `main`: operational_state, onoff; `door`: contact |
| `Washer`, `WasherDryer` | `washer` | the same |
| `Dryer` | `dryer` | the same |
| `Oven`, `Microwave` | `oven` | the same, and temperature_measurement (the cavity's) |
| `CoffeeMaker` | `coffee_maker` | `main`: operational_state, onoff |
| `FridgeFreezer`, `Refrigerator`, `Freezer`, `WineCooler` | `fridge` | `fridge_door`, `freezer_door`: contact; `super_cool`, `super_freeze`: onoff |
| `Hood` | `hood` | `main`: operational_state, onoff; `light`: onoff, level |
| `Hob`, `Cooktop` | `cooktop` | `main`: onoff |
| others | none: the core asks | what of the above the appliance reports |

A part is there when the appliance reports its key (a door state, a power
setting); an appliance with nothing this module can show is left out. Each
appliance has the identifier `vendor` `homeconnect:<haId>`, its brand as
maker, its model code (`vib`) as model and its E-Nr as model id. The name
the person gave in the app goes to the core once, as `suggested_name`, when
it first appears; it is not kept.

**[`operational_state`](../contracts/capabilities.md#the-catalogue):**

| Value | From |
|---|---|
| `state` | `BSH.Common.Status.OperationState`: `Inactive` off, `Ready` idle, `DelayedStart` delayed, `Run` and `Aborting` running, `Pause` paused, `ActionRequired` action_required, `Finished` finished, `Error` error; switched off or to standby (`BSH.Common.Setting.PowerState`) is off unless a program runs |
| `program` | the active program while one runs, else the selected one, by its name from `programs/available` ("Eco 50°"); the part's limit `program` lists them |
| `ends_at` | `BSH.Common.Option.RemainingProgramTime` from when it was heard, while a program runs, is paused or waits; sent again when it moves by a minute or more |
| `progress` | `BSH.Common.Option.ProgramProgress` while a program runs |
| `remote_start` | `BSH.Common.Status.RemoteControlStartAllowed` |

The features are `remote_start` and `stop` for every appliance that runs
programs, and `pause` where its commands include
`BSH.Common.Command.PauseProgram`. A new active program clears the time
left and the progress of the one before.

**Alerts** (the event `alert`, its `text`): program cancelled, timer
elapsed, preheated, drying finished; salt nearly empty, out of salt, rinse
aid nearly empty, out of rinse aid, out of salt so the program cannot start,
time for machine care, clean the filter; a coffee machine's bean container
empty, water tank empty, drip tray full, keep the milk tank cool, descale,
clean, descale and clean, and when they are overdue; a fridge's or a
freezer's door open, the freezer too warm; a washing machine's i-Dos 1 or 2
nearly empty; a hood's grease filter nearly full or to be cleaned.

## Commands

A command is checked at once: a part or command the appliance does not have
is 1002, a program it does not have or a level out of 10–100 % is 1003, an
appliance not known 1001, not signed in 1006.

| Command | Sent as | Confirmed when the stream says |
|---|---|---|
| `operational_state` `start` (program: a name of the limit, or the selected program) | `PUT programs/active` | running or delayed |
| `pause`, `resume` | the commands `PauseProgram`, `ResumeProgram` | paused, running |
| `stop` | `DELETE programs/active` | idle, off or finished |
| `onoff` on `main` | `PowerState` `On`, or `Off` or `Standby` as the appliance has it | the power state |
| `onoff` on `super_cool`, `super_freeze`, `light`; `level` on `light` | the setting | the setting |

A start while `remote_start` is false fails at once, without a request:
"Remote start is off on the appliance: turn it on there first". Without the
report before the deadline (at most 60 s) a command Home Connect accepted is
`sent`, and `unknown` when Home Connect did not answer; `failed` with Home
Connect's own words when it refused (a program that cannot start now, a
door open).

## Health

Two networks: `homeconnect_cloud` (the API: "2 of 3 appliances connected",
or what failed and when it is tried again) and `homeconnect_events` (the
stream). The module is `ok` when nothing failed, with "Not signed in" while
it is not, and `degraded` with the reason when the sign-in was refused, the
API or the stream failed, or a file cannot be read.

## Its files

In the module's data folder, each written whole through a temporary file and
renamed into place:

- `secrets.json`, format 1, readable and writable by the module's user only
  (mode 0600): the access and refresh tokens and when they were given. Never
  logged.
- `appliances.json`, format 1: for each appliance its type, brand, model
  codes, programs, commands, the settings and status keys it reports, and
  how it turns off. No names, no rooms.

`backup` copies both. A file that cannot be read leaves the module without
appliances, its health `degraded` with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Appliances | 50 |
| Programs kept per appliance | 64 |
| Requests to Home Connect | 50 a minute, 1,000 a day, 5 starts and 5 stops a minute; one at a time, 32 more waiting |
| One request | 10 s to connect, 30 s in all; an answer at most 512 KiB |
| Event stream | one; a message at most 64 KiB; 120 s of silence ends it; again after 10 s doubling to an hour |
| Reading one appliance again | 8 times an hour |
| Device list again after a failure | 1, 5, 15, then 60 minutes |
| Commands waiting for their outcome | 64; an outcome waited for 60 s at most |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory cap | 32 MiB |

## How it is verified

- **Unit tests:** the event stream's messages read across chunks and one
  too long refused; the request budget (a minute's 50, the starts' 5, a 429's
  hold); status and settings read; the kinds and parts of a dishwasher, an
  oven, a fridge-freezer and a hood; every operation state, the program by
  its name, the time left as an end, the progress only while a program
  runs, °F to °C; the power setting for on and off and standby; the alerts;
  the files round trip.
- **End to end, the test acting as the core** against a fake of Home
  Connect's API on this machine, written from Home Connect's published
  documentation: a code shown with its link and QR code; Next before the
  code was entered, then after; signed in, the tokens 0600 and no name or
  token in `appliances.json`; a dishwasher and an oven with their kinds,
  parts, programs and suggested names; their values; the event stream
  opened; the selected program started, its time left and progress pushed,
  paused, resumed and stopped, each confirmed by the stream; refusals; an
  oven that does not allow a start from afar, failed without a request; an
  alert and the end of a program (`Off` ignored); a door opening; a fridge
  connecting, read and appearing with its doors and super modes; the token
  ending, renewed with the refresh token and the secret, the command then
  confirmed, the refresh token kept; the stream broken, opened again and
  every appliance read again; an appliance removed in the app leaving; a
  restart with the appliances back at once without names; signing out. And
  without a client id: signing in not offered, Home Connect not asked.
- **Not verified:** anything against Home Connect itself: there is no
  account and no client id. The requests, answers and events are as Home
  Connect's documentation (api-docs.home-connect.com) and the MIT/Apache
  library `aiohomeconnect` give them; the event and alert keys and the
  limit of eight reads an hour are taken from an open-source Home Connect
  integration (Apache-2.0). Whether the device flow's token request takes
  the client secret too, and how verification_uri_complete is written.
  Real appliances: which keys each model reports, the programs' names in
  English, how often the time left is pushed. Memory and CPU on a small
  board: nothing was measured.

## What it does not cover

- A program's options (temperature, spin speed, a delayed start, intensive
  zones), favourite programs, the time a program was set to end, a
  program chosen without starting it.
- Fridges' and freezers' set temperatures, vacation and eco modes; a
  hood's venting level; a hob's zones; coffee drinks' strength and size.
- Cleaning robots, warming drawers, cook processors and air conditioners
  beyond what the table above gives; the appliances' pictures and maps.
- Home Connect's servers in China (`api.home-connect.cn`).
