# The LG ThinQ module

The module `thinq` ("LG ThinQ") brings in LG's appliances that the LG ThinQ
app connects: washing machines, dryers, washer-dryers and WashTowers,
dishwashers, ovens, fridges, air conditioners, air purifiers, humidifiers
and dehumidifiers, robot vacuums, cooker hoods, ceiling fans and water
heaters. It is a role of the HomeSM executable (`homesm module thinq`) and
speaks the [module protocol](../contracts/module-protocol.md). It offers
`setup` and two set-up flows: `sign_in` ("Sign in with LG ThinQ") and
`sign_out` ("Sign out of LG ThinQ"). Like every module it is off until
someone turns it on, under "Add a device › An account or a service".

The person makes a personal access token on LG's own page and gives it with
their country; HomeSM needs no registration with LG of its own. LG's ThinQ
Connect API then lists the appliances with their profiles and states, and
LG's push service sends every change over MQTT; nothing is polled. Every
appliance is reached through LG's cloud, so a rule that uses one is marked
as needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)).

## Signing in

1. **The token.** The flow's step links to LG's page for personal access
   tokens (`https://connect-pat.lgthinq.com`, the step's `link`). The person
   signs in there with their LG account, makes a token with every
   permission the page offers (seeing all devices, controlling them, their
   status and their events) and pastes it into the step, with the country
   their LG account belongs to as two letters (the machine's own, from its
   language setting, is suggested). A country LG does not serve shows the
   step again with what to do.
2. **The appliances.** The module asks LG's API of the country's region for
   the appliances, with the token. A token LG does not take ends with "LG
   did not take the access token" and a way back. Then it reads each
   appliance's profile and state.
3. **The push service.** The module registers itself as a client of LG's
   push service, makes a 2048-bit RSA key and a certificate signing request
   for it (`CN=lg_thinq`, SHA-512 with RSA), and LG signs the certificate and
   names the topic its messages come on and the push server. It subscribes
   each appliance's status changes (push) and its notifications (events,
   for 4,464 hours, the longest LG takes), and the word of appliances added
   or removed in the app. The flow ends with how many appliances it found.

Every step that waits for LG answers at once with a progress step; the next
follows as `setup.updated` when LG has answered.

**The token** does not run out: LG ends it only when the person deletes it
on LG's page. A request LG answers with an invalid token (its codes 1103,
1218, 1302, 1303, or a 401) makes the health `degraded` with "LG did not
take the access token: Sign in with LG ThinQ again with a new token."

**Signing out** ends the subscriptions, unregisters the client, and forgets
the token, the certificate and the appliances; they stay in the app, and the
token stays valid until the person deletes it on LG's page. An appliance is
removed in the app: the push service says so and it leaves HomeSM. The
module does not offer `remove`.

## What HomeSM must register

Nothing: the person's personal access token signs in, and the API key every
request carries is the one LG publishes for ThinQ Connect's clients in its
own client library (`thinqconnect`, Apache-2.0). `HOMESM_THINQ_API_KEY`,
when HomeSM is built or at run time, uses another, should LG give the
project a key of its own. LG's terms for ThinQ Connect are the project's to
confirm before HomeSM is released with it.

## LG's API

HTTPS through the module kit's client (rustls on `aws-lc-rs`, the machine's own
root certificates), HTTP/1.1, one connection per request, to the region of
the person's country: `https://api-eic.lgthinq.com` (Europe, Africa and the
Middle East), `api-aic` (the Americas) or `api-kic` (Asia and Oceania), as
LG's client library lists the countries. Every request carries the token
(`Authorization: Bearer`), `x-country`, `x-client-id` (this installation's
own, `homesm-` and 24 random characters, kept), a new `x-message-id`,
`x-api-key` and `x-service-phase: OP`; a command also
`x-conditional-control: true`. An answer is `{"response": …}`, or
`{"error": {"code", "message"}}`. Requests are made one at a time by a task
of their own; commands are sent apart from them, at most 8 at once.

