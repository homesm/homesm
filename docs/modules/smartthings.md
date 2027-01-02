# The SmartThings module

The module `smartthings` ("SmartThings") brings in the devices of a
person's SmartThings home: Samsung's own appliances, TVs and speakers, and
the lights, plugs, sensors, locks, thermostats and blinds of other makers
that SmartThings connects, through its hubs, its Matter controller or the
makers' clouds. It is a role of the HomeSM executable (`homesm module
smartthings`) and speaks the [module protocol](../contracts/module-protocol.md).
It offers `setup` and two set-up flows: `sign_in` ("Sign in with
SmartThings") and `sign_out` ("Sign out of SmartThings"). Like every module
it is off until someone turns it on, under "Add a device › An account or a
service".

The person signs in on SmartThings' own page and chooses one of their
locations (a SmartThings home); SmartThings' API then lists the location's
devices with their status, and its event stream pushes every change;
nothing is polled. Every device is reached through SmartThings' cloud, so a
rule that uses one is marked as needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)).

## Signing in

1. **SmartThings' page.** The flow's step links to SmartThings' sign-in page
   (the step's `link`, "Open SmartThings' sign-in page"), made with OAuth
   2.0's authorization code and PKCE (`S256`)
   ([writing a module](../development/modules.md#signing-in-to-a-makers-cloud)).
   The person signs in there with their Samsung account, chooses the
   location to share and allows HomeSM what it asks for: their devices
   (read, control and run, `r:devices:*`, `w:devices:*`, `x:devices:*`),
   their locations (`r:locations:*`), the installed app the sign-in makes
   (`r:installedapps`) and the event stream (`sse`).
2. **The code.** SmartThings sends the person on to HomeSM's page at the
   registered redirect address, which shows the code. The person pastes the
   code, or that page's whole address, into the step's one field; the
   module takes the code out, checks the sign-in's `state` when the address
   carries it, and asks SmartThings for the tokens with the PKCE verifier and
   the client's secret (HTTP Basic). An answer that belongs to another
   sign-in, or that has no code, shows the step again with what to do; a
   code SmartThings refuses ends with SmartThings' words and a way back to a
   new sign-in page.
3. **The location.** The tokens come with the id of the installed app
   SmartThings made for the sign-in. With one location the module takes it;
   with several the next step asks "Which home?". Then it reads the devices
   and the flow ends with how many it found.

Every step that waits for SmartThings answers at once with a progress step;
the next follows as `setup.updated` when SmartThings has answered.

**Signing out** deletes the event subscription, forgets the tokens and the
devices; they stay in the SmartThings app. A device is removed in the app:
the event stream says so and it leaves HomeSM. The module does not offer
`remove`. Signing in to another location takes that location's devices in
place of the first one's.

**The tokens** last a day; the module renews them on an exact timer five
minutes before they end, with the refresh token, and opens the event stream
again with the new access token (and reads the device list, for what the
stream missed meanwhile). A renewal SmartThings refuses (`invalid_grant`,
`invalid_client`, a 401) makes the health `degraded` with "SmartThings ended
the sign-in: Sign in with SmartThings again."; one that fails otherwise is
tried again after 1, 5, 15, then 60 minutes.

## What HomeSM must register

SmartThings gives each program that signs people in an app of its own (an
"API Access" app made with the SmartThings CLI in a developer workspace),
with:

- **a client id and a client secret:** `HOMESM_SMARTTHINGS_CLIENT_ID` and
  `HOMESM_SMARTTHINGS_CLIENT_SECRET` when HomeSM is built; the same
  variables at run time take precedence;
- **the redirect address** `https://home-sm.com/signed-in/`
  (`HOMESM_SMARTTHINGS_REDIRECT_URI` to use another): HomeSM's page that
  shows the code and the `state` from its address, with a button to copy
  them, and sends nothing anywhere;
- **the scopes** above.

