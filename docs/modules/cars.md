# The cars module

The module `cars` ("Cars") brings people's cars into HomeSM through their
makers' own cloud APIs: Tesla, Volvo, Škoda, and BMW and MINI. It is a role
of the HomeSM executable (`homesm module cars`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
two set-up flows: `add` ("Add a car account", purpose `add`) and
`remove_account` ("Remove a car account"). Like every module it is off
until someone turns it on, under "Add a device › An account or a service"
(`connects: service`), where a further account is added too.

No maker offers a way to reach a car at home: every value comes from the
maker's cloud, and a rule that uses a car is marked as needing the
internet ([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)).

## Accounts and cars

A person adds an **account** at a maker: the maker, its sign-in, then the
account's cars are found. Each car is a device of kind `car` (protected:
unlocking needs a person's confirmation) with one part `main` carrying
[`vehicle`](../contracts/capabilities.md#the-catalogue), with only the
values its maker gave and only the features its maker allows; a part
without a feature refuses its command (1002). A value a later read gives
for the first time joins the part, which is announced again.

- **Identity:** the device's id is `car_` and the first 16 hex digits of the
  VIN's SHA-256, so the id never shows the VIN; its identifier is `serial`
  with the VIN. A car already in HomeSM through another account stays
  there, and the conversation says so.
- **Maker and model:** from the maker's answer (Tesla's model from the
  VIN's fourth character). The name the person gave the car in the maker's
  app goes to the core once, as `suggested_name`; it is not kept.
- **Signing in again:** adding an account of the same maker that finds one
  of an account's cars again replaces that account's sign-in or key, with
  its cars and what was set up for them.
- **Removing an account** forgets it, its tokens or keys and its cars; the
  cars stay at the maker. A single car leaves HomeSM when it leaves the
  account at its maker (the account's cars are listed again once a day,
  BMW's once a week); `device.remove` is refused.

## Signing in

| Maker | Sign-in | Registration |
|---|---|---|
| Tesla | the maker's page (OAuth authorization code with PKCE), the code pasted back | client id and secret |
| Volvo | the maker's page (OAuth authorization code with PKCE), the code pasted back | client id, secret and VCC API key |
| Škoda | a key made in the MyŠkoda app, and the cars' VINs | none |
| BMW, MINI | OAuth's device flow with PKCE: a code entered at BMW's page | the owner's own CarData client id |

For a sign-in on the maker's page, the step links to it; the maker sends
the person on to HomeSM's page at the registered redirect address
(`https://home-sm.com/signed-in/`), which shows the code; the person pastes
the code or the whole address, and the sign-in's `state` is checked
([cloud modules](../development/modules.md#signing-in-to-a-makers-cloud)).
For the device flow the step shows the code, BMW's page with the code
filled in as a link and as a QR code, and Next asks BMW once. Every step
that waits on a maker answers with a progress step; the next follows as
`setup.updated`.

**The registration** is built into HomeSM or given in its environment
(`HOMESM_CARS_TESLA_CLIENT_ID`, `HOMESM_CARS_TESLA_CLIENT_SECRET`,
`HOMESM_CARS_VOLVO_CLIENT_ID`, `HOMESM_CARS_VOLVO_CLIENT_SECRET`,
`HOMESM_CARS_VOLVO_API_KEY`, and `HOMESM_CARS_REDIRECT_URI` for the
redirect address), the value at run time taking precedence. Where none is
built in, the form asks for the person's own and says where they get it
and the exact redirect address to register: for Tesla an application at
developer.tesla.com for the Fleet API (Tesla also asks its public key to
be hosted on the person's domain and the application to be registered in
the region); for Volvo an application at developer.volvocars.com with the
Connected Vehicle, Location and Energy APIs. BMW's client id is always the
owner's own: in the MyBMW or MINI portal, under BMW CarData, "Create
CarData Client", subscribed to CarData API and CarData Stream. The
person's own registration is kept with the account's tokens.

**Renewal:** an access token is renewed on a timer before it ends and on a
401 (once, then the request is sent again); a maker's new refresh token is
kept at once (Tesla's, Volvo's and BMW's rotate). A renewal the maker
refuses, or a key that ended, makes the health `degraded` with the account
named: "Sign in again to the Volvo account (XC40): …", or for Škoda "Make
a new key for the Škoda account (Enyaq) and enter it with Add a car
account: …". Its cars are not read and its commands are refused (1006)
until then.

## Reading, by maker

Each account's requests run in a task of its own, one at a time, so that
the module's loop never waits on a maker. Values are sent with the time the
car reported them, as the maker gives it; a value sent before with the
same data and time is not sent again. Units become the catalogue's:
kilometres and miles to metres, kW to W.

| Maker | Requests | Every |
|---|---|---|
| Tesla | `GET /api/1/vehicles/{vin}` (online, asleep, offline), and `vehicle_data` (charge, climate, drive, location and vehicle state) only while the car is online | 15 minutes |
| Volvo | the doors and central lock, windows, odometer, statistics (distance to empty), the Location API, and for a car with a battery the Energy API's state; a part Volvo refuses for the car is left out, the others read | 10 minutes |
| Škoda | one `GET /api/v1/vehicles/{vin}` with every part (`include=status,fuelStatus,odometer,parkingPosition,airConditioning,charging`) | 15 minutes |
| BMW, MINI | one `telematicData` of the car through HomeSM's container of descriptors | 30 minutes at most; with n cars every 24 h × n / 44 (about 33 minutes for one) |

| Value | Tesla | Volvo | Škoda | BMW, MINI |
|---|---|---|---|---|
| charge_level, range | ✓ | ✓ | ✓ | ✓ |
| fuel_level | – | – | ✓ | ✓ |
| charging, charge_power, charge_limit, charge_ends_at | ✓ | ✓ | ✓ | ✓ |
| latitude, longitude (live: in memory only, never in history; the core works out the zone the car is in, [API](../contracts/api.md#zones-and-the-map)) | ✓ | ✓ | ✓ (while parked) | ✓ |
| locked, doors_open, windows_open | ✓ | ✓ | ✓ | ✓ |
| climate | ✓ | – (no state given) | ✓ (air conditioning) | ✓ (preconditioning) |
| inside_temperature | ✓ | – | – (only the target) | – |
| odometer | ✓ | ✓ | ✓ | ✓ |

- **Tesla:** a sleeping car is never woken to be read: it stays `online`
  with what it said last, and is read when it is awake; `offline` is shown
  as offline. A `vehicle_data` that answers 408 (fallen asleep since) is
  the same. `charging` from `charging_state` (`Charging` and `Starting`
  charging, `Complete`, `Stopped`, `Disconnected`, `NoPower` error); its
  end from `minutes_to_full_charge` while charging; doors include the
  frunk and the boot.
- **Volvo:** the charging state from the Energy API's `chargingStatus` and
  `chargerConnectionStatus`; a field whose status is not `OK` is not
  given; the range from the Energy API, else the distance to empty.
- **Škoda:** `charging` from `charging.status.state` and the plug
  (`CONSERVING` is complete, `CHARGING_INTERRUPTED` stopped, a cable not
  connected disconnected); the end from `fullyChargedAt`.
- **BMW, MINI:** HomeSM makes one container named `homesm` with the
  descriptors it reads (charge, ranges, fuel, charging status, port,
  power, target, time remaining, place, lock, each door and window,
  preconditioning, odometer), or takes the one made before; one BMW
  deleted is made again. Only the cars the account is the primary user of
  are read. `SECURED` and `LOCKED` are locked; a window `INTERMEDIATE` is
  open.

A read that fails is tried again after 1, 5, 15, then 60 minutes (the
maker's own interval when that is shorter); the account's network says
what failed. A maker's answer that the car cannot be reached marks it
`offline`; CarData, Volvo and Škoda say nothing of it, and their values
carry the time the car reported them.

## Limits kept

Each maker's published limits are kept by the module itself, per account,
so that a home is never blocked; a request beyond them is not sent and
waits.

| Maker | Limits |
|---|---|
| Tesla | 60 data requests, 30 commands and 3 wakes a minute |
| Volvo | 100 requests and 10 commands a minute; 10,000 a day |
| Škoda | 20 requests an hour (Škoda says for a car and for a key: kept for the key) |
| BMW, MINI | 50 requests a day, from midnight UTC; the day's count is kept in `accounts.json`, so it holds across a restart |

A 429 holds every request of the account off for as long as `Retry-After`
says; without it a minute (Tesla, Volvo), an hour (Škoda) or until
midnight UTC (BMW). BMW's error `CU-429` is its daily limit whatever the
status; Škoda's 429 `vehicle-not-accepting-requests` is the car declining,
a refusal, not a limit.

## Commands

| Maker | Features | Sent as |
|---|---|---|
| Tesla | `lock`, `charging`, `charge_limit`, `climate` | `door_lock`, `door_unlock`, `charge_start`, `charge_stop`, `set_charge_limit` (`percent`), `auto_conditioning_start`, `auto_conditioning_stop`; a car not awake is woken first (`wake_up`, then asked every 2 s until it is) |
| Volvo | `lock`, `climate`, as `GET …/commands` lists them | `commands/lock`, `unlock`, `climatization-start`, `climatization-stop` |
| Škoda | `charging`, `charge_limit` for a car that reports charging; `climate` for one that reports its air conditioning | `charging/start`, `charging/stop`, `PUT charging/limit` (`targetStateOfChargeInPercent`, 50 to 100 in steps of 10: the part's limit has step 10), `air-conditioning/start`, `stop` |
| BMW, MINI | none: CarData gives no direct access to the car | – |

A command is checked at once: a car not known 1001; a part, command or
feature it does not have 1002; a limit outside 50–100 % 1003; an account
that must sign in again 1006. Its outcome, within its deadline (at most
60 s):

- **`confirmed`** when a later read shows the state it leads to: Tesla
  read after 3 s, then 6, 12, 24 s; Volvo after 2 s, up to three reads;
  Škoda after 15 s and 30 s (two reads, within its 20 an hour).
- **`sent`** when the maker took it but the car did not show it before the
  deadline, or where the maker gives no way to see it (Volvo's
  climatization: "Volvo said the car took it (COMPLETED); Volvo gives no
  way to see it done").
- **`failed`** with the maker's reason: Tesla's `reason` ("Tesla said:
  user_present", "The car is not plugged in"), Volvo's `invokeStatus` in
  words ("The car could not lock: a door is open"), Škoda's problem
  `detail`; a Škoda limit not in steps of 10 without a request.
- **Tesla's signed commands:** a car whose `fleet_status` says
  `vehicle_command_protocol_required` is not woken and not sent the
  command: it fails with "This car needs Tesla's signed commands, which
  HomeSM does not send yet"; a 403 "Vehicle Command Protocol required" from
  Tesla ends the same.
- **`unknown`** when the maker did not answer before the deadline.

## Health

One network per account (id the account's, title "The Tesla account
(Model 3, Model Y)"): "2 of 2 cars reached", or what failed and the
maker's words. The module is `ok` when nothing failed, with "No car account
yet" while there is none, and `degraded` with the reasons when an account
must sign in again or make a new key, a maker's requests fail or are
limited, or a file cannot be read.

## Its files

In the module's data folder, each written whole through a temporary file
and renamed into place:

- `accounts.json`, format 1: each account's maker, its state (Tesla's
  Fleet API address, BMW's container and the day's count of requests) and
  its cars: VIN, the maker's id, maker, model, features, values, and what
  the maker's code keeps (Tesla's signed-command flag, Škoda's limit step,
  Volvo's fuel type). No names, no rooms, no token.
- `secrets.json`, format 1, readable and writable by the module's user only
  (mode 0600): each account's tokens and when they were given, the
  person's own registration, and Škoda's keys by VIN. Never logged.

`backup` copies both. A file that cannot be read leaves the module without
accounts, its health `degraded` with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Accounts | 16 |
| Cars | 50 in all |
| Requests | one at a time per account, 32 more waiting |
| One request | 10 s to connect, 30 s in all; an answer at most 512 KiB |
| Commands waiting for their outcome | 64; an outcome waited for 60 s at most |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory cap | 64 MiB |

## How it is verified

- **Unit tests:** each maker's answers, recorded from its published
  documentation in `crates/homesm-cars/fixtures/`, mapped to the vehicle
  values with their units (miles, km, kW, minutes to an end); Tesla's
  vehicle list, region (only Tesla's hosts taken), fleet status, commands
  and their answers, the code's exchange with `audience`; Volvo's details,
  commands list, a part in error, `invokeStatus`; Škoda's electric and
  combustion cars, charging states, the car declining as a refusal; BMW's
  telematic data, primary mappings, basic data, containers, the device
  flow's PKCE requests, `CU-429`; the budgets (a minute's, a day's from
  midnight UTC, a 429's hold, the day's count across a restart), BMW's
  reads spread over 50 a day; VINs, ids, commands' arguments; the files.
- **End to end, the test acting as the core,** one test per maker against
  a fake of its API on this machine: signing in (the code pasted back with
  its `state`, or the device flow's code not entered, then entered, or the
  key with the VINs, wrong ones refused); the cars found with their kind,
  maker, model, features and values; the values reported; a command
  confirmed by a later read, a command `sent` (Volvo's climate), commands
  failed in the maker's words, refusals 1001, 1002, 1003; a token renewed
  on a 401 with the rotated refresh token kept; a 429 said in the health,
  then reading again; a refresh token refused, or a key ended, asking to
  sign in again or make a new key with the account named; a new key
  entered updating the same account; a restart with the cars back at once
  without names (BMW: the day's count carried on); removing an account.
  Tesla also without a registration (the person's own asked for, with the
  redirect address) and with a sleeping car that is neither read nor
  woken; BMW with only the primary user's car found.
- **Not verified:** anything against the makers themselves: there is no
  account, car or registration. Not confirmed from the makers' pages:
  whether Tesla's third-party flow takes PKCE (HomeSM sends it; Tesla
  documents none) and whether `vehicle_data` would wake a sleeping car
  (HomeSM asks it only while the car is online); the shape of Volvo's
  `GET …/commands`, and its statistics' field names, which Volvo's pages
  and specification give differently (`distanceToEmptyTank` is read);
  where Škoda's `info` names the model, and whether its 20 an hour are per
  car or per key; Škoda's key lifetime (the `X-API-Key-Expires-At` header
  is not read: the module kit keeps only a few headers); BMW's descriptor
  names, taken from BMW's exported catalogue rather than its live page,
  the values of `charging.status` (HomeSM reads `hvStatus`), the HTTP
  status of `CU-429`, and whether its 50 a day are per account. Memory and
  CPU on a small board: nothing was measured.

## What it does not cover

- **Other makers:** Hyundai, Kia and Genesis (the Pleos Vehicle Data API),
  Ford (FordConnect Query), the Volkswagen Group (the EU Data Act portal)
  and Smartcar are not in the module.
- **BMW's CarData stream (MQTT),** which pushes changes as they happen: the
  module reads CarData's REST API only.
- **Tesla's signed Vehicle Command Protocol** and Bluetooth, Fleet
  Telemetry streaming, Tesla in China; a sleeping Tesla woken to be read.
- Climate settings (temperature, seats, defrost), honking and flashing,
  charging schedules and current limits, trips and statistics, tyres and
  warnings, pictures of the car.
- Škoda's auxiliary heating and ventilation, and a list of a key's cars
  (Škoda gives none: the VINs are entered).