| Request | When | Requests |
|---|---|---|
| `GET devices` | signing in, each device list | 1 |
| `GET devices/{id}/profile` | an appliance not known yet | 1 |
| `GET devices/{id}/state` | each appliance of each device list | 1 per appliance |
| `POST client`, `POST client/certificate`, `GET route` | signing in, and when the push service refuses the certificate | 3 |
| `POST push/{id}/subscribe`, `POST event/{id}/subscribe` | signing in, a week before an appliance's events end, an appliance added | 2 per appliance |
| `POST push/devices` | with the subscriptions | 1 |
| `POST devices/{id}/control` | each command | 1 |
| `DELETE push/{id}/unsubscribe`, `DELETE event/{id}/unsubscribe`, `DELETE push/devices`, `DELETE client` | signing out | 3 + 2 per appliance |

`push/{id}/subscribe` answered with 1207 (already subscribed) counts as
done. A **device list** is read after signing in, at each start of the
module, when the push service is connected again after a break (changes may
have been missed), when an appliance is added in the app, and after a failed
list (1, 5, 15, then 60 minutes later). What LG said of each appliance's
profile is kept, so a start costs 1 + one per appliance. A day without
changes or commands costs no requests at all.

## The push service

One MQTT 3.1.1 connection over TLS to the server LG names (an AWS IoT
endpoint, port 8883), with the client certificate and its key, the client id
above and a session LG keeps (`clean_session` false); one SUBSCRIBE of the
topic LG named, at QoS 1, each message acknowledged; a ping every 60 seconds;
90 seconds without anything heard ends it. The packets are HomeSM's own
MQTT packets (`homesm-mqtt`, shared with the broker, [mqttsm](mqttsm.md)),
on the module's own rustls connection. A connection that fails or
breaks is tried again after 1 s, doubling to 60 s; the wait starts again at
1 s after a session that lasted five minutes. A TLS handshake or a
connection LG refuses makes a new certificate before the next try.

A message is `{"pushType", "deviceId", "deviceType", …}`:

- **`DEVICE_STATUS`:** `report`, the appliance's changed properties in the
  form of its state; they update its values and confirm the commands
  waiting for them.