Without a client id the `sign_in` flow says that signing in is not available
and asks SmartThings nothing. SmartThings may review an app before people
outside the developer's own account can use it; that review is the
project's to ask for.

## SmartThings' API

HTTPS through the module kit's client (rustls on `aws-lc-rs`, the machine's own
root certificates), HTTP/1.1, one connection per request. Every request
carries the access token as a bearer token and asks for version 20250122 of
the API (`Accept: application/vnd.smartthings+json;v=20250122`), the one
with the event stream. Requests are made one at a time by a task of their
own, so that the core's requests are answered at once; commands are sent
apart from them, at most 16 at once.

| Request | When | Requests |
|---|---|---|
| `POST https://auth-global.api.smartthings.com/oauth/token` (`authorization_code`) | signing in | 1 |
| `POST …/oauth/token` (`refresh_token`) | a day after the last renewal, less five minutes | 1 |
| `GET /v1/locations` | signing in | 1 |
| `GET /v1/devices?locationId=…`, and its next pages | each device list | 1 per 200 devices |
| `GET /v1/devices/{id}/status`, `GET /v1/devices/{id}/health` | each device of the list | 2 per device |
| `GET /v1/devices/{id}`, its status and health | a device added or changed in the app, as the event stream says | 3 |
| `POST /subscriptions` | each event stream, after deleting the one before | 1 |
| `GET` the subscription's `registrationUrl` (`text/event-stream`) | the event stream, held open | 1 |
| `DELETE /subscriptions/{id}` | before a new subscription, and signing out | 1 |
| `POST /v1/devices/{id}/commands` | each command | 1 |

A **device list** is read after signing in, at each start of the module,
when the event stream opens again after it broke or after a renewal (changes
may have been missed), and after a failed list (1, 5, 15, then 60 minutes
later). It reads devices of the chosen location only, at most 300. A day
without changes or commands costs a renewal, a subscription and a device
list: 4 + 2 per device requests.

## The event stream

One subscription for the location's device events, their lifecycle (added,
changed, deleted) and their health (online, offline), with the installed
app's id as SmartThings asks (`clientDeviceId: iapp_<id>`), read as
server-sent events (`event:` and `data:` lines, an empty line ending each).
SmartThings sends a keep-alive comment well within two minutes, so 120
seconds without anything heard ends the stream. A stream that ends or fails
is opened again after 1 s, doubling to 60 s, each time with a new
subscription; the wait starts again at 1 s after a stream that lasted five
minutes.

- **`DEVICE_EVENT`:** the attribute's new value, which updates the device's
  values and confirms the commands waiting for it; a button's press is an
  event (below).
- **`DEVICE_LIFECYCLE_EVENT`:** `CREATE` and `UPDATE` read that device
  again; `DELETE` removes it.
- **`DEVICE_HEALTH_EVENT`:** `ONLINE` makes the device `online`, `OFFLINE`
  and `UNHEALTHY` `offline`.

## The devices

A device's category is its maker's declaration of what it is (the category
of its `main` component), so it gives the device's kind. Each component of
the device (`main`, a power strip's `switch1`, a fridge's `freezer`) is a
part; a part other than `main` takes the label the device gives the
component. A device with nothing this module can show (a hub, a bridge) is
left out.

| Category | Kind |
|---|---|
| `Light` | `light` |
| `Switch` | `switch` |
| `SmartPlug` | `plug` |
| `ContactSensor`, `Door` | `contact_sensor` |
| `MotionSensor`, `PresenceSensor` | `motion_sensor` |
| `LeakSensor`, `WaterFreezeDetector` | `leak_sensor` |
| `TempHumiditySensor`, `TempSensor`, `HumiditySensor` | `climate_sensor` |
| `LightSensor` | `light_sensor` |
| `PowerMeter`, `CurbPowerMeter` | `power_meter` |
| `Thermostat` | `thermostat` |
| `Blind`, `Shade` | `blind` |
| `GarageDoor` | `garage_door` |
| `SmartLock` | `lock` |
| `Fan` | `fan` |
| `AirPurifier` | `air_purifier` |
| `AirQualityDetector` | `air_quality_sensor` |
| `WaterValve`, `GasValve` | `valve` |
| `Siren` | `siren` |
| `SmokeDetector` | `smoke_sensor` |
| `Television`, `Projector` | `tv` |
| `Speaker`, `NetworkAudio`, `VoiceAssistance` | `speaker` |
| `Receiver`, `HomeTheater`, `SetTop`, `BluRayPlayer`, `UPnPMediaRenderer` | `media_player` |
| `RobotCleaner` | `vacuum` |
| `Washer` | `washer` |
| `Dryer` | `dryer` |
| `Dishwasher` | `dishwasher` |
| `Oven`, `Range`, `Microwave` | `oven` |
| `Cooktop`, `Stove` | `cooktop` |
| `KitchenHood` | `hood` |
| `Refrigerator`, `KimchiRefrigerator`, `CubeRefrigerator`, `WineCellar` | `fridge` |
| `CoffeeMaker` | `coffee_maker` |
| `WaterHeater` | `water_heater` |
| `Humidifier`, `Dehumidifier` | `humidifier`, `dehumidifier` |
| `AirConditioner` | `air_conditioner` |
| `Button`, `RemoteController` | `remote` |
| `DoorBell`, `Camera` | `doorbell`, `camera` |
| others | none: the core asks |

| Capability | From SmartThings' | Conversion |
|---|---|---|
| `onoff` | `switch` | `on` and `off`; `toggle` from the last value |
| `level` | `switchLevel` | percent; `setLevel` |
| `color_temperature` | `colorTemperature` | kelvin |
| `color` | `colorControl` (`hue`, `saturation`) | SmartThings' hue in percent to degrees; `setColor` |
| `temperature_measurement` | `temperatureMeasurement` | °F to °C by the unit it gives |
| `humidity_measurement`, `illuminance_measurement` | `relativeHumidityMeasurement`, `illuminanceMeasurement` | |
| `contact`, `occupancy`, `presence`, `water_leak` | `contactSensor` (`open`), `motionSensor` (`active`), `presenceSensor` (`present`), `waterSensor` (`wet`) | |
| `smoke`, `carbon_monoxide` | `smokeDetector`, `carbonMonoxideDetector` (`detected`) | `tested` is not a detection |
| `battery` | `battery` | |
| `lock` | `lock` | `unlocked with timeout` is `unlocked`; `unknown` gives no value |
| `power_measurement` | `powerMeter`, `voltageMeasurement` | W, V |
| `energy_meter` | `energyMeter` (kWh, or Wh by its unit), else an appliance's `powerConsumptionReport` (Wh) | to Wh |
| `window_covering` | `windowShade` with `windowShadeLevel` (or `switchLevel`) for the position; `doorControl`, `garageDoorControl` | `opening`, `closing` move; `pause` stops; open is 100 %, closed 0 % |
| `thermostat` | `thermostatMode` with `thermostatHeatingSetpoint` and `thermostatCoolingSetpoint`, `thermostatOperatingState`; an air conditioner's `airConditionerMode` and its `switch` | the setpoint of the mode it is in (cooling while it cools); `emergency heat`, `eco` as `heat`, `fanonly` and `wind` as `fan_only`, `dryair` and `dry` as `dry`, an air conditioner's off from its switch; the options are the modes the device lists |
| `fan` | `fanSpeed` (0 to 4, as 25 % steps), `fanSpeedPercent`, an air conditioner's `airConditionerFanMode` (as even steps of its modes, `auto` aside) | |
| `media_playback`, `volume` | `mediaPlayback`, `mediaTrackControl`, `audioTrackData`, `audioVolume`, `audioMute` | `buffering`, `fast forwarding`, `rewinding` count as playing |
| `operational_state` | `washerOperatingState`, `dryerOperatingState`, `dishwasherOperatingState`, `ovenOperatingState`; `remoteControlStatus` | below |
| `vacuum` | `robotCleanerMovement`, `robotCleanerTurboMode` (as `fan_speed`: `off`, `on`, `silence`, `extraSilence`) | `cleaning`, `point`, `after` clean; `homing` returns; `charging` is docked; `alarm` is an error |
| `valve`, `siren` | `valve`, `alarm` | a siren is active unless `off`; `start` sounds `both` |
| `air_quality`, `pm25_measurement`, `pm10_measurement`, `co2_measurement`, `tvoc_measurement`, `pressure_measurement` | `airQualitySensor` (the CAQI index), `dustSensor`, `fineDustSensor`, `carbonDioxideMeasurement`, `tvocMeasurement`, `atmosphericPressureMeasurement` | CAQI below 25 good, 50 fair, 75 moderate, 100 poor, above it very poor; ppb to ppm; kPa to hPa |
| `button` | `button` | below |