- **`DEVICE_PUSH`:** `pushCode`, a notification: one that a program ended
  (`WASHING_IS_COMPLETE` and the like) is left to the state, which gives
  `finished`; any other is the appliance's `alert` with its words
  (`ERROR_DURING_WASHING` "Error during washing", `WATER_IS_FULL` "Water is
  full") on an appliance with programs.
- **`DEVICE_REGISTERED`** reads the device list again;
  **`DEVICE_UNREGISTERED`** removes the appliance.

## The devices

An appliance's type is LG's declaration of what it is, so it gives its kind.
Its profile says which properties it has, which can be read and written and
what each can be; its state gives their values, by resource and property,
and by location where it has several (an oven's upper and lower cavity, a
twin washer's mini drum). The main location is the part `main`, the others
parts of their own (`upper`, `lower`, `mini`). A device type this module
does not show (water purifiers, home brewers, plant cultivators, stick
vacuums, ventilators, cooktops, system boilers) is left out.

| Device type | Kind |
|---|---|
| `DEVICE_WASHER`, `DEVICE_WASHTOWER_WASHER`, `DEVICE_WASHCOMBO_MAIN`, `DEVICE_WASHCOMBO_MINI` | `washer` |
| `DEVICE_DRYER`, `DEVICE_WASHTOWER_DRYER` | `dryer` |
| `DEVICE_DISH_WASHER` | `dishwasher` |
| `DEVICE_STYLER` | none: the core asks |
| `DEVICE_OVEN`, `DEVICE_MICROWAVE_OVEN` | `oven` |
| `DEVICE_REFRIGERATOR`, `DEVICE_KIMCHI_REFRIGERATOR`, `DEVICE_WINE_CELLAR` | `fridge` |
| `DEVICE_AIR_CONDITIONER` | `air_conditioner` |
| `DEVICE_AIR_PURIFIER`, `DEVICE_AIR_PURIFIER_FAN` | `air_purifier` |
| `DEVICE_DEHUMIDIFIER`, `DEVICE_HUMIDIFIER` | `dehumidifier`, `humidifier` |
| `DEVICE_ROBOT_CLEANER` | `vacuum` |
| `DEVICE_HOOD` | `hood` |
| `DEVICE_CEILING_FAN` | `fan` |
| `DEVICE_WATER_HEATER` | `water_heater` |

| Capability | From the properties | Conversion |
|---|---|---|
| `operational_state` | washers, dryers, dishwashers, stylers, ovens: `runState.currentState`, `timer.remainHour`, `remainMinute`, `remainSecond`, `remoteControlEnable.remoteControlEnabled`, a dishwasher's `dishWashingCourse.currentDishWashingCourse`, `operation.<appliance>OperationMode` | below |
| `onoff` | the appliance's `operation.<appliance>OperationMode` (`POWER_ON`, `POWER_OFF`); a washer's when it takes them; a fridge's `refrigeration.expressMode`, `rapidFreeze`, `expressFridge` as parts `express_mode`, `rapid_freeze`, `express_fridge`; a hood's lamp | |
| `contact` | `doorStatus.doorState` (`OPEN`): a fridge's on `main`, a dishwasher's on a part `door` | |
| `thermostat` | an air conditioner's `temperature.targetTemperature` and `airConJobMode.currentJobMode` with its power; a water heater's target with its power | `COOL` cool, `HEAT` heat, `AUTO` auto, `AIR_DRY` dry, `FAN` and `AIR_CLEAN` fan_only; off while the power is off; °F to °C by `temperature.unit`; the options are the modes the appliance takes |
| `temperature_measurement` | `temperature.currentTemperature` | °F to °C |
| `fan` | `airFlow.windStrength` or `windStrengthLevel` (even steps of its levels, `AUTO` aside), a hood's `ventilation.fanSpeed` (its range as percent); the mode from the job mode (`dehumidifierJobMode`, `airPurifierJobMode`, `humidifierJobMode`), else the strength | modes in lower case as LG names them (`smart_humidity`) |
| `humidity_measurement`, `pm25_measurement`, `pm10_measurement`, `air_quality` | `humidity.currentHumidity`, `airQualitySensor` (`humidity`, `PM2`, `PM10`, `totalPollutionLevel`) | `GOOD` good, `NORMAL` fair, `BAD` poor, `VERY_BAD` very poor |
| `vacuum` | `runState.currentState`, `operation.cleanOperationMode` | `HOMING` returning, `CHARGING` docked, `PAUSE` paused, `ERROR` error, `STANDBY` and `SLEEP` idle, others cleaning; `start` resumes a paused robot where it takes `RESUME` |
| `battery` | a robot's `battery.percent`, and `battery.level` (`LOW`, `WARNING`) as low | |
| `level` | a hood's `lamp.lampBrightness`, on a part `light` of the kind `light` | its range as percent |

**Appliances' programs.** The run state gives `state`: `POWER_OFF` off,
`INITIAL` and `STANDBY` idle, `RESERVED` delayed, `PAUSE` and `RINSE_HOLD`
paused, `END` finished, `ERROR` error, `ADD_DRAIN` and `DETERGENT_AMOUNT`
action required, and every other (`DETECTING`, `RINSING`, `SPINNING`,
`DRYING`, `PREHEATING`) running, with the state in plain words as the
`phase`. `ends_at` is now and the time left, to the minute, while a program
runs or waits; `remote_start` is the appliance's remote start; a
dishwasher's course is its `program`, of the options its profile lists.
`finished` happens when the state becomes finished. `start`, `pause` and
`stop` are the operation's `START`, `PAUSE` and `STOP`, each offered as a
feature only where the appliance's profile takes it; `resume` is `START`. A
start while the appliance does not allow one from afar fails at once with
"The appliance does not allow a start from afar now: turn on its remote
start on the appliance first." and is not sent. Programs are chosen on the
appliance: `start` takes none.

Each appliance has the identifier `vendor` `thinq:<device id>`, maker LG,
its model name as model and its type (`washer`, `air_conditioner`) as model
id. The name the person gave in the app goes to the core once, as
`suggested_name`, when it first appears; it is not kept.

## Commands

A command is checked at once against the appliance's profile (a command it
does not take: 1002; a value it cannot be set to, out of its range or step,
a mode it does not list: 1003), and goes to LG as the properties it sets,
`{"<resource>": {"<property>": <value>}}`, with `{"location":
{"locationName": …}}` for an appliance whose profile is by location; an air
conditioner's mode turns its power on in the same command. It is
`confirmed` when the push service reports every value it set ("the
appliance reported the new state through LG ThinQ"; a program's start when
its run state is running or delayed). Without the report before the
deadline (at most 60 s) it is `sent` once LG accepted it, and `unknown`
without an answer; `failed` with LG's reason in plain words when LG refuses
it (2301: the appliance's remote control is off; 2302 to 2305: it cannot do
that in its present state, with an error, while it is off, in its present
mode; 1222: it is not connected). A command whose deadline has passed is
not sent.

## Health

Two networks: `thinq_cloud` (the API: failed with what went wrong and when
it is asked again) and `thinq_push` (the push service). The module is `ok`
when nothing failed, with "Not signed in: Sign in with LG ThinQ." while it
is not, and `degraded` with the reason when the API or the push service
failed, the token is not taken, or a file cannot be read.

## Its files

In the module's data folder, each written whole through a temporary file and
renamed into place:

- `secrets.json`, format 1, readable and writable by the module's user only
  (mode 0600 from the moment it exists): the token and the country, the
  client id, the client certificate's key and certificate, its topic and the
  push server. None of them is ever logged.
- `devices.json`, format 1: for each appliance its type, model and profile
  as LG gave them, and until when its events are subscribed. No names, no
  rooms.

`backup` copies both. A file that cannot be read leaves the module without
appliances, its health `degraded` with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Appliances | 100 |
| Properties kept per appliance | 300; 8 locations |
| Requests to LG | one at a time, 16 more waiting; commands 8 at once |
| One request | 10 s to connect, 30 s in all; an answer at most 1 MiB |
| Push service | one topic at QoS 1; a message at most 64 KiB; a ping every 60 s, 90 s of silence ends it; again after 1 s doubling to 60 s, from 1 s after a session of 5 minutes |
| Device list again after a failure | 1, 5, 15, then 60 minutes |
| Event subscriptions | 4,464 hours, renewed a week before they end; again an hour after a failure |
| Commands waiting for their outcome | 64; an outcome waited for 60 s at most |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory cap | 32 MiB |

## How it is verified

- **Unit tests:** the profile and the state read in each of their forms (by
  resource, by location, resources as lists by location); a washer, an air
  conditioner, a dehumidifier, a hood, a fridge and a robot from an
  open-source integration's recorded profiles and states
  (`tests/components/lg_thinq`, Apache-2.0): their kinds, parts, values and
  limits; each command's payload and what confirms it, the refusals, the start
  refused while remote start is off; locations as parts; the run states and
  LG's codes in words; the regions by country; the key and its certificate
  request, which reads back as PKCS #10 and whose SHA-512 signature checks
  with the key it carries; certificates from PEM; MQTT addresses; the files
  round trip.
- **End to end, the test acting as the core** against fakes on this machine
  written from LG's published API (plain HTTP) and an MQTT broker (plain
  TCP): a country LG does not serve, a token LG refuses, back, the token
  taken, every header checked by the fake; three appliances with their
  kinds, parts, makers, models and suggested names, a water purifier left
  out; their values; the client registered, the request for the certificate
  in DER, the push service connected with the client id and the topic at
  QoS 1; 1207 counting as subscribed; a status pushed and acknowledged; a
  washer stopped and confirmed by the pushed state, the payload with its
  location; refusals at once and LG's 2305 in plain words; an alert; a
  program finishing with its event; the event subscriptions renewed on
  their timer; an appliance removed in the app; the secrets file 0600,
  `devices.json` without names or the token; a backup; a restart with the
  appliances back at once without names and the push service again with the
  same client and certificate; a token LG no longer takes, with "Sign in
  with LG ThinQ again"; signing out, with the client unregistered.
- **Not verified:** anything against LG itself: there is no account. The
  endpoints, headers, error codes, the client registration's body, the
  certificate's request and answer, the route and the push messages are as
  LG's client library 1.0.14 sends and reads them; that LG's CA signs this
  module's request, and that AWS IoT takes the TLS handshake with that
  certificate and aws-lc-rs's RSA signatures, is not known. Whether a session
  that LG keeps (`clean_session` false) delivers what was pushed while the
  module was away. The properties of real appliances beyond the recorded
  ones, the control payloads for fridges' switches, hoods and water heaters
  (written in the form LG's library writes every property). Memory, CPU and
  size on a small board, and the time a command takes: nothing was measured.

## What it does not cover

- Choosing a program or its options (temperature, spin, timers), a delayed
  start, a fridge's target temperatures, an oven's temperature, a hob,
  energy use, filters' and consumables' life.
- WashTowers reported as one device (`DEVICE_WASHTOWER`): its washer and
  dryer reported as devices of their own are covered.
- Water purifiers, stick vacuums, home brewers, plant cultivators,
  ventilators and system boilers.
- Rooms and names changed in the app later.