**Appliances.** An appliance's operating state gives `operational_state`:
`machineState` `run` is `running` and `pause` `paused`; `stop` is
`finished` when the job state says `finish`, `idle` otherwise; a delayed
start (`delayWash`) is `delayed`, and the appliance's switch off is `off`.
The job state is the `phase` in plain words ("Rinsing", "Spinning",
"Drying"), `completionTime` is `ends_at` and a dishwasher's or an oven's
`progress` is `progress`, each while a program runs, is paused or waits.
`remoteControlEnabled` is `remote_start`. `finished` happens when the state
becomes `finished`. `start`, `pause`, `resume` and `stop` are
`setMachineState` (`run`, `pause`, `run`, `stop`); an oven takes `start`
and `stop` only. A start while the appliance does not allow one from afar
fails at once with "The appliance does not allow a start from afar now: turn
on its remote start on the appliance first." and is not sent. Programs are
chosen on the appliance: `start` takes none.

**Buttons.** A button's presses come as device events of `button`:
`pushed` is `pressed`, `held` `long_pressed`, `double` and `pushed_2x` and
on `multi_pressed` with the count; the button's `supportedButtonValues` say
whether it has `multi_press` and `long_press`. The status's last press is
not an event.

Each device has the identifier `vendor` `smartthings:<device id>`; its maker
and model are what SmartThings says of it (an OCF device's maker and model
number, a cloud device's maker and model, else the device's own name), and
its model id the device type or presentation. The name the person gave in
the app goes to the core once, as `suggested_name`, when the device first
appears; it is not kept.

## Commands

A command is checked at once against the part's capabilities and the
catalogue's arguments (one the part does not have: 1002; an argument out of
range, a mode the device does not list: 1003). It goes to SmartThings as
`{"commands": [{"component", "capability", "command", "arguments"}]}`, an
air conditioner's mode with its switch turned on first. It is `confirmed`
when the event stream reports every value it set ("the device reported the
new state through SmartThings"; numbers within the step the device takes,
such as 100 K for a colour temperature); a command without a state (the
next track, stopping a blind) is `confirmed` when SmartThings says
`COMPLETED`, `sent` when it says `ACCEPTED`. Without the report before the
deadline (at most 60 s) it is `sent` once SmartThings accepted it, and
`unknown` without an answer; `failed` with SmartThings' own words when it
refuses it (403, 409, 422) or says `FAILED`. A command whose deadline has
passed is not sent.

## Health

Two networks: `smartthings_cloud` (the API: failed with what went wrong and
when it is asked again) and `smartthings_events` (the event stream). The
module is `ok` when nothing failed, with "Not signed in: Sign in with
SmartThings." while it is not, and `degraded` with the reason when the API
or the stream failed, the sign-in was refused, or a file cannot be read.

## Its files

In the module's data folder, each written whole through a temporary file and
renamed into place:

- `secrets.json`, format 1, readable and writable by the module's user only
  (mode 0600 from the moment it exists): the tokens, when they were given,
  the installed app's id and the location's id. None of them is ever logged.
- `devices.json`, format 1: for each device its maker, model, model id,
  kind of integration and components with their capabilities and
  categories, and the event subscription in use. No names, no rooms.

`backup` copies both. A file that cannot be read leaves the module without
devices, its health `degraded` with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Devices | 300 |
| Attributes kept per device | 400 |
| Components per device | 16, each with 64 capabilities |
| Requests to SmartThings | one at a time, 16 more waiting; commands 16 at once |
| One request | 10 s to connect, 30 s in all; an answer at most 2 MiB |
| The event stream | an event at most 64 KiB; 120 s of silence ends it; again after 1 s doubling to 60 s, from 1 s after a stream of 5 minutes |
| Device list again after a failure | 1, 5, 15, then 60 minutes |
| Renewal again after a failure | 1, 5, 15, then 60 minutes |
| Commands waiting for their outcome | 64; an outcome waited for 60 s at most |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory cap | 32 MiB |

## How it is verified

- **Unit tests:** the device list's items read (maker and model from OCF and
  cloud devices, categories, components, no name kept); a colour light, a
  sensor in °F with energy in kWh and its voltage, a washer through its
  program to finished with its remote start allowed and then not, an air
  conditioner's modes, setpoint and fan steps, a fridge's compartments as
  parts with their labels, a speaker, a robot vacuum, buttons' presses, a
  hub left out; each command's SmartThings form and the values that confirm
  it, and the refusals; part ids from components; server-sent events read
  across chunks, with comments, several data lines and an event too long;
  SmartThings' refusals read; the files round trip.
- **End to end, the test acting as the core** against a fake of SmartThings'
  API on this machine written from its published interface (plain HTTP):
  the sign-in page's address with its scopes and state; an answer of
  another sign-in refused, a code SmartThings refuses, back to a new page,
  the code taken with the client's secret, the verifier and the redirect
  address checked by the fake; the location read; the device list over two
  pages, a hub and another location's plug left out; four devices with
  their kinds, parts, makers, models and suggested names; their values; the
  subscription with the installed app's id; a change pushed on the stream;
  a command confirmed by its event, a refusal at once, a command SmartThings
  refuses with its words; a button's double press; a washer finishing, with
  its event; a device offline; a device deleted in the app; the token
  renewed on its timer and the stream opened again with the new token, the
  old subscription deleted; the secrets file 0600, `devices.json` without
  names or tokens; a backup; a restart with the devices back at once without
  names; a renewal refused, with "Sign in with SmartThings again"; signing
  out. And without a client id: signing in not offered, SmartThings not
  asked.
- **Not verified:** anything against SmartThings itself: there is no account
  and no registration. The endpoints, the token request (client_secret_basic),
  the scopes, the `installed_app_id` in the token's answer, the
  subscription's form and the stream's events are as SmartThings documents
  them and as `pysmartthings` (Apache-2.0) and an open-source integration
  built on it use them; whether SmartThings' sign-in takes PKCE's challenge, or ignores
  it, is not known. Whether an event stream opened with an access token keeps
  delivering after that token ends (the module opens it again at each
  renewal). The values and commands of real devices beyond the published
  capabilities, Samsung's own `samsungce.*` capabilities, and the units real
  devices give. Memory, CPU and size on a small board, and the time a command
  takes: nothing was measured.

## What it does not cover

- Scenes, routines and automations of the SmartThings app; rooms from the
  app; a device's name changed in the app later.
- Choosing an appliance's program or its options, Samsung's own
  `samsungce.*` capabilities (a washer's cycles, a fridge's modes, an oven's
  setpoint), a TV's channels and inputs, a camera's pictures and streams.
- More than one location at once: one sign-in shares one location.
- Signing in with a personal access token (those of SmartThings last a day
  only).
